use base64::{Engine as _, engine::general_purpose::{STANDARD as B64, URL_SAFE_NO_PAD as B64URL}};
use chrono::Utc;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use pd_protocol::{PairPayload, PairRequest};
use qrcode::{QrCode, render::unicode};
use rand::{Rng, RngCore, rngs::OsRng};
use sha2::Sha256;
use std::collections::HashMap;
use subtle::ConstantTimeEq;
use thiserror::Error;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519Secret};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Error)]
pub enum PairingError {
    #[error("pairing session not found or already consumed")]
    NotFound,
    #[error("pairing session expired")]
    Expired,
    #[error("pairing session locked due to too many invalid PIN attempts")]
    TooManyAttempts,
    #[error("invalid PIN or cryptographic pairing proof")]
    InvalidProof,
    #[error("invalid client key or signature encoding: {0}")]
    MalformedKey(String),
}

pub struct PairingSessionView {
    pub payload: PairPayload,
    pub pin: String,
    pub pairing_uri: String,
    pub qr_ascii: String,
}

struct ActivePairing {
    payload: PairPayload,
    pin: String,
    ephemeral_secret: X25519Secret,
    attempts: u8,
}

pub struct PairingManager {
    sessions: HashMap<String, ActivePairing>,
}

impl Default for PairingManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingManager {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
        }
    }

    pub fn create_session(
        &mut self,
        host_id: &str,
        host_name: &str,
        endpoints: Vec<String>,
        spki_sha256: &str,
        host_ed25519_pub: &str,
        ttl_secs: i64,
    ) -> PairingSessionView {
        // Purge expired sessions
        let now = Utc::now().timestamp_millis();
        self.sessions.retain(|_, s| s.payload.expires_at_ms > now);

        let mut nonce_raw = [0u8; 16];
        OsRng.fill_bytes(&mut nonce_raw);
        let pairing_nonce = hex::encode(nonce_raw);

        let pin_num: u32 = OsRng.gen_range(0..1_000_000);
        let pin = format!("{pin_num:06}");

        let ephemeral_secret = X25519Secret::random_from_rng(OsRng);
        let ephemeral_pub = X25519PublicKey::from(&ephemeral_secret);
        let host_x25519_pub = B64.encode(ephemeral_pub.as_bytes());

        let payload = PairPayload {
            version: 1,
            host_id: host_id.to_string(),
            host_name: host_name.to_string(),
            endpoints,
            spki_sha256: spki_sha256.to_string(),
            host_ed25519_pub: host_ed25519_pub.to_string(),
            host_x25519_pub,
            pairing_nonce: pairing_nonce.clone(),
            expires_at_ms: now + ttl_secs * 1000,
        };

        let payload_json = serde_json::to_vec(&payload).unwrap_or_default();
        let encoded_payload = B64URL.encode(&payload_json);
        let pairing_uri = if let Some(primary) = payload
            .endpoints
            .first()
            .filter(|e| e.starts_with("https://") || e.starts_with("http://"))
        {
            format!(
                "{}/#pair={}&pin={}",
                primary.trim_end_matches('/'),
                encoded_payload,
                pin
            )
        } else {
            format!("pocketdesk://pair?v=1&data={encoded_payload}&pin={pin}")
        };

        let qr_ascii = QrCode::new(pairing_uri.as_bytes())
            .map(|code| {
                code.render::<unicode::Dense1x2>()
                    .dark_color(unicode::Dense1x2::Light)
                    .light_color(unicode::Dense1x2::Dark)
                    .build()
            })
            .unwrap_or_else(|_| pairing_uri.clone());

        self.sessions.insert(
            pairing_nonce,
            ActivePairing {
                payload: payload.clone(),
                pin: pin.clone(),
                ephemeral_secret,
                attempts: 0,
            },
        );

        PairingSessionView {
            payload,
            pin,
            pairing_uri,
            qr_ascii,
        }
    }

    pub fn verify_and_consume(&mut self, req: &PairRequest) -> Result<(String, String), PairingError> {
        let now = Utc::now().timestamp_millis();
        let Some(session) = self.sessions.get_mut(&req.pairing_nonce) else {
            return Err(PairingError::NotFound);
        };
        if session.payload.expires_at_ms < now {
            self.sessions.remove(&req.pairing_nonce);
            return Err(PairingError::Expired);
        }
        if session.attempts >= 5 {
            self.sessions.remove(&req.pairing_nonce);
            return Err(PairingError::TooManyAttempts);
        }
        session.attempts += 1;

        let client_x_raw = B64
            .decode(&req.client_x25519_pub)
            .map_err(|e| PairingError::MalformedKey(e.to_string()))?;
        let client_x_arr: [u8; 32] = client_x_raw
            .try_into()
            .map_err(|_| PairingError::MalformedKey("X25519 pubkey must be 32 bytes".into()))?;
        let client_x_pub = X25519PublicKey::from(client_x_arr);

        let client_ed_raw = B64
            .decode(&req.client_ed25519_pub)
            .map_err(|e| PairingError::MalformedKey(e.to_string()))?;
        let client_ed_arr: [u8; 32] = client_ed_raw
            .as_slice()
            .try_into()
            .map_err(|_| PairingError::MalformedKey("Ed25519 pubkey must be 32 bytes".into()))?;
        let verifying_key = VerifyingKey::from_bytes(&client_ed_arr)
            .map_err(|e| PairingError::MalformedKey(e.to_string()))?;

        // 1. Verify X25519 + PIN HKDF-bound MAC
        let shared = session.ephemeral_secret.diffie_hellman(&client_x_pub);
        let mut ikm = Vec::with_capacity(32 + session.pin.len());
        ikm.extend_from_slice(shared.as_bytes());
        ikm.extend_from_slice(session.pin.as_bytes());
        let hk = Hkdf::<Sha256>::new(Some(session.payload.pairing_nonce.as_bytes()), &ikm);
        let mut pair_key = [0u8; 32];
        hk.expand(b"pocketdesk-pair-v1", &mut pair_key)
            .map_err(|_| PairingError::InvalidProof)?;

        let mut mac = <HmacSha256 as Mac>::new_from_slice(&pair_key)
            .map_err(|_| PairingError::InvalidProof)?;
        mac.update(&client_ed_raw);
        mac.update(session.payload.spki_sha256.as_bytes());
        mac.update(session.payload.pairing_nonce.as_bytes());
        let expected_mac = mac.finalize().into_bytes();

        let provided_mac = hex::decode(&req.pin_mac)
            .map_err(|e| PairingError::MalformedKey(e.to_string()))?;
        if provided_mac.len() != expected_mac.len()
            || expected_mac.as_slice().ct_eq(&provided_mac).unwrap_u8() != 1
        {
            if session.attempts >= 5 {
                self.sessions.remove(&req.pairing_nonce);
            }
            return Err(PairingError::InvalidProof);
        }

        // 2. Verify client Ed25519 signature over pairing transcript
        let sig_raw = B64
            .decode(&req.client_sig)
            .map_err(|e| PairingError::MalformedKey(e.to_string()))?;
        let sig_arr: [u8; 64] = sig_raw
            .try_into()
            .map_err(|_| PairingError::MalformedKey("Ed25519 signature must be 64 bytes".into()))?;
        let signature = Signature::from_bytes(&sig_arr);
        let transcript = format!(
            "{}:{}:{}",
            session.payload.pairing_nonce,
            session.payload.spki_sha256,
            session.payload.host_x25519_pub
        );
        verifying_key
            .verify(transcript.as_bytes(), &signature)
            .map_err(|_| PairingError::InvalidProof)?;

        // Single-use: remove immediately on success
        self.sessions.remove(&req.pairing_nonce);
        Ok((req.device_name.clone(), req.client_ed25519_pub.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn pairing_succeeds_with_valid_pin_and_rejects_wrong_pin() {
        let mut mgr = PairingManager::new();
        let host_sk = SigningKey::from_bytes(&[1u8; 32]);
        let host_pub = B64.encode(host_sk.verifying_key().as_bytes());
        let view = mgr.create_session(
            "host-1",
            "ThinkPad",
            vec!["https://127.0.0.1:8443".into()],
            "spki-abc",
            &host_pub,
            120,
        );

        let client_sk = SigningKey::from_bytes(&[9u8; 32]);
        let client_ed_raw = client_sk.verifying_key().to_bytes();
        let client_ed_b64 = B64.encode(client_ed_raw);
        let client_x_sec = X25519Secret::random_from_rng(OsRng);
        let client_x_pub = B64.encode(X25519PublicKey::from(&client_x_sec).as_bytes());
        let host_x_bytes: [u8; 32] = B64
            .decode(&view.payload.host_x25519_pub)
            .unwrap()
            .try_into()
            .unwrap();
        let shared = client_x_sec.diffie_hellman(&X25519PublicKey::from(host_x_bytes));

        let compute_mac = |pin: &str| {
            let mut ikm = Vec::new();
            ikm.extend_from_slice(shared.as_bytes());
            ikm.extend_from_slice(pin.as_bytes());
            let hk = Hkdf::<Sha256>::new(Some(view.payload.pairing_nonce.as_bytes()), &ikm);
            let mut key = [0u8; 32];
            hk.expand(b"pocketdesk-pair-v1", &mut key).unwrap();
            let mut mac = <HmacSha256 as Mac>::new_from_slice(&key).unwrap();
            mac.update(&client_ed_raw);
            mac.update(view.payload.spki_sha256.as_bytes());
            mac.update(view.payload.pairing_nonce.as_bytes());
            hex::encode(mac.finalize().into_bytes())
        };

        let transcript = format!(
            "{}:{}:{}",
            view.payload.pairing_nonce, view.payload.spki_sha256, view.payload.host_x25519_pub
        );
        let sig = B64.encode(client_sk.sign(transcript.as_bytes()).to_bytes());

        let bad_req = PairRequest {
            pairing_nonce: view.payload.pairing_nonce.clone(),
            device_name: "Phone".into(),
            client_ed25519_pub: client_ed_b64.clone(),
            client_x25519_pub: client_x_pub.clone(),
            pin_mac: compute_mac("000000"),
            client_sig: sig.clone(),
        };
        assert!(matches!(mgr.verify_and_consume(&bad_req), Err(PairingError::InvalidProof)));

        let good_req = PairRequest {
            pin_mac: compute_mac(&view.pin),
            ..bad_req
        };
        let (name, pk) = mgr.verify_and_consume(&good_req).unwrap();
        assert_eq!(name, "Phone");
        assert_eq!(pk, client_ed_b64);
        // Replay fails because session is single-use
        assert!(matches!(mgr.verify_and_consume(&good_req), Err(PairingError::NotFound)));
    }
}
