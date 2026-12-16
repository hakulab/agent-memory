//! Layered TOML configuration for dream consolidation, soft size advisories, and graduation tiers.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::paths::{PathEnv, StorePaths};

/// Default minimum hours elapsed between automatic dream nudges.
const DEFAULT_MIN_INTERVAL_HOURS: u64 = 24;

/// Default minimum completed sessions before an automatic dream nudge.
const DEFAULT_MIN_SESSIONS: u64 = 5;

/// Default number of pre-consolidation backup snapshots retained on disk.
const DEFAULT_BACKUP_KEEP: usize = 5;

/// Default soft advisory threshold for `MEMORY.md` line count (`0` disables).
const DEFAULT_INDEX_MAX_LINES: usize = 150;

/// Default soft advisory threshold for `MEMORY.md` size in bytes (`0` disables).
const DEFAULT_INDEX_MAX_BYTES: usize = 8192;

/// Default soft advisory threshold for individual topic memory files in bytes (`0` disables).
const DEFAULT_TOPIC_MAX_BYTES: usize = 8192;

/// Delivery mechanism used when graduating a durable memory into its destination.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryPolicy {
    #[default]
    Proposal,
    Pr,
    Direct,
}

impl DeliveryPolicy {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proposal => "proposal",
            Self::Pr => "pr",
            Self::Direct => "direct",
        }
    }
}

impl fmt::Display for DeliveryPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// User-defined graduation destination for promoting mature memories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraduationTarget {
    pub name: String,
    pub when: String,
    pub destination: String,
    #[serde(default)]
    pub delivery: DeliveryPolicy,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_merge: bool,
}

/// Graduation policy listing the ordered targets consulted during consolidation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GraduationConfig {
    pub targets: Vec<GraduationTarget>,
}

impl Default for GraduationConfig {
    fn default() -> Self {
        Self {
            targets: vec![
                GraduationTarget {
                    name: "repo".to_owned(),
                    when: "Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository."
                        .to_owned(),
                    destination: "AGENTS.md or project documentation in the current repository"
                        .to_owned(),
                    delivery: DeliveryPolicy::Proposal,
                    auto_merge: false,
                },
                GraduationTarget {
                    name: "global".to_owned(),
                    when: "Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories."
                        .to_owned(),
                    destination: "User-level agent instructions or shared configuration".to_owned(),
                    delivery: DeliveryPolicy::Proposal,
                    auto_merge: false,
                },
            ],
        }
    }
}

/// Gate thresholds and backup retention for dream consolidation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DreamConfig {
    pub min_interval_hours: u64,
    pub min_sessions: u64,
    pub backup_keep: usize,
}

impl Default for DreamConfig {
    fn default() -> Self {
        Self {
            min_interval_hours: DEFAULT_MIN_INTERVAL_HOURS,
            min_sessions: DEFAULT_MIN_SESSIONS,
            backup_keep: DEFAULT_BACKUP_KEEP,
        }
    }
}

/// Configurable soft size advisory thresholds (`0` disables a threshold).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdvisoryConfig {
    pub index_max_lines: usize,
    pub index_max_bytes: usize,
    pub topic_max_bytes: usize,
}

impl Default for AdvisoryConfig {
    fn default() -> Self {
        Self {
            index_max_lines: DEFAULT_INDEX_MAX_LINES,
            index_max_bytes: DEFAULT_INDEX_MAX_BYTES,
            topic_max_bytes: DEFAULT_TOPIC_MAX_BYTES,
        }
    }
}

impl AdvisoryConfig {
    /// Reports whether a `MEMORY.md` index exceeds any enabled line or byte advisory threshold.
    pub const fn index_exceeds(&self, lines: usize, bytes: usize) -> bool {
        (self.index_max_lines > 0 && lines > self.index_max_lines)
            || (self.index_max_bytes > 0 && bytes > self.index_max_bytes)
    }

    /// Reports whether a topic memory file exceeds the enabled byte advisory threshold.
    pub const fn topic_exceeds(&self, bytes: u64) -> bool {
        self.topic_max_bytes > 0 && bytes > self.topic_max_bytes as u64
    }
}

/// Resolved configuration for `agent-memory`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub dream: DreamConfig,
    pub graduation: GraduationConfig,
    pub advisories: AdvisoryConfig,
}

impl Config {
    /// Validates graduation target fields, delivery options, and duplicate target names.
    pub fn validate(&self) -> Result<()> {
        let mut seen = HashSet::new();
        for (idx, target) in self.graduation.targets.iter().enumerate() {
            let name = target.name.trim();
            if name.is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "graduation.targets[{idx}].name must not be empty"
                )));
            }
            if target.when.trim().is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "graduation.targets[{idx}].when for `{name}` must not be empty"
                )));
            }
            if target.destination.trim().is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "graduation.targets[{idx}].destination for `{name}` must not be empty"
                )));
            }
            if target.auto_merge && target.delivery != DeliveryPolicy::Pr {
                return Err(Error::InvalidConfig(format!(
                    "graduation.targets[{idx}].auto_merge for `{name}` requires delivery = \"pr\""
                )));
            }
            let key = name.to_ascii_lowercase();
            if !seen.insert(key) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate graduation target name `{name}`"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialConfig {
    dream: Option<PartialDreamConfig>,
    graduation: Option<PartialGraduationConfig>,
    advisories: Option<PartialAdvisoryConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialDreamConfig {
    min_interval_hours: Option<u64>,
    min_sessions: Option<u64>,
    backup_keep: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialGraduationConfig {
    targets: Option<Vec<GraduationTarget>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialAdvisoryConfig {
    index_max_lines: Option<usize>,
    index_max_bytes: Option<usize>,
    topic_max_bytes: Option<usize>,
}

/// Loads layered config from defaults, user config, and project store config when available.
pub fn load_config(paths: &StorePaths, env: &PathEnv) -> Result<Config> {
    let global = env.config_file();
    let project = paths.project_config_file();
    let project_ref = project.as_deref();
    load_config_from_paths(global.as_deref(), project_ref.as_slice())
}

/// Loads configuration by overlaying `global` and each path in `overrides` onto defaults.
pub fn load_config_from_paths(global: Option<&Path>, overrides: &[&Path]) -> Result<Config> {
    let mut config = Config::default();

    if let Some(path) = global {
        apply_overlay_file(&mut config, path)?;
    }
    for path in overrides {
        apply_overlay_file(&mut config, path)?;
    }

    config.validate()?;
    Ok(config)
}

fn apply_overlay_file(config: &mut Config, path: &Path) -> Result<()> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };

    let overlay: PartialConfig = toml::from_str(&raw)?;
    merge_overlay(config, overlay)?;
    Ok(())
}

fn merge_overlay(config: &mut Config, overlay: PartialConfig) -> Result<()> {
    if let Some(dream) = overlay.dream {
        if let Some(min_interval_hours) = dream.min_interval_hours {
            config.dream.min_interval_hours = min_interval_hours;
        }
        if let Some(min_sessions) = dream.min_sessions {
            config.dream.min_sessions = min_sessions;
        }
        if let Some(backup_keep) = dream.backup_keep {
            config.dream.backup_keep = backup_keep;
        }
    }

    if let Some(graduation) = overlay.graduation
        && let Some(targets) = graduation.targets
    {
        if targets.is_empty() {
            config.graduation.targets.clear();
        } else {
            merge_graduation_targets(&mut config.graduation.targets, targets)?;
        }
    }

    if let Some(advisories) = overlay.advisories {
        if let Some(index_max_lines) = advisories.index_max_lines {
            config.advisories.index_max_lines = index_max_lines;
        }
        if let Some(index_max_bytes) = advisories.index_max_bytes {
            config.advisories.index_max_bytes = index_max_bytes;
        }
        if let Some(topic_max_bytes) = advisories.topic_max_bytes {
            config.advisories.topic_max_bytes = topic_max_bytes;
        }
    }

    Ok(())
}

fn merge_graduation_targets(
    existing: &mut Vec<GraduationTarget>,
    incoming: Vec<GraduationTarget>,
) -> Result<()> {
    let mut seen = HashSet::new();
    for target in incoming {
        let name = target.name.trim();
        let key = name.to_ascii_lowercase();
        if !key.is_empty() && !seen.insert(key.clone()) {
            return Err(Error::InvalidConfig(format!(
                "duplicate graduation target name `{name}`"
            )));
        }

        if !key.is_empty()
            && let Some(slot) = existing
                .iter_mut()
                .find(|current| current.name.trim().to_ascii_lowercase() == key)
        {
            *slot = target;
        } else {
            existing.push(target);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use indoc::indoc;
    use tempfile::TempDir;

    use super::*;
    use crate::test_support::test_env;

    #[test]
    fn graduation_target_auto_merge_defaults_to_false_and_skips_serializing_when_false() {
        let omitted_toml = indoc! {r#"
            name = "docs"
            when = "Stable API contracts."
            destination = "docs/architecture.md"
            delivery = "pr"
        "#};

        let omitted: GraduationTarget = toml::from_str(omitted_toml).unwrap();
        let serialized_false = serde_json::to_value(&omitted).unwrap();

        assert!(!omitted.auto_merge);
        assert!(serialized_false.get("auto_merge").is_none());

        let enabled_toml = indoc! {r#"
            name = "docs"
            when = "Stable API contracts."
            destination = "docs/architecture.md"
            delivery = "pr"
            auto_merge = true
        "#};

        let enabled: GraduationTarget = toml::from_str(enabled_toml).unwrap();
        let serialized_true = serde_json::to_value(&enabled).unwrap();

        assert!(enabled.auto_merge);
        assert_eq!(
            serialized_true.get("auto_merge"),
            Some(&serde_json::json!(true))
        );
    }

    #[test]
    fn default_config_uses_generic_two_tier_graduation_and_validates() {
        let config = Config::default();

        assert!(config.validate().is_ok());
        assert_eq!(config.dream.min_interval_hours, 24);
        assert_eq!(config.dream.min_sessions, 5);
        assert_eq!(config.dream.backup_keep, 5);
        assert_eq!(config.graduation.targets.len(), 2);
        assert_eq!(config.graduation.targets[0].name, "repo");
        assert_eq!(
            config.graduation.targets[0].delivery,
            DeliveryPolicy::Proposal
        );
        assert!(!config.graduation.targets[0].auto_merge);
        assert_eq!(config.graduation.targets[1].name, "global");
        assert_eq!(
            config.graduation.targets[1].delivery,
            DeliveryPolicy::Proposal
        );
        assert!(!config.graduation.targets[1].auto_merge);
    }

    #[test]
    fn validate_rejects_empty_fields_and_case_insensitive_duplicate_names() {
        let cases = [
            (
                "empty name",
                vec![GraduationTarget {
                    name: "   ".to_owned(),
                    when: "When stable".to_owned(),
                    destination: "AGENTS.md".to_owned(),
                    delivery: DeliveryPolicy::Proposal,
                    auto_merge: false,
                }],
            ),
            (
                "empty when",
                vec![GraduationTarget {
                    name: "repo".to_owned(),
                    when: String::new(),
                    destination: "AGENTS.md".to_owned(),
                    delivery: DeliveryPolicy::Proposal,
                    auto_merge: false,
                }],
            ),
            (
                "empty destination",
                vec![GraduationTarget {
                    name: "repo".to_owned(),
                    when: "When stable".to_owned(),
                    destination: "\t".to_owned(),
                    delivery: DeliveryPolicy::Proposal,
                    auto_merge: false,
                }],
            ),
            (
                "duplicate name",
                vec![
                    GraduationTarget {
                        name: "Repo".to_owned(),
                        when: "Rule one".to_owned(),
                        destination: "AGENTS.md".to_owned(),
                        delivery: DeliveryPolicy::Proposal,
                        auto_merge: false,
                    },
                    GraduationTarget {
                        name: "repo".to_owned(),
                        when: "Rule two".to_owned(),
                        destination: "docs/rules.md".to_owned(),
                        delivery: DeliveryPolicy::Pr,
                        auto_merge: false,
                    },
                ],
            ),
        ];

        for (label, targets) in cases {
            let config = Config {
                graduation: GraduationConfig { targets },
                ..Config::default()
            };

            let err = config.validate();

            assert!(
                matches!(err, Err(Error::InvalidConfig(_))),
                "expected InvalidConfig for case `{label}`, got {err:?}"
            );
        }
    }

    #[test]
    fn validate_enforces_auto_merge_requires_pr_delivery() {
        let cases = [
            ("pr with auto_merge", DeliveryPolicy::Pr, true, true),
            ("pr without auto_merge", DeliveryPolicy::Pr, false, true),
            (
                "proposal with auto_merge",
                DeliveryPolicy::Proposal,
                true,
                false,
            ),
            (
                "direct with auto_merge",
                DeliveryPolicy::Direct,
                true,
                false,
            ),
        ];

        for (label, delivery, auto_merge, should_succeed) in cases {
            let config = Config {
                graduation: GraduationConfig {
                    targets: vec![GraduationTarget {
                        name: "docs".to_owned(),
                        when: "Stable API contracts.".to_owned(),
                        destination: "docs/architecture.md".to_owned(),
                        delivery,
                        auto_merge,
                    }],
                },
                ..Config::default()
            };

            let result = config.validate();

            if should_succeed {
                assert!(
                    result.is_ok(),
                    "expected Ok for case `{label}`, got {result:?}"
                );
            } else {
                assert!(
                    matches!(result, Err(Error::InvalidConfig(ref msg)) if msg.contains("auto_merge") && msg.contains("pr")),
                    "expected InvalidConfig mentioning auto_merge and pr for case `{label}`, got {result:?}"
                );
            }
        }
    }

    #[test]
    fn advisory_config_checks_thresholds_and_honors_zero_opt_out() {
        let configured = AdvisoryConfig {
            index_max_lines: 10,
            index_max_bytes: 512,
            topic_max_bytes: 1024,
        };

        assert!(!configured.index_exceeds(10, 512));
        assert!(configured.index_exceeds(11, 100));
        assert!(configured.index_exceeds(5, 513));
        assert!(!configured.topic_exceeds(1024));
        assert!(configured.topic_exceeds(1025));

        let disabled = AdvisoryConfig {
            index_max_lines: 0,
            index_max_bytes: 0,
            topic_max_bytes: 0,
        };

        assert!(!disabled.index_exceeds(10_000, 1_000_000));
        assert!(!disabled.topic_exceeds(1_000_000));
    }

    #[test]
    fn load_config_merges_partial_overlays_in_precedence_order() {
        let temp = TempDir::new().unwrap();
        let env = test_env(&temp);
        let work = temp.path().join("workspace");
        fs::create_dir_all(&work).unwrap();
        let paths = StorePaths::resolve(&work, &env).unwrap();

        let global_path = env.config_file().unwrap();
        fs::create_dir_all(global_path.parent().unwrap()).unwrap();
        fs::write(
            &global_path,
            indoc! {"
                [dream]
                min_interval_hours = 12
                min_sessions = 3
                backup_keep = 8
            "},
        )
        .unwrap();

        let project_path = paths.project_config_file().unwrap();
        fs::create_dir_all(project_path.parent().unwrap()).unwrap();
        fs::write(
            &project_path,
            indoc! {r#"
                [dream]
                min_sessions = 7
                backup_keep = 10

                [[graduation.targets]]
                name = "docs"
                when = "Stable API contracts."
                destination = "docs/architecture.md"
                delivery = "pr"

                [[graduation.targets]]
                name = "team"
                when = "Shared engineering conventions."
                destination = "team-handbook/rules.md"
                delivery = "direct"
            "#},
        )
        .unwrap();

        let config = load_config(&paths, &env).unwrap();

        assert_eq!(config.dream.min_interval_hours, 12);
        assert_eq!(config.dream.min_sessions, 7);
        assert_eq!(config.dream.backup_keep, 10);
        let target_names: Vec<&str> = config
            .graduation
            .targets
            .iter()
            .map(|target| target.name.as_str())
            .collect();
        assert_eq!(target_names, vec!["repo", "global", "docs", "team"]);
        assert_eq!(config.graduation.targets[2].delivery, DeliveryPolicy::Pr);
        assert_eq!(
            config.graduation.targets[3].delivery,
            DeliveryPolicy::Direct
        );
    }

    #[test]
    fn load_config_merges_graduation_targets_by_name_and_preserves_order() {
        let temp = TempDir::new().unwrap();
        let env = test_env(&temp);
        let work = temp.path().join("workspace");
        fs::create_dir_all(&work).unwrap();
        let paths = StorePaths::resolve(&work, &env).unwrap();

        let global_path = env.config_file().unwrap();
        fs::create_dir_all(global_path.parent().unwrap()).unwrap();
        fs::write(
            &global_path,
            indoc! {r#"
                [[graduation.targets]]
                name = " Global "
                when = "User-wide rules from global config."
                destination = "~/.config/agents/AGENTS.md"
                delivery = "pr"
                auto_merge = true

                [[graduation.targets]]
                name = "docs"
                when = "Default docs rule from global config."
                destination = "docs/README.md"
                delivery = "proposal"
            "#},
        )
        .unwrap();

        let project_path = paths.project_config_file().unwrap();
        fs::create_dir_all(project_path.parent().unwrap()).unwrap();
        fs::write(
            &project_path,
            indoc! {r#"
                [[graduation.targets]]
                name = "REPO"
                when = "Project-specific rules from project config."
                destination = "AGENTS.md"
                delivery = "pr"

                [[graduation.targets]]
                name = "docs"
                when = "Project override for docs."
                destination = "docs/architecture.md"
                delivery = "direct"

                [[graduation.targets]]
                name = "team"
                when = "Shared engineering conventions."
                destination = "handbook/rules.md"
                delivery = "proposal"
            "#},
        )
        .unwrap();

        let config = load_config(&paths, &env).unwrap();

        let target_names: Vec<&str> = config
            .graduation
            .targets
            .iter()
            .map(|target| target.name.as_str())
            .collect();
        assert_eq!(target_names, vec!["REPO", " Global ", "docs", "team"]);
        assert_eq!(config.graduation.targets[0].destination, "AGENTS.md");
        assert_eq!(config.graduation.targets[0].delivery, DeliveryPolicy::Pr);
        assert_eq!(
            config.graduation.targets[1].destination,
            "~/.config/agents/AGENTS.md"
        );
        assert!(config.graduation.targets[1].auto_merge);
        assert_eq!(
            config.graduation.targets[2].destination,
            "docs/architecture.md"
        );
        assert_eq!(
            config.graduation.targets[2].delivery,
            DeliveryPolicy::Direct
        );
        assert_eq!(
            config.graduation.targets[3].destination,
            "handbook/rules.md"
        );
    }

    #[test]
    fn load_config_clears_inherited_graduation_targets_on_explicit_empty_list() {
        let temp = TempDir::new().unwrap();
        let global_path = temp.path().join("global.toml");
        let project_path = temp.path().join("project.toml");

        fs::write(&global_path, "[graduation]\n").unwrap();
        let kept_defaults = load_config_from_paths(Some(&global_path), &[]).unwrap();
        assert_eq!(kept_defaults.graduation, GraduationConfig::default());

        fs::write(
            &global_path,
            indoc! {"
                [graduation]
                targets = []
            "},
        )
        .unwrap();
        let cleared = load_config_from_paths(Some(&global_path), &[]).unwrap();
        assert_eq!(cleared.graduation.targets, Vec::new());

        fs::write(
            &project_path,
            indoc! {r#"
                [[graduation.targets]]
                name = "docs"
                when = "Stable API contracts."
                destination = "docs/architecture.md"
            "#},
        )
        .unwrap();
        let replaced = load_config_from_paths(Some(&global_path), &[&project_path]).unwrap();
        let names: Vec<&str> = replaced
            .graduation
            .targets
            .iter()
            .map(|target| target.name.as_str())
            .collect();
        assert_eq!(names, vec!["docs"]);
    }

    #[test]
    fn load_config_rejects_duplicate_graduation_target_names_in_single_overlay() {
        let temp = TempDir::new().unwrap();
        let overlay_path = temp.path().join("duplicate.toml");
        fs::write(
            &overlay_path,
            indoc! {r#"
                [[graduation.targets]]
                name = "Repo"
                when = "First rule."
                destination = "AGENTS.md"
                delivery = "proposal"

                [[graduation.targets]]
                name = " repo "
                when = "Second rule."
                destination = "docs/rules.md"
                delivery = "pr"
            "#},
        )
        .unwrap();

        let err = load_config_from_paths(Some(&overlay_path), &[]);

        assert!(
            matches!(err, Err(Error::InvalidConfig(ref msg)) if msg.contains("duplicate graduation target name")),
            "expected duplicate graduation target name error, got {err:?}"
        );
    }

    #[test]
    fn load_config_from_paths_handles_missing_and_malformed_files() {
        let temp = TempDir::new().unwrap();
        let missing_a = temp.path().join("missing-a.toml");
        let missing_b = temp.path().join("missing-b.toml");

        let config = load_config_from_paths(Some(&missing_a), &[&missing_b]).unwrap();
        assert_eq!(config, Config::default());

        let bad_path = temp.path().join("bad.toml");
        fs::write(
            &bad_path,
            indoc! {"
                [dream
                min_sessions = 'not-a-number'
            "},
        )
        .unwrap();

        let err = load_config_from_paths(Some(&bad_path), &[]);
        assert!(matches!(err, Err(Error::Toml(_))));
    }

    #[test]
    fn load_config_rejects_unknown_fields_in_all_sections() {
        let temp = TempDir::new().unwrap();
        let cases = [
            ("top-level", "typo_key = 1\n"),
            (
                "dream",
                indoc! {"
                    [dream]
                    min_session = 3
                "},
            ),
            (
                "advisories",
                indoc! {"
                    [advisories]
                    max_lines = 100
                "},
            ),
            (
                "graduation",
                indoc! {"
                    [graduation]
                    enabled = true
                "},
            ),
            (
                "graduation target",
                indoc! {r#"
                    [[graduation.targets]]
                    name = "docs"
                    when = "Stable conventions."
                    destination = "AGENTS.md"
                    automerge = true
                "#},
            ),
        ];

        for (label, raw) in cases {
            let path = temp
                .path()
                .join(format!("{}.toml", label.replace(' ', "-")));
            fs::write(&path, raw).unwrap();

            let err = load_config_from_paths(Some(&path), &[]);
            assert!(
                matches!(err, Err(Error::Toml(ref toml_err)) if toml_err.message().contains("unknown field")),
                "expected unknown-field Toml error from load_config_from_paths for `{label}`, got {err:?}"
            );

            let direct_err = toml::from_str::<Config>(raw);
            assert!(
                matches!(direct_err, Err(ref toml_err) if toml_err.message().contains("unknown field")),
                "expected unknown-field Toml error from Config::deserialize for `{label}`, got {direct_err:?}"
            );
        }
    }

    #[test]
    fn load_config_merges_layered_advisory_overrides_including_zero_opt_out() {
        let temp = TempDir::new().unwrap();
        let env = test_env(&temp);
        let work = temp.path().join("workspace");
        fs::create_dir_all(&work).unwrap();
        let paths = StorePaths::resolve(&work, &env).unwrap();

        let global_path = env.config_file().unwrap();
        fs::create_dir_all(global_path.parent().unwrap()).unwrap();
        fs::write(
            &global_path,
            indoc! {"
                [advisories]
                index_max_lines = 200
                index_max_bytes = 16384
                topic_max_bytes = 12000
            "},
        )
        .unwrap();

        let project_path = paths.project_config_file().unwrap();
        fs::create_dir_all(project_path.parent().unwrap()).unwrap();
        fs::write(
            &project_path,
            indoc! {"
                [advisories]
                index_max_bytes = 0
                topic_max_bytes = 4096
            "},
        )
        .unwrap();

        let config = load_config(&paths, &env).unwrap();

        assert_eq!(config.advisories.index_max_lines, 200);
        assert_eq!(config.advisories.index_max_bytes, 0);
        assert_eq!(config.advisories.topic_max_bytes, 4096);
        assert!(!config.advisories.index_exceeds(150, 999_999));
        assert!(config.advisories.index_exceeds(201, 100));
        assert!(config.advisories.topic_exceeds(4097));
    }

    #[test]
    fn config_deserializes_partial_sections_with_defaults() {
        let empty: Config = toml::from_str("").unwrap();
        assert_eq!(empty, Config::default());

        let partial: Config = toml::from_str(indoc! {"
            [dream]
            min_sessions = 10
        "})
        .unwrap();
        assert_eq!(partial.dream.min_sessions, 10);
        assert_eq!(
            partial.dream.min_interval_hours,
            DreamConfig::default().min_interval_hours
        );
        assert_eq!(
            partial.dream.backup_keep,
            DreamConfig::default().backup_keep
        );
        assert_eq!(partial.graduation, GraduationConfig::default());
        assert_eq!(partial.advisories, AdvisoryConfig::default());
    }
}
