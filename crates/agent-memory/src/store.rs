//! Markdown single-source-of-truth memory store operations.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, storage_error};
use crate::fs_util::{FileLock, atomic_create_new, atomic_write, list_markdown_files};
use crate::markdown::{parse_memory, render_memory, render_memory_md, slugify, validate_slug};
use crate::model::{Frontmatter, Memory, MemoryPatch, MemoryScope, NewMemory};
use crate::paths::StorePaths;
use crate::state::{ConsolidateLock, DreamState};

/// A Markdown memory file that could not be read or parsed during a tolerant scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorruptMemory {
    pub slug: String,
    pub scope: MemoryScope,
    pub path: PathBuf,
    pub error: String,
}

impl CorruptMemory {
    /// Orders corrupt memory entries deterministically by `slug ASC`, then `scope`, then `path`.
    pub fn cmp_by_slug(&self, other: &Self) -> Ordering {
        self.slug
            .cmp(&other.slug)
            .then_with(|| self.scope.as_str().cmp(other.scope.as_str()))
            .then_with(|| self.path.cmp(&other.path))
    }
}

/// Outcome of a tolerant scope scan pairing valid memories with unreadable or malformed files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeListOutcome {
    pub memories: Vec<Memory>,
    pub corrupt: Vec<CorruptMemory>,
}

/// Result of an atomic [`Store::upsert`] or [`ScopeStore::upsert`] operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertOutcome {
    pub memory: Memory,
    pub created: bool,
}

/// Markdown single-source-of-truth memory store.
#[derive(Debug, Clone)]
pub struct Store {
    paths: StorePaths,
}

impl Store {
    /// Opens a store at `paths`, ensuring available scope directories exist.
    pub fn open(paths: StorePaths) -> Result<Self> {
        let store = Self { paths };
        for scope in [MemoryScope::Project, MemoryScope::User] {
            if scope == MemoryScope::Project && store.paths.project.is_none() {
                continue;
            }
            let dir = store.scope(scope).memories_dir()?;
            fs::create_dir_all(&dir).map_err(|err| {
                storage_error(
                    "create memory directory",
                    &dir,
                    scope.directory_override(),
                    err,
                )
            })?;
        }
        Ok(store)
    }

    /// Creates a store handle for `paths` without creating directories on disk.
    pub fn from_paths(paths: StorePaths) -> Self {
        Self { paths }
    }

    /// Returns the resolved filesystem paths for this store.
    pub fn paths(&self) -> &StorePaths {
        &self.paths
    }

    /// Returns a scoped handle operating symmetrically on `scope`.
    pub const fn scope(&self, scope: MemoryScope) -> ScopeStore<'_> {
        ScopeStore { store: self, scope }
    }

    /// Resolves which scope holds `slug`, rejecting slugs present in both scopes.
    pub fn resolve_slug_scope(&self, slug: &str) -> Result<MemoryScope> {
        validate_slug(slug)?;
        let in_project = self
            .paths
            .memory_file(MemoryScope::Project, slug)
            .is_ok_and(|path| path.is_file());
        let in_user = self.paths.memory_file(MemoryScope::User, slug)?.is_file();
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
        self.scope(input.scope).create(input)
    }

    /// Reads and parses a single memory by `scope` and `slug`.
    pub fn get(&self, scope: MemoryScope, slug: &str) -> Result<Memory> {
        self.scope(scope).get(slug)
    }

    /// Applies `patch` to an existing memory, writes it atomically, and refreshes `MEMORY.md`.
    pub fn update(&self, scope: MemoryScope, slug: &str, patch: MemoryPatch) -> Result<Memory> {
        self.scope(scope).update(slug, patch)
    }

    /// Atomically creates or updates a memory under the scope lock and refreshes `MEMORY.md`.
    ///
    /// When `overwrite` is `false` and a memory with `slug` already exists, returns
    /// [`Error::AlreadyExists`].
    pub fn upsert(
        &self,
        scope: MemoryScope,
        slug: &str,
        patch: MemoryPatch,
        overwrite: bool,
    ) -> Result<UpsertOutcome> {
        self.scope(scope).upsert(slug, patch, overwrite)
    }

    /// Deletes a memory file and refreshes `MEMORY.md`.
    pub fn delete(&self, scope: MemoryScope, slug: &str) -> Result<()> {
        self.scope(scope).delete(slug)
    }

    /// Lists all valid memories in `scope`, sorted by `updated_at DESC, slug ASC`.
    pub fn list(&self, scope: MemoryScope) -> Result<Vec<Memory>> {
        self.scope(scope).list()
    }

    /// Lists all memories in `scope`, collecting unreadable or malformed files in `corrupt`.
    pub fn list_tolerant(&self, scope: MemoryScope) -> Result<ScopeListOutcome> {
        self.scope(scope).list_tolerant()
    }

    /// Lists all valid memories across available scopes, sorted by `updated_at DESC, slug ASC`.
    pub fn list_all(&self) -> Result<Vec<Memory>> {
        Ok(self.list_all_tolerant()?.memories)
    }

    /// Lists all memories across available scopes, collecting unreadable or malformed files in
    /// `corrupt`.
    pub fn list_all_tolerant(&self) -> Result<ScopeListOutcome> {
        let mut outcome = if self.paths.project.is_some() {
            self.scope(MemoryScope::Project).list_tolerant()?
        } else {
            ScopeListOutcome {
                memories: Vec::new(),
                corrupt: Vec::new(),
            }
        };
        let user = self.scope(MemoryScope::User).list_tolerant()?;
        outcome.memories.extend(user.memories);
        outcome.memories.sort_by(Memory::cmp_by_recency);
        outcome.corrupt.extend(user.corrupt);
        outcome.corrupt.sort_by(CorruptMemory::cmp_by_slug);
        Ok(outcome)
    }

    /// Rebuilds and atomically writes `MEMORY.md` for `scope`, returning `Ok(path)` without
    /// locking or writing when neither `memories/` nor `MEMORY.md` exists.
    pub fn rebuild_memory_md(&self, scope: MemoryScope) -> Result<PathBuf> {
        self.scope(scope).rebuild_memory_md()
    }

    /// Loads the project's [`DreamState`].
    pub fn load_dream_state(&self) -> Result<DreamState> {
        DreamState::load(&self.paths.dream_state_file()?)
    }

    /// Saves the project's [`DreamState`] atomically under the project store lock.
    pub fn save_dream_state(&self, state: &DreamState) -> Result<()> {
        let _lock = self.scope(MemoryScope::Project).lock()?;
        self.save_dream_state_unlocked(state)
    }

    /// Increments `sessions_since_last` in the project's [`DreamState`] under the project store
    /// lock and returns the updated state, or returns [`DreamState::default`] without creating
    /// store files when the project has no memory state yet.
    pub fn record_session_end(&self) -> Result<DreamState> {
        if !self.has_project_memory_state()? {
            return Ok(DreamState::default());
        }
        let _lock = self.scope(MemoryScope::Project).lock()?;
        let mut state = self.load_dream_state()?;
        state.sessions_since_last = state.sessions_since_last.saturating_add(1);
        self.save_dream_state_unlocked(&state)?;
        Ok(state)
    }

    /// Acquires the project's non-blocking consolidation lock.
    pub fn try_lock_consolidate(&self) -> Result<ConsolidateLock> {
        ConsolidateLock::try_acquire(&self.paths.consolidate_lock_file()?)
    }

    pub(crate) fn has_project_memory_state(&self) -> Result<bool> {
        Ok(self.paths.dream_state_file()?.is_file()
            || self.scope(MemoryScope::Project).has_memory_state()?)
    }

    pub(crate) fn save_dream_state_unlocked(&self, state: &DreamState) -> Result<()> {
        state.save(&self.paths.dream_state_file()?)
    }
}

/// Scoped view over a [`Store`] providing symmetric operations for a single [`MemoryScope`].
#[derive(Debug, Clone, Copy)]
pub struct ScopeStore<'a> {
    store: &'a Store,
    scope: MemoryScope,
}

impl<'a> ScopeStore<'a> {
    /// Returns the [`MemoryScope`] managed by this handle.
    pub const fn scope(&self) -> MemoryScope {
        self.scope
    }

    /// Returns the root directory for this scope.
    pub fn dir(&self) -> Result<&'a Path> {
        self.store.paths.scope_dir(self.scope)
    }

    /// Returns the `memories/` directory for this scope.
    pub fn memories_dir(&self) -> Result<PathBuf> {
        self.store.paths.memories_dir(self.scope)
    }

    /// Returns the `MEMORY.md` index file path for this scope.
    pub fn memory_md_path(&self) -> Result<PathBuf> {
        self.store.paths.memory_md(self.scope)
    }

    /// Lists all valid memories in this scope, sorted by `updated_at DESC, slug ASC`.
    pub fn list(&self) -> Result<Vec<Memory>> {
        Ok(self.list_tolerant()?.memories)
    }

    /// Lists all memories in this scope, collecting unreadable or malformed files in `corrupt`.
    pub fn list_tolerant(&self) -> Result<ScopeListOutcome> {
        let dir = self.memories_dir()?;
        let mut memories = Vec::new();
        let mut corrupt = Vec::new();
        for entry in list_markdown_files(&dir, self.scope)? {
            let raw = match fs::read_to_string(&entry.path) {
                Ok(text) => text,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => {
                    corrupt.push(CorruptMemory {
                        slug: entry.slug,
                        scope: self.scope,
                        path: entry.path,
                        error: err.to_string(),
                    });
                    continue;
                }
            };
            match parse_memory(self.scope, &entry.slug, &raw) {
                Ok(memory) => memories.push(memory),
                Err(err) => corrupt.push(CorruptMemory {
                    slug: entry.slug,
                    scope: self.scope,
                    path: entry.path,
                    error: err.to_string(),
                }),
            }
        }

        memories.sort_by(Memory::cmp_by_recency);
        corrupt.sort_by(CorruptMemory::cmp_by_slug);
        Ok(ScopeListOutcome { memories, corrupt })
    }

    /// Reads and parses a single memory by `slug` in this scope.
    pub fn get(&self, slug: &str) -> Result<Memory> {
        validate_slug(slug)?;
        let path = self.store.paths.memory_file(self.scope, slug)?;
        let raw = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NotFound {
                    slug: slug.to_owned(),
                    scope: Some(self.scope),
                });
            }
            Err(err) => {
                return Err(storage_error(
                    "read memory",
                    &path,
                    self.scope.directory_override(),
                    err,
                ));
            }
        };
        parse_memory(self.scope, slug, &raw)
    }

    /// Creates a new memory file atomically in this scope and refreshes `MEMORY.md`.
    pub fn create(&self, mut input: NewMemory) -> Result<Memory> {
        input.scope = self.scope;
        let memory = build_new_memory(input, Timestamp::now())?;
        let path = self.store.paths.memory_file(self.scope, &memory.slug)?;
        let rendered = render_memory(&memory)?;
        let _lock = self.lock()?;
        atomic_create_new(&path, rendered.as_bytes(), &memory.slug, self.scope)?;
        self.rebuild_memory_md_unlocked()?;
        Ok(memory)
    }

    /// Applies `patch` to a memory in this scope, writes it atomically, and refreshes `MEMORY.md`.
    pub fn update(&self, slug: &str, patch: MemoryPatch) -> Result<Memory> {
        validate_slug(slug)?;
        if !self.store.paths.memory_file(self.scope, slug)?.is_file() {
            return Err(Error::NotFound {
                slug: slug.to_owned(),
                scope: Some(self.scope),
            });
        }

        let _lock = self.lock()?;
        self.update_unlocked(slug, patch)
    }

    /// Atomically creates or updates a memory in this scope under the scope lock and refreshes
    /// `MEMORY.md`.
    ///
    /// When `overwrite` is `false` and a memory with `slug` already exists, returns
    /// [`Error::AlreadyExists`].
    pub fn upsert(&self, slug: &str, patch: MemoryPatch, overwrite: bool) -> Result<UpsertOutcome> {
        validate_slug(slug)?;
        if !self.memories_dir()?.is_dir() {
            check_create_fields(&patch)?;
        }

        let _lock = self.lock()?;
        let memory_path = self.store.paths.memory_file(self.scope, slug)?;
        if memory_path.is_file() {
            if !overwrite {
                return Err(Error::AlreadyExists(slug.to_owned()));
            }
            let memory = self.update_unlocked(slug, patch)?;
            return Ok(UpsertOutcome {
                memory,
                created: false,
            });
        }

        let name = patch.name.ok_or_else(|| {
            Error::InvalidArgument("`name` is required when creating a new memory".to_owned())
        })?;
        let description = patch.description.ok_or_else(|| {
            Error::InvalidArgument(
                "`description` is required when creating a new memory".to_owned(),
            )
        })?;
        let input = NewMemory {
            slug: Some(slug.to_owned()),
            name,
            description,
            kind: patch.kind.unwrap_or_default(),
            scope: self.scope,
            body: patch.body.unwrap_or_default(),
            tags: patch.tags.unwrap_or_default(),
        };
        let memory = build_new_memory(input, Timestamp::now())?;
        let rendered = render_memory(&memory)?;
        atomic_create_new(&memory_path, rendered.as_bytes(), &memory.slug, self.scope)?;
        self.rebuild_memory_md_unlocked()?;
        Ok(UpsertOutcome {
            memory,
            created: true,
        })
    }

    /// Deletes a memory file in this scope and refreshes `MEMORY.md`.
    pub fn delete(&self, slug: &str) -> Result<()> {
        validate_slug(slug)?;
        if !self.memories_dir()?.is_dir() {
            return Err(Error::NotFound {
                slug: slug.to_owned(),
                scope: Some(self.scope),
            });
        }

        let _lock = self.lock()?;
        let path = self.store.paths.memory_file(self.scope, slug)?;
        if !path.is_file() {
            return Err(Error::NotFound {
                slug: slug.to_owned(),
                scope: Some(self.scope),
            });
        }
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NotFound {
                    slug: slug.to_owned(),
                    scope: Some(self.scope),
                });
            }
            Err(err) => {
                return Err(storage_error(
                    "delete memory",
                    &path,
                    self.scope.directory_override(),
                    err,
                ));
            }
        }
        self.rebuild_memory_md_unlocked()?;
        Ok(())
    }

    /// Rebuilds and atomically writes `MEMORY.md` for this scope, returning `Ok(path)` without
    /// locking or writing when neither `memories/` nor `MEMORY.md` exists.
    pub fn rebuild_memory_md(&self) -> Result<PathBuf> {
        match self.rebuild_memory_md_if_initialized()? {
            Some(path) => Ok(path),
            None => self.memory_md_path(),
        }
    }

    pub(crate) fn rebuild_memory_md_if_initialized(&self) -> Result<Option<PathBuf>> {
        let path = self.memory_md_path()?;
        if !self.memories_dir()?.is_dir() && !path.is_file() {
            return Ok(None);
        }

        let _lock = self.lock()?;
        self.rebuild_memory_md_unlocked().map(Some)
    }

    pub(crate) fn has_memory_state(&self) -> Result<bool> {
        Ok(self.memory_md_path()?.is_file()
            || !list_markdown_files(&self.memories_dir()?, self.scope)?.is_empty())
    }

    pub(crate) fn lock(&self) -> Result<FileLock> {
        FileLock::acquire_blocking(
            &self.store.paths.store_lock_file(self.scope)?,
            self.scope.directory_override(),
        )
    }

    fn update_unlocked(&self, slug: &str, patch: MemoryPatch) -> Result<Memory> {
        let mut memory = self.get(slug)?;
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
        if let Some(body) = patch.body {
            memory.body = body;
        }
        if let Some(tags) = patch.tags {
            memory.frontmatter.tags = tags;
        }

        memory.frontmatter.updated_at = now;
        self.write_memory(&memory)?;
        self.rebuild_memory_md_unlocked()?;

        Ok(memory)
    }

    fn rebuild_memory_md_unlocked(&self) -> Result<PathBuf> {
        let memories = self.list_tolerant()?.memories;
        let rendered = render_memory_md(&memories);
        let path = self.memory_md_path()?;
        atomic_write(&path, rendered.as_bytes(), self.scope)?;
        Ok(path)
    }

    fn write_memory(&self, memory: &Memory) -> Result<()> {
        let path = self.store.paths.memory_file(self.scope, &memory.slug)?;
        let rendered = render_memory(memory)?;
        atomic_write(&path, rendered.as_bytes(), self.scope)
    }
}

fn check_create_fields(patch: &MemoryPatch) -> Result<()> {
    if patch.name.is_none() {
        return Err(Error::InvalidArgument(
            "`name` is required when creating a new memory".to_owned(),
        ));
    }
    if patch.description.is_none() {
        return Err(Error::InvalidArgument(
            "`description` is required when creating a new memory".to_owned(),
        ));
    }
    Ok(())
}

fn build_new_memory(input: NewMemory, now: Timestamp) -> Result<Memory> {
    let slug = input.slug.unwrap_or_else(|| slugify(&input.name));
    validate_slug(&slug)?;

    let frontmatter = Frontmatter {
        name: input.name,
        description: input.description,
        kind: input.kind,
        tags: input.tags,
        updated_at: now,
    };

    Ok(Memory {
        slug,
        scope: input.scope,
        frontmatter,
        body: input.body,
    })
}

#[cfg(test)]
mod tests;
