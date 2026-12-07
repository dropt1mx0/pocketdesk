use argon2::Argon2;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, Key, Nonce,
    aead::{Aead, KeyInit},
};
use chrono::Utc;
use ed25519_dalek::{SigningKey, VerifyingKey};
use rand::{RngCore, rngs::OsRng};
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

#[derive(Debug, Error)]
pub enum KeystoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("AEAD encryption/decryption failed (wrong master secret or corrupted keystore)")]
    Aead,
    #[error("key derivation failed: {0}")]
    Kdf(String),
    #[error("TLS certificate generation failed: {0}")]
    Cert(String),
    #[error("invalid key format: {0}")]
    InvalidKey(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedDevice {
    pub device_id: String,
    pub device_name: String,
    pub ed25519_pub_b64: String,
    pub paired_at_ms: i64,
    pub last_seen_ms: i64,
}

#[derive(Serialize, Deserialize, Zeroize)]
#[zeroize(drop)]
struct SealedKeystorePayload {
    host_id: String,
    host_name: String,
    host_ed25519_secret_b64: String,
    tls_cert_pem: String,
    tls_key_pem: String,
    tls_cert_der_b64: String,
    spki_sha256: String,
    #[zeroize(skip)]
    trusted_devices: HashMap<String, TrustedDevice>,
}

#[derive(Serialize, Deserialize)]
struct EncryptedDiskFile {
    version: u8,
    kdf_salt_b64: String,
    nonce_b64: String,
    ciphertext_b64: String,
}

pub struct Keystore {
    dir: PathBuf,
    master_key: Zeroizing<[u8; 32]>,
    payload: SealedKeystorePayload,
}

impl Keystore {
    /// Opens an existing encrypted keystore or initializes a new one with fresh cryptographic keys.
    pub fn open_or_init(dir: impl AsRef<Path>, host_name: &str, extra_sans: &[String]) -> Result<Self, KeystoreError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        set_dir_private(&dir)?;

        let enc_path = dir.join("keystore.enc");
        let seal_path = dir.join("keystore.seal");

        if enc_path.exists() {
            let disk_raw = fs::read_to_string(&enc_path)?;
            let disk: EncryptedDiskFile = serde_json::from_str(&disk_raw)?;
            let salt = B64
                .decode(&disk.kdf_salt_b64)
                .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?;
            let master_secret = load_or_create_machine_secret(&seal_path)?;
            let master_key = derive_master_key(&master_secret, &salt)?;
            let cipher = ChaCha20Poly1305::new(Key::from_slice(&*master_key));
            let nonce_bytes = B64
                .decode(&disk.nonce_b64)
                .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?;
            if nonce_bytes.len() != 12 {
                return Err(KeystoreError::Aead);
            }
            let ciphertext = B64
                .decode(&disk.ciphertext_b64)
                .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?;
            let plaintext = Zeroizing::new(
                cipher
                    .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext.as_ref())
                    .map_err(|_| KeystoreError::Aead)?,
            );
            let payload: SealedKeystorePayload = serde_json::from_slice(&plaintext)?;
            return Ok(Self {
                dir,
                master_key,
                payload,
            });
        }

        // First launch: generate fresh Ed25519 host identity & ECDSA P-256 TLS cert
        let mut seed = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(&mut *seed);
        let signing_key = SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();
        let host_id = hex::encode(&Sha256::digest(verifying_key.as_bytes())[..16]);

        let mut sans = vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
            host_name.to_string(),
        ];
        for s in extra_sans {
            if !sans.contains(s) {
                sans.push(s.clone());
            }
        }

        let mut params = CertificateParams::new(sans).map_err(|e| KeystoreError::Cert(e.to_string()))?;
        params
            .distinguished_name
            .push(DnType::CommonName, format!("PocketDesk Host {host_name}"));
        let tls_keypair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| KeystoreError::Cert(e.to_string()))?;
        let cert = params
            .self_signed(&tls_keypair)
            .map_err(|e| KeystoreError::Cert(e.to_string()))?;
        let cert_der = cert.der().to_vec();
        let spki_sha256 = hex::encode(Sha256::digest(tls_keypair.public_key_der()));

        let payload = SealedKeystorePayload {
            host_id,
            host_name: host_name.to_string(),
            host_ed25519_secret_b64: B64.encode(signing_key.to_bytes()),
            tls_cert_pem: cert.pem(),
            tls_key_pem: tls_keypair.serialize_pem(),
            tls_cert_der_b64: B64.encode(&cert_der),
            spki_sha256,
            trusted_devices: HashMap::new(),
        };

        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        let master_secret = load_or_create_machine_secret(&seal_path)?;
        let master_key = derive_master_key(&master_secret, &salt)?;

        let ks = Self {
            dir,
            master_key,
            payload,
        };
        ks.save_with_salt(&salt)?;
        Ok(ks)
    }

    pub fn host_id(&self) -> &str {
        &self.payload.host_id
    }

    pub fn host_name(&self) -> &str {
        &self.payload.host_name
    }

    pub fn spki_sha256(&self) -> &str {
        &self.payload.spki_sha256
    }

    pub fn signing_key(&self) -> Result<SigningKey, KeystoreError> {
        let raw = Zeroizing::new(
            B64.decode(&self.payload.host_ed25519_secret_b64)
                .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?,
        );
        let arr: [u8; 32] = raw
            .as_slice()
            .try_into()
            .map_err(|_| KeystoreError::InvalidKey("expected 32-byte Ed25519 seed".into()))?;
        Ok(SigningKey::from_bytes(&arr))
    }

    pub fn verifying_key(&self) -> Result<VerifyingKey, KeystoreError> {
        Ok(self.signing_key()?.verifying_key())
    }

    pub fn host_ed25519_pub_b64(&self) -> Result<String, KeystoreError> {
        Ok(B64.encode(self.verifying_key()?.as_bytes()))
    }

    pub fn tls_pem_pair(&self) -> (&str, &str) {
        (&self.payload.tls_cert_pem, &self.payload.tls_key_pem)
    }

    pub fn get_device(&self, device_id: &str) -> Option<&TrustedDevice> {
        self.payload.trusted_devices.get(device_id)
    }

    pub fn list_devices(&self) -> Vec<TrustedDevice> {
        self.payload.trusted_devices.values().cloned().collect()
    }

    pub fn register_device(&mut self, device_name: String, ed25519_pub_b64: String) -> Result<TrustedDevice, KeystoreError> {
        let pub_bytes = B64
            .decode(&ed25519_pub_b64)
            .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?;
        let arr: [u8; 32] = pub_bytes
            .try_into()
            .map_err(|_| KeystoreError::InvalidKey("expected 32-byte Ed25519 public key".into()))?;
        let _ = VerifyingKey::from_bytes(&arr)
            .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?;

        let device_id = hex::encode(&Sha256::digest(&arr)[..16]);
        let now = Utc::now().timestamp_millis();
        let dev = TrustedDevice {
            device_id: device_id.clone(),
            device_name,
            ed25519_pub_b64,
            paired_at_ms: now,
            last_seen_ms: now,
        };
        self.payload.trusted_devices.insert(device_id, dev.clone());
        self.persist()?;
        Ok(dev)
    }

    pub fn touch_device(&mut self, device_id: &str) -> Result<(), KeystoreError> {
        if let Some(d) = self.payload.trusted_devices.get_mut(device_id) {
            d.last_seen_ms = Utc::now().timestamp_millis();
            self.persist()?;
        }
        Ok(())
    }

    pub fn revoke_device(&mut self, device_id: &str) -> Result<bool, KeystoreError> {
        let removed = self.payload.trusted_devices.remove(device_id).is_some();
        if removed {
            self.persist()?;
        }
        Ok(removed)
    }

    fn persist(&self) -> Result<(), KeystoreError> {
        let enc_path = self.dir.join("keystore.enc");
        let existing_salt = if enc_path.exists() {
            let disk: EncryptedDiskFile = serde_json::from_str(&fs::read_to_string(&enc_path)?)?;
            B64.decode(&disk.kdf_salt_b64)
                .map_err(|e| KeystoreError::InvalidKey(e.to_string()))?
        } else {
            let mut s = vec![0u8; 16];
            OsRng.fill_bytes(&mut s);
            s
        };
        self.save_with_salt(&existing_salt)
    }

    fn save_with_salt(&self, salt: &[u8]) -> Result<(), KeystoreError> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&*self.master_key));
        let mut nonce = [0u8; 12];
        OsRng.fill_bytes(&mut nonce);

        let plaintext = Zeroizing::new(serde_json::to_vec(&self.payload)?);
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_ref())
            .map_err(|_| KeystoreError::Aead)?;

        let disk = EncryptedDiskFile {
            version: 1,
            kdf_salt_b64: B64.encode(salt),
            nonce_b64: B64.encode(nonce),
            ciphertext_b64: B64.encode(ciphertext),
        };
        let enc_path = self.dir.join("keystore.enc");
        let tmp_path = self.dir.join("keystore.enc.tmp");
        fs::write(&tmp_path, serde_json::to_vec_pretty(&disk)?)?;
        set_file_private(&tmp_path)?;
        fs::rename(&tmp_path, &enc_path)?;
        set_file_private(&enc_path)?;
        Ok(())
    }
}

fn load_or_create_machine_secret(seal_path: &Path) -> Result<Zeroizing<Vec<u8>>, KeystoreError> {
    if let Ok(pass) = std::env::var("POCKETDESK_PASSPHRASE") {
        if !pass.is_empty() {
            return Ok(Zeroizing::new(pass.into_bytes()));
        }
    }
    let machine_id = fs::read_to_string("/etc/machine-id").unwrap_or_else(|_| "pocketdesk-local".into());
    let local_seal = if seal_path.exists() {
        Zeroizing::new(fs::read(seal_path)?)
    } else {
        let mut bytes = Zeroizing::new(vec![0u8; 32]);
        OsRng.fill_bytes(&mut bytes);
        fs::write(seal_path, &*bytes)?;
        set_file_private(seal_path)?;
        bytes
    };
    let mut combined = Zeroizing::new(Vec::with_capacity(machine_id.len() + local_seal.len()));
    combined.extend_from_slice(machine_id.trim().as_bytes());
    combined.extend_from_slice(&local_seal);
    Ok(combined)
}

fn derive_master_key(secret: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, KeystoreError> {
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(secret, salt, &mut *out)
        .map_err(|e| KeystoreError::Kdf(e.to_string()))?;
    Ok(out)
}

#[cfg(unix)]
fn set_dir_private(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_dir_private(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}

#[cfg(unix)]
fn set_file_private(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_file_private(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystore_encrypts_secrets_and_persists_trusted_devices() {
        let tmp = std::env::temp_dir().join(format!("pd_ks_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let mut ks = Keystore::open_or_init(&tmp, "test-laptop", &[]).unwrap();
        let raw_file = fs::read_to_string(tmp.join("keystore.enc")).unwrap();
        assert!(!raw_file.contains("BEGIN PRIVATE KEY"));
        assert!(!raw_file.contains("host_ed25519_secret_b64"));

        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pub_b64 = B64.encode(sk.verifying_key().as_bytes());
        let dev = ks.register_device("Pixel 9".into(), pub_b64.clone()).unwrap();

        let ks2 = Keystore::open_or_init(&tmp, "test-laptop", &[]).unwrap();
        assert_eq!(ks2.host_id(), ks.host_id());
        assert_eq!(ks2.get_device(&dev.device_id).unwrap().ed25519_pub_b64, pub_b64);
        let _ = fs::remove_dir_all(&tmp);
    }
}
