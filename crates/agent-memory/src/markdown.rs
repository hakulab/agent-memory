//! Markdown frontmatter parsing, rendering, slug normalization, and `MEMORY.md` generation.

use std::fmt::Write as _;

use indoc::{formatdoc, writedoc};

use crate::error::{Error, Result};
use crate::model::{Frontmatter, Memory, MemoryScope};

const TRUSTED_USAGE_HINT: &str = "Use `memory_search` and `memory_read` before repeating discoveries, and `memory_write` or `memory_delete` to manage durable facts.\n";
const UNTRUSTED_USAGE_HINT: &str =
    "Use `memory_search` or `memory_read` for user-scoped notes when relevant.";

/// Converts arbitrary text into a lowercase ASCII hyphen-separated slug.
pub fn slugify(input: &str) -> String {
    let mut slug = String::with_capacity(input.len());
    let mut prev_hyphen = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_hyphen = false;
        } else if !prev_hyphen && !slug.is_empty() {
            slug.push('-');
            prev_hyphen = true;
        }
    }

    while slug.ends_with('-') {
        slug.pop();
    }

    slug
}

/// Validates that `slug` is non-empty lowercase ASCII `[a-z0-9-]` with no leading or trailing
/// hyphen, parent traversal, or path separators.
pub fn validate_slug(slug: &str) -> Result<()> {
    let valid = !slug.is_empty()
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');

    if valid {
        Ok(())
    } else {
        Err(Error::InvalidSlug(slug.to_owned()))
    }
}

/// Parses a memory Markdown document with YAML frontmatter and attaches its directory-derived
/// `scope`.
///
/// Handles LF and CRLF endings without rewriting body line endings, and stops frontmatter scanning
/// at the first closing `---` or `...` line so horizontal rules inside the body stay intact.
pub fn parse_memory(scope: MemoryScope, slug: &str, raw: &str) -> Result<Memory> {
    validate_slug(slug)?;

    let Some(rest) = raw
        .strip_prefix("---\r\n")
        .or_else(|| raw.strip_prefix("---\n"))
    else {
        return Err(Error::InvalidFrontmatter(
            "missing opening `---` frontmatter delimiter".to_owned(),
        ));
    };

    let (yaml, raw_body) = split_frontmatter(rest)?;
    let frontmatter: Frontmatter = serde_saphyr::from_str(yaml)?;
    let body = strip_single_leading_newline(raw_body).to_owned();

    Ok(Memory {
        slug: slug.to_owned(),
        scope,
        frontmatter,
        body,
    })
}

/// Renders a memory document as YAML frontmatter followed by its Markdown body.
pub fn render_memory(memory: &Memory) -> Result<String> {
    validate_slug(&memory.slug)?;

    let mut yaml = serde_saphyr::to_string(&memory.frontmatter)?;
    if !yaml.ends_with('\n') {
        yaml.push('\n');
    }

    let mut out = String::with_capacity(yaml.len() + memory.body.len() + 16);
    out.push_str("---\n");
    out.push_str(&yaml);
    out.push_str("---\n");
    if !memory.body.is_empty() {
        out.push('\n');
        out.push_str(&memory.body);
    }

    Ok(out)
}

/// Renders the full `MEMORY.md` index sorted by recency (`updated_at DESC, slug ASC`).
pub fn render_memory_md(memories: &[Memory]) -> String {
    const HEADER: &str = "# Memory Index\n\n";

    let mut sorted: Vec<&Memory> = memories.iter().collect();
    sorted.sort_by(|left, right| left.cmp_by_recency(right));

    if sorted.is_empty() {
        return format!("{HEADER}No memories.\n");
    }

    let entries: Vec<String> = sorted
        .iter()
        .map(|memory| format_index_entry(memory))
        .collect();

    let mut out = String::from(HEADER);
    out.push_str(&entries.join("\n"));
    out.push('\n');
    out
}

/// Renders combined `MEMORY.md` sections and usage instructions for prompt or hook injection.
///
/// Pass `project = None` for untrusted workspaces so only user-scoped memories and read-only
/// guidance are rendered. When `omit_when_empty` is `true` (or `project` is `None`), returns
/// `None` if no scope contains any memories.
pub fn render_memory_prompt_section(
    project: Option<&[Memory]>,
    user: &[Memory],
    omit_when_empty: bool,
) -> Option<String> {
    let Some(project_memories) = project else {
        if user.is_empty() {
            return None;
        }
        let user_index = render_memory_md(user);
        return Some(formatdoc! {"
            ## User Memory

            {user_index}
            {UNTRUSTED_USAGE_HINT}
        "});
    };

    if omit_when_empty && project_memories.is_empty() && user.is_empty() {
        return None;
    }

    let mut content = String::new();
    if !project_memories.is_empty() {
        let project_index = render_memory_md(project_memories);
        _ = writedoc! {content, "
            ## Project Memory

            {project_index}
        "};
    }
    if !user.is_empty() {
        let user_index = render_memory_md(user);
        _ = writedoc! {content, "
            ## User Memory

            {user_index}
        "};
    }
    content.push_str(TRUSTED_USAGE_HINT);
    Some(content)
}

fn split_frontmatter(rest: &str) -> Result<(&str, &str)> {
    let mut cursor = 0;
    while let Some((line, next_cursor)) = peek_line(rest, cursor) {
        if matches!(line.trim_end(), "---" | "...") {
            return Ok((&rest[..cursor], &rest[next_cursor..]));
        }
        cursor = next_cursor;
    }

    Err(Error::InvalidFrontmatter(
        "missing closing `---` frontmatter delimiter".to_owned(),
    ))
}

fn peek_line(text: &str, cursor: usize) -> Option<(&str, usize)> {
    if cursor >= text.len() {
        return None;
    }
    let slice = &text[cursor..];
    if let Some(idx) = slice.find('\n') {
        let line = slice[..idx].strip_suffix('\r').unwrap_or(&slice[..idx]);
        Some((line, cursor + idx + 1))
    } else {
        let line = slice.strip_suffix('\r').unwrap_or(slice);
        Some((line, text.len()))
    }
}

fn strip_single_leading_newline(text: &str) -> &str {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'))
        .unwrap_or(text)
}

fn format_index_entry(memory: &Memory) -> String {
    let name = escape_markdown_link_text(&sanitize_inline(&memory.frontmatter.name));
    let slug = &memory.slug;
    let kind = memory.frontmatter.kind;
    let description = sanitize_inline(&memory.frontmatter.description);
    format!("- **[{name}](memories/{slug}.md)** (`{kind}`): {description}")
}

fn escape_markdown_link_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn sanitize_inline(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
