//! The header and status based rules that decide whether a request is a page view a person
//! actually saw, as php-client `Rules\PageView`. Framework specific signals (Inertia, htmx, ...)
//! are left to the caller.

use laravel::http::HeaderMap;

/// Read access to request headers by lowercase name. Only the first value of a header is read.
pub trait Headers {
    fn header(&self, name: &str) -> Option<&str>;
}

impl Headers for HeaderMap {
    fn header(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(|value| value.to_str().ok())
    }
}

impl Headers for [(&str, &str)] {
    fn header(&self, name: &str) -> Option<&str> {
        self.iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| *value)
    }
}

impl<const N: usize> Headers for [(&str, &str); N] {
    fn header(&self, name: &str) -> Option<&str> {
        self.as_slice().header(name)
    }
}

/// The full rule for a plain page request, for callers that only see headers and status.
pub fn qualifies(method: &str, status: u16, content_type: Option<&str>, headers: &(impl Headers + ?Sized)) -> bool {
    method.eq_ignore_ascii_case("GET")
        && !is_speculative(headers)
        && is_document_request(headers)
        && is_page_response(status, content_type)
}

/// Browsers speculatively prefetch or prerender pages the visitor may never see.
pub fn is_speculative(headers: &(impl Headers + ?Sized)) -> bool {
    let sec_purpose = headers.header("sec-purpose").unwrap_or_default();

    sec_purpose.contains("prefetch")
        || sec_purpose.contains("prerender")
        || headers.header("purpose") == Some("prefetch")
        || headers.header("x-moz") == Some("prefetch")
}

/// Browsers without Sec-Fetch headers (old ones, plain http clients) are judged by what they
/// accept.
pub fn is_document_request(headers: &(impl Headers + ?Sized)) -> bool {
    if let Some(dest) = headers.header("sec-fetch-dest") {
        return dest == "document";
    }

    headers.header("x-requested-with") != Some("XMLHttpRequest")
        && headers.header("accept").unwrap_or_default().contains("text/html")
}

/// Chromium sends Sec-Fetch headers with every request since v76, so a modern Chrome user agent
/// without them is a script with a faked user agent. Safari and Firefox are not checked, their
/// Sec-Fetch support arrived late and is less consistent.
pub fn has_inconsistent_browser_headers(user_agent: Option<&str>, headers: &(impl Headers + ?Sized)) -> bool {
    chrome_major_version(user_agent.unwrap_or_default()).is_some_and(|version| version >= 80)
        && headers.header("sec-fetch-mode").is_none()
}

/// A 304 makes the browser show its cached copy and may carry no Content-Type.
pub fn is_page_response(status: u16, content_type: Option<&str>) -> bool {
    if status == 304 {
        return content_type.is_none_or(str::is_empty) || is_html(content_type);
    }

    is_successful_status(status) && is_html(content_type)
}

pub fn is_successful_status(status: u16) -> bool {
    (200..=299).contains(&status) && status != 204 && status != 205
}

pub fn is_html(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|content_type| content_type.to_lowercase().starts_with("text/html"))
}

// The first `Chrome/<digits>` match, as the PHP regex `/Chrome\/(\d+)/` reads it...
fn chrome_major_version(user_agent: &str) -> Option<u64> {
    user_agent.match_indices("Chrome/").find_map(|(index, token)| {
        let digits: String = user_agent[index + token.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();

        digits.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROWSER: [(&str, &str); 3] = [
        ("sec-fetch-dest", "document"),
        ("sec-fetch-mode", "navigate"),
        ("accept", "text/html"),
    ];

    /// Name, method, status, content type and the headers that differ from a browser's.
    type Case<'a> = (&'a str, &'a str, u16, Option<&'a str>, &'a [(&'a str, &'a str)]);

    fn browser_with<'a>(overrides: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        let mut headers: Vec<(&str, &str)> = overrides.to_vec();
        headers.extend(
            BROWSER
                .iter()
                .filter(|(name, _)| !overrides.iter().any(|(key, _)| key == name)),
        );
        headers
    }

    #[test]
    fn counts_a_browser_navigation_to_an_html_page() {
        assert!(qualifies("GET", 200, Some("text/html; charset=UTF-8"), &BROWSER));
        assert!(qualifies("get", 200, Some("TEXT/HTML"), &BROWSER));
    }

    #[test]
    fn does_not_count_requests_that_are_no_page_view() {
        let cases: [Case; 12] = [
            ("post", "POST", 200, Some("text/html"), &[]),
            ("json", "GET", 200, Some("application/json"), &[]),
            ("not found", "GET", 404, Some("text/html"), &[]),
            ("redirect", "GET", 302, Some("text/html"), &[]),
            ("no content", "GET", 204, Some("text/html"), &[]),
            ("reset content", "GET", 205, Some("text/html"), &[]),
            (
                "image request",
                "GET",
                200,
                Some("text/html"),
                &[("sec-fetch-dest", "image")],
            ),
            (
                "fetch request",
                "GET",
                200,
                Some("text/html"),
                &[("sec-fetch-dest", "empty")],
            ),
            (
                "speculation rules prefetch",
                "GET",
                200,
                Some("text/html"),
                &[("sec-purpose", "prefetch;prerender")],
            ),
            (
                "legacy prefetch",
                "GET",
                200,
                Some("text/html"),
                &[("purpose", "prefetch")],
            ),
            (
                "firefox prefetch",
                "GET",
                200,
                Some("text/html"),
                &[("x-moz", "prefetch")],
            ),
            ("304 with a non html type", "GET", 304, Some("application/json"), &[]),
        ];

        for (name, method, status, content_type, headers) in cases {
            let headers = browser_with(headers);
            assert!(!qualifies(method, status, content_type, headers.as_slice()), "{name}");
        }
    }

    #[test]
    fn counts_a_not_modified_response_without_or_with_an_html_content_type() {
        assert!(qualifies("GET", 304, None, &BROWSER));
        assert!(qualifies("GET", 304, Some(""), &BROWSER));
        assert!(qualifies("GET", 304, Some("text/html"), &BROWSER));
    }

    #[test]
    fn judges_browsers_without_sec_fetch_headers_by_what_they_accept() {
        assert!(is_document_request(&[("accept", "text/html,application/xhtml+xml")]));
        assert!(!is_document_request(&[
            ("accept", "text/html"),
            ("x-requested-with", "XMLHttpRequest")
        ]));
        assert!(!is_document_request(&[("accept", "*/*")]));
        assert!(!is_document_request(&[] as &[(&str, &str)]));
    }

    #[test]
    fn reads_header_maps() {
        let mut headers = HeaderMap::new();
        headers.insert("Sec-Purpose", "prefetch".parse().unwrap());
        headers.append("sec-fetch-dest", "document".parse().unwrap());
        headers.append("sec-fetch-dest", "image".parse().unwrap());

        assert!(is_speculative(&headers));
        assert!(is_document_request(&headers));
    }

    #[test]
    fn flags_a_modern_chrome_user_agent_without_sec_fetch_mode() {
        let chrome = "Mozilla/5.0 Chrome/120.0.0.0 Safari/537.36";
        let navigate: &[(&str, &str)] = &[("sec-fetch-mode", "navigate")];
        let none: &[(&str, &str)] = &[];

        assert!(has_inconsistent_browser_headers(Some(chrome), none));
        assert!(!has_inconsistent_browser_headers(Some(chrome), navigate));
        assert!(!has_inconsistent_browser_headers(
            Some("Mozilla/5.0 Chrome/79.0 Safari/537.36"),
            none
        ));
        assert!(!has_inconsistent_browser_headers(
            Some("Mozilla/5.0 (Macintosh) Version/17.0 Safari/605.1.15"),
            none
        ));
        assert!(!has_inconsistent_browser_headers(
            Some("Mozilla/5.0 Gecko/20100101 Firefox/120.0"),
            none
        ));
    }
}
