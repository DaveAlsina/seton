use std::sync::OnceLock;

use latex_rust::{Color, Dim, MathFont, MathStyle, SvgOptions, SymbolKind, TextStyle};

use crate::error::CoreError;

const MAX_INLINE_TEX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MathSegment {
    Markdown(String),
    Display(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MathSvgOptions {
    pub font_size_px: f32,
    pub color_rgb: u32,
}

/// Splits a note body into Markdown chunks and display-math blocks.
///
/// Display delimiters: `$$...$$` (may span lines) and `\[...\]`.
/// Ignores delimiters inside fenced code blocks (```` ``` ```` / `~~~`), inline `` `code` ``,
/// and escaped `\$`.
pub fn split_display_math(body: &str) -> Vec<MathSegment> {
    let bytes = body.as_bytes();
    let mut segments = Vec::new();
    let mut md_buf = String::new();
    let mut i = 0;
    let mut at_line_start = true;
    let mut fence: Option<(u8, usize)> = None;

    while i < bytes.len() {
        if let Some((fence_ch, fence_len)) = fence {
            let line_end = line_end_after(bytes, i);
            md_buf.push_str(&body[i..line_end]);
            if detect_fence_close(bytes, i, fence_ch, fence_len).is_some() {
                fence = None;
            }
            i = line_end;
            at_line_start = true;
            continue;
        }

        if at_line_start && let Some((fence_ch, fence_len, line_end)) = detect_fence_open(bytes, i)
        {
            md_buf.push_str(&body[i..line_end]);
            fence = Some((fence_ch, fence_len));
            i = line_end;
            at_line_start = true;
            continue;
        }

        if bytes[i] == b'`' {
            let tick_count = count_byte_run(bytes, i, b'`');
            if let Some(end) = scan_inline_code_span(bytes, i, tick_count) {
                md_buf.push_str(&body[i..end]);
                at_line_start = bytes[end - 1] == b'\n';
                i = end;
            } else {
                md_buf.push_str(&body[i..i + tick_count]);
                at_line_start = false;
                i += tick_count;
            }
            continue;
        }

        if bytes[i] == b'\\' {
            if bytes.get(i + 1) == Some(&b'[') {
                if let Some(close) = find_closing_bracket_math(bytes, i + 2) {
                    let raw = body[i + 2..close].trim();
                    if raw.is_empty() {
                        md_buf.push_str(&body[i..close + 2]);
                    } else {
                        flush_markdown(&mut md_buf, &mut segments);
                        segments.push(MathSegment::Display(raw.to_string()));
                    }
                    i = close + 2;
                    at_line_start = false;
                    continue;
                }
                md_buf.push_str(&body[i..i + 2]);
                i += 2;
                at_line_start = false;
                continue;
            }

            if i + 1 < bytes.len() && matches!(bytes[i + 1], b'\\' | b'$' | b'[' | b']' | b'`') {
                md_buf.push_str(&body[i..i + 2]);
                i += 2;
                at_line_start = false;
                continue;
            }

            md_buf.push('\\');
            i += 1;
            at_line_start = false;
            continue;
        }

        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'$') {
            if let Some(close) = find_closing_double_dollar(bytes, i + 2) {
                let raw = body[i + 2..close].trim();
                if raw.is_empty() {
                    md_buf.push_str(&body[i..close + 2]);
                } else {
                    flush_markdown(&mut md_buf, &mut segments);
                    segments.push(MathSegment::Display(raw.to_string()));
                }
                i = close + 2;
                at_line_start = false;
                continue;
            }
            md_buf.push_str("$$");
            i += 2;
            at_line_start = false;
            continue;
        }

        let Some(ch) = body[i..].chars().next() else {
            break;
        };
        md_buf.push(ch);
        at_line_start = ch == '\n';
        i += ch.len_utf8();
    }

    flush_markdown(&mut md_buf, &mut segments);
    segments
}

/// Rewrites inline math `$...$` and `\(...\)` inside a Markdown chunk into readable Unicode,
/// wrapped in `*...*` so it renders italic.
///
/// Currency heuristics: opening `$` must not be followed by whitespace, and closing `$` must not
/// be preceded by whitespace or followed by a digit. Code fences, inline code spans, and `\$` are
/// preserved untouched.
pub fn inline_math_to_unicode(markdown: &str) -> String {
    let bytes = markdown.as_bytes();
    let mut out = String::with_capacity(markdown.len());
    let mut i = 0;
    let mut at_line_start = true;
    let mut fence: Option<(u8, usize)> = None;

    while i < bytes.len() {
        if let Some((fence_ch, fence_len)) = fence {
            let line_end = line_end_after(bytes, i);
            out.push_str(&markdown[i..line_end]);
            if detect_fence_close(bytes, i, fence_ch, fence_len).is_some() {
                fence = None;
            }
            i = line_end;
            at_line_start = true;
            continue;
        }

        if at_line_start && let Some((fence_ch, fence_len, line_end)) = detect_fence_open(bytes, i)
        {
            out.push_str(&markdown[i..line_end]);
            fence = Some((fence_ch, fence_len));
            i = line_end;
            at_line_start = true;
            continue;
        }

        if bytes[i] == b'`' {
            let tick_count = count_byte_run(bytes, i, b'`');
            if let Some(end) = scan_inline_code_span(bytes, i, tick_count) {
                out.push_str(&markdown[i..end]);
                at_line_start = bytes[end - 1] == b'\n';
                i = end;
            } else {
                out.push_str(&markdown[i..i + tick_count]);
                at_line_start = false;
                i += tick_count;
            }
            continue;
        }

        if bytes[i] == b'\\' {
            if bytes.get(i + 1) == Some(&b'(') {
                if let Some(close) = find_closing_paren_math(bytes, i + 2) {
                    let inner = &markdown[i + 2..close];
                    let rendered = tex_to_unicode(inner);
                    if rendered.is_empty() {
                        out.push_str(&markdown[i..close + 2]);
                    } else {
                        push_italic_math(&mut out, &rendered);
                    }
                    i = close + 2;
                    at_line_start = false;
                    continue;
                }
                out.push_str("\\(");
                i += 2;
                at_line_start = false;
                continue;
            }

            if i + 1 < bytes.len() && matches!(bytes[i + 1], b'\\' | b'$' | b'(' | b')' | b'`') {
                out.push_str(&markdown[i..i + 2]);
                i += 2;
                at_line_start = false;
                continue;
            }

            out.push('\\');
            i += 1;
            at_line_start = false;
            continue;
        }

        if bytes[i] == b'$' {
            if bytes.get(i + 1) == Some(&b'$') {
                let run = count_byte_run(bytes, i, b'$');
                out.push_str(&markdown[i..i + run]);
                i += run;
                at_line_start = false;
                continue;
            }

            if let Some(close) = find_closing_inline_dollar(markdown, i) {
                let inner = &markdown[i + 1..close];
                let rendered = tex_to_unicode(inner);
                if rendered.is_empty() {
                    out.push_str(&markdown[i..close + 1]);
                } else {
                    push_italic_math(&mut out, &rendered);
                }
                i = close + 1;
                at_line_start = false;
                continue;
            }

            out.push('$');
            i += 1;
            at_line_start = false;
            continue;
        }

        let Some(ch) = markdown[i..].chars().next() else {
            break;
        };
        out.push(ch);
        at_line_start = ch == '\n';
        i += ch.len_utf8();
    }

    out
}

/// Renders TeX to a standalone SVG whose glyphs are `<path>` outlines (no `<text>`, no external
/// fonts) with explicit `width` / `height` in `px` and fill color from `opts.color_rgb`.
pub fn render_display_math_svg(tex: &str, opts: &MathSvgOptions) -> Result<Vec<u8>, CoreError> {
    let trimmed = tex.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Math("TeX expression is empty".into()));
    }
    if !opts.font_size_px.is_finite() || opts.font_size_px <= 0.0 {
        return Err(CoreError::Math(
            "font_size_px must be finite and positive".into(),
        ));
    }

    let font = math_font()?;

    let px_hundredths = (f64::from(opts.font_size_px) * 100.0).round() as i64;
    let px_hundredths = px_hundredths.max(1);
    let em_px = Dim::ratio(px_hundredths, 100);
    // Physical TeX point size at 96 DPI (1 pt = 4/3 px -> pt = px * 3/4).
    let em_pt = Dim::ratio(px_hundredths.saturating_mul(3), 400);

    let ast = latex_rust::parse(trimmed)
        .map_err(|err| CoreError::Math(format!("failed to parse TeX: {err}")))?;
    let tree = latex_rust::layout_with_em_size_pt(&ast, font, MathStyle::Display, &em_pt)
        .map_err(|err| CoreError::Math(format!("failed to lay out TeX: {err}")))?;

    let raw_w = dim_to_f64(&(&tree.width * &em_px));
    let raw_h = dim_to_f64(&((&tree.height + &tree.depth) * &em_px));
    if raw_w <= 0.0 || raw_h <= 0.0 {
        return Err(CoreError::Math(
            "TeX expression rendered an empty bounding box".into(),
        ));
    }

    let color = Color::rgb(
        ((opts.color_rgb >> 16) & 0xff) as u8,
        ((opts.color_rgb >> 8) & 0xff) as u8,
        (opts.color_rgb & 0xff) as u8,
    );
    let svg_opts = SvgOptions {
        font_size_pt: em_px,
        color,
        display: true,
    };

    let svg = latex_rust::render_svg(&tree, font, &svg_opts)
        .map_err(|err| CoreError::Math(format!("failed to render TeX SVG: {err}")))?;

    // Rewrite the root `<svg ...>` tag so `width`/`height` are explicit `px` with a small
    // symmetric margin (prevents overhanging italic glyphs or radical hooks from clipping in resvg).
    let pad = (f64::from(opts.font_size_px) * 0.1).clamp(1.0, 4.0);
    let total_w = (raw_w + 2.0 * pad).ceil().max(1.0);
    let total_h = (raw_h + 2.0 * pad).ceil().max(1.0);
    let adjusted = rewrite_svg_root_px(&svg, pad, total_w, total_h)?;

    Ok(adjusted.into_bytes())
}

/// An equation in a note's source, delimiters included in `range`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MathSpan {
    pub range: std::ops::Range<usize>,
    /// TeX source without delimiters.
    pub tex: String,
    /// Set on its own line (`$$…$$`, `\\[…\\]`) rather than in the text.
    pub display: bool,
}

/// Finds the equations in a note, skipping code. Amounts such as `$5 and $6`
/// are not equations.
pub fn math_spans(body: &str) -> Vec<MathSpan> {
    let bytes = body.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    let mut fence: Option<(u8, usize)> = None;
    while i < bytes.len() {
        let at_line_start = i == 0 || bytes[i - 1] == b'\n';
        if let Some((ch, len)) = fence {
            if detect_fence_close(bytes, i, ch, len).is_some() {
                fence = None;
            }
            i = line_end_after(bytes, i);
            continue;
        }
        if at_line_start && let Some((ch, len, line_end)) = detect_fence_open(bytes, i) {
            fence = Some((ch, len));
            i = line_end;
            continue;
        }
        let rest = &body[i..];
        if bytes[i] == b'`' {
            let ticks = count_byte_run(bytes, i, b'`');
            i = scan_inline_code_span(bytes, i, ticks).unwrap_or(i + ticks);
            continue;
        }
        // (length of the opening delimiter, where the closing one starts, display)
        let found = if rest.starts_with("$$") {
            find_closing_double_dollar(bytes, i + 2).map(|close| (2, close, true))
        } else if rest.starts_with("\\[") {
            find_closing_bracket_math(bytes, i + 2).map(|close| (2, close, true))
        } else if rest.starts_with("\\(") {
            find_closing_paren_math(bytes, i + 2).map(|close| (2, close, false))
        } else if rest.starts_with('$') {
            find_closing_inline_dollar(body, i).map(|close| (1, close, false))
        } else {
            None
        };
        if let Some((open, close, display)) = found
            && !body[i + open..close].trim().is_empty()
        {
            let end = close + open;
            spans.push(MathSpan {
                range: i..end,
                tex: body[i + open..close].trim().to_string(),
                display,
            });
            i = end;
            continue;
        }
        i += match bytes[i] {
            b'$' => count_byte_run(bytes, i, b'$'),
            // An escaped character stands for itself.
            b'\\' if bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) => 2,
            _ => rest.chars().next().map_or(1, char::len_utf8),
        };
    }
    spans
}

/// Inline TeX as readable Unicode, when there is a reading for it.
pub fn inline_tex(tex: &str) -> Option<String> {
    let text = tex_to_unicode(tex);
    (!text.is_empty()).then_some(text)
}

fn math_font() -> Result<&'static MathFont, CoreError> {
    static FONT: OnceLock<Result<MathFont, String>> = OnceLock::new();
    match FONT.get_or_init(|| MathFont::stix_two_math().map_err(|err| err.to_string())) {
        Ok(font) => Ok(font),
        Err(msg) => Err(CoreError::Math(format!(
            "failed to load embedded math font: {msg}"
        ))),
    }
}

fn dim_to_f64(dim: &Dim) -> f64 {
    dim.to_svg_string().parse::<f64>().unwrap_or(0.0)
}

fn rewrite_svg_root_px(
    svg: &str,
    pad: f64,
    total_w: f64,
    total_h: f64,
) -> Result<String, CoreError> {
    let Some(svg_start) = svg.find("<svg ") else {
        return Err(CoreError::Math("renderer output missing <svg> root".into()));
    };
    let Some(rel_end) = svg[svg_start..].find('>') else {
        return Err(CoreError::Math(
            "renderer output has malformed <svg> tag".into(),
        ));
    };
    let svg_end = svg_start + rel_end + 1;

    let mut out = String::with_capacity(svg.len() + 32);
    out.push_str(&svg[..svg_start]);
    out.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{total_w:.0}px" height="{total_h:.0}px" viewBox="-{pad:.2} -{pad:.2} {total_w:.0} {total_h:.0}">"#
    ));
    out.push_str(&svg[svg_end..]);
    Ok(out)
}

// =============================================================================
// Markdown scanning helpers (fenced code, inline code spans, math delimiters)
// =============================================================================

fn flush_markdown(buf: &mut String, segments: &mut Vec<MathSegment>) {
    if !buf.trim().is_empty() {
        segments.push(MathSegment::Markdown(std::mem::take(buf)));
    } else {
        buf.clear();
    }
}

fn line_end_after(bytes: &[u8], pos: usize) -> usize {
    let mut k = pos;
    while k < bytes.len() {
        if bytes[k] == b'\n' {
            return k + 1;
        }
        k += 1;
    }
    bytes.len()
}

fn count_byte_run(bytes: &[u8], pos: usize, target: u8) -> usize {
    let mut n = 0;
    while pos + n < bytes.len() && bytes[pos + n] == target {
        n += 1;
    }
    n
}

fn detect_fence_open(bytes: &[u8], pos: usize) -> Option<(u8, usize, usize)> {
    let mut j = pos;
    let mut spaces = 0;
    while j < bytes.len() && bytes[j] == b' ' && spaces < 3 {
        j += 1;
        spaces += 1;
    }
    let ch = *bytes.get(j)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let count = count_byte_run(bytes, j, ch);
    if count < 3 {
        return None;
    }
    let line_end = line_end_after(bytes, j + count);
    // CommonMark: backtick fence info strings cannot contain backticks.
    if ch == b'`' && bytes[j + count..line_end].contains(&b'`') {
        return None;
    }
    Some((ch, count, line_end))
}

fn detect_fence_close(bytes: &[u8], pos: usize, fence_ch: u8, fence_len: usize) -> Option<usize> {
    let mut j = pos;
    let mut spaces = 0;
    while j < bytes.len() && bytes[j] == b' ' && spaces < 3 {
        j += 1;
        spaces += 1;
    }
    if bytes.get(j) != Some(&fence_ch) {
        return None;
    }
    let count = count_byte_run(bytes, j, fence_ch);
    if count < fence_len {
        return None;
    }
    let line_end = line_end_after(bytes, j + count);
    let trailing = &bytes[j + count..line_end];
    if trailing
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        Some(line_end)
    } else {
        None
    }
}

fn scan_inline_code_span(bytes: &[u8], pos: usize, tick_count: usize) -> Option<usize> {
    let mut k = pos + tick_count;
    while k < bytes.len() {
        if bytes[k] == b'`' {
            let run = count_byte_run(bytes, k, b'`');
            if run == tick_count {
                return Some(k + run);
            }
            k += run;
        } else {
            k += 1;
        }
    }
    None
}

fn find_closing_double_dollar(bytes: &[u8], start: usize) -> Option<usize> {
    let mut k = start;
    while k + 1 < bytes.len() {
        if bytes[k] == b'\\' {
            // Skip `\\` (TeX newline) and `\$` (escaped dollar) as two-byte pairs.
            if matches!(bytes[k + 1], b'\\' | b'$') {
                k += 2;
                continue;
            }
            k += 1;
            continue;
        }
        if bytes[k] == b'$' && bytes[k + 1] == b'$' {
            return Some(k);
        }
        k += 1;
    }
    None
}

fn find_closing_bracket_math(bytes: &[u8], start: usize) -> Option<usize> {
    let mut k = start;
    while k + 1 < bytes.len() {
        if bytes[k] == b'\\' {
            if bytes[k + 1] == b']' {
                return Some(k);
            }
            if bytes[k + 1] == b'\\' {
                k += 2;
                continue;
            }
            k += 1;
            continue;
        }
        k += 1;
    }
    None
}

fn find_closing_paren_math(bytes: &[u8], start: usize) -> Option<usize> {
    let mut k = start;
    while k + 1 < bytes.len() {
        if bytes[k] == b'\n' && bytes.get(k + 1) == Some(&b'\n') {
            return None;
        }
        if bytes[k] == b'\\' {
            if bytes[k + 1] == b')' {
                return Some(k);
            }
            if bytes[k + 1] == b'\\' {
                k += 2;
                continue;
            }
            k += 1;
            continue;
        }
        k += 1;
    }
    None
}

fn find_closing_inline_dollar(markdown: &str, open_pos: usize) -> Option<usize> {
    let bytes = markdown.as_bytes();
    let next_ch = markdown[open_pos + 1..].chars().next()?;
    // Opening `$` must not be followed by whitespace (currency / prose heuristic).
    if next_ch.is_whitespace() || next_ch == '$' {
        return None;
    }

    let mut k = open_pos + 1;
    while k < bytes.len() {
        match bytes[k] {
            b'\n' => return None,
            b'\\' => {
                if k + 1 < bytes.len() && matches!(bytes[k + 1], b'\\' | b'$') {
                    k += 2;
                    continue;
                }
                k += 1;
            }
            b'$' => {
                // First unescaped `$` is the only valid closing candidate for this span.
                if k == open_pos + 1 {
                    return None;
                }
                let prev_ch = markdown[..k].chars().next_back()?;
                if prev_ch.is_whitespace() {
                    return None;
                }
                if let Some(after_ch) = markdown[k + 1..].chars().next()
                    && (after_ch.is_ascii_digit() || after_ch == '$')
                {
                    return None;
                }
                return Some(k);
            }
            _ => {
                let ch = markdown[k..].chars().next()?;
                k += ch.len_utf8();
            }
        }
    }
    None
}

fn push_italic_math(out: &mut String, unicode: &str) {
    out.push('*');
    for ch in unicode.chars() {
        // Avoid ASCII `*` breaking the enclosing Markdown `*...*` italic span.
        if ch == '*' {
            out.push('∗');
        } else {
            out.push(ch);
        }
    }
    out.push('*');
}

// =============================================================================
// Best-effort inline LaTeX -> Unicode converter
// =============================================================================

fn tex_to_unicode(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut pos = 0;
    let raw = parse_sequence(&chars, &mut pos, false, 0);
    normalize_inline_spaces(&raw)
}

fn normalize_inline_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn skip_ws(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && chars[*pos].is_whitespace() {
        *pos += 1;
    }
}

fn parse_sequence(chars: &[char], pos: &mut usize, stop_at_brace: bool, depth: usize) -> String {
    if depth >= MAX_INLINE_TEX_DEPTH {
        let rest: String = chars[*pos..].iter().collect();
        *pos = chars.len();
        return rest;
    }

    let mut out = String::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if stop_at_brace && ch == '}' {
            *pos += 1;
            break;
        }
        match ch {
            '{' => {
                *pos += 1;
                out.push_str(&parse_sequence(chars, pos, true, depth + 1));
            }
            '}' => {
                *pos += 1;
            }
            '^' => {
                *pos += 1;
                trim_trailing_space(&mut out);
                let arg = parse_arg(chars, pos, depth + 1);
                out.push_str(&format_superscript(&arg));
            }
            '_' => {
                *pos += 1;
                trim_trailing_space(&mut out);
                let arg = parse_arg(chars, pos, depth + 1);
                out.push_str(&format_subscript(&arg));
            }
            '\\' => {
                *pos += 1;
                let piece = parse_command(chars, pos, depth + 1);
                out.push_str(&piece);
            }
            '~' => {
                *pos += 1;
                out.push(' ');
            }
            '*' => {
                *pos += 1;
                out.push('∗');
            }
            _ => {
                *pos += 1;
                out.push(ch);
            }
        }
    }
    out
}

fn trim_trailing_space(s: &mut String) {
    while s.ends_with(' ') {
        s.pop();
    }
}

fn parse_arg(chars: &[char], pos: &mut usize, depth: usize) -> String {
    if depth >= MAX_INLINE_TEX_DEPTH {
        return String::new();
    }
    skip_ws(chars, pos);
    let Some(&ch) = chars.get(*pos) else {
        return String::new();
    };
    match ch {
        '{' => {
            *pos += 1;
            parse_sequence(chars, pos, true, depth + 1)
        }
        '\\' => {
            *pos += 1;
            parse_command(chars, pos, depth + 1)
        }
        _ => {
            *pos += 1;
            if ch == '*' {
                "∗".to_string()
            } else {
                ch.to_string()
            }
        }
    }
}

fn parse_optional_bracket_arg(chars: &[char], pos: &mut usize, depth: usize) -> Option<String> {
    let saved = *pos;
    skip_ws(chars, pos);
    if chars.get(*pos) != Some(&'[') {
        *pos = saved;
        return None;
    }
    *pos += 1;
    let mut inner = Vec::new();
    let mut brace_depth = 0usize;
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == '{' {
            brace_depth += 1;
        } else if ch == '}' {
            brace_depth = brace_depth.saturating_sub(1);
        } else if ch == ']' && brace_depth == 0 {
            *pos += 1;
            let mut inner_pos = 0;
            return Some(parse_sequence(&inner, &mut inner_pos, false, depth + 1));
        }
        inner.push(ch);
        *pos += 1;
    }
    // Unclosed `[`: backtrack so nothing is dropped.
    *pos = saved;
    None
}

fn parse_command(chars: &[char], pos: &mut usize, depth: usize) -> String {
    let Some(&first) = chars.get(*pos) else {
        return String::new();
    };

    if !first.is_ascii_alphabetic() {
        *pos += 1;
        return match first {
            '{' => "{".into(),
            '}' => "}".into(),
            '%' => "%".into(),
            '$' => "$".into(),
            '_' => "_".into(),
            '&' => "&".into(),
            '#' => "#".into(),
            '|' => "‖".into(),
            '\\' => "; ".into(),
            ',' | ';' | ':' | ' ' => " ".into(),
            '!' => String::new(),
            other => other.to_string(),
        };
    }

    let start = *pos;
    while *pos < chars.len() && chars[*pos].is_ascii_alphabetic() {
        *pos += 1;
    }
    let cmd: String = chars[start..*pos].iter().collect();

    match cmd.as_str() {
        "frac" | "dfrac" | "tfrac" | "cfrac" => {
            let num = normalize_inline_spaces(&parse_arg(chars, pos, depth + 1));
            let den = normalize_inline_spaces(&parse_arg(chars, pos, depth + 1));
            format!("({num})/({den})")
        }
        "sqrt" => {
            let idx = parse_optional_bracket_arg(chars, pos, depth + 1);
            let rad = normalize_inline_spaces(&parse_arg(chars, pos, depth + 1));
            if let Some(n) = idx {
                let n = normalize_inline_spaces(&n);
                format!("{}√({rad})", format_superscript(&n))
            } else {
                format!("√({rad})")
            }
        }
        "binom" | "dbinom" | "tbinom" => {
            let n = normalize_inline_spaces(&parse_arg(chars, pos, depth + 1));
            let k = normalize_inline_spaces(&parse_arg(chars, pos, depth + 1));
            format!("C({n}, {k})")
        }
        "mathbb" => apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Bb),
        "mathcal" => apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Cal),
        "mathscr" => apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Scr),
        "mathfrak" => apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Frak),
        "mathbf" | "bm" | "boldsymbol" => {
            apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Bf)
        }
        "mathsf" => apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Sf),
        "mathtt" => apply_text_style(&parse_arg(chars, pos, depth + 1), TextStyle::Tt),
        "mathrm" | "text" | "textrm" | "textit" | "textbf" | "operatorname" | "mathit" => {
            parse_arg(chars, pos, depth + 1)
        }
        "hat" | "widehat" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0302}'),
        "bar" | "overline" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0304}'),
        "tilde" | "widetilde" => {
            apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0303}')
        }
        "vec" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{20D7}'),
        "dot" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0307}'),
        "ddot" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0308}'),
        "acute" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0301}'),
        "grave" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0300}'),
        "check" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{030C}'),
        "breve" => apply_combining_accent(&parse_arg(chars, pos, depth + 1), '\u{0306}'),
        "underline" => parse_arg(chars, pos, depth + 1),
        "left" | "right" => {
            skip_ws(chars, pos);
            // `\left.` / `\right.` are invisible null delimiters in TeX.
            if chars.get(*pos) == Some(&'.') {
                *pos += 1;
            }
            String::new()
        }
        "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl" | "biggr"
        | "Biggl" | "Biggr" | "displaystyle" | "textstyle" | "scriptstyle"
        | "scriptscriptstyle" | "limits" | "nolimits" => String::new(),
        "quad" => " ".into(),
        "qquad" => "  ".into(),
        "not" => {
            skip_ws(chars, pos);
            let next = parse_arg(chars, pos, depth + 1);
            negate_symbol(&next)
        }
        _ => lookup_inline_symbol(&cmd).unwrap_or(cmd),
    }
}

fn apply_text_style(input: &str, style: TextStyle) -> String {
    input
        .chars()
        .map(|ch| latex_rust::styled_char(ch, style))
        .collect()
}

fn apply_combining_accent(base: &str, accent: char) -> String {
    let trimmed = base.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(trimmed.len() + accent.len_utf8());
    out.push(first);
    out.push(accent);
    out.extend(chars);
    out
}

fn negate_symbol(sym: &str) -> String {
    match sym.trim() {
        "=" => "≠".into(),
        "∈" => "∉".into(),
        "⊂" => "⊄".into(),
        "⊆" => "⊈".into(),
        "≡" => "≢".into(),
        "≈" => "≉".into(),
        "∼" => "≁".into(),
        "≤" => "≰".into(),
        "≥" => "≱".into(),
        "<" => "≮".into(),
        ">" => "≯".into(),
        other => format!("¬{other}"),
    }
}

fn lookup_inline_symbol(cmd: &str) -> Option<String> {
    if let Some(s) = curated_symbol(cmd) {
        return Some(s.to_string());
    }

    // Reuse latex-rust's symbol catalog for exact bare commands.
    let mut query = String::with_capacity(cmd.len() + 1);
    query.push('\\');
    query.push_str(cmd);
    let entry = latex_rust::lookup(&query)?;
    if entry.latex == query && matches!(entry.kind, SymbolKind::Symbol | SymbolKind::Operator) {
        return Some(entry.glyph.to_string());
    }
    None
}

fn curated_symbol(cmd: &str) -> Option<&'static str> {
    match cmd {
        // Common short aliases and delimiters
        "le" => Some("≤"),
        "ge" => Some("≥"),
        "ne" => Some("≠"),
        "dots" => Some("…"),
        "langle" => Some("⟨"),
        "rangle" => Some("⟩"),
        "lvert" | "rvert" | "vert" => Some("|"),
        "lVert" | "rVert" | "Vert" => Some("‖"),
        "lceil" => Some("⌈"),
        "rceil" => Some("⌉"),
        "lfloor" => Some("⌊"),
        "rfloor" => Some("⌋"),
        "mid" => Some("∣"),
        "colon" => Some(":"),
        "ast" => Some("∗"),
        "star" => Some("⋆"),
        "circ" => Some("∘"),
        "bullet" => Some("•"),
        "bmod" | "mod" => Some("mod"),
        "prime" => Some("′"),
        "ell" => Some("ℓ"),
        "Re" => Some("ℜ"),
        "Im" => Some("ℑ"),
        "hbar" => Some("ℏ"),
        "wp" => Some("℘"),
        "aleph" => Some("ℵ"),
        "propto" => Some("∝"),
        "perp" => Some("⊥"),
        "parallel" => Some("∥"),
        "angle" => Some("∠"),
        "triangle" => Some("△"),
        "therefore" => Some("∴"),
        "because" => Some("∵"),
        "top" => Some("⊤"),
        "bot" => Some("⊥"),
        "vdash" => Some("⊢"),
        "models" => Some("⊨"),
        "subseteq" => Some("⊆"),
        "supseteq" => Some("⊇"),
        "supset" => Some("⊃"),
        "ni" => Some("∋"),
        "mapsto" => Some("↦"),
        "longrightarrow" => Some("⟶"),
        "longleftarrow" => Some("⟵"),
        "Longrightarrow" => Some("⟹"),
        "Longleftarrow" => Some("⟸"),
        "longleftrightarrow" => Some("⟷"),
        "Longleftrightarrow" => Some("⟺"),
        "Leftarrow" => Some("⇐"),
        "Leftrightarrow" => Some("⇔"),
        "uparrow" => Some("↑"),
        "downarrow" => Some("↓"),
        "Uparrow" => Some("⇑"),
        "Downarrow" => Some("⇓"),
        // Named mathematical functions
        "sin" => Some("sin"),
        "cos" => Some("cos"),
        "tan" => Some("tan"),
        "cot" => Some("cot"),
        "sec" => Some("sec"),
        "csc" => Some("csc"),
        "arcsin" => Some("arcsin"),
        "arccos" => Some("arccos"),
        "arctan" => Some("arctan"),
        "sinh" => Some("sinh"),
        "cosh" => Some("cosh"),
        "tanh" => Some("tanh"),
        "log" => Some("log"),
        "ln" => Some("ln"),
        "exp" => Some("exp"),
        "lim" => Some("lim"),
        "limsup" => Some("lim sup"),
        "liminf" => Some("lim inf"),
        "max" => Some("max"),
        "min" => Some("min"),
        "sup" => Some("sup"),
        "inf" => Some("inf"),
        "det" => Some("det"),
        "dim" => Some("dim"),
        "ker" => Some("ker"),
        "deg" => Some("deg"),
        "gcd" => Some("gcd"),
        "hom" => Some("hom"),
        "arg" => Some("arg"),
        "Pr" => Some("Pr"),
        _ => None,
    }
}

fn format_superscript(raw: &str) -> String {
    let trimmed = normalize_inline_spaces(raw);
    if trimmed.is_empty() {
        return String::new();
    }
    let mut mapped = String::with_capacity(trimmed.len() * 2);
    for ch in trimmed.chars() {
        if ch == ' ' {
            mapped.push(' ');
        } else if let Some(sup) = to_superscript_char(ch) {
            mapped.push(sup);
        } else {
            return if trimmed.chars().count() == 1 {
                format!("^{trimmed}")
            } else {
                format!("^({trimmed})")
            };
        }
    }
    mapped
}

fn format_subscript(raw: &str) -> String {
    let trimmed = normalize_inline_spaces(raw);
    if trimmed.is_empty() {
        return String::new();
    }
    let mut mapped = String::with_capacity(trimmed.len() * 2);
    for ch in trimmed.chars() {
        if ch == ' ' {
            mapped.push(' ');
        } else if let Some(sub) = to_subscript_char(ch) {
            mapped.push(sub);
        } else {
            return if trimmed.chars().count() == 1 {
                format!("_{trimmed}")
            } else {
                format!("_({trimmed})")
            };
        }
    }
    mapped
}

fn to_superscript_char(ch: char) -> Option<char> {
    match ch {
        '0' => Some('⁰'),
        '1' => Some('¹'),
        '2' => Some('²'),
        '3' => Some('³'),
        '4' => Some('⁴'),
        '5' => Some('⁵'),
        '6' => Some('⁶'),
        '7' => Some('⁷'),
        '8' => Some('⁸'),
        '9' => Some('⁹'),
        '+' => Some('⁺'),
        '-' | '−' => Some('⁻'),
        '=' => Some('⁼'),
        '(' => Some('⁽'),
        ')' => Some('⁾'),
        'a' => Some('ᵃ'),
        'b' => Some('ᵇ'),
        'c' => Some('ᶜ'),
        'd' => Some('ᵈ'),
        'e' => Some('ᵉ'),
        'f' => Some('ᶠ'),
        'g' => Some('ᵍ'),
        'h' => Some('ʰ'),
        'i' => Some('ⁱ'),
        'j' => Some('ʲ'),
        'k' => Some('ᵏ'),
        'l' => Some('ˡ'),
        'm' => Some('ᵐ'),
        'n' => Some('ⁿ'),
        'o' => Some('ᵒ'),
        'p' => Some('ᵖ'),
        'r' => Some('ʳ'),
        's' => Some('ˢ'),
        't' => Some('ᵗ'),
        'u' => Some('ᵘ'),
        'v' => Some('ᵛ'),
        'w' => Some('ʷ'),
        'x' => Some('ˣ'),
        'y' => Some('ʸ'),
        'z' => Some('ᶻ'),
        'A' => Some('ᴬ'),
        'B' => Some('ᴮ'),
        'D' => Some('ᴰ'),
        'E' => Some('ᴱ'),
        'G' => Some('ᴳ'),
        'H' => Some('ᴴ'),
        'I' => Some('ᴵ'),
        'J' => Some('ᴶ'),
        'K' => Some('ᴷ'),
        'L' => Some('ᴸ'),
        'M' => Some('ᴹ'),
        'N' => Some('ᴺ'),
        'O' => Some('ᴼ'),
        'P' => Some('ᴾ'),
        'R' => Some('ᴿ'),
        'T' => Some('ᵀ'),
        'U' => Some('ᵁ'),
        'V' => Some('ⱽ'),
        'W' => Some('ᵂ'),
        'β' => Some('ᵝ'),
        'γ' => Some('ᵞ'),
        'δ' => Some('ᵟ'),
        'θ' => Some('ᶿ'),
        'ι' => Some('ᶥ'),
        'φ' | 'ϕ' => Some('ᵠ'),
        'χ' => Some('ᵡ'),
        _ => None,
    }
}

fn to_subscript_char(ch: char) -> Option<char> {
    match ch {
        '0' => Some('₀'),
        '1' => Some('₁'),
        '2' => Some('₂'),
        '3' => Some('₃'),
        '4' => Some('₄'),
        '5' => Some('₅'),
        '6' => Some('₆'),
        '7' => Some('₇'),
        '8' => Some('₈'),
        '9' => Some('₉'),
        '+' => Some('₊'),
        '-' | '−' => Some('₋'),
        '=' => Some('₌'),
        '(' => Some('₍'),
        ')' => Some('₎'),
        'a' => Some('ₐ'),
        'e' => Some('ₑ'),
        'h' => Some('ₕ'),
        'i' => Some('ᵢ'),
        'j' => Some('ⱼ'),
        'k' => Some('ₖ'),
        'l' => Some('ₗ'),
        'm' => Some('ₘ'),
        'n' => Some('ₙ'),
        'o' => Some('ₒ'),
        'p' => Some('ₚ'),
        'r' => Some('ᵣ'),
        's' => Some('ₛ'),
        't' => Some('ₜ'),
        'u' => Some('ᵤ'),
        'v' => Some('ᵥ'),
        'x' => Some('ₓ'),
        'β' => Some('ᵦ'),
        'γ' => Some('ᵧ'),
        'ρ' => Some('ᵨ'),
        'φ' | 'ϕ' => Some('ᵩ'),
        'χ' => Some('ᵪ'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- split_display_math ----

    #[test]
    fn splits_multiline_double_dollar_and_bracket_display_math() {
        let body = "Intro paragraph.\n\n$$\n\\frac{a}{b}\n$$\n\nMiddle \\[x^2 + y^2\\] outro.";
        let segments = split_display_math(body);
        assert_eq!(
            segments,
            vec![
                MathSegment::Markdown("Intro paragraph.\n\n".into()),
                MathSegment::Display(r"\frac{a}{b}".into()),
                MathSegment::Markdown("\n\nMiddle ".into()),
                MathSegment::Display("x^2 + y^2".into()),
                MathSegment::Markdown(" outro.".into()),
            ]
        );
    }

    #[test]
    fn ignores_display_delimiters_in_code_fences_and_inline_code() {
        let body = concat!(
            "Inline `$$not math$$` and ``\\[also not\\]``.\n\n",
            "```tex\n",
            "$$\n\\frac{1}{2}\n$$\n",
            "\\[x\\]\n",
            "```\n\n",
            "~~~\n$$tilde fence$$\n~~~\n\n",
            "$$real$$\n",
        );
        let segments = split_display_math(body);
        assert_eq!(segments.len(), 2);
        match &segments[0] {
            MathSegment::Markdown(md) => {
                assert!(md.contains("`$$not math$$`"));
                assert!(md.contains("\\frac{1}{2}"));
                assert!(md.contains("$$tilde fence$$"));
            }
            other => panic!("expected Markdown, got {other:?}"),
        }
        assert_eq!(segments[1], MathSegment::Display("real".into()));
    }

    #[test]
    fn ignores_escaped_dollar_in_split() {
        let escaped_only = r"Costs \$5 and \$$not display\$$";
        assert_eq!(
            split_display_math(escaped_only),
            vec![MathSegment::Markdown(escaped_only.into())]
        );

        let escaped_backslash_before_display = r"Prefix \$5 and \\$$real$$";
        assert_eq!(
            split_display_math(escaped_backslash_before_display),
            vec![
                MathSegment::Markdown(r"Prefix \$5 and \\".into()),
                MathSegment::Display("real".into()),
            ]
        );

        let escaped_inside_display = r"Before $$a + \$5$$ after";
        assert_eq!(
            split_display_math(escaped_inside_display),
            vec![
                MathSegment::Markdown("Before ".into()),
                MathSegment::Display(r"a + \$5".into()),
                MathSegment::Markdown(" after".into()),
            ]
        );
    }

    #[test]
    fn keeps_unclosed_display_delimiter_as_markdown() {
        let body = "Unclosed $$x + 1";
        assert_eq!(
            split_display_math(body),
            vec![MathSegment::Markdown(body.into())]
        );
    }

    // ---- inline_math_to_unicode ----

    #[test]
    fn converts_inline_sub_superscripts_greek_and_operators() {
        assert_eq!(
            inline_math_to_unicode(r"We have $x^2 + \alpha_i \oplus k$ here."),
            "We have *x² + αᵢ ⊕ k* here."
        );
        assert_eq!(
            inline_math_to_unicode(r"And \(\forall x \in \mathbb{R}, x \le \infty\)."),
            "And *∀ x ∈ ℝ, x ≤ ∞*."
        );
    }

    #[test]
    fn converts_inline_fallbacks_without_panicking() {
        assert_eq!(
            inline_math_to_unicode(r"Ratio $\frac{a}{b}$ and root $\sqrt{x^2 + 1}$."),
            "Ratio *(a)/(b)* and root *√(x² + 1)*."
        );
        assert_eq!(
            inline_math_to_unicode(r"Cube root $\sqrt[3]{x}$, product $a * b$, vector $\vec{v}$."),
            "Cube root *³√(x)*, product *a ∗ b*, vector *v\u{20D7}*."
        );
        // Malformed / deeply nested input must never panic.
        let deep = format!("${}x{}$", "{".repeat(120), "}".repeat(120));
        let rendered = inline_math_to_unicode(&deep);
        assert!(rendered.starts_with('*') && rendered.ends_with('*'));
        let unclosed = inline_math_to_unicode(r"$\frac{a$ and $\unknowncmd{x}$");
        assert!(!unclosed.is_empty());
    }

    #[test]
    fn leaves_currency_escaped_dollars_and_code_untouched() {
        assert_eq!(
            inline_math_to_unicode("It costs $5 and $10, or $5-$10, or $ 5 and $ 10."),
            "It costs $5 and $10, or $5-$10, or $ 5 and $ 10."
        );
        assert_eq!(
            inline_math_to_unicode("Costs $5 for $x^2$."),
            "Costs $5 for *x²*."
        );
        assert_eq!(
            inline_math_to_unicode(r"Escaped \$x^2\$ and code `$x^2$` stay literal."),
            r"Escaped \$x^2\$ and code `$x^2$` stay literal."
        );
        let fenced = "```\n$x^2$\n```\n$x^2$";
        assert_eq!(inline_math_to_unicode(fenced), "```\n$x^2$\n```\n*x²*");
    }

    // ---- render_display_math_svg ----

    #[test]
    fn renders_display_math_svg_with_path_outlines_and_px_dimensions() {
        let opts = MathSvgOptions {
            font_size_px: 20.0,
            color_rgb: 0x1a2b3c,
        };

        for tex in [r"\frac{a}{b}", r"\sum_{i=0}^{n} x_i", r"\sqrt{x^2+1}"] {
            let bytes = render_display_math_svg(tex, &opts)
                .unwrap_or_else(|err| panic!("failed to render `{tex}`: {err}"));
            let svg = String::from_utf8(bytes).expect("valid UTF-8 SVG");

            assert!(svg.contains("<svg "), "missing <svg> for `{tex}`:\n{svg}");
            assert!(svg.contains("<path"), "missing <path> for `{tex}`:\n{svg}");
            assert!(
                !svg.contains("<text"),
                "SVG must not contain <text> for `{tex}`:\n{svg}"
            );
            assert!(
                svg.contains("#1a2b3c"),
                "SVG missing configured color for `{tex}`:\n{svg}"
            );
            assert!(
                svg.contains("px\" height=\"") && svg.contains("px\" viewBox=\""),
                "SVG missing explicit px width/height for `{tex}`:\n{svg}"
            );
        }
    }

    #[test]
    fn rejects_empty_or_invalid_render_inputs() {
        let opts = MathSvgOptions {
            font_size_px: 18.0,
            color_rgb: 0x000000,
        };
        assert!(render_display_math_svg("   ", &opts).is_err());
        assert!(
            render_display_math_svg(
                "x",
                &MathSvgOptions {
                    font_size_px: 0.0,
                    color_rgb: 0,
                }
            )
            .is_err()
        );
    }
}
