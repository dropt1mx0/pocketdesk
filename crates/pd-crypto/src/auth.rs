use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chrono::Utc;
use ed25519_dalek::{Signature, Signer, Verifier, VerifyingKey};
use rand::{RngCore, rngs::OsRng};
use thiserror::Error;

use crate::Keystore;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("challenge expired")]
    ChallengeExpired,
    #[error("unknown or untrusted device")]
    UntrustedDevice,
    #[error("public key mismatch for device")]
    KeyMismatch,
    #[error("invalid client signature")]
    InvalidSignature,
    #[error("malformed auth field: {0}")]
    Malformed(String),
}

#[derive(Debug, Clone)]
pub struct ActiveChallenge {
    pub host_id: String,
    pub host_name: String,
    pub host_ed25519_pub: String,
    pub nonce_b64: String,
    pub timestamp_ms: i64,
    pub spki_sha256: String,
    pub host_sig: String,
}

pub struct AuthService;

impl AuthService {
    pub fn issue_challenge(ks: &Keystore) -> Result<ActiveChallenge, AuthError> {
        let mut nonce = [0u8; 32];
        OsRng.fill_bytes(&mut nonce);
        let nonce_b64 = B64.encode(nonce);
        let timestamp_ms = Utc::now().timestamp_millis();
        let signing_key = ks
            .signing_key()
            .map_err(|e| AuthError::Malformed(e.to_string()))?;
        let host_ed25519_pub = ks
            .host_ed25519_pub_b64()
            .map_err(|e| AuthError::Malformed(e.to_string()))?;

        let transcript = challenge_transcript(
            &nonce_b64,
            ks.host_id(),
            timestamp_ms,
            ks.spki_sha256(),
        );
        let host_sig = B64.encode(signing_key.sign(transcript.as_bytes()).to_bytes());

        Ok(ActiveChallenge {
            host_id: ks.host_id().to_string(),
            host_name: ks.host_name().to_string(),
            host_ed25519_pub,
            nonce_b64,
            timestamp_ms,
            spki_sha256: ks.spki_sha256().to_string(),
            host_sig,
        })
    }

    pub fn verify_response(
        ks: &Keystore,
        challenge: &ActiveChallenge,
        device_id: &str,
        client_ed25519_pub: &str,
        client_sig_b64: &str,
    ) -> Result<(), AuthError> {
        let now = Utc::now().timestamp_millis();
        if (now - challenge.timestamp_ms).abs() > 60_000 {
            return Err(AuthError::ChallengeExpired);
        }

        let Some(dev) = ks.get_device(device_id) else {
            return Err(AuthError::UntrustedDevice);
        };
        if dev.ed25519_pub_b64 != client_ed25519_pub {
            return Err(AuthError::KeyMismatch);
        }

        let pk_raw = B64
            .decode(client_ed25519_pub)
            .map_err(|e| AuthError::Malformed(e.to_string()))?;
        let pk_arr: [u8; 32] = pk_raw
            .try_into()
            .map_err(|_| AuthError::Malformed("expected 32-byte Ed25519 key".into()))?;
        let verifying_key =
            VerifyingKey::from_bytes(&pk_arr).map_err(|e| AuthError::Malformed(e.to_string()))?;

        let sig_raw = B64
            .decode(client_sig_b64)
            .map_err(|e| AuthError::Malformed(e.to_string()))?;
        let sig_arr: [u8; 64] = sig_raw
            .try_into()
            .map_err(|_| AuthError::Malformed("expected 64-byte signature".into()))?;
        let signature = Signature::from_bytes(&sig_arr);

        let transcript = challenge_transcript(
            &challenge.nonce_b64,
            &challenge.host_id,
            challenge.timestamp_ms,
            &challenge.spki_sha256,
        );
        verifying_key
            .verify(transcript.as_bytes(), &signature)
            .map_err(|_| AuthError::InvalidSignature)?;
        Ok(())
    }
}

pub fn challenge_transcript(
    nonce_b64: &str,
    host_id: &str,
    timestamp_ms: i64,
    spki_sha256: &str,
) -> String {
    format!("{nonce_b64}:{host_id}:{timestamp_ms}:{spki_sha256}")
}
