//! Caps for the values the visitor controls (query, headers) and for custom properties, applied
//! before they are stored for the day or sent. The default session driver keeps the session in a
//! 4 KB cookie, so a crafted link with long tracking codes would otherwise break the visitor's
//! session (login, CSRF) for the day.

use serde_json::{Map, Value};

/// The backend stores tracking codes, referers and entry pages cut to 252 characters plus "...".
/// Cutting at 255 bytes keeps every ASCII value exactly as stored and bounds multibyte values.
pub(crate) const MAX_VALUE_BYTES: usize = 255;

/// The API rejects a payload with more properties.
pub(crate) const MAX_PROPERTIES: usize = 50;

/// The backend trims names and values and cuts them to this many characters.
pub(crate) const MAX_PROPERTY_LENGTH: usize = 252;

/// PHP's `trim()` characters, which the backend strips before cutting.
const PHP_WHITESPACE: [char; 6] = [' ', '\t', '\n', '\r', '\0', '\x0B'];

pub(crate) fn cap(value: String) -> String {
    if value.len() <= MAX_VALUE_BYTES {
        return value;
    }

    let mut end = MAX_VALUE_BYTES;
    while !value.is_char_boundary(end) {
        end -= 1;
    }

    value[..end].to_owned()
}

/// Drops what the backend would drop anyway (nested values, null), cuts names and strings the
/// way the backend does and keeps at most [`MAX_PROPERTIES`] entries.
pub(crate) fn cap_properties(properties: Map<String, Value>) -> Map<String, Value> {
    properties
        .into_iter()
        .filter_map(|(name, value)| {
            let value = match value {
                Value::String(text) => Value::String(cut_property(&text)),
                Value::Bool(_) | Value::Number(_) => value,
                Value::Null | Value::Array(_) | Value::Object(_) => return None,
            };

            Some((cut_property(&name), value))
        })
        .take(MAX_PROPERTIES)
        .collect()
}

/// `preferred` wins on name conflicts and keeps its place within the limit.
pub(crate) fn merge_properties(preferred: Map<String, Value>, other: Map<String, Value>) -> Map<String, Value> {
    let mut merged = cap_properties(preferred);

    for (name, value) in cap_properties(other) {
        if merged.len() >= MAX_PROPERTIES {
            break;
        }

        merged.entry(name).or_insert(value);
    }

    merged
}

// Only the leading whitespace goes: whatever trailing whitespace the cut leaves, the backend
// trims, so the stored value is the same as for the full string.
fn cut_property(text: &str) -> String {
    text.trim_start_matches(PHP_WHITESPACE)
        .chars()
        .take(MAX_PROPERTY_LENGTH)
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn cuts_values_at_a_character_boundary() {
        assert_eq!(cap("launch".to_owned()), "launch");
        assert_eq!(cap("a".repeat(300)).len(), MAX_VALUE_BYTES);

        let multibyte = cap("ä".repeat(200));
        assert!(multibyte.len() <= MAX_VALUE_BYTES);
        assert_eq!(multibyte.chars().count(), 127);
    }

    #[test]
    fn caps_properties_like_the_backend_stores_them() {
        let mut properties = Map::new();
        properties.insert("a_long".to_owned(), json!(format!("  {}", "x".repeat(400))));
        properties.insert("a_nested".to_owned(), json!({ "plan": "pro" }));
        properties.insert("a_null".to_owned(), Value::Null);
        properties.extend((0..60).map(|index| (format!("p{index:02}"), json!(index))));

        let capped = cap_properties(properties);

        assert_eq!(capped.len(), MAX_PROPERTIES);
        assert_eq!(capped["a_long"], json!("x".repeat(MAX_PROPERTY_LENGTH)));
        assert!(!capped.contains_key("a_nested") && !capped.contains_key("a_null"));
    }

    #[test]
    fn merges_with_the_preferred_properties_first() {
        let preferred: Map<String, Value> = (0..45).map(|index| (format!("user{index:02}"), json!(1))).collect();
        let mut other: Map<String, Value> = (0..10).map(|index| (format!("visitor{index}"), json!(2))).collect();
        other.insert("user00".to_owned(), json!("visitor value"));

        let merged = merge_properties(preferred, other);

        assert_eq!(merged.len(), MAX_PROPERTIES);
        assert_eq!(merged["user00"], json!(1));
        assert_eq!(merged.keys().filter(|name| name.starts_with("visitor")).count(), 5);
    }
}
