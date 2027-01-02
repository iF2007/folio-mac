use std::borrow::Cow;

pub mod db;
pub mod engine_config;
pub mod env_paths;
pub mod http;
pub mod ocr_engine;
pub mod presets;
pub mod protocol_util;
pub mod secrets;
pub mod setup;
pub mod types;
pub mod updater;

/// Parse leading ASCII decimal digits from a version component (e.g. `"14rc1"` -> `Some(14)`).
pub(crate) fn parse_leading_u32(part: &str) -> Option<u32> {
    let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}

/// Decode a single HTML/XML entity starting immediately after `'&'`.
///
/// Returns `Some((decoded_char, consumed_bytes_including_semicolon))` when valid.
/// Scans at most 16 bytes so an unclosed `'&'` stays O(1).
#[inline]
pub fn decode_entity_at(after_amp: &str) -> Option<(char, usize)> {
    let bytes = after_amp.as_bytes();
    let max_len = bytes.len().min(16);
    let mut semi = 0;
    while semi < max_len {
        let b = bytes[semi];
        if b == b';' {
            break;
        }
        if b == b'&' || b.is_ascii_whitespace() {
            return None;
        }
        semi += 1;
    }
    if semi == 0 || semi >= max_len || bytes[semi] != b';' {
        return None;
    }
    let ent = &after_amp[..semi];
    let ch = match ent {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16)
            .ok()
            .and_then(char::from_u32),
        _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }?;
    Some((ch, semi + 1))
}

/// Shared HTML/XML entity decoder with a zero-allocation fast path when no `'&'` is present.
pub fn decode_html_entities(input: &str) -> Cow<'_, str> {
    let Some(first_amp) = input.as_bytes().iter().position(|&b| b == b'&') else {
        return Cow::Borrowed(input);
    };
    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..first_amp]);
    let mut rest = &input[first_amp..];
    while let Some(amp) = rest.as_bytes().iter().position(|&b| b == b'&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some((ch, consumed)) = decode_entity_at(after) {
            out.push(ch);
            rest = &after[consumed..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_html_entities_borrows_without_amp_and_decodes_named_numeric() {
        assert!(matches!(
            decode_html_entities("plain UTF-8 文本"),
            Cow::Borrowed("plain UTF-8 文本")
        ));
        assert_eq!(
            decode_html_entities(
                "a &lt; b &amp; c &gt; &quot;d&quot; &apos;e&#39;&nbsp;&#65;&#x42; &unterminated"
            ),
            "a < b & c > \"d\" 'e' AB &unterminated"
        );
    }
}
