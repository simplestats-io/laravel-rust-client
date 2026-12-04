# Changelog

All notable changes to `simplestats-laravel-rust-client` will be documented in this file.

## v1.1.0 - 2026-12-04

### Upgrade notes

This release requires Laravel for Rust 0.2. Upgrade your application to `laravel-rust = "0.2"` together with this package (see the upgrade guide bundled with `laravel-rust` in `docs/upgrade.md`). Applications that stay on Laravel for Rust 0.1 keep using version 1.0 of this package.

### Changed

- Support Laravel for Rust 0.2

**Full Changelog**: https://github.com/simplestats-io/laravel-rust-client/compare/v1.0.3...v1.1.0

## v1.0.3 - 2026-12-03

### Fixed

- A registration tracked inside a queued job no longer counts as a login: the logged-in user of the request was copied into the context of every job the request queued.
- The page view buffer belongs to the application instead of the process, so several applications in one process (tests included) no longer share their views and pause.
- A page view batch is removed from the buffer only after it was pushed to the queue, so a failed push keeps the batch and its batch id for the next flush.
- A view dropped because the buffer is full no longer counts toward the visitor's daily cap and repeat check.
- A login of a user without a usable key is skipped instead of being rejected by the API.
- The entry page of a beacon visit is read from the referer like PHP's `parse_url` does: raw path, and none for a bare domain.
- The bot detection warmup (feature `bot-detection`, production) runs only in the server, on a detached thread, so queue workers and commands skip it and a stopped server no longer waits for it.

Update with `cargo update -p simplestats-laravel-rust-client`.

## v1.0.2 - 2026-12-03

### Security

- Referer skip hints are checked with a single cache read, and a referer host over 253 bytes or with many labels no longer costs one cache lookup per label.
- Tracking codes, referer and entry page are cut to 255 bytes before they are stored for the day, so a link with very long UTM values can no longer make the default cookie session unsavable.

### Fixed

- A visitor whose first tracked event was inside a database transaction that rolled back is no longer lost for the day; the visitor is queued outside the transaction and still reaches the API before its events.
- A panic in your TrackablePerson / TrackablePayment methods or the visitor properties resolver is reported instead of unwinding into your create!/update! or request.
- Custom properties are capped to what the API accepts (at most 50, names and texts cut to 252 characters, nested values dropped), and an empty set is no longer sent.
- A forwarded page (?page= / X-Page) with a query string or fragment is judged by its path for page views and except.
- Plain addresses in blocked_ips match regardless of IPv6 notation and case.
- A registration or payment with an empty tracking_key is reported and skipped instead of being rejected by the API on every attempt.
- A request the API rejects with a 4xx is no longer logged as "failed after all retries".
- Updated sha2 to 0.11.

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
