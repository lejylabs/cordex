//! Ed25519 verification of HTTP interactions.
//!
//! Discord signs `timestamp + body` with the application's key and sends
//! `X-Signature-Ed25519` (hex) and `X-Signature-Timestamp`. Verify on the
//! raw body **before** parsing JSON; answer `401` when it fails.
//!
//! Works in any web framework:
//!
//! ```
//! use cordex_interactions::verify::{PublicKey, verify_signature};
//!
//! // "Public Key" from the developer portal (General Information).
//! let key = PublicKey::from_hex(
//!     "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c",
//! ).unwrap();
//! let ok = verify_signature(&key, "00".repeat(64).as_str(), "1700000000", b"{}");
//! assert!(ok.is_err());
//! ```

use cordex_model::interaction::{Interaction, InteractionResponse, InteractionType};
use ed25519_dalek::{Signature, VerifyingKey};

use crate::error::InteractionError;

/// Header with the hex signature.
pub const SIGNATURE_HEADER: &str = "x-signature-ed25519";
/// Header with the signed timestamp.
pub const TIMESTAMP_HEADER: &str = "x-signature-timestamp";
/// Default maximum age of `X-Signature-Timestamp` in seconds (5 minutes) for
/// replay protection.
pub const DEFAULT_MAX_TIMESTAMP_AGE_SECS: u64 = 300;

/// The application's public key (developer portal → General Information).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKey(VerifyingKey);

impl PublicKey {
    /// Parse the 64-character hex key shown in the developer portal.
    pub fn from_hex(hex: &str) -> Result<Self, InteractionError> {
        let bytes: [u8; 32] =
            decode_hex(hex.trim()).ok_or_else(|| invalid_key("expected 64 hex characters"))?;
        Self::from_bytes(&bytes)
    }

    /// Key from its 32 raw bytes.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, InteractionError> {
        VerifyingKey::from_bytes(bytes)
            .map(Self)
            .map_err(|_| invalid_key("not a valid Ed25519 point"))
    }
}

/// Check `signature_hex` over `timestamp + body`. Uses strict verification
/// (rejects malleable and small-order signatures).
pub fn verify_signature(
    key: &PublicKey,
    signature_hex: &str,
    timestamp: &str,
    body: &[u8],
) -> Result<(), InteractionError> {
    let sig: [u8; 64] = decode_hex(signature_hex.trim()).ok_or(InteractionError::BadSignature)?;
    let signature = Signature::from_bytes(&sig);
    let mut message = Vec::with_capacity(timestamp.len() + body.len());
    message.extend_from_slice(timestamp.as_bytes());
    message.extend_from_slice(body);
    key.0
        .verify_strict(&message, &signature)
        .map_err(|_| InteractionError::BadSignature)
}

/// Result of [`verify_and_parse`]: either a Discord `PING` (with the ready-to-serialize
/// `PONG` response) or a verified [`Interaction`] ready to dispatch.
#[derive(Debug)]
pub enum VerifiedPayload {
    /// Discord's endpoint verification `PING` (`type = 1`). Return the
    /// contained [`InteractionResponse`] as `200 OK` JSON (`{"type":1}`).
    Ping(Box<InteractionResponse>),
    /// A verified application command, component, modal, or autocomplete interaction.
    Interaction(Box<Interaction>),
}

/// Check that `timestamp` (Unix seconds) is within `max_age_secs` of `now_unix_secs`.
///
/// Works on `wasm32` because the caller passes the host clock (`Date.now() / 1000`
/// in Cloudflare Workers / JS, or `SystemTime::now()` on native targets).
pub fn is_timestamp_fresh(timestamp: &str, now_unix_secs: u64, max_age_secs: u64) -> bool {
    let Ok(secs) = timestamp.trim().parse::<u64>() else {
        return false;
    };
    now_unix_secs.abs_diff(secs) <= max_age_secs
}

/// Verify an incoming Discord HTTP interaction request and parse its JSON body.
///
/// Designed for serverless and custom HTTP runtimes (Cloudflare Workers,
/// Deno Deploy, Fastly Compute, AWS Lambda, Axum, Actix):
///
/// 1. Verifies the Ed25519 signature over `timestamp + body` **before** parsing JSON.
/// 2. When `now_unix_secs` is `Some(now)`, rejects timestamps older (or further
///    in the future) than `max_age_secs.unwrap_or(DEFAULT_MAX_TIMESTAMP_AGE_SECS)`
///    with [`InteractionError::BadSignature`].
/// 3. Deserializes [`Interaction`] and splits out `PING` (`type = 1`) into
///    [`VerifiedPayload::Ping`] with a ready [`InteractionResponse::pong()`].
pub fn verify_and_parse(
    key: &PublicKey,
    signature_hex: &str,
    timestamp: &str,
    body: &[u8],
    now_unix_secs: Option<u64>,
    max_age_secs: Option<u64>,
) -> Result<VerifiedPayload, InteractionError> {
    verify_signature(key, signature_hex, timestamp, body)?;
    if let Some(now) = now_unix_secs {
        let max_age = max_age_secs.unwrap_or(DEFAULT_MAX_TIMESTAMP_AGE_SECS);
        if !is_timestamp_fresh(timestamp, now, max_age) {
            return Err(InteractionError::BadSignature);
        }
    }
    let text = std::str::from_utf8(body).map_err(|e| {
        InteractionError::InvalidResponse(format!("invalid UTF-8 body: {e}").into())
    })?;
    let interaction: Interaction = serde_json::from_str(text).map_err(|e| {
        InteractionError::InvalidResponse(format!("invalid interaction JSON: {e}").into())
    })?;
    if interaction.kind == InteractionType::Ping {
        Ok(VerifiedPayload::Ping(Box::new(InteractionResponse::pong())))
    } else {
        Ok(VerifiedPayload::Interaction(Box::new(interaction)))
    }
}

fn invalid_key(why: &str) -> InteractionError {
    InteractionError::InvalidPublicKey(format!("invalid public key: {why}").into())
}

/// Decode exactly `N` bytes of hex (upper- or lowercase).
fn decode_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let raw = hex.as_bytes();
    if raw.len() != N * 2 {
        return None;
    }
    let mut out = [0_u8; N];
    for (byte, pair) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
        *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(out)
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    pub(crate) fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    pub(crate) fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    pub(crate) fn sign(timestamp: &str, body: &[u8]) -> String {
        let mut msg = timestamp.as_bytes().to_vec();
        msg.extend_from_slice(body);
        hex(&signing_key().sign(&msg).to_bytes())
    }

    pub(crate) fn public_key() -> PublicKey {
        PublicKey::from_hex(&hex(signing_key().verifying_key().as_bytes())).unwrap()
    }

    #[test]
    fn valid_and_tampered() {
        let key = public_key();
        let sig = sign("1700000000", b"{\"type\":1}");
        verify_signature(&key, &sig, "1700000000", b"{\"type\":1}").unwrap();
        verify_signature(&key, &sig.to_uppercase(), "1700000000", b"{\"type\":1}").unwrap();
        assert!(verify_signature(&key, &sig, "1700000001", b"{\"type\":1}").is_err());
        assert!(verify_signature(&key, &sig, "1700000000", b"{\"type\":2}").is_err());
        assert!(verify_signature(&key, "zz", "1700000000", b"{}").is_err());
        assert!(verify_signature(&key, &"0".repeat(128), "1700000000", b"{}").is_err());
    }

    #[test]
    fn key_parsing() {
        assert!(PublicKey::from_hex("abc").is_err());
        assert!(PublicKey::from_hex(&"g".repeat(64)).is_err());
        assert_eq!(public_key(), public_key());
    }

    #[test]
    fn verify_and_parse_handles_ping_command_and_replay() {
        let key = public_key();
        let ping = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
        let cmd = br#"{"id":"42","application_id":"2","type":2,"token":"t","version":1,"data":{"id":"3","name":"ping","type":1}}"#;
        let ts = "1700000000";

        let ping_sig = sign(ts, ping);
        let parsed =
            verify_and_parse(&key, &ping_sig, ts, ping, Some(1_700_000_010), None).unwrap();
        assert!(matches!(parsed, VerifiedPayload::Ping(_)));

        // Stale timestamp (> 5 min) rejected.
        assert!(matches!(
            verify_and_parse(&key, &ping_sig, ts, ping, Some(1_700_000_500), None),
            Err(InteractionError::BadSignature)
        ));

        // Valid command returns Interaction.
        let cmd_sig = sign(ts, cmd);
        let parsed = verify_and_parse(&key, &cmd_sig, ts, cmd, Some(1_700_000_005), None).unwrap();
        match parsed {
            VerifiedPayload::Interaction(i) => assert_eq!(i.id.get(), 42),
            VerifiedPayload::Ping(_) => panic!("expected command interaction"),
        }
    }
}
