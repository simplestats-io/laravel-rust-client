//! Page views: which requests count, the in-process buffer, the minute batches and the
//! `SendPageViews` job. The tracking middleware calls [`qualifies`] (or [`qualifies_ping`]) and
//! [`record`] for every request of a tracked visitor.

mod buffer;
mod job;
mod qualifier;
pub(crate) mod settings;

#[cfg(test)]
mod tests;

use laravel::config::Section;
use laravel::container::{Inject, Registrar};
use laravel::http::{HeaderMap, Method};
use laravel::time::ToSpan;

pub(crate) use buffer::{PageViewBuffer, paused_until};

use crate::config::Config;

pub(crate) const FLUSH_TICK: &str = "simplestats:flush-page-views";

/// Bound whether or not tracking or page views are on: a `SendPageViews` queued before they were
/// turned off still reads the pause.
pub(crate) fn bind(app: &mut Registrar) {
    app.instance(PageViewBuffer::default());
}

pub(crate) fn register(app: &mut Registrar) {
    if !settings::enabled(app.config()) {
        return;
    }

    // Only the server records views; run_on_shutdown sends what a stopping server still holds.
    app.ticks()
        .every(settings::FLUSH_INTERVAL_SECONDS.seconds(), flush)
        .name(FLUSH_TICK)
        .when(|host| host.is_server())
        .run_on_shutdown();
}

async fn flush(config: Section<Config>, buffer: Inject<PageViewBuffer>) {
    let active = config.api_token().is_some() && {
        let app_config = laravel::config();
        settings::enabled(&app_config)
    };

    buffer.flush(active, &config.queue).await;
}

/// Whether a request of a tracked visitor is a page view, judged by its request headers and the
/// final response. `path` is the request path.
pub fn qualifies(
    method: &Method,
    request_headers: &HeaderMap,
    path: &str,
    status: u16,
    response_headers: &HeaderMap,
) -> bool {
    let app_config = laravel::config();

    settings::enabled(&app_config)
        && qualifier::qualifies(
            app_config.section::<Config>(),
            method,
            request_headers,
            path,
            status,
            response_headers,
        )
}

/// [`qualifies`] for an explicit ping (beacon request or a forwarded page): it reports a view of
/// `page`, so its own response (pixel, JSON, 204) is not inspected, only its status.
pub fn qualifies_ping(method: &Method, request_headers: &HeaderMap, page: &str, status: u16) -> bool {
    let app_config = laravel::config();

    settings::enabled(&app_config)
        && qualifier::qualifies_ping(app_config.section::<Config>(), method, request_headers, page, status)
}

/// Buffers one view of `page` by the visitor, in the minute bucket of `at_unix_seconds` (the
/// request time). `visitor_hash` must be the hash the visitor event was sent with, otherwise the
/// API drops the view. Repeats of the visitor's last page and views beyond 100 a day don't count.
pub async fn record(visitor_hash: &str, page: &str, at_unix_seconds: i64) {
    let app_config = laravel::config();

    if app_config.section::<Config>().api_token().is_none() || !settings::enabled(&app_config) {
        return;
    }

    if let Ok(buffer) = laravel::resolve::<PageViewBuffer>().await {
        buffer.record(visitor_hash, page, at_unix_seconds);
    }
}
