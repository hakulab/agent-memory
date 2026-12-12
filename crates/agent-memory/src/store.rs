//! Markdown single-source-of-truth memory store operations.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::PathBuf;

use jiff::Timestamp;

use crate::error::{Error, Result};
use crate::fs_util::{atomic_create_new, atomic_write, list_markdown_files};
use crate::markdown::{parse_memory, render_memory, render_memory_md, slugify, validate_slug};
use crate::model::{
    Frontmatter, Memory, MemoryPatch, MemoryScope, MemoryStatus, NewMemory, generate_memory_id,
    parse_ttl,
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
                "memory `{slug}` exists in both project and user scopes, so pass --scope"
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

    /// Creates a new memory file atomically without refreshing `MEMORY.md`.
    pub(crate) fn create_without_rebuild(&self, input: NewMemory) -> Result<Memory> {
        let scope = input.scope;
        let _lock = self.lock_scope(scope)?;
        self.create_unlocked(input)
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
        parse_memory(slug, &raw)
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
                let expires = compute_expires(now, &ttl)?;
                memory.frontmatter.ttl = Some(ttl);
                memory.frontmatter.expires = Some(expires);
            } else {
                memory.frontmatter.ttl = None;
                memory.frontmatter.expires = None;
            }
        }
        if let Some(tags) = patch.tags {
            memory.frontmatter.tags = tags;
        }
        if let Some(sources) = patch.sources {
            memory.frontmatter.sources = sources;
        }
        if let Some(verify_paths) = patch.verify_paths {
            memory.frontmatter.verify_paths = verify_paths;
        }
        if let Some(verify_symbols) = patch.verify_symbols {
            memory.frontmatter.verify_symbols = verify_symbols;
        }
        if let Some(verified_commit) = patch.verified_commit {
            memory.frontmatter.verified_commit = verified_commit;
        }
        if let Some(last_verified) = patch.last_verified {
            memory.frontmatter.last_verified = last_verified;
        }
        if let Some(promotion) = patch.promotion {
            memory.frontmatter.promotion = promotion;
        }
        if let Some(proposal) = patch.proposal {
            memory.frontmatter.proposal = proposal;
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
        last_verified: Timestamp,
        verified_commit: Option<String>,
    ) -> Result<Memory> {
        let _lock = self.lock_scope(scope)?;
        let mut memory = self.get(scope, slug)?;
        memory.frontmatter.last_verified = Some(last_verified);
        if let Some(commit) = verified_commit {
            memory.frontmatter.verified_commit = Some(commit);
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

    /// Marks `old_slug` as [`MemoryStatus::Superseded`] and creates its replacement with
    /// bidirectional links, returning `(old, new)`.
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
        let mut new_memory = build_new_memory(replacement, now)?;

        new_memory.frontmatter.supersedes = Some(old.frontmatter.id.clone());
        old.frontmatter.status = MemoryStatus::Superseded;
        old.frontmatter.superseded_by = Some(new_memory.frontmatter.id.clone());
        old.frontmatter.invalidated_at = Some(now);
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

    /// Sets a non-active `status` and `invalidated_at` on a memory, then refreshes `MEMORY.md`.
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
        memory.frontmatter.invalidated_at = Some(now);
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
        let path = self
            .paths
            .memory_file(memory.frontmatter.scope, &memory.slug);
        let rendered = render_memory(memory)?;
        atomic_create_new(&path, rendered.as_bytes(), &memory.slug)
    }

    fn write_memory(&self, memory: &Memory) -> Result<()> {
        let path = self
            .paths
            .memory_file(memory.frontmatter.scope, &memory.slug);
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
            match parse_memory(&entry.slug, &raw) {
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

    let expires = match &input.ttl {
        Some(ttl) => Some(compute_expires(now, ttl)?),
        None => None,
    };

    let frontmatter = Frontmatter {
        id: generate_memory_id(now, &slug),
        name: input.name,
        description: input.description,
        kind: input.kind,
        scope: input.scope,
        status: MemoryStatus::Active,
        created_at: now,
        updated_at: now,
        ttl: input.ttl,
        expires,
        invalidated_at: None,
        supersedes: None,
        superseded_by: None,
        tags: input.tags,
        sources: input.sources,
        verify_paths: input.verify_paths,
        verify_symbols: input.verify_symbols,
        verified_commit: input.verified_commit,
        last_verified: None,
        promotion: None,
        proposal: None,
    };

    Ok(Memory {
        slug,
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
    use crate::model::MemoryKind;
    use crate::test_support::test_store;

    fn new_memory(name: &str, scope: MemoryScope) -> NewMemory {
        NewMemory {
            slug: None,
            name: name.to_owned(),
            description: format!("Description for {name}"),
            kind: MemoryKind::Semantic,
            scope,
            body: format!("Body for {name}\n"),
            ttl: None,
            tags: vec!["core".to_owned()],
            sources: Vec::new(),
            verify_paths: Vec::new(),
            verify_symbols: Vec::new(),
            verified_commit: None,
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
        assert_eq!(updated.frontmatter.ttl.as_deref(), Some("7d"));
        assert!(updated.frontmatter.expires.is_some());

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
        assert_eq!(cleared_ttl.frontmatter.ttl, None);
        assert_eq!(cleared_ttl.frontmatter.expires, None);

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
            Some(replacement.frontmatter.id.as_str())
        );
        assert!(superseded.frontmatter.invalidated_at.is_some());
        assert_eq!(
            replacement.frontmatter.supersedes.as_deref(),
            Some(superseded.frontmatter.id.as_str())
        );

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
        assert!(invalidated.frontmatter.invalidated_at.is_some());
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
        assert_eq!(updated.frontmatter.last_verified, Some(verified_at));
        assert_eq!(
            updated.frontmatter.verified_commit.as_deref(),
            Some("deadbeef")
        );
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
