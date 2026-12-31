//! Offline verification of GitHub artifact attestations. Only the pinned
//! public-good Fulcio chain and Rekor v1 log can establish authority.
//! CT signed certificate timestamps are not verified in this profile.
mod certificate;
mod failure;
mod json;
mod rekor;
mod trust;

use super::{ListError, document::utc_seconds, hex, is_sha256_hex, verify};
use failure::Failure;
use json::{bytes, exact, one, parse};
use serde_json::Value;
use sha2::{Digest, Sha256};
use trust::{Trust, production};

pub(super) const KEY_ID: &str = "wefton-list-gha-1";
const MEDIA: &str = "application/vnd.dev.sigstore.bundle.v0.3+json";
const TYPE: &str = "application/vnd.in-toto+json";

impl From<Failure> for ListError {
    fn from(failure: Failure) -> Self {
        ListError::rejected(failure.message())
    }
}

/// Expected repository and owner IDs for the release packager.
pub fn check_workflow_pins() -> Result<(u64, u64), ListError> {
    let identity = production();
    identity.configured()?;
    Ok((identity.repository, identity.owner))
}

pub fn public_verification_detail(detail: &str) -> Option<&'static str> {
    Failure::public(detail)
}

pub(super) fn envelope(raw: &[u8]) -> Result<Value, ListError> {
    parse(raw).ok_or_else(|| ListError::rejected("the envelope is not valid JSON"))
}

pub(super) fn open(value: &Value) -> Result<Vec<u8>, ListError> {
    let trust = Trust::public_good(production())?;
    verify_bundle(value, &trust).map_err(Into::into)
}

fn signed(spki: &[u8], message: &[u8], signature: &[u8]) -> bool {
    verify::p256_point(spki).is_some_and(|point| {
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, point)
            .verify(message, signature)
            .is_ok()
    })
}

fn statement_digest(data: &[u8]) -> Result<String, Failure> {
    let statement = parse(data).ok_or(Failure::Statement)?;
    if statement["_type"] != "https://in-toto.io/Statement/v1"
        || statement["predicateType"] != "https://slsa.dev/provenance/v1"
    {
        return Err(Failure::Statement);
    }
    let subject = one(&statement["subject"]).ok_or(Failure::Subject)?;
    subject["digest"]["sha256"]
        .as_str()
        .filter(|s| is_sha256_hex(s))
        .map(str::to_owned)
        .ok_or(Failure::Subject)
}

fn verify_bundle(value: &Value, trust: &Trust) -> Result<Vec<u8>, Failure> {
    if !exact(value, &["key_id", "payload", "bundle"]) || value["key_id"] != KEY_ID {
        return Err(Failure::Envelope);
    }
    let bundle = &value["bundle"];
    if bundle["mediaType"] != MEDIA {
        return Err(Failure::Media);
    }
    let material = &bundle["verificationMaterial"];
    if !exact(
        bundle,
        &["mediaType", "verificationMaterial", "dsseEnvelope"],
    ) || !(exact(material, &["certificate", "tlogEntries"])
        || exact(
            material,
            &["certificate", "tlogEntries", "timestampVerificationData"],
        ))
        || !exact(&material["certificate"], &["rawBytes"])
    {
        return Err(Failure::Material);
    }
    let cert = bytes(&material["certificate"]["rawBytes"]).ok_or(Failure::Material)?;
    let entry = one(&material["tlogEntries"]).ok_or(Failure::Material)?;
    let dsse = &bundle["dsseEnvelope"];
    if !exact(dsse, &["payloadType", "payload", "signatures"]) || dsse["payloadType"] != TYPE {
        return Err(Failure::Dsse);
    }
    let signature = one(&dsse["signatures"]).ok_or(Failure::Dsse)?;
    if !(exact(signature, &["sig"])
        || (exact(signature, &["keyid", "sig"]) && signature["keyid"] == ""))
    {
        return Err(Failure::Dsse);
    }
    let sig = bytes(&signature["sig"]).ok_or(Failure::Signature)?;
    let statement = bytes(&dsse["payload"]).ok_or(Failure::Dsse)?;
    let digest = statement_digest(&statement)?;
    let payload = bytes(&value["payload"]).ok_or(Failure::Payload)?;
    trust.identity.configured()?;
    let matches_payload = digest == hex(&Sha256::digest(&payload));
    let (time, logged) = match rekor::verify(entry, &trust.log, &statement, &cert) {
        // The subject was altered if neither the log nor the supplied
        // document agrees with it. Never accept either mismatch.
        Err(Failure::Body) if !matches_payload => return Err(Failure::Subject),
        result => result?,
    };
    // Both pinned authorities must have been active when the entry was
    // integrated. The Fulcio intermediate starts later than the log key.
    if time < 1_649_880_375 {
        return Err(Failure::Window);
    }
    let spki = certificate::signing_key(&cert, time, trust)?;
    let mut pae = format!("DSSEv1 {} {TYPE} {} ", TYPE.len(), statement.len()).into_bytes();
    pae.extend_from_slice(&statement);
    if !signed(&spki, &pae, &sig) {
        return Err(Failure::Signature);
    }
    if sig != logged {
        return Err(Failure::Body);
    }
    if !matches_payload {
        return Err(Failure::Payload);
    }
    let issued = parse(&payload)
        .and_then(|v| utc_seconds(v["issued_at"].as_str()?))
        .and_then(|t| u64::try_from(t).ok())
        .ok_or(Failure::Issued)?;
    if !(issued..=issued + 3600).contains(&time) {
        return Err(Failure::Issued);
    }
    Ok(payload)
}

#[cfg(test)]
mod tests;
