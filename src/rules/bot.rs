//! Bot detection with the semantics of php-client `Rules\Bot::isBot`. With the optional
//! `bot-detection` feature it is backed by `ua-detector`, a Rust detector written against Matomo
//! device-detector's fixtures (the PHP clients use Matomo itself). Without the feature (the
//! default, the detector is LGPL-3.0) a small token heuristic stands in.

/// Longer user agents are no browser's and each distinct one would take a slot in the detector's
/// answer cache, so they count as bots before anything parses them.
pub const MAX_USER_AGENT_LENGTH: usize = 1024;

/// Whether the user agent is no person's browser: empty, oversized, a known bot, a headless
/// browser, or neither a browser nor a mobile app (HTTP libraries, feed readers, media players,
/// PIM clients almost always mean scripted traffic in web analytics).
pub fn is_bot(user_agent: Option<&str>) -> bool {
    let Some(user_agent) = user_agent.filter(|user_agent| !user_agent.is_empty()) else {
        return true;
    };

    if is_oversized(user_agent) {
        return true;
    }

    // Matomo treats headless browsers as regular browsers, so the token is matched directly...
    if user_agent.to_lowercase().contains("headless") {
        return true;
    }

    detect(user_agent)
}

pub(crate) fn is_oversized(user_agent: &str) -> bool {
    user_agent.len() > MAX_USER_AGENT_LENGTH
}

#[cfg(feature = "bot-detection")]
fn detect(user_agent: &str) -> bool {
    use ua_detector::ClientKind;

    let Some(detection) = ua_detector::shared().detect_cached(user_agent) else {
        return true;
    };

    if detection.is_bot() || detection.is_headless() {
        return true;
    }

    !detection
        .client
        .as_ref()
        .is_some_and(|client| matches!(client.kind, Some(ClientKind::Browser | ClientKind::MobileApp)))
}

/// Matched as whole words only: a phone model like `CUBOT_X30` or a word like `robotics` must
/// not count.
#[cfg(not(feature = "bot-detection"))]
const BOT_WORDS: &[&str] = &[
    "bot",
    "bots",
    "robot",
    "crawl",
    "crawler",
    "spider",
    "slurp",
    "curl",
    "wget",
    "okhttp",
    "libwww",
    "guzzlehttp",
    "axios",
    "scrapy",
    "phantomjs",
    "phantom",
    "lighthouse",
    "preview",
    "monitor",
    "monitoring",
    "uptime",
    "pingdom",
    "selenium",
    "puppeteer",
    "playwright",
    "postman",
    "insomnia",
    "httpie",
    "aiohttp",
    "httpx",
    "ruby",
    "perl",
    "reqwest",
    "feed",
    "rss",
    "archiver",
    "validator",
    "checker",
    "fetcher",
    "scanner",
];

/// Matched anywhere: named bots and library signatures specific enough to never be part of a
/// browser's or a device's name.
#[cfg(not(feature = "bot-detection"))]
const BOT_SIGNATURES: &[&str] = &[
    "googlebot",
    "adsbot",
    "bingbot",
    "msnbot",
    "yandexbot",
    "baiduspider",
    "duckduckbot",
    "applebot",
    "petalbot",
    "ahrefsbot",
    "semrushbot",
    "mj12bot",
    "dotbot",
    "bytespider",
    "amazonbot",
    "gptbot",
    "claudebot",
    "perplexitybot",
    "ccbot",
    "slackbot",
    "twitterbot",
    "linkedinbot",
    "discordbot",
    "telegrambot",
    "whatsapp",
    "facebookexternalhit",
    "facebot",
    "uptimerobot",
    "python-requests",
    "python-urllib",
    "go-http-client",
    "http-client",
    "httpclient",
    "node-fetch",
    "java/",
    "php/",
    "dart:io",
];

/// Native app networking stacks: iOS (`MyApp/1.2 CFNetwork/1410 Darwin/22.6.0`) and Android
/// (`Dalvik/2.1.0 (Linux; U; Android 13; ...)`). Matomo counts those as mobile apps.
#[cfg(not(feature = "bot-detection"))]
const NATIVE_APP_SIGNATURES: &[&str] = &["cfnetwork/", "dalvik/"];

// Without the detector a user agent counts as a person's when it looks like a browser or a
// native app and carries no bot token. Coarser than the detector: unusual apps and new bots slip
// either way.
#[cfg(not(feature = "bot-detection"))]
fn detect(user_agent: &str) -> bool {
    let user_agent = user_agent.to_lowercase();

    if BOT_SIGNATURES.iter().any(|signature| user_agent.contains(signature))
        || has_versioned_bot_name(&user_agent)
        || user_agent
            .split(|character: char| !character.is_ascii_alphanumeric())
            .any(|word| BOT_WORDS.contains(&word))
    {
        return true;
    }

    !(user_agent.starts_with("mozilla/")
        || user_agent.starts_with("opera/")
        || NATIVE_APP_SIGNATURES
            .iter()
            .any(|signature| user_agent.contains(signature)))
}

/// Unlisted bots name themselves with a version, `SomeBot/1.0`, which a device name never has.
#[cfg(not(feature = "bot-detection"))]
fn has_versioned_bot_name(user_agent: &str) -> bool {
    user_agent.match_indices("bot/").any(|(index, _)| {
        user_agent[..index]
            .chars()
            .next_back()
            .is_some_and(|before| before.is_ascii_alphanumeric())
    })
}

pub(crate) const WARMUP_TICK: &str = "simplestats:warm-bot-detection";

/// Builds the shared detector when the server starts, which takes a moment and some memory, so
/// the first request does not pay for it. Only the server detects bots, so workers and commands
/// skip it. Later ticks find the detector built and return at once.
pub(crate) fn register_warmup(app: &mut laravel::container::Registrar) {
    if cfg!(feature = "bot-detection") && app.config().app.env.is_production() {
        use laravel::time::ToSpan;

        app.ticks()
            // A detached thread, not spawn_blocking: the runtime waits for blocking tasks on
            // shutdown, so a server stopped right after start would wait for the build.
            .every(24.hours(), || async {
                std::thread::spawn(warm);
            })
            .name(WARMUP_TICK)
            .immediately()
            .when(|host| host.is_server());
    }
}

/// Builds the shared detector. Blocking: call it from a blocking task.
pub fn warm() {
    #[cfg(feature = "bot-detection")]
    let _ = ua_detector::shared();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "bot-detection")]
    #[test]
    fn classifies_user_agents() {
        let cases = [
            (
                "desktop browser",
                Some(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                ),
                false,
            ),
            (
                "mobile browser",
                Some(
                    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1",
                ),
                false,
            ),
            (
                "mobile app",
                Some(
                    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 [FBAN/FBIOS;FBAV/440.0.0.0]",
                ),
                false,
            ),
            (
                "googlebot",
                Some("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"),
                true,
            ),
            ("curl", Some("curl/8.4.0"), true),
            ("python-requests", Some("python-requests/2.31.0"), true),
            (
                "headless chrome",
                Some(
                    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/120.0.0.0 Safari/537.36",
                ),
                true,
            ),
            (
                "headless token in any case",
                Some(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 HEADLESS",
                ),
                true,
            ),
            ("empty", Some(""), true),
            ("none", None, true),
        ];

        for (name, user_agent, expected) in cases {
            assert_eq!(is_bot(user_agent), expected, "{name}");
        }
    }

    #[cfg(not(feature = "bot-detection"))]
    #[test]
    fn falls_back_to_tokens_without_the_detector() {
        let cases = [
            (
                "Mozilla/5.0 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)",
                true,
            ),
            (
                "Mozilla/5.0 (compatible; Yahoo! Slurp; http://help.yahoo.com/help/us/ysearch/slurp)",
                true,
            ),
            ("Wget/1.21.4", true),
            ("Go-http-client/2.0", true),
            ("facebookexternalhit/1.1", true),
            ("MyScraper/1.0", true),
            ("Googlebot/2.1 (+http://www.google.com/bot.html)", true),
            (
                "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
                true,
            ),
            ("curl/8.4.0", true),
            ("python-requests/2.31.0", true),
            ("okhttp/4.12.0", true),
            ("axios/1.7.2", true),
            ("node-fetch/1.0 (+https://github.com/bitinn/node-fetch)", true),
            ("Java/17.0.2", true),
            (
                "Mozilla/5.0 (compatible; UptimeRobot/2.0; http://www.uptimerobot.com/)",
                true,
            ),
            ("Slackbot-LinkExpanding 1.0 (+https://api.slack.com/robots)", true),
            (
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/120.0.0.0 Safari/537.36",
                true,
            ),
            ("", true),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                false,
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1",
                false,
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 [FBAN/FBIOS;FBAV/440.0.0.0]",
                false,
            ),
            ("Opera/9.80 (Windows NT 6.1) Presto/2.12.388 Version/12.18", false),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0",
                false,
            ),
            (
                "Mozilla/5.0 (Linux; Android 10; CUBOT_X30) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36",
                false,
            ),
            (
                "Mozilla/5.0 (Linux; Android 11; CUBOT C30 Build/RP1A.200720.011) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36",
                false,
            ),
            ("MyApp/2.3.1 CFNetwork/1474 Darwin/23.0.0", false),
            (
                "Dalvik/2.1.0 (Linux; U; Android 13; Pixel 7 Build/TQ3A.230805.001)",
                false,
            ),
            (
                "Mozilla/5.0 (compatible; MadeUpBot/1.0; +https://example.com/bot)",
                true,
            ),
            (
                "Mozilla/5.0 (compatible; Applebot/0.1; +http://www.apple.com/go/applebot)",
                true,
            ),
            ("Mozilla/5.0 (compatible; bot)", true),
        ];

        for (user_agent, expected) in cases {
            assert_eq!(is_bot(Some(user_agent)), expected, "{user_agent}");
        }

        assert!(is_bot(None));
    }

    #[test]
    fn treats_oversized_user_agents_as_bots() {
        let browser = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
        let padded = format!("{browser} {}", "x".repeat(MAX_USER_AGENT_LENGTH));

        assert!(is_bot(Some(&padded)));
        assert!(!is_bot(Some(browser)));
    }
}
