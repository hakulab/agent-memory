//! Markdown single-source-of-truth memory store operations.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::error::{Error, Result};
use crate::fs_util::{FileLock, atomic_create_new, atomic_write, list_markdown_files};
use crate::markdown::{parse_memory, render_memory, render_memory_md, slugify, validate_slug};
use crate::model::{Frontmatter, Memory, MemoryPatch, MemoryScope, NewMemory};
use crate::paths::StorePaths;
use crate::state::{ConsolidateLock, DreamState};

/// Markdown single-source-of-truth memory store.
#[derive(Debug, Clone)]
pub struct Store {
    paths: StorePaths,
}

impl Store {
    /// Opens a store at `paths`, ensuring available scope directories exist.
    pub fn open(paths: StorePaths) -> Result<Self> {
        let store = Self { paths };
        if store.paths.project.is_some() {
            fs::create_dir_all(store.scope(MemoryScope::Project).memories_dir()?)?;
        }
        fs::create_dir_all(store.scope(MemoryScope::User).memories_dir()?)?;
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

    /// Deletes a memory file and refreshes `MEMORY.md`.
    pub fn delete(&self, scope: MemoryScope, slug: &str) -> Result<()> {
        self.scope(scope).delete(slug)
    }

    /// Lists all memories in `scope`, sorted by `updated_at DESC, slug ASC`.
    pub fn list(&self, scope: MemoryScope) -> Result<Vec<Memory>> {
        self.scope(scope).list()
    }

    /// Lists all memories across available scopes, sorted by `updated_at DESC, slug ASC`.
    pub fn list_all(&self) -> Result<Vec<Memory>> {
        let mut memories = if self.paths.project.is_some() {
            self.scope(MemoryScope::Project).list()?
        } else {
            Vec::new()
        };
        memories.extend(self.scope(MemoryScope::User).list()?);
        memories.sort_by(Memory::cmp_by_recency);
        Ok(memories)
    }

    /// Rebuilds and atomically writes `MEMORY.md` for `scope`.
    pub fn rebuild_memory_md(&self, scope: MemoryScope) -> Result<PathBuf> {
        self.scope(scope).rebuild_memory_md()
    }

    /// Loads the project's [`DreamState`].
    pub fn load_dream_state(&self) -> Result<DreamState> {
        DreamState::load(&self.paths.dream_state_file()?)
    }

    /// Saves the project's [`DreamState`] atomically.
    pub fn save_dream_state(&self, state: &DreamState) -> Result<()> {
        state.save(&self.paths.dream_state_file()?)
    }

    /// Increments `sessions_since_last` in the project's [`DreamState`] under the project store
    /// lock and returns the updated state.
    pub fn record_session_end(&self) -> Result<DreamState> {
        let _lock = self.scope(MemoryScope::Project).lock()?;
        let mut state = self.load_dream_state()?;
        state.sessions_since_last = state.sessions_since_last.saturating_add(1);
        self.save_dream_state(&state)?;
        Ok(state)
    }

    /// Acquires the project's non-blocking consolidation lock.
    pub fn try_lock_consolidate(&self) -> Result<ConsolidateLock> {
        ConsolidateLock::try_acquire(&self.paths.consolidate_lock_file()?)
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

    /// Lists all memories in this scope, sorted by `updated_at DESC, slug ASC`.
    pub fn list(&self) -> Result<Vec<Memory>> {
        self.scan_memories(false)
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
            Err(err) => return Err(err.into()),
        };
        parse_memory(self.scope, slug, &raw)
    }

    /// Creates a new memory file atomically in this scope and refreshes `MEMORY.md`.
    pub fn create(&self, mut input: NewMemory) -> Result<Memory> {
        input.scope = self.scope;
        let _lock = self.lock()?;
        let memory = build_new_memory(input, Timestamp::now())?;
        let path = self.store.paths.memory_file(self.scope, &memory.slug)?;
        let rendered = render_memory(&memory)?;
        atomic_create_new(&path, rendered.as_bytes(), &memory.slug)?;
        self.rebuild_memory_md_unlocked()?;
        Ok(memory)
    }

    /// Applies `patch` to a memory in this scope, writes it atomically, and refreshes `MEMORY.md`.
    pub fn update(&self, slug: &str, patch: MemoryPatch) -> Result<Memory> {
        let _lock = self.lock()?;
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

    /// Deletes a memory file in this scope and refreshes `MEMORY.md`.
    pub fn delete(&self, slug: &str) -> Result<()> {
        validate_slug(slug)?;
        let path = self.store.paths.memory_file(self.scope, slug)?;
        if !path.is_file() {
            return Err(Error::NotFound {
                slug: slug.to_owned(),
                scope: Some(self.scope),
            });
        }
        let _lock = self.lock()?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NotFound {
                    slug: slug.to_owned(),
                    scope: Some(self.scope),
                });
            }
            Err(err) => return Err(err.into()),
        }
        self.rebuild_memory_md_unlocked()?;
        Ok(())
    }

    /// Rebuilds and atomically writes `MEMORY.md` for this scope.
    pub fn rebuild_memory_md(&self) -> Result<PathBuf> {
        let _lock = self.lock()?;
        self.rebuild_memory_md_unlocked()
    }

    pub(crate) fn lock(&self) -> Result<FileLock> {
        FileLock::acquire_blocking(&self.store.paths.store_lock_file(self.scope)?)
    }

    fn rebuild_memory_md_unlocked(&self) -> Result<PathBuf> {
        let memories = self.scan_memories(true)?;
        let rendered = render_memory_md(&memories);
        let path = self.memory_md_path()?;
        atomic_write(&path, rendered.as_bytes())?;
        Ok(path)
    }

    fn write_memory(&self, memory: &Memory) -> Result<()> {
        let path = self.store.paths.memory_file(self.scope, &memory.slug)?;
        let rendered = render_memory(memory)?;
        atomic_write(&path, rendered.as_bytes())
    }

    fn scan_memories(&self, skip_invalid: bool) -> Result<Vec<Memory>> {
        let dir = self.memories_dir()?;
        let mut memories = Vec::new();
        for entry in list_markdown_files(&dir)? {
            let raw = match fs::read_to_string(&entry.path) {
                Ok(text) => text,
                Err(_) if skip_invalid => continue,
                Err(err) => return Err(err.into()),
            };
            match parse_memory(self.scope, &entry.slug, &raw) {
                Ok(memory) => memories.push(memory),
                Err(_) if skip_invalid => {}
                Err(err) => return Err(err),
            }
        }

        memories.sort_by(Memory::cmp_by_recency);
        Ok(memories)
    }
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
