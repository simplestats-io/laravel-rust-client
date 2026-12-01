//! The backend regenerates this hash when a client omits it, so every implementation must produce
//! the same bytes. Changing it splits visitors and is a breaking change.

use sha2::{Digest, Sha256};

/// `substr(sha256(ip . user_agent . day . salt), 0, 32)`, with `day` as `Y-m-d` and `salt` the
/// application key (`APP_KEY`, the same value Laravel apps use as `config('app.key')`).
pub fn make(ip: Option<&str>, user_agent: Option<&str>, day: &str, salt: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(ip.unwrap_or_default());
    hasher.update(user_agent.unwrap_or_default());
    hasher.update(day);
    hasher.update(salt);

    hasher.finalize()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The value php-client, the backend and the Laravel client are tested against. Any change of
    // it splits every visitor of the day: it is a breaking change.
    const FIXED_VISITOR_HASH: &str = "a1f61d33f4153f43f79c0a0fdd6a5690";

    #[test]
    fn keeps_the_hash_byte_identical_to_the_other_clients() {
        assert_eq!(
            make(
                Some("203.0.113.50"),
                Some("Mozilla/5.0 (Macintosh)"),
                "2026-12-01",
                "base64:fixed-test-key"
            ),
            FIXED_VISITOR_HASH
        );
    }

    #[test]
    fn treats_a_missing_ip_or_user_agent_as_an_empty_string() {
        assert_eq!(
            make(None, None, "2026-12-01", "salt"),
            make(Some(""), Some(""), "2026-12-01", "salt")
        );
    }
}
