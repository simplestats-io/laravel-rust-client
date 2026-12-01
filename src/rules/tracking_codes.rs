//! The query parameters read per tracking code, as php-client `Rules\TrackingCodes`. The referer
//! is no tracking code: it comes from the Referer header, never from the query.

use std::collections::BTreeMap;

pub const DEFAULTS: &[(&str, &[&str])] = &[
    ("source", &["utm_source", "ref"]),
    ("medium", &["utm_medium", "adGroup", "adGroupId"]),
    ("campaign", &["utm_campaign"]),
    ("term", &["utm_term"]),
    ("content", &["utm_content"]),
];

/// The default aliases as an owned map, the shape of the `tracking_codes` config value.
pub fn defaults() -> BTreeMap<String, Vec<String>> {
    DEFAULTS
        .iter()
        .map(|(code, names)| {
            (
                (*code).to_owned(),
                names.iter().map(|name| (*name).to_owned()).collect(),
            )
        })
        .collect()
}

/// Resolves every code in `aliases` from `query`, the first non-empty alias wins. Codes without a
/// value map to `None`. `query` yields the request's decoded query pairs. As in PHP, a repeated
/// name keeps its last value, and array syntax (`utm_source[]=x`) never matches an alias.
pub fn resolve<K, V>(
    query: impl IntoIterator<Item = (K, V)>,
    aliases: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, Option<String>>
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    let values: BTreeMap<String, String> = query
        .into_iter()
        .map(|(name, value)| (name.as_ref().to_owned(), value.as_ref().to_owned()))
        .collect();

    aliases
        .iter()
        .map(|(code, names)| {
            let value = names
                .iter()
                .find_map(|name| values.get(name).filter(|value| !is_empty(value)).cloned());

            (code.clone(), value)
        })
        .collect()
}

// PHP's empty() is also true for "0", which the other clients rely on...
fn is_empty(value: &str) -> bool {
    value.is_empty() || value == "0"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(code, value)| ((*code).to_owned(), value.map(str::to_owned)))
            .collect()
    }

    #[test]
    fn takes_the_first_non_empty_alias_per_tracking_code() {
        let query = [
            ("utm_source", ""),
            ("ref", "newsletter"),
            ("adGroup", "brand"),
            ("adGroupId", "42"),
            ("utm_campaign", "bf"),
        ];

        assert_eq!(
            resolve(query, &defaults()),
            codes(&[
                ("campaign", Some("bf")),
                ("content", None),
                ("medium", Some("brand")),
                ("source", Some("newsletter")),
                ("term", None),
            ])
        );
    }

    #[test]
    fn never_reads_the_referer_from_the_query() {
        let resolved = resolve([("referer", "google.com"), ("referrer", "google.com")], &defaults());

        assert_eq!(resolved["source"], None);
    }

    #[test]
    fn ignores_empty_and_array_values() {
        let resolved = resolve(
            [("utm_source[]", "x"), ("ref", "0"), ("utm_medium", "cpc")],
            &defaults(),
        );

        assert_eq!(resolved["source"], None);
        assert_eq!(resolved["medium"].as_deref(), Some("cpc"));
    }

    #[test]
    fn keeps_the_last_value_of_a_repeated_name() {
        let resolved = resolve([("utm_source", "x"), ("utm_source", "y")], &defaults());

        assert_eq!(resolved["source"].as_deref(), Some("y"));
    }

    #[test]
    fn accepts_custom_aliases() {
        let aliases = BTreeMap::from([("source".to_owned(), vec!["src".to_owned()])]);

        assert_eq!(resolve([("src", "x")], &aliases), codes(&[("source", Some("x"))]));
    }
}
