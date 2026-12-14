//! Markdown frontmatter parsing, rendering, slug normalization, and `MEMORY.md` generation.

use jiff::Timestamp;

use crate::error::{Error, Result};
use crate::model::{Frontmatter, Memory, MemoryScope, MemoryStatus};

/// Maximum number of lines allowed in a rendered `MEMORY.md` index.
pub const MAX_MEMORY_MD_LINES: usize = 150;

/// Maximum UTF-8 byte size allowed in a rendered `MEMORY.md` index.
pub const MAX_MEMORY_MD_BYTES: usize = 8192;

/// Soft advisory threshold in bytes above which a topic memory file is reported as oversized.
pub const OVERSIZED_MEMORY_BYTES: usize = 8192;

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

/// Renders the compact `MEMORY.md` index for active memories, enforcing [`MAX_MEMORY_MD_LINES`]
/// and [`MAX_MEMORY_MD_BYTES`] (including any marker).
pub fn render_memory_md(memories: &[Memory], now: Timestamp) -> String {
    const HEADER: &str = "# Memory Index\n\n";
    const HEADER_LINES: usize = 2;

    let mut active: Vec<&Memory> = memories
        .iter()
        .filter(|memory| memory.effective_status(now) == MemoryStatus::Active)
        .collect();
    active.sort_by(|left, right| left.cmp_by_recency(right));

    if active.is_empty() {
        return format!("{HEADER}No active memories.\n");
    }

    let entries: Vec<String> = active
        .iter()
        .map(|memory| format_index_entry(memory))
        .collect();
    let total = entries.len();

    let total_bytes = HEADER.len() + entries.iter().map(|line| line.len() + 1).sum::<usize>();
    if HEADER_LINES + total <= MAX_MEMORY_MD_LINES && total_bytes <= MAX_MEMORY_MD_BYTES {
        let mut out = String::with_capacity(total_bytes);
        out.push_str(HEADER);
        for line in &entries {
            out.push_str(line);
            out.push('\n');
        }
        return out;
    }

    let mut best_kept = 0;
    let mut prefix_bytes = HEADER.len();

    for (index, line) in entries.iter().enumerate() {
        let candidate_kept = index + 1;
        let candidate_omitted = total - candidate_kept;
        let marker_len = truncation_marker(candidate_omitted).len();
        let next_bytes = prefix_bytes + line.len() + 1;
        let lines_needed = HEADER_LINES + candidate_kept + 1;

        if lines_needed <= MAX_MEMORY_MD_LINES && next_bytes + marker_len <= MAX_MEMORY_MD_BYTES {
            best_kept = candidate_kept;
            prefix_bytes = next_bytes;
        } else {
            break;
        }
    }

    let omitted = total - best_kept;
    let marker = truncation_marker(omitted);
    let mut out = String::with_capacity(prefix_bytes + marker.len());
    out.push_str(HEADER);
    for line in &entries[..best_kept] {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&marker);

    out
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

fn sanitize_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;

    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }

    out
}

fn truncation_marker(omitted: usize) -> String {
    format!("<!-- truncated: {omitted} more active memories omitted -->\n")
}

#[cfg(test)]
mod tests;
