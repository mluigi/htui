//! Cryptographic token/key generation, SHA-256 hashing, and constant-time comparison (MOD-47 M1).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

use crate::live_protocol::LiveTicket;

/// Prefix identifying raw single-use enrolment tokens.
pub const ENROLMENT_TOKEN_PREFIX: &str = "htui_et_";

/// Prefix identifying raw revocable worker bearer keys.
pub const WORKER_KEY_PREFIX: &str = "htui_wk_";

/// Prefix identifying raw single-use live relay tickets (MOD-47 M4 D7).
pub const LIVE_TICKET_PREFIX: &str = "htui_lt_";

/// Failure reading OS randomness.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("failed to read OS random bytes: {0}")]
pub struct CryptoError(String);

/// Generates a fresh 256-bit single-use enrolment token (`htui_et_<base64url>`).
///
/// # Errors
///
/// [`CryptoError`] if the OS CSPRNG fails.
pub fn generate_enrolment_token() -> Result<Zeroizing<String>, CryptoError> {
    generate_prefixed(ENROLMENT_TOKEN_PREFIX)
}

/// Generates a fresh 256-bit revocable worker bearer key (`htui_wk_<base64url>`).
///
/// # Errors
///
/// [`CryptoError`] if the OS CSPRNG fails.
pub fn generate_worker_key() -> Result<Zeroizing<String>, CryptoError> {
    generate_prefixed(WORKER_KEY_PREFIX)
}

/// Generates a fresh 256-bit single-use live relay ticket (`htui_lt_<base64url>`).
///
/// # Errors
///
/// [`CryptoError`] if the OS CSPRNG fails.
pub fn generate_live_ticket() -> Result<LiveTicket, CryptoError> {
    generate_prefixed(LIVE_TICKET_PREFIX).map(LiveTicket)
}

fn generate_prefixed(prefix: &str) -> Result<Zeroizing<String>, CryptoError> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    getrandom::fill(&mut *bytes).map_err(|err| CryptoError(err.to_string()))?;
    let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(*bytes));
    Ok(Zeroizing::new(format!("{prefix}{}", *encoded)))
}

/// Computes the 64-character lowercase SHA-256 hex digest of `secret`.
#[must_use]
pub fn sha256_hex(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    hex::encode(digest)
}

/// Compares two byte slices in constant time.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::model::is_sha256_hex;

    #[test]
    fn generated_tokens_and_keys_are_distinct_and_hash_to_valid_hex() {
        let t1 = generate_enrolment_token().expect("token 1");
        let t2 = generate_enrolment_token().expect("token 2");
        assert!(t1.starts_with(ENROLMENT_TOKEN_PREFIX));
        assert!(t2.starts_with(ENROLMENT_TOKEN_PREFIX));
        assert_ne!(&*t1, &*t2);
        assert!(is_sha256_hex(&sha256_hex(&t1)));

        let k1 = generate_worker_key().expect("key 1");
        let k2 = generate_worker_key().expect("key 2");
        assert!(k1.starts_with(WORKER_KEY_PREFIX));
        assert_ne!(&*k1, &*k2);
        assert!(is_sha256_hex(&sha256_hex(&k1)));
    }

    #[test]
    fn a_live_ticket_has_its_prefix_and_differs_each_time() {
        let a = generate_live_ticket().expect("ticket a");
        let b = generate_live_ticket().expect("ticket b");
        assert!(a.as_str().starts_with(LIVE_TICKET_PREFIX));
        assert_ne!(a.as_str(), b.as_str());
        // 8 prefix chars + 43 base64url chars of 32 bytes.
        assert_eq!(a.as_str().len(), 8 + 43);
        assert!(is_sha256_hex(&a.hash()));
        assert_eq!(a.hash(), sha256_hex(a.as_str()));
    }

    #[test]
    fn constant_time_eq_checks_exact_equality() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
