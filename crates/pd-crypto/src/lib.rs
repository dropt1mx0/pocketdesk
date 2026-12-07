//! Zero-Trust security primitives for PocketDesk:
//! - Encrypted at-rest keystore (ChaCha20-Poly1305 + Argon2id)
//! - X25519 + Ed25519 + PIN-bound QR pairing
//! - Mutual Ed25519 challenge-response authentication
//! - Sliding-window rate limiting with exponential lockout
//! - Append-only local JSONL audit logging

pub mod audit;
pub mod auth;
pub mod keystore;
pub mod pairing;
pub mod ratelimit;

pub use audit::AuditLog;
pub use auth::{ActiveChallenge, AuthService};
pub use keystore::{Keystore, KeystoreError, TrustedDevice};
pub use pairing::{PairingError, PairingManager, PairingSessionView};
pub use ratelimit::{RateLimitError, RateLimiter};
