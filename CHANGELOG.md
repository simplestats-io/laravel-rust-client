# Changelog

All notable changes to `simplestats-laravel-rust-client` will be documented in this file.

## v1.0.1 - 2026-12-01

### Changed

- Follows Laravel's renaming of "Laravel for Rust" to "Laravel Rust" in the docs, the crate description and the untrusted-proxy log warning. No behaviour changes.

## v1.0.0 - 2026-12-01

The first release of the official SimpleStats client for [Laravel for Rust](https://laravel.com/rust).

### Added

- **Visitors:** server-side tracking with UTM parameters, referrer, entry page, country and device, once per visitor and day. Bots, prefetch requests and excluded paths are skipped.
- **Registrations and logins:** `track_users::<User>()` tracks new users through model events and detects session logins automatically. `simplestats::track_login(&user)` covers token logins.
- **Payments:** implement `TrackablePayment` on your payment model and register it with `track_payments::<Payment>()`. Works with any payment provider, including subscriptions (monthly, quarterly, yearly).
- **Page views:** counted per visitor and page, sent in batches once per minute through your queue.
- **Custom events and properties:** `track_custom_event` and `track_custom_properties`, plus an optional visitor properties resolver.
- **Beacon** for pages that never reach your app (static caches, marketing sites).
- **`simplestats:status`** command to check your setup (run it with `laravel simplestats:status` or `cargo run -- simplestats:status`).
- Optional **`bot-detection`** feature for device-detector based bot detection. The default is a built-in heuristic.

### Requirements

- Laravel for Rust 0.1 (beta)
- Rust 1.99 or later
- A queue worker (`laravel queue:work`)

See the [README](https://github.com/simplestats-io/laravel-rust-client#readme) for installation and configuration.
