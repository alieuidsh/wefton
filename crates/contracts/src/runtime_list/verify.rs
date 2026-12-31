pub use super::keyless::check_workflow_pins;
use super::refresh::{EXPIRY_LIMIT, ISSUE_LIMIT, LIFETIME_LIMIT, SEQUENCE_LIMIT};
use super::{ListError, keyless};
use base64::Engine as _;
use serde_json::Value;

pub fn public_verification_detail(detail: &str) -> Option<&'static str> {
    match detail {
        SEQUENCE_LIMIT => Some(SEQUENCE_LIMIT),
        LIFETIME_LIMIT => Some(LIFETIME_LIMIT),
        ISSUE_LIMIT => Some(ISSUE_LIMIT),
        EXPIRY_LIMIT => Some(EXPIRY_LIMIT),
        _ => keyless::public_verification_detail(detail),
    }
}

pub const LIST_KEY_ID: &str = "wefton-cli-list-1";
pub const LIST_PUBLIC_KEY_B64: &str = "vxvex+M8m2X00EYebHiTY+bH3pAnmsvQFAlTuQ2i2pU=";
pub const LIST_STANDBY_KEY_ID: &str = "wefton-cli-list-2";
pub const LIST_STANDBY_PUBLIC_KEY_B64: &str = "k2G8K8O7Gpo9SoEeY5EKqXx+8EI2H6wzc+gMsz/zTjs=";
pub const NPM_KEY_ID: &str = "SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U";
pub const NPM_PUBLIC_KEY_B64: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY6Ya7W++7aUPzvMTrezH6Ycx3c+HOKYCcNGybJZSCJq/fd7Qa8uuAKtdIkUQtQiEKERhAmE5lMMJhP8OkDOa2g==";

const P256_SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListKey {
    pub key_id: String,
    pub public_key: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpmKey {
    pub key_id: String,
    pub spki_der: Vec<u8>,
}

pub(super) fn b64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

pub fn production_list_keys() -> Vec<ListKey> {
    vec![
        ListKey {
            key_id: LIST_KEY_ID.into(),
            public_key: b64(LIST_PUBLIC_KEY_B64).unwrap_or_default(),
        },
        ListKey {
            key_id: LIST_STANDBY_KEY_ID.into(),
            public_key: b64(LIST_STANDBY_PUBLIC_KEY_B64).unwrap_or_default(),
        },
    ]
}

pub fn production_npm_keys() -> Vec<NpmKey> {
    vec![NpmKey {
        key_id: NPM_KEY_ID.into(),
        spki_der: b64(NPM_PUBLIC_KEY_B64).unwrap_or_default(),
    }]
}

pub fn open_envelope(bytes: &[u8], keys: &[ListKey]) -> Result<Vec<u8>, ListError> {
    open_with(bytes, keys, keyless::open)
}

pub(super) fn open_with(
    bytes: &[u8],
    keys: &[ListKey],
    workflow: impl FnOnce(&Value) -> Result<Vec<u8>, ListError>,
) -> Result<Vec<u8>, ListError> {
    if bytes.len() as u64 > super::MAX_LIST_BYTES {
        return Err(ListError::rejected("the source exceeds the size limit"));
    }
    let value = keyless::envelope(bytes)?;
    let field = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| ListError::rejected(format!("envelope: `{key}` must be a string")))
    };
    let key_id = field("key_id")?;
    if key_id == keyless::KEY_ID {
        return workflow(&value);
    }
    let key = keys
        .iter()
        .find(|key| key.key_id == key_id)
        .ok_or_else(|| ListError::rejected(format!("envelope: unknown key id `{key_id}`")))?;
    let payload = b64(field("payload")?)
        .ok_or_else(|| ListError::rejected("envelope: `payload` is not standard base64"))?;
    let signature = b64(field("signature")?)
        .ok_or_else(|| ListError::rejected("envelope: `signature` is not standard base64"))?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key.public_key)
        .verify(&payload, &signature)
        .map_err(|_| ListError::rejected("envelope: the signature does not verify"))?;
    Ok(payload)
}

pub(super) fn p256_point(spki: &[u8]) -> Option<&[u8]> {
    let point = spki.strip_prefix(&P256_SPKI_PREFIX[..])?;
    (point.len() == 65 && point[0] == 0x04).then_some(point)
}

pub fn verify_npm_signature(
    keys: &[NpmKey],
    package: &str,
    platform_version: &str,
    integrity: &str,
    signatures: &[(String, String)],
) -> Option<String> {
    verify_npm_signature_full(keys, package, platform_version, integrity, signatures)
        .map(|(key_id, _)| key_id)
}

/// The verifying `(keyid, signature)` pair itself, so setup can persist the
/// exact signature it checked and launch can re-check that same one.
pub fn verify_npm_signature_full(
    keys: &[NpmKey],
    package: &str,
    platform_version: &str,
    integrity: &str,
    signatures: &[(String, String)],
) -> Option<(String, String)> {
    let message = format!("{package}@{platform_version}:{integrity}");
    signatures.iter().find_map(|(key_id, signature)| {
        let key = keys.iter().find(|key| &key.key_id == key_id)?;
        let point = p256_point(&key.spki_der)?;
        let decoded = b64(signature)?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, point)
            .verify(message.as_bytes(), &decoded)
            .ok()
            .map(|_| (key_id.clone(), signature.clone()))
    })
}

pub fn p256_spki_from_point(point: &[u8]) -> Vec<u8> {
    let mut spki = P256_SPKI_PREFIX.to_vec();
    spki.extend_from_slice(point);
    spki
}
