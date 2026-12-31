//! Structural shape of a backup manifest, shared by verify and restore.
//!
//! Both paths must accept and refuse exactly the same manifests: any
//! structural disagreement (an extra unsigned key, letter case, a missing
//! fingerprint) would let one path trust what the other rejects. Entry
//! contents (names, hashes, payload bytes) are still checked per path so
//! verify can report every problem while restore fails fast.
//!
//! Newer manifests are refused as *newer*, never as broken: unknown top-level
//! and per-entry keys are ignored, and a `format` above ours stops both paths
//! with the newer sentence.

/// The manifest format this wefton writes and fully understands.
pub(super) const MANIFEST_FORMAT: u64 = 1;

/// A manifest whose top-level shape parsed successfully.
pub(super) struct ParsedManifest<'a> {
    /// True when the manifest predates key fingerprints (or was stripped of
    /// one): it carries its own key or no fingerprint at all, so its
    /// integrity cannot be proven.
    pub legacy: bool,
    /// True when a `backup.key` entry is listed in the manifest files.
    pub carries_own_key: bool,
    pub created_at: &'a serde_json::Value,
    pub files: &'a [serde_json::Value],
    pub fingerprint: Option<&'a str>,
    pub hmac: &'a str,
    /// `None` for manifests from before the format number; those stay readable
    /// exactly as they were.
    pub format: Option<u64>,
    pub wefton_version: Option<&'a str>,
    pub store_format: Option<u64>,
    pub audit_cut: Option<&'a serde_json::Value>,
}

/// What the top level of a manifest is.
pub(super) enum ManifestShape<'a> {
    Parsed(ParsedManifest<'a>),
    /// Made by a newer wefton: refused with the newer sentence, never as broken.
    TooNew,
    Malformed,
}

/// One validated manifest entry: the `name`, `sha256` and `bytes` keys with the
/// expected types. Unknown entry keys are ignored.
pub(super) struct ManifestEntry<'a> {
    pub name: &'a str,
    pub sha256: &'a str,
    pub bytes: u64,
}

fn is_lower_hex64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Parse the top-level manifest shape. The `format` is read first: a number above
/// [`MANIFEST_FORMAT`] answers [`ManifestShape::TooNew`] whatever else the writer
/// changed, so a newer manifest is never called malformed. Unknown keys are
/// ignored everywhere else.
pub(super) fn parse_manifest(value: &serde_json::Value) -> ManifestShape<'_> {
    let Some(object) = value.as_object() else {
        return ManifestShape::Malformed;
    };
    let format = match object.get("format") {
        None => None,
        Some(serde_json::Value::Number(number)) => match number.as_u64() {
            Some(format) if format > MANIFEST_FORMAT => return ManifestShape::TooNew,
            Some(format) if format >= 1 => Some(format),
            _ => return ManifestShape::Malformed,
        },
        Some(_) => return ManifestShape::Malformed,
    };
    let Some(created_at) = object.get("createdAt").filter(|value| value.is_string()) else {
        return ManifestShape::Malformed;
    };
    let Some(files) = object.get("files").and_then(|value| value.as_array()) else {
        return ManifestShape::Malformed;
    };
    let Some(hmac) = object
        .get("hmac")
        .and_then(|value| value.as_str())
        .filter(|hmac| is_lower_hex64(hmac))
    else {
        return ManifestShape::Malformed;
    };
    let fingerprint = match object.get("keyFingerprint") {
        None => None,
        Some(serde_json::Value::String(fingerprint)) if is_lower_hex64(fingerprint) => {
            Some(fingerprint.as_str())
        }
        Some(_) => return ManifestShape::Malformed,
    };
    let carries_own_key = files.iter().any(|entry| {
        entry
            .as_object()
            .and_then(|entry| entry.get("name"))
            .and_then(|name| name.as_str())
            == Some("backup.key")
    });
    let legacy = fingerprint.is_none() || carries_own_key;
    if legacy {
        // The pre-release shape, exactly as it was: anything else with no
        // fingerprint is not a manifest this wefton knows.
        if format.is_some() || object.len() != 3 {
            return ManifestShape::Malformed;
        }
        return ManifestShape::Parsed(ParsedManifest {
            legacy: true,
            carries_own_key,
            created_at,
            files,
            fingerprint: None,
            hmac,
            format: None,
            wefton_version: None,
            store_format: None,
            audit_cut: None,
        });
    }
    let Some(fingerprint) = fingerprint else {
        return ManifestShape::Malformed;
    };
    let (wefton_version, store_format, audit_cut) = match format {
        None => (None, None, None),
        Some(MANIFEST_FORMAT) => {
            let Some(wefton_version) = object.get("weftonVersion").and_then(|value| value.as_str())
            else {
                return ManifestShape::Malformed;
            };
            let Some(store_format) = object.get("storeFormat").and_then(|value| value.as_u64())
            else {
                return ManifestShape::Malformed;
            };
            let Some(audit_cut) = object.get("auditCut").filter(|value| value.is_object()) else {
                return ManifestShape::Malformed;
            };
            (Some(wefton_version), Some(store_format), Some(audit_cut))
        }
        Some(_) => return ManifestShape::TooNew,
    };
    ManifestShape::Parsed(ParsedManifest {
        legacy: false,
        carries_own_key,
        created_at,
        files,
        fingerprint: Some(fingerprint),
        hmac,
        format,
        wefton_version,
        store_format,
        audit_cut,
    })
}

/// Validate one manifest entry's shape. Returns `None` when the entry is not an
/// object or has missing or mistyped `name`, `sha256` or `bytes` fields; unknown
/// entry keys are ignored.
pub(super) fn manifest_entry(entry: &serde_json::Value) -> Option<ManifestEntry<'_>> {
    let object = entry.as_object()?;
    Some(ManifestEntry {
        name: object.get("name")?.as_str()?,
        sha256: object.get("sha256")?.as_str()?,
        bytes: object.get("bytes")?.as_u64()?,
    })
}

/// The format-1 signed keys, shared by the writer and both checkers so the signed
/// bytes can never disagree.
pub(super) struct SignedV1<'a> {
    pub wefton_version: &'a serde_json::Value,
    pub store_format: &'a serde_json::Value,
    pub audit_cut: &'a serde_json::Value,
}

/// The manifest's file entries projected to their three signed keys, in manifest
/// order: unknown per-entry keys are ignored and must not enter the signed bytes.
pub(super) fn canonical_files(entries: &[serde_json::Value]) -> serde_json::Value {
    serde_json::Value::Array(
        entries
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "name": entry.get("name").unwrap_or(&serde_json::Value::Null),
                    "sha256": entry.get("sha256").unwrap_or(&serde_json::Value::Null),
                    "bytes": entry.get("bytes").unwrap_or(&serde_json::Value::Null),
                })
            })
            .collect(),
    )
}

/// The exact bytes the manifest HMAC covers: the three original keys, plus the
/// format-1 keys when the manifest carries them.
pub(super) fn signed_bytes(
    created_at: &serde_json::Value,
    files: &serde_json::Value,
    fingerprint: &str,
    v1: Option<SignedV1<'_>>,
) -> Vec<u8> {
    let data = match v1 {
        None => serde_json::json!({
            "createdAt": created_at,
            "files": files,
            "keyFingerprint": fingerprint,
        }),
        Some(v1) => serde_json::json!({
            "createdAt": created_at,
            "files": files,
            "keyFingerprint": fingerprint,
            "format": MANIFEST_FORMAT,
            "weftonVersion": v1.wefton_version,
            "storeFormat": v1.store_format,
            "auditCut": v1.audit_cut,
        }),
    };
    serde_json::to_vec(&data).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const HMAC: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    fn signed_v1(
        extra_top: Option<(&str, serde_json::Value)>,
        entry_extra: bool,
    ) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "name": "state.sqlite",
            "sha256": FINGERPRINT,
            "bytes": 7,
        });
        if entry_extra {
            entry["note"] = serde_json::Value::String("a newer writer's annotation".into());
        }
        let mut manifest = serde_json::json!({
            "createdAt": "2026-01-01T00:00:00.000Z",
            "files": [entry],
            "keyFingerprint": FINGERPRINT,
            "hmac": HMAC,
            "format": MANIFEST_FORMAT,
            "weftonVersion": "0.1.0",
            "storeFormat": 4,
            "auditCut": {"seq": 3, "hash": "abc", "verified": true},
        });
        if let Some((key, value)) = extra_top {
            manifest[key] = value;
        }
        manifest
    }

    #[test]
    fn current_format_parses_and_unknown_keys_are_ignored() {
        let plain = signed_v1(None, false);
        let parsed = match parse_manifest(&plain) {
            ManifestShape::Parsed(parsed) => parsed,
            _ => panic!("current manifest refused"),
        };
        assert!(!parsed.legacy);
        assert_eq!(parsed.format, Some(MANIFEST_FORMAT));
        assert_eq!(parsed.wefton_version, Some("0.1.0"));
        assert_eq!(parsed.store_format, Some(4));
        assert!(parsed.audit_cut.is_some());
        let entry = manifest_entry(&parsed.files[0]).expect("entry parses");
        assert_eq!(entry.bytes, 7);
        // Unknown keys top and per entry: ignored, not refused.
        let future = signed_v1(Some(("sealedBy", serde_json::json!("wefton 1.1"))), true);
        let parsed = match parse_manifest(&future) {
            ManifestShape::Parsed(parsed) => parsed,
            _ => panic!("manifest with unknown keys refused"),
        };
        assert_eq!(parsed.format, Some(MANIFEST_FORMAT));
        assert!(manifest_entry(&parsed.files[0]).is_some());
        // And they stay out of the signed bytes: same HMAC input either way.
        let canonical = |value: &serde_json::Value| {
            let object = value.as_object().unwrap();
            signed_bytes(
                &object["createdAt"],
                &canonical_files(object["files"].as_array().unwrap()),
                FINGERPRINT,
                Some(SignedV1 {
                    wefton_version: &object["weftonVersion"],
                    store_format: &object["storeFormat"],
                    audit_cut: &object["auditCut"],
                }),
            )
        };
        assert_eq!(canonical(&plain), canonical(&future));
    }

    #[test]
    fn old_manifests_stay_readable_and_newer_is_newer_not_broken() {
        let legacy = serde_json::json!({
            "createdAt": "2025-01-01T00:00:00.000Z",
            "files": [],
            "hmac": HMAC,
        });
        assert!(matches!(
            parse_manifest(&legacy),
            ManifestShape::Parsed(parsed) if parsed.legacy
        ));
        let four_key = serde_json::json!({
            "createdAt": "2025-06-01T00:00:00.000Z",
            "files": [],
            "keyFingerprint": FINGERPRINT,
            "hmac": HMAC,
        });
        assert!(matches!(
            parse_manifest(&four_key),
            ManifestShape::Parsed(parsed) if !parsed.legacy && parsed.format.is_none()
        ));
        let mut newer = signed_v1(None, false);
        newer["format"] = serde_json::json!(MANIFEST_FORMAT + 1);
        assert!(matches!(parse_manifest(&newer), ManifestShape::TooNew));
        // Newer with nothing else a v1 reader wants: still newer, never broken.
        let bare = serde_json::json!({"format": MANIFEST_FORMAT + 1});
        assert!(matches!(parse_manifest(&bare), ManifestShape::TooNew));
        let no_fingerprint = serde_json::json!({
            "createdAt": "2026-06-01T00:00:00.000Z",
            "files": [],
            "hmac": HMAC,
            "format": MANIFEST_FORMAT + 1,
        });
        assert!(matches!(
            parse_manifest(&no_fingerprint),
            ManifestShape::TooNew
        ));
    }

    #[test]
    fn broken_shapes_stay_malformed() {
        let mut missing_key = signed_v1(None, false);
        missing_key.as_object_mut().unwrap().remove("weftonVersion");
        assert!(matches!(
            parse_manifest(&missing_key),
            ManifestShape::Malformed
        ));
        let mut zero_format = signed_v1(None, false);
        zero_format["format"] = serde_json::json!(0);
        assert!(matches!(
            parse_manifest(&zero_format),
            ManifestShape::Malformed
        ));
        let mut string_format = signed_v1(None, false);
        string_format["format"] = serde_json::json!("1");
        assert!(matches!(
            parse_manifest(&string_format),
            ManifestShape::Malformed
        ));
        let mut legacy_with_format = serde_json::json!({
            "createdAt": "2025-01-01T00:00:00.000Z",
            "files": [],
            "hmac": HMAC,
        });
        legacy_with_format["format"] = serde_json::json!(MANIFEST_FORMAT);
        assert!(matches!(
            parse_manifest(&legacy_with_format),
            ManifestShape::Malformed
        ));
        let mut bad_hmac = signed_v1(None, false);
        bad_hmac["hmac"] = serde_json::json!("not-hex");
        assert!(matches!(
            parse_manifest(&bad_hmac),
            ManifestShape::Malformed
        ));
        let untyped = serde_json::json!({"name": "x", "sha256": FINGERPRINT});
        assert!(manifest_entry(&untyped).is_none());
    }
}
