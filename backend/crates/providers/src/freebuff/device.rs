use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::freebuff::protocol::{HEADER_DEVICE_KEY, HEADER_DEVICE_SIG, HEADER_DEVICE_TS};

pub const FREEBUFF_DEVICE_SIGNATURE_VERSION: &str = "freebuff-device-v1";
const DEVICE_KEY_FILE: &str = "freebuff-device-key.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceKeyRecord {
    #[serde(default = "record_version")]
    pub version: u8,
    #[serde(rename = "publicKey")]
    pub public_key: String,
    #[serde(rename = "privateKey")]
    pub private_key: String,
    #[serde(default)]
    pub registrations: HashMap<String, String>,
}

fn record_version() -> u8 {
    1
}

pub struct DeviceSigner {
    key_pair: Ed25519KeyPair,
    key_id: String,
}

pub fn build_device_signature_payload(
    method: &str,
    path: &str,
    timestamp_ms: i64,
    body_sha256: &str,
    fetch_id: Option<&str>,
) -> String {
    [
        FREEBUFF_DEVICE_SIGNATURE_VERSION.to_string(),
        method.to_ascii_uppercase(),
        path.to_string(),
        timestamp_ms.to_string(),
        body_sha256.to_string(),
        fetch_id.unwrap_or("").to_string(),
    ]
    .join("\n")
}

impl DeviceSigner {
    pub fn sign_headers(
        &self,
        method: &str,
        path: &str,
        timestamp_ms: i64,
        body: &[u8],
        fetch_id: Option<&str>,
    ) -> Vec<(String, String)> {
        let body_sha256 = hex::encode(Sha256::digest(body));
        let payload =
            build_device_signature_payload(method, path, timestamp_ms, &body_sha256, fetch_id);
        let signature = self.key_pair.sign(payload.as_bytes());
        vec![
            (HEADER_DEVICE_KEY.to_string(), self.key_id.clone()),
            (HEADER_DEVICE_TS.to_string(), timestamp_ms.to_string()),
            (
                HEADER_DEVICE_SIG.to_string(),
                URL_SAFE_NO_PAD.encode(signature.as_ref()),
            ),
        ]
    }
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(dir) = env::var("TESIE_DATA_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if cfg!(windows)
        && let Ok(dir) = env::var("LOCALAPPDATA")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir.trim()).join("Tesie");
    }
    if let Ok(dir) = env::var("XDG_DATA_HOME")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir.trim()).join("tesie");
    }
    let home = env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".local/share/tesie")
}

pub fn writable_record_path(override_path: Option<&Path>) -> PathBuf {
    if let Some(p) = override_path {
        p.to_path_buf()
    } else {
        default_data_dir().join(DEVICE_KEY_FILE)
    }
}

pub fn official_device_key_path() -> Option<PathBuf> {
    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .ok()?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(trimmed)
            .join(".config")
            .join("manicode")
            .join("device-key.json"),
    )
}

pub fn scope_for(origin: &str, token: &str, account_id: Option<&str>) -> String {
    let host = origin.trim_end_matches('/');
    if let Some(account_id) = account_id.map(str::trim).filter(|id| !id.is_empty()) {
        return format!("{host} user:{account_id}");
    }
    let digest = hex::encode(Sha256::digest(token.as_bytes()));
    format!("{host} token:{}", &digest[..32])
}

pub fn pick_origin_registration(record: &DeviceKeyRecord, origin: &str) -> Option<String> {
    let prefix = format!("{} ", origin.trim_end_matches('/'));
    for (scope, key_id) in &record.registrations {
        if scope.starts_with(&prefix) && !key_id.trim().is_empty() {
            return Some(key_id.clone());
        }
    }
    None
}

fn load_record_from_file(path: &Path) -> Option<DeviceKeyRecord> {
    let raw = fs::read_to_string(path).ok()?;
    let record = serde_json::from_str::<DeviceKeyRecord>(&raw).ok()?;
    key_pair_from_record(&record)?;
    Some(record)
}

/// Returns `(record, persistable)`. Checks the official CLI key read-only first
/// (unless an explicit test override path is supplied), then falls back to Tesie's
/// writable key file (creating a fresh Ed25519 key pair if absent).
pub fn load_or_create_record(override_path: Option<&Path>) -> Option<(DeviceKeyRecord, bool)> {
    if override_path.is_none()
        && let Some(official_path) = official_device_key_path()
        && let Some(record) = load_record_from_file(&official_path)
    {
        return Some((record, false));
    }
    let path = writable_record_path(override_path);
    if let Some(record) = load_record_from_file(&path) {
        return Some((record, true));
    }
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).ok()?;
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).ok()?;
    let record = DeviceKeyRecord {
        version: record_version(),
        public_key: URL_SAFE_NO_PAD.encode(key_pair.public_key().as_ref()),
        private_key: URL_SAFE_NO_PAD.encode(pkcs8.as_ref()),
        registrations: HashMap::new(),
    };
    let _ = save_record(&record, override_path);
    Some((record, true))
}

pub fn save_record(record: &DeviceKeyRecord, override_path: Option<&Path>) -> std::io::Result<()> {
    let path = writable_record_path(override_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4()));
    let data = serde_json::to_vec(record).unwrap_or_default();
    fs::write(&tmp, data)?;
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub fn signer_for_record(record: &DeviceKeyRecord, key_id: &str) -> Option<DeviceSigner> {
    Some(DeviceSigner {
        key_pair: key_pair_from_record(record)?,
        key_id: key_id.to_string(),
    })
}

pub fn verify_device_signature(
    method: &str,
    path: &str,
    timestamp_ms: i64,
    body: &[u8],
    fetch_id: Option<&str>,
    public_key_b64url: &str,
    signature_b64url: &str,
) -> bool {
    let Ok(pub_raw) = URL_SAFE_NO_PAD.decode(public_key_b64url.trim()) else {
        return false;
    };
    let Ok(sig_raw) = URL_SAFE_NO_PAD.decode(signature_b64url.trim()) else {
        return false;
    };
    let body_sha256 = hex::encode(Sha256::digest(body));
    let payload =
        build_device_signature_payload(method, path, timestamp_ms, &body_sha256, fetch_id);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, pub_raw)
        .verify(payload.as_bytes(), &sig_raw)
        .is_ok()
}

fn key_pair_from_record(record: &DeviceKeyRecord) -> Option<Ed25519KeyPair> {
    if record.version != record_version() {
        return None;
    }
    let private_key = URL_SAFE_NO_PAD.decode(record.private_key.trim()).ok()?;
    Ed25519KeyPair::from_pkcs8(&private_key).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ED25519, UnparsedPublicKey};

    #[test]
    fn signs_and_verifies_canonical_payload() {
        let temp_path =
            std::env::temp_dir().join(format!("tesie-fb-key-{}.json", uuid::Uuid::new_v4()));
        let (record, persistable) = load_or_create_record(Some(&temp_path)).unwrap();
        assert!(persistable);
        let signer = signer_for_record(&record, "key-123").unwrap();
        let body = br#"{"model":"fbm1.abc","messages":[]}"#;
        let headers = signer.sign_headers(
            "POST",
            "/api/v1/chat/completions",
            1_795_000_000_000,
            body,
            Some("fbf1.xyz"),
        );

        let key_id = &headers.iter().find(|(k, _)| k == HEADER_DEVICE_KEY).unwrap().1;
        let ts = &headers.iter().find(|(k, _)| k == HEADER_DEVICE_TS).unwrap().1;
        let sig_b64 = &headers.iter().find(|(k, _)| k == HEADER_DEVICE_SIG).unwrap().1;
        assert_eq!(key_id, "key-123");
        assert_eq!(ts, "1795000000000");

        let payload = build_device_signature_payload(
            "POST",
            "/api/v1/chat/completions",
            1_795_000_000_000,
            &hex::encode(Sha256::digest(body)),
            Some("fbf1.xyz"),
        );
        let pub_raw = URL_SAFE_NO_PAD.decode(&record.public_key).unwrap();
        let sig_raw = URL_SAFE_NO_PAD.decode(sig_b64).unwrap();
        UnparsedPublicKey::new(&ED25519, pub_raw)
            .verify(payload.as_bytes(), &sig_raw)
            .expect("Ed25519 signature must verify");

        let _ = fs::remove_file(temp_path);
    }

    #[test]
    fn scope_and_origin_registration_fallback() {
        let mut record = DeviceKeyRecord {
            version: 1,
            public_key: "pub".into(),
            private_key: "priv".into(),
            registrations: HashMap::new(),
        };
        record
            .registrations
            .insert("https://www.codebuff.com user:abc".into(), "kid-1".into());
        assert_eq!(
            pick_origin_registration(&record, "https://www.codebuff.com/"),
            Some("kid-1".into())
        );
        assert_eq!(
            pick_origin_registration(&record, "https://example.com"),
            None
        );
        assert_eq!(
            scope_for("https://www.codebuff.com/", "tok", Some("u1")),
            "https://www.codebuff.com user:u1"
        );
        assert!(
            scope_for("https://www.codebuff.com/", "tok", None)
                .starts_with("https://www.codebuff.com token:")
        );
    }
}
