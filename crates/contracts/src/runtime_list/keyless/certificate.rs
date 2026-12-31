use super::{Failure, Trust, trust::Identity, verify::p256_point};
use rustls_pki_types::{CertificateDer, UnixTime};
use std::collections::BTreeMap;
use std::time::Duration;
use webpki::{EndEntityCert, Error, KeyUsage, anchor_from_trusted_cert};

pub(super) fn signing_key(der: &[u8], time: u64, trust: &Trust) -> Result<Vec<u8>, Failure> {
    let root = CertificateDer::from(trust.root.as_slice());
    let anchors = [anchor_from_trusted_cert(&root).map_err(|_| Failure::Chain)?];
    let chain = [CertificateDer::from(trust.intermediate.as_slice())];
    let leaf = CertificateDer::from(der);
    let cert = EndEntityCert::try_from(&leaf).map_err(|_| Failure::Chain)?;
    let path = cert
        .verify_for_usage(
            &[
                webpki::ring::ECDSA_P384_SHA384,
                webpki::ring::ECDSA_P384_SHA256,
                webpki::ring::ECDSA_P256_SHA256,
            ],
            &anchors,
            &chain,
            UnixTime::since_unix_epoch(Duration::from_secs(time)),
            KeyUsage::required(&[0x2b, 6, 1, 5, 5, 7, 3, 3]),
            None,
            None,
        )
        .map_err(|err| match err {
            Error::CertExpired { .. } | Error::CertNotValidYet { .. } => Failure::Window,
            Error::RequiredEkuNotFoundContext(_) | Error::EmptyEkuExtension => Failure::Usage,
            _ => Failure::Chain,
        })?;
    if path.intermediate_certificates().count() != 1 {
        return Err(Failure::Chain);
    }
    if !cert.valid_uri_names().eq([trust.identity.workflow]) {
        return Err(Failure::San);
    }
    identity(der, trust.identity)?;
    let spki = cert.subject_public_key_info();
    p256_point(spki.as_ref()).ok_or(Failure::Key)?;
    Ok(spki.as_ref().to_vec())
}

// Only the fixed v3 Fulcio profile, after webpki has authenticated the TBS.
// Consume exactly one definite, minimally encoded TLV of the requested type.
fn take<'a>(input: &mut &'a [u8], tag: u8) -> Result<&'a [u8], Failure> {
    let bad = Failure::Extensions;
    let rest = input.strip_prefix(&[tag]).ok_or(bad)?;
    let (&first, mut rest) = rest.split_first().ok_or(bad)?;
    let length = match first {
        0..=127 => usize::from(first),
        0x81..=0x83 => {
            let (bytes, tail) = rest.split_at_checked(usize::from(first & 127)).ok_or(bad)?;
            let count = bytes.iter().fold(0usize, |n, b| n * 256 + usize::from(*b));
            if bytes[0] == 0 || count < 128 {
                return Err(bad);
            }
            rest = tail;
            count
        }
        _ => return Err(bad),
    };
    let (value, tail) = rest.split_at_checked(length).ok_or(bad)?;
    *input = tail;
    Ok(value)
}

fn only(mut input: &[u8], tag: u8) -> Result<&[u8], Failure> {
    let value = take(&mut input, tag)?;
    if !input.is_empty() {
        return Err(Failure::Extensions);
    }
    Ok(value)
}

fn identity(der: &[u8], pins: Identity) -> Result<(), Failure> {
    let mut cert = only(der, 0x30)?;
    let mut tbs = take(&mut cert, 0x30)?;
    // version, serial, signature, issuer, validity, subject, SPKI
    for tag in [0xa0, 2, 0x30, 0x30, 0x30, 0x30, 0x30] {
        take(&mut tbs, tag)?;
    }
    let mut extensions = only(only(tbs, 0xa3)?, 0x30)?;
    let mut fields = BTreeMap::new();
    while !extensions.is_empty() {
        let mut extension = take(&mut extensions, 0x30)?;
        let oid = take(&mut extension, 6)?;
        if extension.first() == Some(&1) && take(&mut extension, 1)? != [0xff] {
            return Err(Failure::Extensions);
        }
        if fields.insert(oid, only(extension, 4)?).is_some() {
            return Err(Failure::Extensions);
        }
    }
    // webpki checks EKU but leaves the leaf key usage to the application.
    if let Some(usage) = fields.get(&[0x55, 0x1d, 0x0f][..])
        && !matches!(only(usage, 3)?, [0..=7, first, ..] if first & 0x80 != 0)
    {
        return Err(Failure::Usage);
    }
    // valid_uri_names filters malformed and non-URI names. Require the
    // underlying GeneralNames to contain just that single URI as well.
    let san = fields.get(&[0x55, 0x1d, 0x11][..]).ok_or(Failure::San)?;
    if only(only(san, 0x30)?, 0x86)? != pins.workflow.as_bytes() {
        return Err(Failure::San);
    }
    // Fulcio 1.3.6.1.4.1.57264.1.* are DER UTF8Strings.
    let claim = |suffix, failure| {
        let oid = [0x2b, 6, 1, 4, 1, 0x83, 0xbf, 0x30, 1, suffix];
        only(fields.get(&oid[..]).ok_or(failure)?, 0x0c)
    };
    let repo = pins.repository.to_string();
    let owner = pins.owner.to_string();
    for (suffix, expected, failure) in [
        (
            8,
            "https://token.actions.githubusercontent.com",
            Failure::Issuer,
        ),
        (9, pins.workflow, Failure::Signer),
        (11, "github-hosted", Failure::Runner),
        (14, "refs/heads/main", Failure::Ref),
        (15, repo.as_str(), Failure::Repository),
        (17, owner.as_str(), Failure::Owner),
        (18, pins.workflow, Failure::Caller),
    ] {
        if claim(suffix, failure)? != expected.as_bytes() {
            return Err(failure);
        }
    }
    if !matches!(
        claim(20, Failure::Trigger)?,
        b"schedule" | b"workflow_dispatch" | b"push"
    ) {
        return Err(Failure::Trigger);
    }
    Ok(())
}
