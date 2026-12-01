//! Whether a request of an already tracked visitor is a page view, as laravel-client's
//! `PageViewQualifier`. The header and status rules are shared with the backend
//! (`rules::page_view`), only the framework specific signals live here.

use laravel::http::{HeaderMap, Method};
use laravel::str::Str;

use crate::config::Config;
use crate::rules::page_path;
use crate::rules::page_view::{self, Headers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Document,
    Inertia,
}

pub(crate) fn qualifies(
    config: &Config,
    method: &Method,
    request_headers: &HeaderMap,
    path: &str,
    status: u16,
    response_headers: &HeaderMap,
) -> bool {
    if *method != Method::GET || is_speculative(request_headers) {
        return false;
    }

    let Some(kind) = classify(request_headers) else {
        return false;
    };

    if !in_scope(config, path) {
        return false;
    }

    // The browser shows its cached copy, and a 304 carries no Content-Type.
    if status == 304 {
        return true;
    }

    if !page_view::is_successful_status(status) {
        return false;
    }

    if response_headers
        .header("content-disposition")
        .is_some_and(|disposition| disposition.to_lowercase().contains("attachment"))
    {
        return false;
    }

    match kind {
        Kind::Inertia => response_headers.header("x-inertia") == Some("true"),
        Kind::Document => page_view::is_html(response_headers.header("content-type")),
    }
}

/// An explicit ping (beacon request or a forwarded page) reports a view of another page, so its
/// own response (pixel, JSON, 204) says nothing and is not inspected.
pub(crate) fn qualifies_ping(
    config: &Config,
    method: &Method,
    request_headers: &HeaderMap,
    page: &str,
    status: u16,
) -> bool {
    *method == Method::GET && !is_speculative(request_headers) && status < 400 && in_scope(config, page)
}

/// Pages of non-page files and `except` paths never count.
pub(crate) fn in_scope(config: &Config, page: &str) -> bool {
    let Some(page) = page_path::normalize(Some(page)) else {
        return false;
    };

    let trimmed = page.trim_matches('/');
    let path = percent_decode(if trimmed.is_empty() { "/" } else { trimmed });

    !config.except.iter().any(|pattern| {
        let pattern = if pattern == "/" {
            pattern.as_str()
        } else {
            pattern.trim_matches('/')
        };

        path.resembles(pattern)
    })
}

/// Browser speculation and Inertia prefetches never count: Inertia also prefetches on mount,
/// without any user action. Turbo's hover prefetch (`X-Sec-Purpose`) is deliberately not checked,
/// in a Turbo 8 app nearly every mouse navigation is such a prefetch.
fn is_speculative(headers: &HeaderMap) -> bool {
    page_view::is_speculative(headers) || headers.contains_key("precognition")
}

fn classify(headers: &HeaderMap) -> Option<Kind> {
    if headers.contains_key("x-livewire") {
        return None;
    }

    if headers.contains_key("x-inertia") {
        // partial reloads, deferred props, WhenVisible and infinite scroll
        return (!headers.contains_key("x-inertia-partial-component")).then_some(Kind::Inertia);
    }

    if headers.contains_key("x-livewire-navigate") {
        return Some(Kind::Document);
    }

    if headers.contains_key("turbo-frame") {
        return None;
    }

    if headers.contains_key("x-turbo-request-id") {
        return Some(Kind::Document);
    }

    if headers.contains_key("hx-request") {
        return headers.contains_key("hx-boosted").then_some(Kind::Document);
    }

    page_view::is_document_request(headers).then_some(Kind::Document)
}

/// PHP's `rawurldecode`: invalid escapes stay as they are.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = bytes
                .get(index + 1..index + 3)
                .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }

    String::from_utf8_lossy(&decoded).into_owned()
}
