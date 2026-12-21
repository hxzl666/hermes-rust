// Model Markdown to Telegram HTML conversion and entity/tag-safe UTF-16
// chunking & truncation for outbound Telegram text delivery.

/// Escape plain text for Telegram HTML (`&`, `<`, `>`).
fn escape_telegram_html_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Escape an attribute value (such as `href="..."`) for Telegram HTML.
fn escape_telegram_html_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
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

/// Convert standard LLM Markdown into valid Telegram Bot API HTML.
///
/// Supported constructs:
/// - Fenced code blocks (` ```lang ... ``` ` / ` ~~~lang ... ~~~ `) -> `<pre><code ...>...</code></pre>`
/// - Markdown pipe tables (`| a | b |\n|---|---|\n| 1 | 2 |`) -> aligned monospace `<pre>...</pre>`
/// - ATX headings (`#`..`######`) -> `<b>...</b>`
/// - Blockquotes (`> ...`) -> `<blockquote>...</blockquote>`
/// - Unordered, ordered, and task lists (`- `, `* `, `+ `, `- [ ] `, `- [x] `, `1. `)
/// - Horizontal rules (`---`, `***`, `___`) -> visual divider `──────────`
/// - Inline formatting: `` `code` ``, `[label](url)`, `![alt](url)`, `***bold italic***`,
///   `**bold**`, `__bold__`, `*italic*`, `_italic_`, `~~strike~~`, `||spoiler||`
/// - Safe HTML escaping of `&`, `<`, `>` everywhere without mangling `snake_case` identifiers.
pub(crate) fn markdown_to_telegram_html(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }

    let normalized = input.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out_blocks: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];

        // 1. Fenced code block (``` or ~~~)
        if let Some((fence_char, fence_len, lang)) = parse_fence_open(line) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if is_fence_close(lines[i], fence_char, fence_len) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            let escaped_code = escape_telegram_html_text(&code_lines.join("\n"));
            if lang.is_empty() {
                out_blocks.push(format!("<pre><code>{escaped_code}</code></pre>"));
            } else {
                let escaped_lang = escape_telegram_html_attr(&lang);
                out_blocks.push(format!(
                    "<pre><code class=\"language-{escaped_lang}\">{escaped_code}</code></pre>"
                ));
            }
            continue;
        }

        // 2. Markdown pipe table
        if i + 1 < lines.len() && is_markdown_table_start(lines[i], lines[i + 1]) {
            let mut table_lines = vec![lines[i], lines[i + 1]];
            i += 2;
            while i < lines.len() {
                let candidate = lines[i];
                if candidate.trim().is_empty()
                    || !candidate.contains('|')
                    || parse_fence_open(candidate).is_some()
                {
                    break;
                }
                table_lines.push(candidate);
                i += 1;
            }
            out_blocks.push(render_markdown_table_to_pre(&table_lines));
            continue;
        }

        // 3. Blockquote (> ...)
        if parse_blockquote_line(line).is_some() {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let Some(inner) = parse_blockquote_line(lines[i]) else {
                    break;
                };
                quote_lines.push(inner);
                i += 1;
            }
            let rendered_quote = markdown_to_telegram_html(&quote_lines.join("\n"));
            out_blocks.push(format!("<blockquote>{rendered_quote}</blockquote>"));
            continue;
        }

        // 4. ATX Heading (# .. ######)
        if let Some(heading_text) = parse_atx_heading(line) {
            let inner = render_inline_markdown_to_html(heading_text, true);
            out_blocks.push(format!("<b>{inner}</b>"));
            i += 1;
            continue;
        }

        // 5. Horizontal rule (---, ***, ___)
        if is_horizontal_rule(line) {
            out_blocks.push("──────────".to_string());
            i += 1;
            continue;
        }

        // 6. Task / Unordered / Ordered list item
        if let Some(list_line) = render_list_line_to_html(line) {
            out_blocks.push(list_line);
            i += 1;
            continue;
        }

        // 7. Regular line
        out_blocks.push(render_inline_markdown_to_html(line, false));
        i += 1;
    }

    out_blocks.join("\n")
}

fn leading_indent_and_rest(line: &str) -> (usize, &str) {
    let mut spaces = 0usize;
    let mut byte_idx = 0usize;
    for (idx, ch) in line.char_indices() {
        if ch == ' ' && spaces < 3 {
            spaces += 1;
            byte_idx = idx + 1;
        } else {
            break;
        }
    }
    (spaces, &line[byte_idx..])
}

fn parse_fence_open(line: &str) -> Option<(char, usize, String)> {
    let (_, rest) = leading_indent_and_rest(line);
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = rest.chars().take_while(|&c| c == first).count();
    if fence_len < 3 {
        return None;
    }
    let after = &rest[fence_len..];
    // Inline triple-backtick code on a single line (e.g. ```foo```) is NOT a fenced block.
    if first == '`' && after.contains('`') {
        return None;
    }
    let raw_lang = after.split_whitespace().next().unwrap_or("");
    let lang: String = raw_lang
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '#'))
        .collect();
    Some((first, fence_len, lang))
}

fn is_fence_close(line: &str, fence_char: char, min_len: usize) -> bool {
    let (_, rest) = leading_indent_and_rest(line);
    let count = rest.chars().take_while(|&c| c == fence_char).count();
    count >= min_len && rest[count..].trim().is_empty()
}

fn parse_blockquote_line(line: &str) -> Option<&str> {
    let (_, rest) = leading_indent_and_rest(line);
    let after = rest.strip_prefix('>')?;
    Some(after.strip_prefix(' ').unwrap_or(after))
}

fn parse_atx_heading(line: &str) -> Option<&str> {
    let (_, rest) = leading_indent_and_rest(line);
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after_hashes = &rest[hashes..];
    if after_hashes.is_empty() {
        return None;
    }
    if !after_hashes.starts_with(' ') && !after_hashes.starts_with('\t') {
        return None;
    }
    let trimmed = after_hashes.trim();
    // Strip optional closing ATX hashes preceded by whitespace.
    let without_closing = trimmed.trim_end_matches('#');
    let content = if without_closing.len() < trimmed.len()
        && (without_closing.is_empty()
            || without_closing.ends_with(' ')
            || without_closing.ends_with('\t'))
    {
        without_closing.trim_end()
    } else {
        trimmed
    };
    (!content.is_empty()).then_some(content)
}

fn is_horizontal_rule(line: &str) -> bool {
    let (_, rest) = leading_indent_and_rest(line);
    let trimmed = rest.trim();
    let Some(marker) = trimmed.chars().next() else {
        return false;
    };
    if !matches!(marker, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == marker {
            count += 1;
        } else if !ch.is_whitespace() {
            return false;
        }
    }
    count >= 3
}

fn render_list_line_to_html(line: &str) -> Option<String> {
    let indent_bytes = line.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
    let indent = &line[..indent_bytes];
    let rest = &line[indent_bytes..];

    // Unordered or task list: -, *, + followed by space
    if let Some(first) = rest.chars().next() {
        if matches!(first, '-' | '*' | '+') {
            if let Some(after_marker) = rest[1..].strip_prefix(' ') {
                if let Some(task_body) = after_marker.strip_prefix("[ ] ") {
                    let rendered = render_inline_markdown_to_html(task_body, false);
                    return Some(format!("{indent}☐ {rendered}"));
                }
                if let Some(task_body) = after_marker
                    .strip_prefix("[x] ")
                    .or_else(|| after_marker.strip_prefix("[X] "))
                {
                    let rendered = render_inline_markdown_to_html(task_body, false);
                    return Some(format!("{indent}☑ {rendered}"));
                }
                let rendered = render_inline_markdown_to_html(after_marker, false);
                return Some(format!("{indent}• {rendered}"));
            }
        }
    }

    // Ordered list: digits followed by ". " or ") "
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 9 {
        let after_digits = &rest[digits..];
        if let Some(body) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            let num = &rest[..digits];
            let rendered = render_inline_markdown_to_html(body, false);
            return Some(format!("{indent}{num}. {rendered}"));
        }
    }

    None
}

fn split_table_row_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let stripped = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let stripped = if stripped.ends_with('|') && !stripped.ends_with("\\|") {
        &stripped[..stripped.len() - 1]
    } else {
        stripped
    };

    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            current.push('|');
        } else if ch == '|' {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_string());
    cells
}

fn is_markdown_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') || !trimmed.contains('-') {
        return false;
    }
    let cells = split_table_row_cells(trimmed);
    cells.len() >= 2
        && cells.iter().all(|cell| {
            let cell = cell.trim();
            !cell.is_empty()
                && cell.contains('-')
                && cell.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
        })
}

fn is_markdown_table_start(header: &str, separator: &str) -> bool {
    if !header.contains('|') || !is_markdown_table_separator(separator) {
        return false;
    }
    split_table_row_cells(header).len() >= 2
}

fn strip_cell_markdown(cell: &str) -> String {
    // Strip inline markdown syntax so table cells inside `<pre>` never show raw `**` or `[text](url)`.
    let html = render_inline_markdown_to_html(cell, false);
    strip_telegram_html_tags(&html)
}

fn char_display_width(ch: char) -> usize {
    let cp = ch as u32;
    let is_wide = matches!(
        cp,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    );
    if is_wide {
        2
    } else {
        1
    }
}

fn str_display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

fn render_markdown_table_to_pre(lines: &[&str]) -> String {
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(lines.len().saturating_sub(1));
    let mut col_count = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        if idx == 1 {
            // Skip separator line; we synthesize a clean monospace divider below.
            continue;
        }
        let cells: Vec<String> = split_table_row_cells(line)
            .into_iter()
            .map(|c| strip_cell_markdown(&c))
            .collect();
        col_count = col_count.max(cells.len());
        rows.push(cells);
    }
    if col_count == 0 || rows.is_empty() {
        return format!("<pre>{}</pre>", escape_telegram_html_text(&lines.join("\n")));
    }

    let mut widths = vec![1usize; col_count];
    for row in &rows {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(str_display_width(cell));
        }
    }

    let mut formatted_lines = Vec::with_capacity(rows.len() + 1);
    for (r_idx, row) in rows.iter().enumerate() {
        let mut line = String::new();
        for (c, &col_w) in widths.iter().enumerate() {
            if c > 0 {
                line.push_str(" | ");
            }
            let cell = row.get(c).map(String::as_str).unwrap_or("");
            line.push_str(cell);
            let pad = col_w.saturating_sub(str_display_width(cell));
            if c + 1 < col_count && pad > 0 {
                for _ in 0..pad {
                    line.push(' ');
                }
            }
        }
        formatted_lines.push(line);

        if r_idx == 0 {
            let divider: Vec<String> = widths.iter().map(|&w| "-".repeat(w.max(3))).collect();
            formatted_lines.push(divider.join("-+-"));
        }
    }

    format!(
        "<pre>{}</pre>",
        escape_telegram_html_text(&formatted_lines.join("\n"))
    )
}

fn is_safe_telegram_url(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("tg://")
        || lower.starts_with("mailto:")
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn prev_char_before(text: &str, byte_idx: usize) -> Option<char> {
    text[..byte_idx].chars().next_back()
}

fn find_closing_backticks(text: &str, start: usize, tick_count: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - run_start == tick_count {
                return Some(run_start);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Parse a Markdown link `[label](url)` starting at the `[` byte index.
/// Returns `(label, url, next_byte_index_after_closing_paren)`.
fn parse_markdown_link_at(text: &str, start: usize) -> Option<(&str, &str, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }

    let mut i = start + 1;
    let mut bracket_depth = 1usize;
    let mut label_end = None;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                let next_len = text[i + 1..].chars().next().map(char::len_utf8).unwrap_or(1);
                i += 1 + next_len;
                continue;
            }
            b'`' => {
                let tick_start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let count = i - tick_start;
                if let Some(close) = find_closing_backticks(text, i, count) {
                    i = close + count;
                }
                continue;
            }
            b'[' => bracket_depth += 1,
            b']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    label_end = Some(i);
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let label_end = label_end?;
    if bytes.get(label_end + 1) != Some(&b'(') {
        return None;
    }

    let url_start = label_end + 2;
    let mut j = url_start;
    let mut paren_depth = 1usize;
    let mut url_end = None;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' if j + 1 < bytes.len() => {
                let next_len = text[j + 1..].chars().next().map(char::len_utf8).unwrap_or(1);
                j += 1 + next_len;
                continue;
            }
            b'(' => paren_depth += 1,
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    url_end = Some(j);
                    break;
                }
            }
            b'\n' => return None,
            _ => {}
        }
        j += 1;
    }
    let url_end = url_end?;
    let label = &text[start + 1..label_end];
    let raw_url = text[url_start..url_end].trim();
    // Strip optional `<...>` angle brackets around URL and optional title after whitespace.
    let url = if let Some(inner) = raw_url.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        inner.trim()
    } else {
        raw_url.split_whitespace().next().unwrap_or("")
    };
    if url.is_empty() {
        return None;
    }
    Some((label, url, url_end + 1))
}

fn find_closing_delim(text: &str, start: usize, delim: &str, require_word_boundary: bool) -> Option<usize> {
    let bytes = text.as_bytes();
    let dlen = delim.len();
    let mut i = start;
    while i + dlen <= bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next_len = text[i + 1..].chars().next().map(char::len_utf8).unwrap_or(1);
            i += 1 + next_len;
            continue;
        }
        if bytes[i] == b'`' {
            let tick_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let count = i - tick_start;
            if let Some(close) = find_closing_backticks(text, i, count) {
                i = close + count;
            }
            continue;
        }
        if text[i..].starts_with(delim) {
            let inner = &text[start..i];
            let valid_inner = !inner.is_empty()
                && !inner.chars().all(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace);
            let boundary_ok = if require_word_boundary {
                text[i + dlen..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_word_char(c))
            } else {
                true
            };
            // For single `*` or `_`, avoid matching inside `**` or `__`.
            let single_ok = if dlen == 1 {
                let dbyte = delim.as_bytes()[0];
                bytes.get(i + 1) != Some(&dbyte)
            } else {
                true
            };
            if valid_inner && boundary_ok && single_ok {
                return Some(i);
            }
        }
        let ch_len = text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }
    None
}

fn render_inline_markdown_to_html(text: &str, in_bold: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < bytes.len() {
        let rest = &text[i..];

        // 1. Backslash escape of Markdown punctuation
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next_byte = bytes[i + 1];
            if matches!(
                next_byte,
                b'*' | b'_'
                    | b'`'
                    | b'['
                    | b']'
                    | b'('
                    | b')'
                    | b'~'
                    | b'\\'
                    | b'#'
                    | b'|'
                    | b'-'
                    | b'>'
                    | b'!'
            ) {
                let ch = next_byte as char;
                match ch {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    _ => out.push(ch),
                }
                i += 2;
                continue;
            }
        }

        // 2. Inline code span (`...` or ``...``)
        if bytes[i] == b'`' {
            let tick_start = i;
            let mut j = i;
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            let tick_count = j - tick_start;
            if let Some(close) = find_closing_backticks(text, j, tick_count) {
                let mut code = &text[j..close];
                if code.len() >= 2
                    && code.starts_with(' ')
                    && code.ends_with(' ')
                    && code.bytes().any(|b| b != b' ')
                {
                    code = &code[1..code.len() - 1];
                }
                out.push_str("<code>");
                out.push_str(&escape_telegram_html_text(code));
                out.push_str("</code>");
                i = close + tick_count;
                continue;
            }
            out.push_str(&text[tick_start..j]);
            i = j;
            continue;
        }

        // 3. Markdown image ![alt](url)
        if rest.starts_with("![") {
            if let Some((alt, url, next_i)) = parse_markdown_link_at(text, i + 1) {
                if is_safe_telegram_url(url) {
                    let label = if alt.trim().is_empty() {
                        escape_telegram_html_text(url)
                    } else {
                        escape_telegram_html_text(alt)
                    };
                    out.push_str(&format!(
                        "<a href=\"{}\">{label}</a>",
                        escape_telegram_html_attr(url)
                    ));
                } else if !alt.trim().is_empty() {
                    out.push_str(&escape_telegram_html_text(alt));
                }
                i = next_i;
                continue;
            }
        }

        // 4. Markdown link [label](url)
        if bytes[i] == b'[' {
            if let Some((label, url, next_i)) = parse_markdown_link_at(text, i) {
                let rendered_label = render_inline_markdown_to_html(label, in_bold);
                if is_safe_telegram_url(url) {
                    out.push_str(&format!(
                        "<a href=\"{}\">{rendered_label}</a>",
                        escape_telegram_html_attr(url)
                    ));
                } else {
                    out.push_str(&rendered_label);
                    out.push_str(" (");
                    out.push_str(&escape_telegram_html_text(url));
                    out.push(')');
                }
                i = next_i;
                continue;
            }
        }

        // 5. Bold + Italic ***text***
        if rest.starts_with("***")
            && text[i + 3..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 3, "***", false) {
                let inner = render_inline_markdown_to_html(&text[i + 3..close], true);
                if in_bold {
                    out.push_str("<i>");
                    out.push_str(&inner);
                    out.push_str("</i>");
                } else {
                    out.push_str("<b><i>");
                    out.push_str(&inner);
                    out.push_str("</i></b>");
                }
                i = close + 3;
                continue;
            }
        }

        // 6. Bold **text**
        if rest.starts_with("**")
            && text[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 2, "**", false) {
                let inner = render_inline_markdown_to_html(&text[i + 2..close], true);
                if in_bold {
                    out.push_str(&inner);
                } else {
                    out.push_str("<b>");
                    out.push_str(&inner);
                    out.push_str("</b>");
                }
                i = close + 2;
                continue;
            }
        }

        // 7. Bold __text__ (word-boundary guarded to avoid mangling identifiers)
        if rest.starts_with("__")
            && prev_char_before(text, i).is_none_or(|c| !is_word_char(c))
            && text[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 2, "__", true) {
                let inner = render_inline_markdown_to_html(&text[i + 2..close], true);
                if in_bold {
                    out.push_str(&inner);
                } else {
                    out.push_str("<b>");
                    out.push_str(&inner);
                    out.push_str("</b>");
                }
                i = close + 2;
                continue;
            }
        }

        // 8. Strikethrough ~~text~~
        if rest.starts_with("~~")
            && text[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 2, "~~", false) {
                let inner = render_inline_markdown_to_html(&text[i + 2..close], in_bold);
                out.push_str("<s>");
                out.push_str(&inner);
                out.push_str("</s>");
                i = close + 2;
                continue;
            }
        }

        // 9. Spoiler ||text||
        if rest.starts_with("||")
            && text[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 2, "||", false) {
                let inner = render_inline_markdown_to_html(&text[i + 2..close], in_bold);
                out.push_str("<tg-spoiler>");
                out.push_str(&inner);
                out.push_str("</tg-spoiler>");
                i = close + 2;
                continue;
            }
        }

        // 10. Italic *text*
        if bytes[i] == b'*'
            && bytes.get(i + 1) != Some(&b'*')
            && text[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 1, "*", false) {
                let inner = render_inline_markdown_to_html(&text[i + 1..close], in_bold);
                out.push_str("<i>");
                out.push_str(&inner);
                out.push_str("</i>");
                i = close + 1;
                continue;
            }
        }

        // 11. Italic _text_ (word-boundary guarded so snake_case is preserved)
        if bytes[i] == b'_'
            && bytes.get(i + 1) != Some(&b'_')
            && prev_char_before(text, i).is_none_or(|c| !is_word_char(c))
            && text[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            if let Some(close) = find_closing_delim(text, i + 1, "_", true) {
                let inner = render_inline_markdown_to_html(&text[i + 1..close], in_bold);
                out.push_str("<i>");
                out.push_str(&inner);
                out.push_str("</i>");
                i = close + 1;
                continue;
            }
        }

        // 12. Plain character with HTML escaping
        let ch = rest.chars().next().unwrap();
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
        i += ch.len_utf8();
    }

    out
}

// ---------------------------------------------------------------------------
// HTML-entity & tag-safe UTF-16 chunking and truncation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum HtmlToken {
    OpenTag { name: String, raw: String },
    CloseTag { name: String, raw: String },
    Entity(String),
    Char(char),
}

impl HtmlToken {
    fn utf16_len(&self) -> usize {
        match self {
            Self::OpenTag { raw, .. } | Self::CloseTag { raw, .. } | Self::Entity(raw) => {
                crate::stream::utf16_len(raw)
            }
            Self::Char(ch) => ch.len_utf16(),
        }
    }

    fn push_to(&self, buf: &mut String) {
        match self {
            Self::OpenTag { raw, .. } | Self::CloseTag { raw, .. } | Self::Entity(raw) => {
                buf.push_str(raw);
            }
            Self::Char(ch) => buf.push(*ch),
        }
    }

    fn is_open_tag(&self) -> bool {
        matches!(self, Self::OpenTag { .. })
    }
}

fn tokenize_telegram_html(html: &str) -> Vec<HtmlToken> {
    let bytes = html.as_bytes();
    let mut tokens = Vec::with_capacity(html.len().min(512));
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel_end) = html[i + 1..].find('>') {
                let end = i + 1 + rel_end + 1;
                let raw = &html[i..end];
                let inner = raw[1..raw.len() - 1].trim();
                if let Some(close_name) = inner.strip_prefix('/') {
                    let name = close_name
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !name.is_empty() {
                        tokens.push(HtmlToken::CloseTag {
                            name,
                            raw: raw.to_string(),
                        });
                        i = end;
                        continue;
                    }
                } else {
                    let name = inner
                        .split(|c: char| c.is_whitespace() || c == '/')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                        tokens.push(HtmlToken::OpenTag {
                            name,
                            raw: raw.to_string(),
                        });
                        i = end;
                        continue;
                    }
                }
            }
        }

        if bytes[i] == b'&' {
            let max_scan = (i + 12).min(bytes.len());
            if let Some(rel_semi) = bytes[i + 1..max_scan].iter().position(|&b| b == b';') {
                let end = i + 1 + rel_semi + 1;
                let entity = &html[i..end];
                let body = &entity[1..entity.len() - 1];
                let valid = !body.is_empty()
                    && (body.bytes().all(|b| b.is_ascii_alphanumeric())
                        || body.strip_prefix('#').is_some_and(|n| {
                            !n.is_empty()
                                && n.bytes()
                                    .all(|b| b.is_ascii_hexdigit() || b == b'x' || b == b'X')
                        }));
                if valid {
                    tokens.push(HtmlToken::Entity(entity.to_string()));
                    i = end;
                    continue;
                }
            }
        }

        let ch = html[i..].chars().next().unwrap();
        tokens.push(HtmlToken::Char(ch));
        i += ch.len_utf8();
    }

    tokens
}

fn apply_token_to_stack(stack: &mut Vec<(String, String)>, token: &HtmlToken) {
    match token {
        HtmlToken::OpenTag { name, raw } => {
            stack.push((name.clone(), raw.clone()));
        }
        HtmlToken::CloseTag { name, .. } => {
            if let Some(pos) = stack.iter().rposition(|(n, _)| n == name) {
                stack.remove(pos);
            }
        }
        HtmlToken::Entity(_) | HtmlToken::Char(_) => {}
    }
}

fn open_tags_prefix(stack: &[(String, String)]) -> String {
    let mut out = String::new();
    for (_, raw) in stack {
        out.push_str(raw);
    }
    out
}

fn close_tags_suffix(stack: &[(String, String)]) -> String {
    let mut out = String::new();
    for (name, _) in stack.iter().rev() {
        out.push_str("</");
        out.push_str(name);
        out.push('>');
    }
    out
}

fn close_tags_utf16_len(stack: &[(String, String)]) -> usize {
    stack
        .iter()
        .map(|(name, _)| 3 + crate::stream::utf16_len(name))
        .sum()
}

fn render_html_token_slice(
    open_stack: &[(String, String)],
    tokens: &[HtmlToken],
    end_stack: &[(String, String)],
) -> String {
    let mut out = open_tags_prefix(open_stack);
    for tok in tokens {
        tok.push_to(&mut out);
    }
    out.push_str(&close_tags_suffix(end_stack));
    out
}

fn tokens_to_raw_string(tokens: &[HtmlToken]) -> String {
    let mut out = String::new();
    for tok in tokens {
        tok.push_to(&mut out);
    }
    out
}

/// Strip Telegram HTML tags and decode standard entities to plain text (for fallback).
pub(crate) fn strip_telegram_html_tags(html: &str) -> String {
    let tokens = tokenize_telegram_html(html);
    let mut out = String::with_capacity(html.len());
    for tok in tokens {
        match tok {
            HtmlToken::OpenTag { .. } | HtmlToken::CloseTag { .. } => {}
            HtmlToken::Entity(ent) => match ent.as_str() {
                "&amp;" => out.push('&'),
                "&lt;" => out.push('<'),
                "&gt;" => out.push('>'),
                "&quot;" => out.push('"'),
                _ => out.push_str(&ent),
            },
            HtmlToken::Char(ch) => out.push(ch),
        }
    }
    out
}

/// Split Telegram HTML into UTF-16-bounded chunks without breaking tags or entities.
///
/// Closes any open formatting tags at each split boundary and reopens them at the
/// start of the next chunk. Returns `(chunk_text, parse_mode)` tuples where normal
/// chunks use `Some("HTML")` and degenerate ultra-tight fallback chunks use `None`.
pub(crate) fn split_telegram_html_utf16(
    html: &str,
    max_units: usize,
) -> Vec<(String, Option<&'static str>)> {
    if max_units == 0 || crate::stream::utf16_len(html) <= max_units {
        return vec![(html.to_string(), Some("HTML"))];
    }

    let tokens = tokenize_telegram_html(html);
    let mut chunks: Vec<(String, Option<&'static str>)> = Vec::new();
    let mut idx = 0usize;
    let mut active_stack: Vec<(String, String)> = Vec::new();

    while idx < tokens.len() {
        let reopen_prefix = open_tags_prefix(&active_stack);
        let prefix_units = crate::stream::utf16_len(&reopen_prefix);
        let base_close_units = close_tags_utf16_len(&active_stack);

        if prefix_units + base_close_units >= max_units {
            // Degenerate case: open+close tags alone exceed budget -> plain fallback for remainder.
            let remainder_plain = strip_telegram_html_tags(&tokens_to_raw_string(&tokens[idx..]));
            for plain_chunk in split_rendered_message(&remainder_plain, max_units, false) {
                chunks.push((plain_chunk, None));
            }
            break;
        }

        let mut stack = active_stack.clone();
        let mut used_units = prefix_units;
        let mut j = idx;
        let mut has_content = false;

        // Track best safe split points: (token_index_exclusive, stack_at_cut)
        let mut best_paragraph: Option<(usize, Vec<(String, String)>)> = None;
        let mut best_line: Option<(usize, Vec<(String, String)>)> = None;
        let mut best_space: Option<(usize, Vec<(String, String)>)> = None;
        let mut last_non_open: Option<(usize, Vec<(String, String)>)> = None;

        while j < tokens.len() {
            let tok = &tokens[j];
            let mut next_stack = stack.clone();
            apply_token_to_stack(&mut next_stack, tok);
            let next_used = used_units + tok.utf16_len();
            let next_close = close_tags_utf16_len(&next_stack);
            if next_used + next_close > max_units {
                break;
            }

            stack = next_stack;
            used_units = next_used;
            if matches!(tok, HtmlToken::Char(_) | HtmlToken::Entity(_)) {
                has_content = true;
            }
            let next_j = j + 1;

            if has_content && !tok.is_open_tag() {
                let inside_link = stack.iter().any(|(n, _)| n == "a");
                last_non_open = Some((next_j, stack.clone()));
                if let HtmlToken::Char(ch) = tok {
                    if *ch == '\n' && !inside_link {
                        if j > idx && matches!(tokens[j - 1], HtmlToken::Char('\n')) {
                            best_paragraph = Some((next_j, stack.clone()));
                        }
                        best_line = Some((next_j, stack.clone()));
                    } else if *ch == ' '
                        && !inside_link
                        && !stack.iter().any(|(n, _)| n == "code" || n == "pre")
                    {
                        best_space = Some((next_j, stack.clone()));
                    }
                }
            }

            j = next_j;
        }

        if j == tokens.len() {
            let rendered = render_html_token_slice(&active_stack, &tokens[idx..], &stack);
            chunks.push((rendered, Some("HTML")));
            break;
        }

        let chosen = best_paragraph
            .or(best_line)
            .or(best_space)
            .or(last_non_open);

        let Some((cut_j, cut_stack)) = chosen.filter(|(c, _)| *c > idx) else {
            // Single atomic token (e.g. giant tag) does not fit inside max_units -> plain fallback.
            let remainder_plain = strip_telegram_html_tags(&tokens_to_raw_string(&tokens[idx..]));
            for plain_chunk in split_rendered_message(&remainder_plain, max_units, false) {
                chunks.push((plain_chunk, None));
            }
            break;
        };

        let rendered = render_html_token_slice(&active_stack, &tokens[idx..cut_j], &cut_stack);
        chunks.push((rendered, Some("HTML")));
        active_stack = cut_stack;
        idx = cut_j;
    }

    chunks
}

/// Truncate Telegram HTML so its wire UTF-16 length does not exceed `max_units`,
/// never cutting inside a tag or entity and cleanly closing all open tags.
pub(crate) fn truncate_telegram_html_utf16(html: &str, max_units: usize) -> String {
    if max_units == 0 {
        return String::new();
    }
    if crate::stream::utf16_len(html) <= max_units {
        return html.to_string();
    }

    let tokens = tokenize_telegram_html(html);
    let mut stack: Vec<(String, String)> = Vec::new();
    let mut used_units = 0usize;
    let mut last_safe: Option<(usize, Vec<(String, String)>)> = None;

    for (j, tok) in tokens.iter().enumerate() {
        let mut next_stack = stack.clone();
        apply_token_to_stack(&mut next_stack, tok);
        let next_used = used_units + tok.utf16_len();
        let next_close = close_tags_utf16_len(&next_stack);
        if next_used + next_close > max_units {
            break;
        }
        stack = next_stack;
        used_units = next_used;
        if !tok.is_open_tag() {
            last_safe = Some((j + 1, stack.clone()));
        }
    }

    match last_safe {
        Some((cut_j, cut_stack)) => render_html_token_slice(&[], &tokens[..cut_j], &cut_stack),
        None => {
            let plain = strip_telegram_html_tags(html);
            truncate_rendered_utf16(&plain, max_units, false)
        }
    }
}

/// Check if a Telegram Bot API error indicates an HTML/Markdown entity parse failure.
fn is_telegram_parse_entity_error(err: &GatewayError) -> bool {
    let message = match err {
        GatewayError::SendFailed(message)
        | GatewayError::Platform(message)
        | GatewayError::ConnectionFailed(message) => message.to_ascii_lowercase(),
        _ => return false,
    };
    message.contains("can't parse entities")
        || message.contains("unsupported start tag")
        || message.contains("can't find end tag")
        || message.contains("can't find end of the entity")
}
