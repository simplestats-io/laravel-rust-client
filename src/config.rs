//! The `simplestats` config section, the counterpart of laravel-client's
//! `config/simplestats-client.php`. Every value has the same default; lists can also be set from
//! the environment, comma-separated. Applications change anything else in `with_config`:
//!
//! ```ignore
//! .with_config(|config, _| {
//!     config.section_mut::<simplestats::Config>().own_domains.push("my-app.com".into());
//! })
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use laravel::config::{Env, Section};

use crate::rules::tracking_codes;

#[derive(Clone, Section)]
pub struct Config {
    /// Disabling stops all tracking.
    #[env("SIMPLESTATS_ENABLED", default = true)]
    pub enabled: bool,

    /// Paths that are never tracked, `*` matches anything (`admin*`).
    #[env(
        "SIMPLESTATS_EXCEPT",
        separator = ",",
        default = vec!["telescope*".to_owned(), "horizon*".to_owned(), "pulse*".to_owned(), "admin*".to_owned()]
    )]
    pub except: Vec<String>,

    /// Further domains of the same project (`www.my-app.com`). Like the app's own `APP_URL` host,
    /// they are never recorded as referers, and beacon requests from their pages are counted.
    #[env("SIMPLESTATS_OWN_DOMAINS", separator = ",")]
    pub own_domains: Vec<String>,

    /// IP addresses or CIDR ranges that are never tracked (`192.168.1.1`, `10.0.0.0/8`).
    #[env("SIMPLESTATS_BLOCKED_IPS", separator = ",")]
    pub blocked_ips: Vec<String>,

    #[env("SIMPLESTATS_API_URL", default = "https://simplestats.io/api/v1/")]
    pub api_url: String,

    /// The project's API token from <https://simplestats.io>.
    #[env("SIMPLESTATS_API_TOKEN")]
    pub api_token: Option<String>,

    /// The queue the tracking API calls are dispatched to.
    #[env("SIMPLESTATS_QUEUE", default = "default")]
    pub queue: String,

    /// Log API error responses on every failed attempt. Transient errors such as connection
    /// timeouts are only logged on the final attempt.
    #[env("SIMPLESTATS_LOG_ERRORS", default = false)]
    pub log_errors: bool,

    /// The middleware groups the tracking middleware is appended to: `web`, `api` or both.
    #[env("SIMPLESTATS_MIDDLEWARE_GROUPS", separator = ",", default = vec!["web".to_owned()])]
    pub middleware_groups: Vec<String>,

    /// Where a visitor's attribution (UTMs, referer, entry page) is kept for the day.
    #[env("SIMPLESTATS_TRACKING_STORAGE", default = TrackingStorage::Session)]
    pub tracking_storage: TrackingStorage,

    #[env(with = Beacon::from_env)]
    pub beacon: Beacon,

    #[env(with = PageViews::from_env)]
    pub page_views: PageViews,

    /// The query parameters read per tracking code, the first non-empty one wins. Only the codes
    /// listed here are tracked.
    #[section(default = tracking_codes::defaults())]
    pub tracking_codes: BTreeMap<String, Vec<String>>,
}

// Written by hand so a logged or panicking config never prints the API token.
impl fmt::Debug for Config {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Config")
            .field("enabled", &self.enabled)
            .field("except", &self.except)
            .field("own_domains", &self.own_domains)
            .field("blocked_ips", &self.blocked_ips)
            .field("api_url", &self.api_url)
            .field("api_token", &self.api_token.as_ref().map(|_| "[redacted]"))
            .field("queue", &self.queue)
            .field("log_errors", &self.log_errors)
            .field("middleware_groups", &self.middleware_groups)
            .field("tracking_storage", &self.tracking_storage)
            .field("beacon", &self.beacon)
            .field("page_views", &self.page_views)
            .field("tracking_codes", &self.tracking_codes)
            .finish()
    }
}

impl Config {
    /// The API token, unless it is unset or empty.
    pub fn api_token(&self) -> Option<&str> {
        self.api_token.as_deref().filter(|token| !token.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackingStorage {
    /// The visitor's session. Survives IP changes, needs a session cookie.
    #[default]
    Session,
    /// The cache, keyed by a daily hash of IP and user agent. Works without a session (headless,
    /// SPA on another domain), loses the visitor when the IP changes.
    Cache,
}

impl FromStr for TrackingStorage {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_lowercase().as_str() {
            "session" => Ok(Self::Session),
            "cache" => Ok(Self::Cache),
            _ => Err("expected `session` or `cache`".to_owned()),
        }
    }
}

impl fmt::Display for TrackingStorage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Session => "session",
            Self::Cache => "cache",
        })
    }
}

/// A pixel endpoint for pages that never reach the app (static caches, marketing sites, SPAs on
/// another domain), plus a script at the same path with `.js` appended that requests it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beacon {
    pub enabled: bool,
    /// Pick a path that looks like a regular asset: ad blockers block paths containing "track",
    /// "stats", "analytics", "beacon", "collect" or "pixel".
    pub path: String,
}

impl Default for Beacon {
    fn default() -> Self {
        Self {
            enabled: false,
            path: "assets/v".to_owned(),
        }
    }
}

impl Beacon {
    fn from_env(env: &Env) -> Option<Self> {
        let default = Self::default();

        Some(Self {
            enabled: env.get("SIMPLESTATS_BEACON_ENABLED").unwrap_or(default.enabled),
            path: env.get("SIMPLESTATS_BEACON_PATH").unwrap_or(default.path),
        })
    }
}

/// Counts the pages each visitor opens. Page views go through the queue and stay off while the
/// queue connection is `sync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageViews {
    pub enabled: bool,
}

impl Default for PageViews {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl PageViews {
    fn from_env(env: &Env) -> Option<Self> {
        Some(Self {
            enabled: env.get("SIMPLESTATS_PAGE_VIEWS").unwrap_or(Self::default().enabled),
        })
    }
}
