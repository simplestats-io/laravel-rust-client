//! Whether page views are on, as laravel-client's `PageViewSettings`.

use laravel::config::Config as AppConfig;
use laravel::config::queue::Queue;

use crate::config::Config;

/// The API rejects batches with more items.
pub(crate) const MAX_BATCH_ENTRIES: usize = 1000;

pub(crate) const FLUSH_INTERVAL_SECONDS: i64 = 60;

/// Counted views per visitor and day, the rest is dropped.
pub(crate) const MAX_PER_VISITOR_DAY: u32 = 100;

/// The `sync` driver runs every job inside the dispatching request, without retries, so each
/// view would cost an HTTP call in the web request.
const SYNC_LIKE_DRIVERS: [&str; 1] = ["sync"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    /// `SIMPLESTATS_ENABLED` or `SIMPLESTATS_PAGE_VIEWS` is false.
    Disabled,
    /// The default queue connection runs jobs inline, its driver is named.
    SyncQueue(String),
    Enabled,
}

pub(crate) fn status(app_config: &AppConfig) -> Status {
    let config = app_config.section::<Config>();

    if !config.enabled || !config.page_views.enabled {
        return Status::Disabled;
    }

    let (_, driver) = queue_connection(app_config);

    match driver {
        Some(driver) if SYNC_LIKE_DRIVERS.contains(&driver.as_str()) => Status::SyncQueue(driver),
        _ => Status::Enabled,
    }
}

pub(crate) fn enabled(app_config: &AppConfig) -> bool {
    status(app_config) == Status::Enabled
}

/// The default queue connection and its driver. Jobs are dispatched without a connection, so
/// they always go to the default one.
pub(crate) fn queue_connection(app_config: &AppConfig) -> (Option<String>, Option<String>) {
    let Some(queue) = app_config.get::<Queue>() else {
        return (None, None);
    };

    let driver = queue
        .connections
        .get(&queue.default)
        .map(|connection| connection.driver().to_owned());

    (Some(queue.default.clone()), driver)
}
