//! Remembers the `skip` hints of the SimpleStats API (a referer it identified as referrer spam,
//! ...), so later visitors with that value cost neither a queue job nor an API call. Unknown
//! types are ignored, the API may add more later. Fail-open both ways: a broken cache never
//! blocks tracking or the host app.

use laravel::time::ToSpan;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) const CACHE_PREFIX: &str = "simplestats:skip:";

const SUPPORTED_TYPES: [&str; 1] = ["referer"];

const MAX_TTL: i64 = 604_800;

/// Stores every valid hint of the response's `skip` list.
pub(crate) async fn remember(rules: Option<&Value>) {
    let Some(Value::Array(rules)) = rules else {
        return;
    };

    for rule in rules {
        let Some((kind, value, ttl)) = parse(rule) else {
            continue;
        };

        let _ = laravel::cache::put(&key(kind, value), true, ttl.min(MAX_TTL).seconds()).await;
    }
}

/// Whether a hint covers `value`. A referer also matches a hint for one of its parent domains.
pub(crate) async fn should_skip(kind: &str, value: Option<&str>) -> bool {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return false;
    };

    for candidate in candidates(kind, &value.to_lowercase()) {
        if laravel::cache::has(&key(kind, &candidate)).await.unwrap_or(false) {
            return true;
        }
    }

    false
}

fn parse(rule: &Value) -> Option<(&str, &str, i64)> {
    let kind = rule.get("type")?.as_str()?;
    let value = rule.get("value")?.as_str().filter(|value| !value.is_empty())?;
    let ttl = match rule.get("ttl")? {
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|ttl| ttl as i64)),
        Value::String(text) => text.trim().parse::<f64>().ok().map(|ttl| ttl as i64),
        _ => None,
    }
    .filter(|ttl| *ttl > 0)?;

    SUPPORTED_TYPES.contains(&kind).then_some((kind, value, ttl))
}

fn candidates(kind: &str, value: &str) -> Vec<String> {
    if kind != "referer" {
        return vec![value.to_owned()];
    }

    let labels: Vec<&str> = value.split('.').collect();

    (0..labels.len().saturating_sub(1))
        .map(|start| labels[start..].join("."))
        .collect()
}

fn key(kind: &str, value: &str) -> String {
    let digest = Sha256::digest(value.to_lowercase().as_bytes());
    let hex: String = digest[..16].iter().map(|byte| format!("{byte:02x}")).collect();

    format!("{CACHE_PREFIX}{kind}:{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_referer_and_its_parent_domains() {
        assert_eq!(
            candidates("referer", "a.shop.spam.example"),
            ["a.shop.spam.example", "shop.spam.example", "spam.example"]
        );
        assert_eq!(candidates("referer", "localhost"), Vec::<String>::new());
    }

    #[test]
    fn rejects_unknown_types_and_malformed_hints() {
        let invalid = [
            serde_json::json!({"type": "ip", "value": "1.2.3.4", "ttl": 60}),
            serde_json::json!({"type": "referer", "value": "spam.example"}),
            serde_json::json!({"type": "referer", "value": "spam.example", "ttl": 0}),
            serde_json::json!({"type": "referer", "value": "", "ttl": 60}),
            serde_json::json!("referer"),
        ];

        for rule in &invalid {
            assert!(parse(rule).is_none(), "{rule}");
        }

        assert_eq!(
            parse(&serde_json::json!({"type": "referer", "value": "spam.example", "ttl": "60"})),
            Some(("referer", "spam.example", 60))
        );
    }
}
