/// Extracts and normalizes the `<title>...</title>` text from an HTML document.
///
/// Uses `to_ascii_lowercase()` so byte indices stay 1:1 with the original UTF-8
/// string (avoiding Unicode case-folding length mismatches), decodes common
/// named and numeric HTML entities, and collapses whitespace.
pub fn parse_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0;

    let title_start = loop {
        let rel = lower[search_from..].find("<title")?;
        let candidate = search_from + rel;
        let after_tag = &lower[candidate + "<title".len()..];
        let &next_byte = after_tag.as_bytes().first()?;
        if matches!(next_byte, b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/') {
            break candidate;
        }
        search_from = candidate + "<title".len();
    };

    let content_start = lower[title_start..].find('>')? + title_start + 1;
    let title_end = lower[content_start..].find("</title")? + content_start;

    let raw = html.get(content_start..title_end)?;
    let decoded = decode_html_entities(raw);
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");

    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];

        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..semi_idx];
            if let Some(decoded) = decode_single_entity(entity) {
                out.push_str(&decoded);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }

        out.push('&');
        rest = after_amp;
    }

    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".into()),
        "lt" => Some("<".into()),
        "gt" => Some(">".into()),
        "quot" => Some("\"".into()),
        "apos" => Some("'".into()),
        "nbsp" => Some(" ".into()),
        "mdash" => Some("\u{2014}".into()),
        "ndash" => Some("\u{2013}".into()),
        "rsquo" => Some("\u{2019}".into()),
        "lsquo" => Some("\u{2018}".into()),
        "hellip" => Some("\u{2026}".into()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            if code == 0 {
                return None;
            }
            char::from_u32(code).map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            if code == 0 {
                return None;
            }
            char::from_u32(code).map(|c| c.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_html_title;

    #[test]
    fn parses_mixed_case_title_with_attributes() {
        let html = r#"<html><head><TITLE lang="en">  Hello   World  </TITLE></head></html>"#;
        assert_eq!(parse_html_title(html).as_deref(), Some("Hello World"));
    }

    #[test]
    fn handles_unicode_chars_whose_lowercase_changes_byte_length() {
        // Turkish capital dotted I (\u{0130}) expands in Unicode `to_lowercase()`
        // which used to panic or mis-slice before `to_ascii_lowercase()`.
        let html = "<p>\u{0130}\u{0130}\u{0130}</p><title>\u{0130}stanbul Notes &amp; Ideas</title>";
        assert_eq!(
            parse_html_title(html).as_deref(),
            Some("\u{0130}stanbul Notes & Ideas")
        );
    }

    #[test]
    fn decodes_named_and_numeric_entities() {
        let html = "<title>A &lt; B &amp; &quot;C&quot; &#39;D&#x27; &#x2014; E</title>";
        assert_eq!(
            parse_html_title(html).as_deref(),
            Some("A < B & \"C\" 'D' \u{2014} E")
        );
    }

    #[test]
    fn returns_none_for_empty_or_missing_title() {
        assert_eq!(parse_html_title("<html><title>   \n\t </title></html>"), None);
        assert_eq!(parse_html_title("<html><body>No title</body></html>"), None);
    }
}
