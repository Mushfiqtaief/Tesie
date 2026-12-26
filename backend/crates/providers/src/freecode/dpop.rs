use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tesie_core::{Result, TesRouteError};

const OID_EC_PUBLIC_KEY: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_PRIME256V1: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

/// P-256 DPoP private key in JWK form (matches the desktop `dpopPrivateJwk`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Jwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
    pub d: String,
}

fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn der_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len < 0x100 {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, (len & 0xff) as u8]
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    out.extend_from_slice(&der_len(content.len()));
    out.extend_from_slice(content);
    out
}

fn der_seq(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    if data.len() < 2 {
        return None;
    }
    let tag = data[0];
    let mut idx = 1;
    let first = data[idx];
    idx += 1;
    let len = if first & 0x80 == 0 {
        first as usize
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || data.len() < idx + n {
            return None;
        }
        let mut len = 0usize;
        for b in &data[idx..idx + n] {
            len = (len << 8) | *b as usize;
        }
        idx += n;
        len
    };
    if data.len() < idx + len {
        return None;
    }
    Some((tag, &data[idx..idx + len], &data[idx + len..]))
}

fn expect_tlv<'a>(data: &'a [u8], tag: u8) -> Option<(&'a [u8], &'a [u8])> {
    let (t, content, rest) = read_tlv(data)?;
    if t != tag {
        return None;
    }
    Some((content, rest))
}

/// Extracts the 32-byte private scalar from a PKCS#8 / SEC1 EC key blob.
fn parse_private_scalar(pkcs8: &[u8]) -> Option<[u8; 32]> {
    let (outer, _) = expect_tlv(pkcs8, 0x30)?;
    let (_, after_version) = expect_tlv(outer, 0x02)?;
    let (_, after_alg) = expect_tlv(after_version, 0x30)?;
    let (inner_key, _) = expect_tlv(after_alg, 0x04)?;
    let (ec_private, _) = expect_tlv(inner_key, 0x30)?;
    let (_, after_ec_version) = expect_tlv(ec_private, 0x02)?;
    let (d, _) = expect_tlv(after_ec_version, 0x04)?;
    if d.len() > 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out[32 - d.len()..].copy_from_slice(d);
    Some(out)
}

/// Builds a PKCS#8 PrivateKeyInfo for a P-256 key from its JWK coordinates.
fn build_pkcs8(x: &[u8], y: &[u8], d: &[u8]) -> Option<Vec<u8>> {
    if x.len() != 32 || y.len() != 32 || d.len() == 0 || d.len() > 32 {
        return None;
    }
    let mut scalar = vec![0u8; 32];
    scalar[32 - d.len()..].copy_from_slice(d);

    let mut point = Vec::with_capacity(65);
    point.push(0x04);
    point.extend_from_slice(x);
    point.extend_from_slice(y);

    let mut bit_string = vec![0x00];
    bit_string.extend_from_slice(&point);

    let ec_private = der_seq(&[
        der_tlv(0x02, &[1]),
        der_tlv(0x04, &scalar),
        der_tlv(0xa0, OID_PRIME256V1),
        der_tlv(0xa1, &der_tlv(0x03, &bit_string)),
    ]);
    let algorithm = der_seq(&[OID_EC_PUBLIC_KEY.to_vec(), OID_PRIME256V1.to_vec()]);
    Some(der_seq(&[
        der_tlv(0x02, &[0]),
        algorithm,
        der_tlv(0x04, &ec_private),
    ]))
}

fn decode_b64url(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s.trim()).ok()
}

impl Jwk {
    /// Validates the JWK shape using the same rules as the desktop client.
    pub fn valid(&self) -> bool {
        if self.kty != "EC" || self.crv != "P-256" {
            return false;
        }
        for field in [&self.x, &self.y, &self.d] {
            if field.len() < 40
                || field.len() > 90
                || field.contains(['+', '/', '=', '\n', ' '])
            {
                return false;
            }
        }
        true
    }

    /// Generates a fresh P-256 DPoP key.
    pub fn generate() -> Result<Self> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|e| TesRouteError::Internal(format!("generate dpop key: {e}")))?;
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8.as_ref(),
            &rng,
        )
        .map_err(|e| TesRouteError::Internal(format!("load dpop key: {e}")))?;
        let public = pair.public_key().as_ref();
        if public.len() != 65 || public[0] != 0x04 {
            return Err(TesRouteError::Internal(
                "unexpected generated dpop public key".into(),
            ));
        }
        let d = parse_private_scalar(pkcs8.as_ref())
            .ok_or_else(|| TesRouteError::Internal("parse generated dpop scalar".into()))?;
        Ok(Self {
            kty: "EC".into(),
            crv: "P-256".into(),
            x: b64url(&public[1..33]),
            y: b64url(&public[33..65]),
            d: b64url(&d),
        })
    }

    fn key_pair(&self) -> Result<EcdsaKeyPair> {
        if !self.valid() {
            return Err(TesRouteError::BadRequest(
                "invalid dpop private key".into(),
            ));
        }
        let x = decode_b64url(&self.x)
            .ok_or_else(|| TesRouteError::BadRequest("invalid dpop x".into()))?;
        let y = decode_b64url(&self.y)
            .ok_or_else(|| TesRouteError::BadRequest("invalid dpop y".into()))?;
        let d = decode_b64url(&self.d)
            .ok_or_else(|| TesRouteError::BadRequest("invalid dpop d".into()))?;
        let der = build_pkcs8(&x, &y, &d)
            .ok_or_else(|| TesRouteError::BadRequest("invalid dpop key material".into()))?;
        let rng = SystemRandom::new();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng)
            .map_err(|e| TesRouteError::BadRequest(format!("invalid dpop private key: {e}")))
    }

    /// Builds a one-shot RFC 9449 DPoP proof header value.
    ///
    /// `access_token` adds the `ath` claim (sha256 of the token, base64url).
    pub fn proof(
        &self,
        method: &str,
        url: &str,
        access_token: Option<&str>,
        now_unix_secs: i64,
    ) -> Result<String> {
        let pair = self.key_pair()?;
        let header = serde_json::json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": { "kty": self.kty, "crv": self.crv, "x": self.x, "y": self.y }
        });
        let mut payload = serde_json::json!({
            "htm": method.to_ascii_uppercase(),
            "htu": url,
            "iat": now_unix_secs,
            "jti": uuid::Uuid::new_v4().to_string(),
        });
        if let Some(token) = access_token.filter(|t| !t.is_empty()) {
            let digest = Sha256::digest(token.as_bytes());
            payload["ath"] = serde_json::Value::String(b64url(&digest));
        }
        let h = b64url(&serde_json::to_vec(&header).map_err(|e| {
            TesRouteError::Internal(format!("encode dpop header: {e}"))
        })?);
        let p = b64url(&serde_json::to_vec(&payload).map_err(|e| {
            TesRouteError::Internal(format!("encode dpop payload: {e}"))
        })?);
        let signing_input = format!("{h}.{p}");
        let rng = SystemRandom::new();
        let sig = pair
            .sign(&rng, signing_input.as_bytes())
            .map_err(|e| TesRouteError::Internal(format!("sign dpop proof: {e}")))?;
        Ok(format!("{signing_input}.{}", b64url(sig.as_ref())))
    }
}

/// Verifies a DPoP proof's signature and request binding (tests / offline checks).
pub fn verify_proof(
    proof: &str,
    method: &str,
    url: &str,
) -> std::result::Result<serde_json::Value, String> {
    let parts: Vec<&str> = proof.split('.').collect();
    if parts.len() != 3 {
        return Err("malformed proof".into());
    }
    let header_bytes = decode_b64url(parts[0]).ok_or("bad header encoding")?;
    let header: serde_json::Value =
        serde_json::from_slice(&header_bytes).map_err(|e| e.to_string())?;
    if header["typ"] != "dpop+jwt" || header["alg"] != "ES256" {
        return Err("unexpected proof header".into());
    }
    let jwk = header["jwk"].as_object().ok_or("missing jwk")?;
    let x = decode_b64url(jwk.get("x").and_then(|v| v.as_str()).unwrap_or(""))
        .ok_or("bad jwk.x")?;
    let y = decode_b64url(jwk.get("y").and_then(|v| v.as_str()).unwrap_or(""))
        .ok_or("bad jwk.y")?;
    let payload_bytes = decode_b64url(parts[1]).ok_or("bad payload encoding")?;
    let payload: serde_json::Value =
        serde_json::from_slice(&payload_bytes).map_err(|e| e.to_string())?;
    if payload["htm"] != method.to_ascii_uppercase() || payload["htu"] != url {
        return Err("proof bound to another request".into());
    }
    let sig = decode_b64url(parts[2]).ok_or("bad signature encoding")?;
    if sig.len() != 64 {
        return Err("bad signature encoding".into());
    }
    let mut public = Vec::with_capacity(65);
    public.push(0x04);
    public.extend_from_slice(&x);
    public.extend_from_slice(&y);
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public)
        .verify(signing_input.as_bytes(), &sig)
        .map_err(|_| "signature mismatch".to_string())?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_jwk_and_roundtrips_through_pkcs8() {
        let jwk = Jwk::generate().unwrap();
        assert!(jwk.valid());
        let proof = jwk
            .proof("POST", "https://api.freecode.sh/api/workspace/inference/v1/messages", Some("tok"), 1_700_000_000)
            .unwrap();
        let payload = verify_proof(
            &proof,
            "POST",
            "https://api.freecode.sh/api/workspace/inference/v1/messages",
        )
        .unwrap();
        assert_eq!(payload["htm"], "POST");
        let expected_ath = b64url(&Sha256::digest(b"tok"));
        assert_eq!(payload["ath"], expected_ath);

        // Reuse the same JWK after a JSON round-trip (what connection storage does).
        let json = serde_json::to_string(&jwk).unwrap();
        let parsed: Jwk = serde_json::from_str(&json).unwrap();
        let proof2 = parsed
            .proof("GET", "https://api.freecode.sh/api/auth/get-session", None, 1_700_000_001)
            .unwrap();
        let payload2 =
            verify_proof(&proof2, "GET", "https://api.freecode.sh/api/auth/get-session").unwrap();
        assert!(payload2.get("ath").is_none());
    }

    #[test]
    fn rejects_tampered_proof_and_bad_jwk() {
        let jwk = Jwk::generate().unwrap();
        let proof = jwk.proof("POST", "https://auth.freecode.sh/api/auth/oauth2/token", None, 1).unwrap();
        assert!(verify_proof(&proof, "GET", "https://auth.freecode.sh/api/auth/oauth2/token").is_err());
        let bad = Jwk { kty: "RSA".into(), ..jwk };
        assert!(!bad.valid());
    }
}
