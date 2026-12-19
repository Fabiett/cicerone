use regex::Regex;
use std::sync::OnceLock;

/// Escapes raw text for safe insertion into Telegram HTML messages.
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Escapes an attribute value (such as an `href` URL) for Telegram HTML.
pub fn escape_html_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Converts standard LLM Markdown into clean, valid Telegram HTML (`ParseMode::Html`).
pub fn markdown_to_telegram_html(md: &str) -> String {
    let normalized = md.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Fenced code block: ```lang ... ```
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '+')
                .collect();
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1; // skip closing fence
            }
            let escaped = escape_html(&code_lines.join("\n"));
            if lang.is_empty() {
                out_lines.push(format!("<pre><code>{escaped}</code></pre>"));
            } else {
                out_lines.push(format!(
                    "<pre><code class=\"language-{lang}\">{escaped}</code></pre>"
                ));
            }
            continue;
        }

        // Consecutive blockquote lines: > ...
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let q = lines[i].trim().trim_start_matches('>').trim_start();
                quote_lines.push(format_inline_markdown(q));
                i += 1;
            }
            out_lines.push(format!("<blockquote>{}</blockquote>", quote_lines.join("\n")));
            continue;
        }

        // Horizontal rule: ---, ***, ___
        if is_horizontal_rule(trimmed) {
            out_lines.push(String::new());
            i += 1;
            continue;
        }

        // Headings: # .. ######
        if let Some(heading) = parse_heading(trimmed) {
            let stripped = heading.trim().trim_matches('*').trim();
            let inner = format_inline_markdown(stripped);
            out_lines.push(format!("<b>{inner}</b>"));
            i += 1;
            continue;
        }

        // Bullet list items: -, *, +
        if let Some((indent, item)) = parse_bullet(line) {
            let bullet = if indent >= 2 { "  ◦ " } else { "• " };
            out_lines.push(format!("{bullet}{}", format_inline_markdown(item)));
            i += 1;
            continue;
        }

        // Normal paragraph line
        if trimmed.is_empty() {
            out_lines.push(String::new());
        } else {
            out_lines.push(format_inline_markdown(line));
        }
        i += 1;
    }

    collapse_blank_lines(&out_lines.join("\n"))
}

/// Splits Markdown safely (tracking fenced code blocks) and returns `(html, plain_fallback)` pairs
/// guaranteed to stay well within Telegram's 4096-character limit.
pub fn render_markdown_chunks(md: &str, max_md_chars: usize) -> Vec<(String, String)> {
    let raw_chunks = chunk_markdown_fence_aware(md, max_md_chars);
    let mut rendered = Vec::with_capacity(raw_chunks.len());
    for raw in raw_chunks {
        let html = markdown_to_telegram_html(&raw);
        if html.chars().count() <= 4000 {
            rendered.push((html, raw));
        } else {
            // Heavy escaping pushed HTML past 4000 chars: split raw smaller and re-render
            for sub in chunk_markdown_fence_aware(&raw, max_md_chars / 2) {
                let sub_html = markdown_to_telegram_html(&sub);
                rendered.push((sub_html, sub));
            }
        }
    }
    rendered
}

/// Splits Markdown on line/paragraph boundaries while closing and reopening fenced code blocks.
pub fn chunk_markdown_fence_aware(md: &str, max_chars: usize) -> Vec<String> {
    let normalized = md.replace("\r\n", "\n");
    if normalized.chars().count() <= max_chars {
        return vec![normalized];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    let mut open_fence: Option<String> = None;

    for line in normalized.lines() {
        let line_len = line.chars().count();
        let fence_overhead = if open_fence.is_some() { 5 } else { 0 };

        if current_len > 0 && current_len + line_len + 1 + fence_overhead > max_chars {
            if open_fence.is_some() {
                current.push_str("\n```");
            }
            chunks.push(current.trim_end().to_string());
            current = match &open_fence {
                Some(fence) => format!("{fence}\n"),
                None => String::new(),
            };
            current_len = current.chars().count();
        }

        // Track fence toggle
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if open_fence.is_some() {
                open_fence = None;
            } else {
                open_fence = Some(trimmed.to_string());
            }
        }

        if line_len > max_chars {
            // Hard-wrap an exceptionally long single line
            let mut slice = String::new();
            let mut slice_len = 0;
            for ch in line.chars() {
                slice.push(ch);
                slice_len += 1;
                if current_len + slice_len + fence_overhead >= max_chars {
                    if !current.is_empty() && !current.ends_with('\n') {
                        current.push('\n');
                    }
                    current.push_str(&slice);
                    if open_fence.is_some() {
                        current.push_str("\n```");
                    }
                    chunks.push(current.trim_end().to_string());
                    current = match &open_fence {
                        Some(fence) => format!("{fence}\n"),
                        None => String::new(),
                    };
                    current_len = current.chars().count();
                    slice.clear();
                    slice_len = 0;
                }
            }
            if !slice.is_empty() {
                if !current.is_empty() && !current.ends_with('\n') {
                    current.push('\n');
                    current_len += 1;
                }
                current.push_str(&slice);
                current_len += slice_len;
            }
        } else {
            if !current.is_empty() && !current.ends_with('\n') {
                current.push('\n');
                current_len += 1;
            }
            current.push_str(line);
            current_len += line_len;
        }
    }

    if !current.trim().is_empty() {
        if open_fence.is_some() {
            current.push_str("\n```");
        }
        chunks.push(current.trim_end().to_string());
    }

    chunks
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let count = trimmed.chars().filter(|&c| c == first).count();
    count >= 3 && trimmed.chars().all(|c| c == first || c == ' ')
}

fn parse_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.starts_with(' ') {
            return Some(rest.trim());
        }
    }
    None
}

fn parse_bullet(line: &str) -> Option<(usize, &str)> {
    let indent = line.bytes().take_while(|&b| b == b' ').count();
    let rest = &line[indent..];
    for prefix in ["- ", "* ", "+ "] {
        if let Some(item) = rest.strip_prefix(prefix) {
            return Some((indent, item.trim()));
        }
    }
    None
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut consecutive_newlines = 0usize;
    for ch in input.chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                out.push('\n');
            }
        } else {
            consecutive_newlines = 0;
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn format_inline_markdown(line: &str) -> String {
    static INLINE_CODE_RE: OnceLock<Regex> = OnceLock::new();
    static LINK_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_STAR_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_UNDER_RE: OnceLock<Regex> = OnceLock::new();
    static STRIKE_RE: OnceLock<Regex> = OnceLock::new();
    static ITALIC_STAR_RE: OnceLock<Regex> = OnceLock::new();
    static ITALIC_UNDER_RE: OnceLock<Regex> = OnceLock::new();

    let code_re = INLINE_CODE_RE.get_or_init(|| Regex::new(r"`([^`\n]+)`").unwrap());
    let link_re =
        LINK_RE.get_or_init(|| Regex::new(r"\[([^\]]+)\]\((https?://[^\s)]+)\)").unwrap());
    let bold_star_re = BOLD_STAR_RE.get_or_init(|| Regex::new(r"\*\*([^\n*]+?)\*\*").unwrap());
    let bold_under_re = BOLD_UNDER_RE
        .get_or_init(|| Regex::new(r"(^|[^\w])__([^\n_]+?)__($|[^\w])").unwrap());
    let strike_re = STRIKE_RE.get_or_init(|| Regex::new(r"~~([^\n~]+?)~~").unwrap());
    let italic_star_re =
        ITALIC_STAR_RE.get_or_init(|| Regex::new(r"\*([^\s*\n](?:[^\n*]*?[^\s*\n])?)\*").unwrap());
    let italic_under_re = ITALIC_UNDER_RE.get_or_init(|| {
        Regex::new(r"(^|[^\w])_([^\s_\n](?:[^\n_]*?[^\s_\n])?)_($|[^\w])").unwrap()
    });

    // 1. Protect inline `code` spans first so inner markdown/underscores are untouched
    let mut placeholders: Vec<String> = Vec::new();
    let step1 = code_re
        .replace_all(line, |caps: &regex::Captures| {
            let idx = placeholders.len();
            placeholders.push(format!("<code>{}</code>", escape_html(&caps[1])));
            format!("\u{0000}P{idx}\u{0000}")
        })
        .into_owned();

    // 2. Escape raw HTML in all non-code text
    let step2 = escape_html(&step1);

    // 3. Extract & protect [label](https://...) links
    let step3 = link_re
        .replace_all(&step2, |caps: &regex::Captures| {
            let idx = placeholders.len();
            let label = &caps[1];
            let url = escape_html_attr(&caps[2]);
            placeholders.push(format!("<a href=\"{url}\">{label}</a>"));
            format!("\u{0000}P{idx}\u{0000}")
        })
        .into_owned();

    // 4. Bold, strikethrough, italic (boundary-safe for underscores)
    let step4 = bold_star_re.replace_all(&step3, "<b>$1</b>").into_owned();
    let step5 = bold_under_re
        .replace_all(&step4, "${1}<b>${2}</b>${3}")
        .into_owned();
    let step6 = strike_re.replace_all(&step5, "<s>$1</s>").into_owned();
    let step7 = italic_star_re.replace_all(&step6, "<i>$1</i>").into_owned();
    let mut out = italic_under_re
        .replace_all(&step7, "${1}<i>${2}</i>${3}")
        .into_owned();

    // 5. Restore protected code & link placeholders
    for (idx, html) in placeholders.into_iter().enumerate() {
        let token = format!("\u{0000}P{idx}\u{0000}");
        out = out.replace(&token, &html);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_markdown_constructs_to_telegram_html() {
        let md = "\
### Verdict of the Senate
**Alice** argued that `gemini_2_5_flash` is fast, while *Bob* disagreed.

> \"Measure twice, cut once.\"

- First point with ~~old~~ _new_ emphasis
  - Nested sub-item with a < b & c > d
- Docs at [Google](https://ai.google.dev)

```rust
let x = a < b && c > d;
```";

        let html = markdown_to_telegram_html(md);
        assert!(html.contains("<b>Verdict of the Senate</b>"));
        assert!(html.contains("<b>Alice</b>"));
        assert!(html.contains("<code>gemini_2_5_flash</code>"));
        assert!(html.contains("<i>Bob</i>"));
        assert!(html.contains("<blockquote>\"Measure twice, cut once.\"</blockquote>"));
        assert!(html.contains("• First point with <s>old</s> <i>new</i> emphasis"));
        assert!(html.contains("  ◦ Nested sub-item with a &lt; b &amp; c &gt; d"));
        assert!(html.contains("<a href=\"https://ai.google.dev\">Google</a>"));
        assert!(html.contains(
            "<pre><code class=\"language-rust\">let x = a &lt; b &amp;&amp; c &gt; d;</code></pre>"
        ));
    }

    #[test]
    fn preserves_snake_case_identifiers_outside_code() {
        let html = markdown_to_telegram_html("Use openai_compat or gemini_2_5_pro today.");
        assert_eq!(html, "Use openai_compat or gemini_2_5_pro today.");
    }

    #[test]
    fn splits_oversized_fenced_code_blocks_cleanly() {
        let mut md = String::from("```python\n");
        for i in 0..80 {
            md.push_str(&format!("print('line number {i:03} with padding text')\n"));
        }
        md.push_str("```");

        let chunks = render_markdown_chunks(&md, 600);
        assert!(chunks.len() >= 3);
        for (html, _) in chunks {
            assert!(html.starts_with("<pre><code class=\"language-python\">"));
            assert!(html.ends_with("</code></pre>"));
        }
    }
}
