//! Markdown single-source-of-truth memory store operations.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::PathBuf;

use jiff::Timestamp;

use crate::error::{Error, Result};
use crate::fs_util::{atomic_create_new, atomic_write, list_markdown_files};
use crate::markdown::{parse_memory, render_memory, render_memory_md, slugify, validate_slug};
use crate::model::{
    Frontmatter, Memory, MemoryPatch, MemoryScope, MemoryStatus, NewMemory, parse_ttl,
};
use crate::paths::StorePaths;
use crate::state::{ConsolidateLock, DreamState};

/// Markdown single-source-of-truth memory store.
#[derive(Debug, Clone)]
pub struct Store {
    paths: StorePaths,
}

impl Store {
    /// Opens a store at `paths`, ensuring both scope directories exist.
    pub fn open(paths: StorePaths) -> Result<Self> {
        fs::create_dir_all(paths.memories_dir(MemoryScope::Project))?;
        fs::create_dir_all(paths.memories_dir(MemoryScope::User))?;
        Ok(Self { paths })
    }

    /// Creates a store handle for `paths` without creating directories on disk.
    pub fn from_paths(paths: StorePaths) -> Self {
        Self { paths }
    }

    /// Returns the resolved filesystem paths for this store.
    pub fn paths(&self) -> &StorePaths {
        &self.paths
    }

    /// Resolves which scope holds `slug`, rejecting slugs present in both scopes.
    pub fn resolve_slug_scope(&self, slug: &str) -> Result<MemoryScope> {
        validate_slug(slug)?;
        let in_project = self.paths.memory_file(MemoryScope::Project, slug).exists();
        let in_user = self.paths.memory_file(MemoryScope::User, slug).exists();
        match (in_project, in_user) {
            (true, true) => Err(Error::InvalidArgument(format!(
                "memory `{slug}` exists in both project and user scopes: specify the scope explicitly"
            ))),
            (true, false) => Ok(MemoryScope::Project),
            (false, true) => Ok(MemoryScope::User),
            (false, false) => Err(Error::NotFound {
                slug: slug.to_owned(),
                scope: None,
            }),
        }
    }

    /// Creates a new memory file atomically and refreshes `MEMORY.md`.
    pub fn create(&self, input: NewMemory) -> Result<Memory> {
        let scope = input.scope;
        let _lock = self.lock_scope(scope)?;
        let memory = self.create_unlocked(input)?;
        self.rebuild_memory_md_unlocked(scope)?;
        Ok(memory)
    }

    /// Reads and parses a single memory by `scope` and `slug`.
    pub fn get(&self, scope: MemoryScope, slug: &str) -> Result<Memory> {
        validate_slug(slug)?;
        let path = self.paths.memory_file(scope, slug);
        let raw = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NotFound {
                    slug: slug.to_owned(),
                    scope: Some(scope),
                });
            }
            Err(err) => return Err(err.into()),
        };
        parse_memory(scope, slug, &raw)
    }

    /// Applies `patch` to an existing memory, writes it atomically, and refreshes `MEMORY.md`.
    pub fn update(&self, scope: MemoryScope, slug: &str, patch: MemoryPatch) -> Result<Memory> {
        let _lock = self.lock_scope(scope)?;
        let mut memory = self.get(scope, slug)?;
        let now = Timestamp::now();

        if let Some(name) = patch.name {
            memory.frontmatter.name = name;
        }
        if let Some(description) = patch.description {
            memory.frontmatter.description = description;
        }
        if let Some(kind) = patch.kind {
            memory.frontmatter.kind = kind;
        }
        if let Some(status) = patch.status {
            memory.frontmatter.status = status;
        }
        if let Some(body) = patch.body {
            memory.body = body;
        }
        if let Some(ttl_update) = patch.ttl {
            if let Some(ttl) = ttl_update {
                memory.frontmatter.expires_at = Some(compute_expires(now, &ttl)?);
            } else {
                memory.frontmatter.expires_at = None;
            }
        }
        if let Some(tags) = patch.tags {
            memory.frontmatter.tags = tags;
        }
        if let Some(verify_paths) = patch.verify_paths {
            memory.frontmatter.verify.paths = verify_paths;
        }
        if let Some(verify_symbols) = patch.verify_symbols {
            memory.frontmatter.verify.symbols = verify_symbols;
        }
        if let Some(verified_commit) = patch.verified_commit {
            memory.frontmatter.verify.commit = verified_commit;
        }
        if let Some(verified_at) = patch.verified_at {
            memory.frontmatter.verify.verified_at = verified_at;
        }

        memory.frontmatter.updated_at = now;
        self.write_memory(&memory)?;
        self.rebuild_memory_md_unlocked(scope)?;

        Ok(memory)
    }

    /// Records a clean verification timestamp and optional refreshed commit without changing
    /// `updated_at` or rebuilding `MEMORY.md`.
    pub fn record_verification(
        &self,
        scope: MemoryScope,
        slug: &str,
        verified_at: Timestamp,
        verified_commit: Option<String>,
    ) -> Result<Memory> {
        let _lock = self.lock_scope(scope)?;
        let mut memory = self.get(scope, slug)?;
        memory.frontmatter.verify.verified_at = Some(verified_at);
        if let Some(commit) = verified_commit {
            memory.frontmatter.verify.commit = Some(commit);
        }
        self.write_memory(&memory)?;
        Ok(memory)
    }

    /// Deletes a memory file and refreshes `MEMORY.md`.
    pub fn delete(&self, scope: MemoryScope, slug: &str) -> Result<()> {
        let _lock = self.lock_scope(scope)?;
        self.delete_unlocked(scope, slug)?;
        self.rebuild_memory_md_unlocked(scope)?;
        Ok(())
    }

    /// Deletes a memory file without refreshing `MEMORY.md`.
    pub(crate) fn delete_without_rebuild(&self, scope: MemoryScope, slug: &str) -> Result<()> {
        let _lock = self.lock_scope(scope)?;
        self.delete_unlocked(scope, slug)
    }

    /// Lists all memories in `scope`, sorted by `updated_at DESC, slug ASC`.
    pub fn list(&self, scope: MemoryScope) -> Result<Vec<Memory>> {
        self.scan_memories(scope, false)
    }

    /// Lists all memories across project and user scopes, sorted by `updated_at DESC, slug ASC`.
    pub fn list_all(&self) -> Result<Vec<Memory>> {
        let mut memories = self.list(MemoryScope::Project)?;
        memories.extend(self.list(MemoryScope::User)?);
        memories.sort_by(Memory::cmp_by_recency);
        Ok(memories)
    }

    /// Marks `old_slug` as [`MemoryStatus::Superseded`] linked to the replacement slug and creates
    /// its replacement, returning `(old, new)`.
    pub fn supersede(
        &self,
        scope: MemoryScope,
        old_slug: &str,
        replacement: NewMemory,
    ) -> Result<(Memory, Memory)> {
        if replacement.scope != scope {
            let replacement_scope = replacement.scope;
            return Err(Error::InvalidArgument(format!(
                "replacement scope `{replacement_scope}` does not match target scope `{scope}`"
            )));
        }

        let _lock = self.lock_scope(scope)?;
        let mut old = self.get(scope, old_slug)?;
        let now = Timestamp::now();
        let new_memory = build_new_memory(replacement, now)?;

        old.frontmatter.status = MemoryStatus::Superseded;
        old.frontmatter.superseded_by = Some(new_memory.slug.clone());
        old.frontmatter.updated_at = now;

        self.create_memory(&new_memory)?;
        if let Err(err) = self.write_memory(&old) {
            let new_path = self.paths.memory_file(scope, &new_memory.slug);
            _ = fs::remove_file(new_path);
            return Err(err);
        }
        self.rebuild_memory_md_unlocked(scope)?;

        Ok((old, new_memory))
    }

    /// Sets a non-active `status` on a memory, then refreshes `MEMORY.md`.
    pub fn invalidate(
        &self,
        scope: MemoryScope,
        slug: &str,
        status: MemoryStatus,
    ) -> Result<Memory> {
        let _lock = self.lock_scope(scope)?;
        let memory = self.invalidate_at_unlocked(scope, slug, status, Timestamp::now())?;
        self.rebuild_memory_md_unlocked(scope)?;
        Ok(memory)
    }

    /// Sets a non-active `status` with a specific `now` timestamp without refreshing `MEMORY.md`.
    pub(crate) fn invalidate_at_without_rebuild(
        &self,
        scope: MemoryScope,
        slug: &str,
        status: MemoryStatus,
        now: Timestamp,
    ) -> Result<Memory> {
        let _lock = self.lock_scope(scope)?;
        self.invalidate_at_unlocked(scope, slug, status, now)
    }

    /// Rebuilds and atomically writes `MEMORY.md` for `scope`.
    pub fn rebuild_memory_md(&self, scope: MemoryScope) -> Result<PathBuf> {
        let _lock = self.lock_scope(scope)?;
        self.rebuild_memory_md_unlocked(scope)
    }

    /// Loads the project's [`DreamState`].
    pub fn load_dream_state(&self) -> Result<DreamState> {
        DreamState::load(&self.paths.dream_state_file())
    }

    /// Saves the project's [`DreamState`] atomically.
    pub fn save_dream_state(&self, state: &DreamState) -> Result<()> {
        state.save(&self.paths.dream_state_file())
    }

    /// Acquires the project's non-blocking consolidation lock.
    pub fn try_lock_consolidate(&self) -> Result<ConsolidateLock> {
        ConsolidateLock::try_acquire(&self.paths.consolidate_lock_file())
    }

    fn lock_scope(&self, scope: MemoryScope) -> Result<StoreLock> {
        let path = self.paths.store_lock_file(scope);
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        file.lock()?;
        Ok(StoreLock { file })
    }

    fn create_unlocked(&self, input: NewMemory) -> Result<Memory> {
        let memory = build_new_memory(input, Timestamp::now())?;
        self.create_memory(&memory)?;
        Ok(memory)
    }

    fn delete_unlocked(&self, scope: MemoryScope, slug: &str) -> Result<()> {
        validate_slug(slug)?;
        let path = self.paths.memory_file(scope, slug);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(Error::NotFound {
                slug: slug.to_owned(),
                scope: Some(scope),
            }),
            Err(err) => Err(err.into()),
        }
    }

    fn invalidate_at_unlocked(
        &self,
        scope: MemoryScope,
        slug: &str,
        status: MemoryStatus,
        now: Timestamp,
    ) -> Result<Memory> {
        if status == MemoryStatus::Active {
            return Err(Error::InvalidArgument(
                "cannot invalidate a memory with active status".to_owned(),
            ));
        }

        let mut memory = self.get(scope, slug)?;
        memory.frontmatter.status = status;
        memory.frontmatter.updated_at = now;

        self.write_memory(&memory)?;
        Ok(memory)
    }

    fn rebuild_memory_md_unlocked(&self, scope: MemoryScope) -> Result<PathBuf> {
        let memories = self.scan_memories(scope, true)?;
        let rendered = render_memory_md(&memories, Timestamp::now());
        let path = self.paths.memory_md(scope);
        atomic_write(&path, rendered.as_bytes())?;
        Ok(path)
    }

    fn create_memory(&self, memory: &Memory) -> Result<()> {
        let path = self.paths.memory_file(memory.scope, &memory.slug);
        let rendered = render_memory(memory)?;
        atomic_create_new(&path, rendered.as_bytes(), &memory.slug)
    }

    fn write_memory(&self, memory: &Memory) -> Result<()> {
        let path = self.paths.memory_file(memory.scope, &memory.slug);
        let rendered = render_memory(memory)?;
        atomic_write(&path, rendered.as_bytes())
    }

    fn scan_memories(&self, scope: MemoryScope, skip_invalid: bool) -> Result<Vec<Memory>> {
        let dir = self.paths.memories_dir(scope);
        let mut memories = Vec::new();
        for entry in list_markdown_files(&dir)? {
            let raw = match fs::read_to_string(&entry.path) {
                Ok(text) => text,
                Err(_) if skip_invalid => continue,
                Err(err) => return Err(err.into()),
            };
            match parse_memory(scope, &entry.slug, &raw) {
                Ok(memory) => memories.push(memory),
                Err(_) if skip_invalid => {}
                Err(err) => return Err(err),
            }
        }

        memories.sort_by(Memory::cmp_by_recency);
        Ok(memories)
    }
}

struct StoreLock {
    file: File,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // Explicitly unlock before closing so a concurrent `fork` before `exec` cannot keep the
        // open file description locked past drop.
        _ = self.file.unlock();
    }
}

fn build_new_memory(input: NewMemory, now: Timestamp) -> Result<Memory> {
    let slug = input.slug.unwrap_or_else(|| slugify(&input.name));
    validate_slug(&slug)?;

    let expires_at = match &input.ttl {
        Some(ttl) => Some(compute_expires(now, ttl)?),
        None => None,
    };

    let frontmatter = Frontmatter {
        name: input.name,
        description: input.description,
        kind: input.kind,
        status: MemoryStatus::Active,
        tags: input.tags,
        updated_at: now,
        expires_at,
        superseded_by: None,
        verify: input.verify,
    };

    Ok(Memory {
        slug,
        scope: input.scope,
        frontmatter,
        body: input.body,
    })
}

fn compute_expires(now: Timestamp, ttl: &str) -> Result<Timestamp> {
    let delta = parse_ttl(ttl)?;
    now.checked_add(delta)
        .map_err(|_| Error::InvalidTtl(ttl.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::OVERSIZED_MEMORY_BYTES;
    use crate::model::{MemoryKind, VerifySpec};
    use crate::test_support::test_store;

    fn new_memory(name: &str, scope: MemoryScope) -> NewMemory {
        NewMemory {
            slug: None,
            name: name.to_owned(),
            description: format!("Description for {name}"),
            kind: MemoryKind::Project,
            scope,
            body: format!("Body for {name}\n"),
            ttl: None,
            tags: vec!["core".to_owned()],
            verify: VerifySpec::default(),
        }
    }

    #[test]
    fn crud_lifecycle_updates_files_and_memory_md() {
        let (_temp, store) = test_store();

        let created = store
            .create(new_memory("Cache Policy", MemoryScope::Project))
            .unwrap();
        assert_eq!(created.slug, "cache-policy");
        assert!(
            fs::read_to_string(store.paths().memory_md(MemoryScope::Project))
                .unwrap()
                .contains("cache-policy.md")
        );

        let duplicate = store.create(new_memory("Cache Policy", MemoryScope::Project));
        assert!(matches!(duplicate, Err(Error::AlreadyExists(_))));

        let updated = store
            .update(
                MemoryScope::Project,
                "cache-policy",
                MemoryPatch {
                    description: Some("Updated cache policy".to_owned()),
                    ttl: Some(Some("7d".to_owned())),
                    ..MemoryPatch::default()
                },
            )
            .unwrap();
        assert_eq!(updated.frontmatter.description, "Updated cache policy");
        assert!(updated.frontmatter.expires_at.is_some());

        let cleared_ttl = store
            .update(
                MemoryScope::Project,
                "cache-policy",
                MemoryPatch {
                    ttl: Some(None),
                    ..MemoryPatch::default()
                },
            )
            .unwrap();
        assert_eq!(cleared_ttl.frontmatter.expires_at, None);

        let fetched = store.get(MemoryScope::Project, "cache-policy").unwrap();
        assert_eq!(fetched, cleared_ttl);

        store.delete(MemoryScope::Project, "cache-policy").unwrap();
        assert!(matches!(
            store.delete(MemoryScope::Project, "cache-policy"),
            Err(Error::NotFound {
                slug,
                scope: Some(MemoryScope::Project),
            }) if slug == "cache-policy"
        ));
        assert!(matches!(
            store.get(MemoryScope::Project, "cache-policy"),
            Err(Error::NotFound {
                slug,
                scope: Some(MemoryScope::Project),
            }) if slug == "cache-policy"
        ));
        assert!(
            !fs::read_to_string(store.paths().memory_md(MemoryScope::Project))
                .unwrap()
                .contains("cache-policy.md")
        );
    }

    #[test]
    fn supersede_links_old_and_new_memories_and_hides_old_from_index() {
        let (_temp, store) = test_store();
        let original = store
            .create(new_memory("Old Rule", MemoryScope::Project))
            .unwrap();

        let (superseded, replacement) = store
            .supersede(
                MemoryScope::Project,
                &original.slug,
                new_memory("New Rule", MemoryScope::Project),
            )
            .unwrap();

        assert_eq!(superseded.frontmatter.status, MemoryStatus::Superseded);
        assert_eq!(
            superseded.frontmatter.superseded_by.as_deref(),
            Some(replacement.slug.as_str())
        );
        assert_eq!(replacement.frontmatter.superseded_by, None);

        let index = fs::read_to_string(store.paths().memory_md(MemoryScope::Project)).unwrap();
        assert!(!index.contains("old-rule.md"));
        assert!(index.contains("new-rule.md"));
    }

    #[test]
    fn supersede_rejects_mismatched_replacement_scope() {
        let (_temp, store) = test_store();
        let original = store
            .create(new_memory("Scoped Rule", MemoryScope::Project))
            .unwrap();

        let result = store.supersede(
            MemoryScope::Project,
            &original.slug,
            new_memory("Cross Scope Rule", MemoryScope::User),
        );

        assert!(matches!(result, Err(Error::InvalidArgument(_))));
    }

    #[test]
    fn invalidate_updates_stale_across_scopes_and_rejects_active_status() {
        let (_temp, store) = test_store();
        store
            .create(new_memory("Project Note", MemoryScope::Project))
            .unwrap();
        store
            .create(new_memory("User Preference", MemoryScope::User))
            .unwrap();

        let invalidated = store
            .invalidate(MemoryScope::Project, "project-note", MemoryStatus::Stale)
            .unwrap();
        let all = store.list_all().unwrap();

        assert_eq!(invalidated.frontmatter.status, MemoryStatus::Stale);
        assert_eq!(all.len(), 2);

        let rejected = store.invalidate(MemoryScope::Project, "project-note", MemoryStatus::Active);
        assert!(matches!(rejected, Err(Error::InvalidArgument(_))));
    }

    #[test]
    fn resolve_slug_scope_handles_project_user_missing_and_ambiguous() {
        let (_temp, store) = test_store();
        store
            .create(new_memory("Project Only", MemoryScope::Project))
            .unwrap();
        store
            .create(new_memory("User Only", MemoryScope::User))
            .unwrap();
        store
            .create(new_memory("Shared Slug", MemoryScope::Project))
            .unwrap();
        store
            .create(new_memory("Shared Slug", MemoryScope::User))
            .unwrap();

        assert_eq!(
            store.resolve_slug_scope("project-only").unwrap(),
            MemoryScope::Project
        );
        assert_eq!(
            store.resolve_slug_scope("user-only").unwrap(),
            MemoryScope::User
        );
        assert!(matches!(
            store.resolve_slug_scope("missing-slug"),
            Err(Error::NotFound { slug, scope: None }) if slug == "missing-slug"
        ));
        assert!(matches!(
            store.resolve_slug_scope("shared-slug"),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn record_verification_preserves_updated_at_and_updates_commit() {
        let (_temp, store) = test_store();
        let created = store
            .create(new_memory("Verified Rule", MemoryScope::Project))
            .unwrap();
        let verified_at: Timestamp = "2026-05-01T12:00:00Z".parse().unwrap();

        let updated = store
            .record_verification(
                MemoryScope::Project,
                &created.slug,
                verified_at,
                Some("deadbeef".to_owned()),
            )
            .unwrap();

        assert_eq!(
            updated.frontmatter.updated_at,
            created.frontmatter.updated_at
        );
        assert_eq!(updated.frontmatter.verify.verified_at, Some(verified_at));
        assert_eq!(
            updated.frontmatter.verify.commit.as_deref(),
            Some("deadbeef")
        );
    }

    #[test]
    fn moving_file_between_scopes_derives_new_scope_without_frontmatter_drift() {
        let (_temp, store) = test_store();
        let created = store
            .create(new_memory("Portable Note", MemoryScope::Project))
            .unwrap();
        let project_path = store
            .paths()
            .memory_file(MemoryScope::Project, &created.slug);
        let user_path = store.paths().memory_file(MemoryScope::User, &created.slug);

        fs::rename(&project_path, &user_path).unwrap();
        let moved = store.get(MemoryScope::User, &created.slug).unwrap();

        assert_eq!(moved.scope, MemoryScope::User);
        assert_eq!(moved.frontmatter, created.frontmatter);
        assert_eq!(moved.body, created.body);
    }

    #[test]
    fn create_allows_topic_files_exceeding_soft_oversized_threshold() {
        let (_temp, store) = test_store();
        let mut input = new_memory("Large Topic", MemoryScope::Project);
        input.body = "x".repeat(OVERSIZED_MEMORY_BYTES + 256);

        let created = store.create(input).unwrap();
        let path = store
            .paths()
            .memory_file(MemoryScope::Project, &created.slug);
        let size = fs::metadata(path).unwrap().len();

        assert!(size > OVERSIZED_MEMORY_BYTES as u64);
    }

    #[test]
    fn concurrent_creates_serialize_writes_and_preserve_all_memory_md_entries() {
        let (_temp, store) = test_store();
        let workers = 8usize;

        std::thread::scope(|scope| {
            for idx in 0..workers {
                let store = &store;
                scope.spawn(move || {
                    store
                        .create(new_memory(
                            &format!("Concurrent Note {idx}"),
                            MemoryScope::Project,
                        ))
                        .unwrap();
                });
            }
        });

        let memories = store.list(MemoryScope::Project).unwrap();
        let index = fs::read_to_string(store.paths().memory_md(MemoryScope::Project)).unwrap();

        assert_eq!(memories.len(), workers);
        for idx in 0..workers {
            let file_link = format!("concurrent-note-{idx}.md");
            assert!(
                index.contains(&file_link),
                "expected MEMORY.md to contain `{file_link}`"
            );
        }
    }
}
