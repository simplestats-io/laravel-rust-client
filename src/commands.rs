//! Console commands: `simplestats:status`, as laravel-client's `StatusCommand`.

use laravel::config::Section;
use laravel::console::{Console, clap, escape_markup};
use laravel::container::Registrar;
use serde_json::json;

use crate::api::{self, Endpoint};
use crate::config::Config;
use crate::page_views::{self, settings};

pub(crate) fn register(app: &mut Registrar) {
    app.commands().add::<StatusCommand>();
}

/// Show whether the SimpleStats client is set up correctly, including page views.
#[derive(clap::Parser)]
#[command(name = "simplestats:status")]
pub struct StatusCommand {
    /// Do not check the API connection.
    #[arg(long)]
    skip_api: bool,
}

#[derive(Clone, Copy)]
enum Style {
    Plain,
    Info,
    Comment,
    Error,
}

struct Report<'a> {
    console: &'a mut Console,
    errors: u32,
}

impl Report<'_> {
    fn detail(&mut self, label: &str, value: &str, style: Style) {
        let dots = ".".repeat(28usize.saturating_sub(label.chars().count()).max(2));
        let value = escape_markup(value);
        let value = match style {
            Style::Plain => value,
            Style::Info => format!("<fg=green>{value}</>"),
            Style::Comment => format!("<fg=yellow>{value}</>"),
            Style::Error => format!("<fg=red>{value}</>"),
        };

        self.console
            .markup(format!("  {} <fg=gray>{dots}</> {value}", escape_markup(label)));
    }

    fn failure(&mut self, label: &str, value: &str) {
        self.errors += 1;
        self.detail(label, value, Style::Error);
    }
}

#[laravel::console::command]
impl StatusCommand {
    async fn handle(self, config: Section<Config>, console: &mut Console) -> u8 {
        let mut report = Report { console, errors: 0 };
        report.console.new_line();

        if !config.enabled {
            report.detail("Tracking", "disabled (SIMPLESTATS_ENABLED=false)", Style::Comment);
            report.console.new_line();
            return 0;
        }

        report.detail("Tracking", "enabled", Style::Info);

        if config.api_token().is_none() {
            report.failure("API token", "missing, set SIMPLESTATS_API_TOKEN");
        } else {
            report.detail("API token", "set", Style::Info);
        }

        let (connection, driver) = {
            let app_config = laravel::config();
            settings::queue_connection(&app_config)
        };
        report.detail(
            "Queue connection",
            &format!(
                "{} (driver \"{}\", queue \"{}\")",
                connection.as_deref().unwrap_or("none"),
                driver.as_deref().unwrap_or("unknown"),
                config.queue,
            ),
            Style::Plain,
        );

        bot_detection(&mut report);
        trusted_proxies(&mut report);
        page_views(&mut report, &config, connection.as_deref()).await;

        if !self.skip_api && config.api_token().is_some() {
            check_api(&mut report, &config).await;
        }

        report.console.new_line();

        u8::from(report.errors > 0)
    }
}

fn bot_detection(report: &mut Report<'_>) {
    if cfg!(feature = "bot-detection") {
        report.detail("Bot detection", "device detector (bot-detection feature)", Style::Info);
    } else {
        report.detail(
            "Bot detection",
            "heuristic, enable the bot-detection feature for the device detector (see README)",
            Style::Info,
        );
    }
}

/// The trusted proxies live in the HTTP kernel, which a command cannot see, so this is a hint
/// unless the app runs on Laravel Cloud (where the framework trusts every proxy by default).
fn trusted_proxies(report: &mut Report<'_>) {
    if laravel::config().app.laravel_cloud {
        report.detail(
            "Trusted proxies",
            "Laravel Cloud, every proxy is trusted unless the app lists its own",
            Style::Info,
        );
    } else {
        report.detail(
            "Trusted proxies",
            "behind a reverse proxy or load balancer, list it with trust_proxies in src/app.rs, otherwise every visitor gets the proxy's IP (see README)",
            Style::Plain,
        );
    }
}

async fn page_views(report: &mut Report<'_>, config: &Config, connection: Option<&str>) {
    let status = {
        let app_config = laravel::config();
        settings::status(&app_config)
    };

    match status {
        settings::Status::Disabled => {
            report.detail("Page views", "disabled (SIMPLESTATS_PAGE_VIEWS=false)", Style::Comment);
            return;
        }
        settings::Status::SyncQueue(driver) => {
            report.detail(
                "Page views",
                &format!(
                    "off, the \"{driver}\" queue would send every view inside the web request. Use a real queue to count them"
                ),
                Style::Comment,
            );
            return;
        }
        settings::Status::Enabled => {}
    }

    report.detail("Page views", "enabled", Style::Info);
    report.detail(
        "Sending",
        "collected by each server process, sent once a minute through the queue",
        Style::Info,
    );

    let sizes = match connection {
        Some(connection) => laravel::queue::manager()
            .sizes(connection, &config.queue)
            .await
            .ok()
            .flatten(),
        None => None,
    };

    match sizes {
        Some(sizes) => report.detail("Pending jobs", &sizes.total().to_string(), Style::Plain),
        None => report.detail("Pending jobs", "unknown (queue size not available)", Style::Plain),
    }

    if let Some(until) = page_views::paused_until().await {
        let seconds = until - laravel::now().timestamp().as_second();
        report.detail(
            "Paused",
            &format!("for {seconds} s, the monthly event limit is reached"),
            Style::Comment,
        );
    }
}

/// An empty batch is rejected by validation (422) after authentication and the event limit
/// check, so it tests token and endpoint without booking anything.
async fn check_api(report: &mut Report<'_>, config: &Config) {
    let response = api::request(config)
        .post(Endpoint::Views.path())
        .json(json!({ "batch_id": laravel::str::uuid().to_string(), "views": [] }))
        .await;

    let response = match response {
        Ok(response) => response,
        Err(_) => {
            report.failure("API", &format!("not reachable at {}", config.api_url));
            return;
        }
    };

    let status = response.status().as_u16();
    let paused = response.successful()
        && response
            .json::<serde_json::Value>()
            .is_ok_and(|body| body.get("pause").is_some_and(|pause| !pause.is_null()));

    match status {
        422 => report.detail("API", "reachable, token valid", Style::Info),
        _ if paused => report.detail("API", "reachable, monthly event limit reached", Style::Comment),
        429 => report.detail("API", "reachable, rate limited right now", Style::Comment),
        401 | 403 => report.failure("API", &format!("token rejected (HTTP {status})")),
        404 => report.failure(
            "API",
            "page views endpoint not found, the SimpleStats server may be outdated",
        ),
        _ => report.failure("API", &format!("unexpected response (HTTP {status})")),
    }
}
