//! Host comparison for referers and own domains, as php-client `Rules\Host`.

/// Reduces a url, host or source value to its bare, lowercased host without a leading `www.`.
/// Subdomains are kept. Returns an empty string when no host can be derived.
pub fn extract(value: Option<&str>) -> String {
    let Some(value) = value.filter(|value| !value.is_empty() && *value != "0") else {
        return String::new();
    };

    let host = parse_host(value).to_lowercase();

    match host.strip_prefix("www.") {
        Some(bare) => bare.to_owned(),
        None => host,
    }
}

/// Only the exact host counts as own: a subdomain (`docs.my-app.com`) may be a separate property
/// whose traffic to the app is a legitimate referer.
pub fn is_own<S: AsRef<str>>(value: Option<&str>, own_domains: impl IntoIterator<Item = S>) -> bool {
    let host = extract(value);

    if host.is_empty() {
        return false;
    }

    own_domains
        .into_iter()
        .any(|domain| extract(Some(domain.as_ref())) == host)
}

// Mirrors PHP's parse_url(PHP_URL_HOST) with the `https://` retry for scheme-less values...
fn parse_host(value: &str) -> &str {
    let rest = match value.find("://") {
        Some(index) if is_scheme(&value[..index]) => &value[index + 3..],
        _ => value.strip_prefix("//").unwrap_or(value),
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_and_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);

    if let Some(bracketed) = host_and_port.strip_prefix('[') {
        return bracketed.split_once(']').map_or("", |(host, _)| host);
    }

    host_and_port.split(':').next().unwrap_or_default()
}

fn is_scheme(candidate: &str) -> bool {
    candidate
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && candidate
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '+' | '-' | '.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_a_value_to_its_bare_lowercased_host() {
        let cases: [(Option<&str>, &str); 10] = [
            (Some("https://www.Example.com/path?x=1"), "example.com"),
            (Some("example.com"), "example.com"),
            (Some("WWW.example.com"), "example.com"),
            (Some("https://docs.example.com"), "docs.example.com"),
            (Some("https://app.www.example.com"), "app.www.example.com"),
            (Some("http://localhost:8000/x"), "localhost"),
            (Some("https://MÜNCHEN.de"), "münchen.de"),
            (Some(""), ""),
            (Some("0"), ""),
            (None, ""),
        ];

        for (value, expected) in cases {
            assert_eq!(extract(value), expected, "{value:?}");
        }
    }

    #[test]
    fn treats_only_the_exact_own_host_as_own() {
        assert!(is_own(Some("https://example.com/a"), ["https://example.com"]));
        assert!(is_own(Some("www.example.com"), ["https://example.com"]));
        assert!(is_own(
            Some("https://shop.example.org"),
            ["https://example.com", "shop.example.org"]
        ));
        assert!(!is_own(Some("https://docs.example.com"), ["https://example.com"]));
        assert!(!is_own(Some("https://notexample.com"), ["https://example.com"]));
        assert!(!is_own(Some("https://example.com"), [""]));
        assert!(!is_own(Some(""), ["https://example.com"]));
        assert!(!is_own(Some("https://example.com"), Vec::<String>::new()));
    }
}
