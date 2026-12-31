mod fixture;

use super::*;
use crate::runtime_list::{
    document::{parse_document, render_document},
    production_floor,
    refresh::{self, Fetched, ListSource, PreviousList},
    verify::{ListKey, open_envelope, open_with},
};
use fixture::{Fixture, IDENTITY, TIME, b64};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use std::time::{Duration, UNIX_EPOCH};

fn payload(sequence: u64) -> Vec<u8> {
    let mut doc = production_floor().unwrap();
    doc.sequence = sequence;
    doc.issued_at = "2026-12-21T00:00:00Z".into();
    doc.expires_at = "2027-01-20T00:00:00Z".into();
    render_document(&doc)
}

fn check(value: &Value, trust: &Trust) -> Result<Vec<u8>, ListError> {
    open_with(value.to_string().as_bytes(), &[], |v| {
        verify_bundle(v, trust).map_err(Into::into)
    })
}

fn refused(value: &Value, trust: &Trust, failure: Failure) {
    let error = check(value, trust).unwrap_err();
    assert_eq!(error.detail, failure.message());
    assert_eq!(
        public_verification_detail(&error.detail),
        Some(error.detail.as_str())
    );
    let (en, zh) = error.detail.split_once(" / ").unwrap();
    assert!(en.is_ascii() && !zh.is_ascii());
}

#[test]
fn release_repository_identity_is_pinned() {
    let identity = trust::production();
    assert_eq!(identity.repository, 1_449_253_898);
    assert_eq!(identity.owner, 127_293_456);
    assert!(identity.configured().is_ok());
}

#[test]
fn shipped_runtime_list_has_verified_sequence_five() {
    let envelope = include_bytes!("../../../../../assets/runtime-list.envelope.json");
    let payload = open_envelope(envelope, &verify::production_list_keys()).unwrap();
    assert_eq!(parse_document(&payload).unwrap().sequence, 5);
}

#[test]
fn only_the_pinned_identity_can_sign() {
    let f = Fixture::new();
    let data = payload(8);
    let good = f.issue(&data, TIME, None);
    assert_eq!(check(&good, &f.trust).unwrap(), data);
    assert!(open_envelope(good.to_string().as_bytes(), &verify::production_list_keys()).is_err());
    for reason in [
        Failure::San,
        Failure::Issuer,
        Failure::Signer,
        Failure::Ref,
        Failure::Runner,
        Failure::Repository,
        Failure::Owner,
        Failure::Extensions,
        Failure::Key,
        Failure::Usage,
    ] {
        refused(&f.issue(&data, TIME, Some(reason)), &f.trust, reason);
    }
    let mut other = Fixture::new();
    other.trust.log = f.trust.log.clone();
    refused(&good, &other.trust, Failure::Chain);
}

#[test]
fn signing_window_includes_endpoints_and_checks_authentic_time() {
    let f = Fixture::new();
    for delta in [-1, 0, 600, 601] {
        let v = f.issue(&payload(3), TIME.checked_add_signed(delta).unwrap(), None);
        if delta == -1 || delta == 601 {
            refused(&v, &f.trust, Failure::Window);
        } else {
            check(&v, &f.trust).unwrap();
        }
    }
    for issued in [
        "2026-12-20T22:59:59Z",
        "2026-12-20T23:00:00Z",
        "2026-12-21T00:00:01Z",
    ] {
        let mut doc = parse(&payload(7)).unwrap();
        doc["issued_at"] = json!(issued);
        let v = f.issue(doc.to_string().as_bytes(), TIME, None);
        if issued == "2026-12-20T23:00:00Z" {
            check(&v, &f.trust).unwrap();
        } else {
            refused(&v, &f.trust, Failure::Issued);
        }
    }
}

fn flip(field: &mut Value) {
    let mut raw = bytes(field).unwrap();
    *raw.last_mut().unwrap() ^= 1;
    *field = json!(b64(raw));
}

#[test]
fn single_field_tampering_is_diagnosed() {
    let f = Fixture::new();
    let good = f.issue(&payload(6), TIME, None);
    let mutate = |failure, change: fn(&mut Value)| {
        let mut v = good.clone();
        change(&mut v);
        refused(&v, &f.trust, failure);
    };
    mutate(Failure::Envelope, |v| v["signature"] = json!(""));
    mutate(Failure::Media, |v| {
        v["bundle"]["mediaType"] = json!("application/vnd.dev.sigstore.bundle.v0.1+json")
    });
    mutate(Failure::Material, |v| {
        v["bundle"]["verificationMaterial"]["x509CertificateChain"] = json!({})
    });
    mutate(Failure::Material, |v| {
        v["bundle"]["verificationMaterial"]["tlogEntries"]
            .as_array_mut()
            .unwrap()
            .push(json!({}))
    });
    mutate(Failure::Payload, |v| flip(&mut v["payload"]));
    mutate(Failure::Subject, |v| {
        let field = &mut v["bundle"]["dsseEnvelope"]["payload"];
        let mut s = parse(&bytes(field).unwrap()).unwrap();
        s["subject"][0]["digest"]["sha256"] = json!("0".repeat(64));
        *field = json!(b64(s.to_string()));
    });
    mutate(Failure::Dsse, |v| {
        v["bundle"]["dsseEnvelope"]["payloadType"] = json!("application/json")
    });
    mutate(Failure::Dsse, |v| {
        v["bundle"]["dsseEnvelope"]["signatures"]
            .as_array_mut()
            .unwrap()
            .push(json!({}))
    });
    mutate(Failure::Signature, |v| {
        flip(&mut v["bundle"]["dsseEnvelope"]["signatures"][0]["sig"])
    });
    let log = |failure, change: fn(&mut Value)| {
        let mut v = good.clone();
        change(&mut v["bundle"]["verificationMaterial"]["tlogEntries"][0]);
        refused(&v, &f.trust, failure);
    };
    log(Failure::Log, |e| flip(&mut e["logId"]["keyId"]));
    log(Failure::Log, |e| {
        e["kindVersion"]["kind"] = json!("hashedrekord")
    });
    log(Failure::Set, |e| e["logIndex"] = json!("1"));
    log(Failure::Set, |e| {
        e["integratedTime"] = json!((TIME + 1).to_string())
    });
    log(Failure::Body, |e| flip(&mut e["canonicalizedBody"]));
    log(Failure::Set, |e| {
        flip(&mut e["inclusionPromise"]["signedEntryTimestamp"])
    });
    log(Failure::Proof, |e| {
        flip(&mut e["inclusionProof"]["hashes"][0])
    });
    log(Failure::Proof, |e| {
        e["inclusionProof"]["hashes"]
            .as_array_mut()
            .unwrap()
            .push(json!(b64([0; 32])))
    });
    log(Failure::Proof, |e| {
        e["inclusionProof"]["logIndex"] = json!("5")
    });
    log(Failure::Proof, |e| {
        e["inclusionProof"]["treeSize"] = json!("0")
    });
    log(Failure::Checkpoint, |e| {
        e["inclusionProof"]["treeSize"] = json!("6")
    });
    log(Failure::Note, |e| {
        let field = &mut e["inclusionProof"]["checkpoint"]["envelope"];
        let (prefix, sig) = field.as_str().unwrap().trim_end().rsplit_once(' ').unwrap();
        let mut changed = json!(sig);
        flip(&mut changed);
        *field = json!(format!("{prefix} {}\n", changed.as_str().unwrap()));
    });
    assert!(parse(br#"{"a":{"x":1,"\u0078":1}}"#).is_none());
}

#[test]
fn authenticated_log_must_bind_every_component() {
    let f = Fixture::new();
    let data = payload(10);
    for (path, replacement) in [
        ("/spec/payloadHash/value", "0".repeat(64)),
        ("/spec/payloadHash/algorithm", "sha512".to_owned()),
        ("/spec/signatures/0/signature", b64([1; 70])),
        (
            "/spec/signatures/0/verifier",
            b64(format!(
                "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
                b64(&f.trust.intermediate)
            )),
        ),
    ] {
        let v = f.issue_with_log(&data, TIME, None, |body| {
            *body.pointer_mut(path).unwrap() = json!(replacement);
        });
        refused(&v, &f.trust, Failure::Body);
    }
}

#[test]
fn both_signers_share_expiry_floor_and_watermark() {
    let f = Fixture::new();
    let floor = production_floor().unwrap();
    let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let keys = [ListKey {
        key_id: "backup".into(),
        public_key: pair.public_key().as_ref().to_vec(),
    }];
    let ed = |sequence| {
        let data = payload(sequence);
        json!({"key_id":"backup","payload":b64(&data),"signature":b64(pair.sign(&data))})
            .to_string()
            .into_bytes()
    };
    let gha = |sequence| {
        f.issue(&payload(sequence), TIME, None)
            .to_string()
            .into_bytes()
    };
    let select = |previous: &[u8], next: Vec<u8>, days: u64| {
        refresh::select(
            floor.sequence,
            |bytes| {
                let data = open_with(bytes, &keys, |v| {
                    verify_bundle(v, &f.trust).map_err(ListError::from)
                })?;
                refresh::verified_document(&floor, data).map(|(doc, _)| doc)
            },
            Fetched::Bytes(next),
            UNIX_EPOCH + Duration::from_secs(TIME + days * 86400),
            true,
            PreviousList {
                envelope: Some(previous),
                sequence: Some(10),
                transactional: true,
            },
            None,
        )
    };
    for (current, higher, lower) in [(ed(10), gha(11), gha(9)), (gha(10), ed(11), ed(9))] {
        let accepted = select(&current, higher.clone(), 20);
        assert_eq!(accepted.source, ListSource::Fetched);
        assert_eq!(accepted.write, Some(higher.clone()));
        let replay = select(&current, lower, 20);
        assert_eq!(replay.source, ListSource::Cached);
        assert_eq!(replay.document.unwrap().sequence, 10);
        assert_eq!(replay.notice.unwrap().1, "list sequence must increase");
        assert!(replay.write.is_none());
        let expired = select(&current, higher, 30);
        assert_eq!(expired.source, ListSource::Rejected);
        assert_eq!(expired.notice.unwrap().1, "fetched runtime list expired");
        assert!(expired.write.is_none());
    }
    let mut below = parse(&payload(11)).unwrap();
    below["clis"][0]["min_version"] = json!("0.0.1");
    let bad = f.issue(below.to_string().as_bytes(), TIME, None);
    let rejected = select(&ed(10), bad.to_string().into_bytes(), 1);
    // The floor never refuses a list; the cached minimum still holds
    // against a fetched list that lowers it.
    assert_eq!(rejected.source, ListSource::Cached);
    assert_eq!(rejected.notice.unwrap().1, "list lowers a cached minimum");
    assert!(rejected.write.is_none());
    assert_eq!(
        refresh::verified_payload(&floor, &keys, &ed(10)).unwrap(),
        payload(10)
    );
}

#[test]
fn placeholder_ids_never_enable_workflow_signing() {
    for identity in [
        trust::Identity {
            owner: 0,
            ..IDENTITY
        },
        trust::Identity {
            repository: 0,
            ..IDENTITY
        },
    ] {
        assert_eq!(identity.configured(), Err(Failure::Pins));
    }
    assert!(IDENTITY.configured().is_ok());
    assert!(public_verification_detail("Invalid DSSE signature / arbitrary input").is_none());
}

#[test]
fn public_actions_attestation() {
    // Public actions/attest run 50683515944. Keep the expected pins independent
    // of the claims presented by the bundle under test.
    #[derive(serde::Deserialize)]
    struct Claims<'a> {
        workflow: &'a str,
        repository: u64,
        owner: u64,
    }
    let claims: Claims<'static> =
        serde_json::from_slice(include_bytes!("tests/github/claims.json")).unwrap();
    let identity = trust::Identity {
        workflow: claims.workflow,
        repository: claims.repository,
        owner: claims.owner,
    };
    let payload = include_bytes!("tests/github/runtime-list.payload.json");
    let mut envelope = json!({
        "key_id": KEY_ID,
        "payload": b64(payload),
        "bundle": parse(include_bytes!("tests/github/bundle.sigstore.json")).unwrap(),
    });
    let pinned = |pins| Trust::public_good(pins).unwrap();
    let trust = pinned(identity);
    let data = check(&envelope, &trust).unwrap();
    assert_eq!(data, payload);
    // This test list intentionally omits the production floor's CLI blocks.
    let doc = parse_document(&data).unwrap();
    assert_eq!(doc.sequence, 1);
    assert!(doc.clis.is_empty());
    assert_eq!(doc.deny[0].runtime_id, "example.test-only");

    let rejected = |result: Result<Vec<u8>, ListError>, expected: &str| {
        let error = result.unwrap_err();
        assert_eq!(error.reason, crate::runtime_list::LIST_REJECTED);
        assert_eq!(error.detail, expected);
        assert_eq!(
            verify::public_verification_detail(&error.detail),
            Some(expected)
        );
    };
    rejected(
        open_envelope(
            envelope.to_string().as_bytes(),
            &verify::production_list_keys(),
        ),
        "Unexpected workflow SAN URI / 工作流程的 SAN URI 不符",
    );
    let wrong_repository = trust::Identity {
        repository: identity.repository + 1,
        ..identity
    };
    rejected(
        check(&envelope, &pinned(wrong_repository)),
        "Unexpected repository ID / 儲存庫編號不符",
    );
    let wrong_owner = trust::Identity {
        owner: identity.owner + 1,
        ..identity
    };
    rejected(
        check(&envelope, &pinned(wrong_owner)),
        "Unexpected repository owner ID / 儲存庫擁有者編號不符",
    );
    for workflow in [
        trust::WORKFLOW,
        "https://github.com/alieuidsh/wefton-sign-test/.github/workflows/other.yml@refs/heads/main",
    ] {
        let wrong_workflow = trust::Identity {
            workflow,
            ..identity
        };
        rejected(
            check(&envelope, &pinned(wrong_workflow)),
            "Unexpected workflow SAN URI / 工作流程的 SAN URI 不符",
        );
    }

    // Change one byte while preserving both valid JSON and its meaning.
    let mut changed = *payload;
    assert_eq!(changed.last(), Some(&b'\n'));
    *changed.last_mut().unwrap() = b' ';
    envelope["payload"] = json!(b64(changed));
    rejected(
        check(&envelope, &trust),
        "Runtime list differs from attested digest / 執行階段清單與證明摘要不符",
    );
}

#[test]
fn only_direct_runs_with_approved_triggers_can_sign() {
    let mut f = Fixture::new();
    let data = payload(12);
    for event in ["schedule", "workflow_dispatch", "push"] {
        f.run.event = Some(event);
        assert_eq!(check(&f.issue(&data, TIME, None), &f.trust).unwrap(), data);
    }
    for event in [
        "pull_request_target",
        "workflow_run",
        "pull_request",
        "issue_comment",
        "workflow_call",
        "push ",
    ]
    .into_iter()
    .map(Some)
    .chain([None])
    {
        f.run.event = event;
        refused(&f.issue(&data, TIME, None), &f.trust, Failure::Trigger);
    }
    f.run.event = Some("push");
    for caller in [
        Some("https://github.com/example/lists/.github/workflows/other.yml@refs/heads/main"),
        Some("https://github.com/example/other/.github/workflows/runtime-list.yml@refs/heads/main"),
        Some("https://github.com/example/lists/.github/workflows/runtime-list.yml@refs/heads/dev"),
        None,
    ] {
        f.run.caller = caller;
        refused(&f.issue(&data, TIME, None), &f.trust, Failure::Caller);
    }
}

#[test]
fn checkpoint_authenticates_extensions_and_selects_the_pinned_hint() {
    let f = Fixture::new();
    let data = payload(13);
    let original = f.issue(&data, TIME, None);
    let path = "/bundle/verificationMaterial/tlogEntries/0/inclusionProof/checkpoint/envelope";
    let (header, old) = original
        .pointer(path)
        .unwrap()
        .as_str()
        .unwrap()
        .split_once("\n\n")
        .unwrap();
    let note = format!("{header}\nTimestamp: {TIME}\n");
    let pinned = f.note_signature(&note);
    let foreign = Fixture::new().note_signature(&note);
    let witness = foreign.replace("rekor.sigstore.dev", "witness.example");
    let variant = |signatures: &str| {
        let mut v = original.clone();
        *v.pointer_mut(path).unwrap() = json!(format!("{note}\n{signatures}"));
        v
    };
    for signatures in [
        pinned.clone(),
        format!("{foreign}{pinned}"),
        format!("{pinned}{witness}"),
    ] {
        assert_eq!(check(&variant(&signatures), &f.trust).unwrap(), data);
    }
    // The old signature has the right hint but did not cover the extension.
    for signatures in [
        foreign.clone(),
        format!("{foreign}{old}"),
        pinned.replace("rekor.sigstore.dev", "witness.example"),
    ] {
        refused(&variant(&signatures), &f.trust, Failure::Note);
    }
}

#[test]
fn both_signers_bound_advances_and_validity_before_writing() {
    use refresh::{EXPIRY_LIMIT, ISSUE_LIMIT, LIFETIME_LIMIT, SEQUENCE_LIMIT};
    let f = Fixture::new();
    let floor = production_floor().unwrap();
    let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let keys = [ListKey {
        key_id: "backup".into(),
        public_key: pair.public_key().as_ref().to_vec(),
    }];
    let ed = |data: &[u8]| {
        json!({
            "key_id":"backup", "payload":b64(data), "signature":b64(pair.sign(data))
        })
        .to_string()
        .into_bytes()
    };
    let gha = |data: &[u8]| f.issue(data, TIME, None).to_string().into_bytes();
    let load = |bytes: &[u8]| {
        let data = open_with(bytes, &keys, |v| {
            verify_bundle(v, &f.trust).map_err(ListError::from)
        })?;
        refresh::verified_document(&floor, data).map(|(doc, _)| doc)
    };
    let now = UNIX_EPOCH + Duration::from_secs(TIME);
    let select_at = |now, cached: Option<&[u8]>, mark, fetched, embedded: Option<&[u8]>| {
        refresh::select(
            floor.sequence,
            load,
            fetched,
            now,
            true,
            PreviousList {
                envelope: cached,
                sequence: mark,
                transactional: mark.is_some(),
            },
            embedded,
        )
    };
    let select = |cached: Option<&[u8]>, mark, fetched, embedded: Option<&[u8]>| {
        select_at(now, cached, mark, fetched, embedded)
    };
    let refused = |result: refresh::RefreshOutcome, detail: &'static str| {
        assert_eq!(
            result.notice,
            Some((crate::runtime_list::LIST_REJECTED, detail.into()))
        );
        assert!(result.write.is_none());
        assert_eq!(verify::public_verification_detail(detail), Some(detail));
        let (en, zh) = detail.split_once(" / ").unwrap();
        assert!(en.is_ascii() && !zh.is_ascii());
    };
    let mut future = parse(&payload(11)).unwrap();
    future["issued_at"] = json!("2099-01-01T00:00:00Z");
    future["expires_at"] = json!("2099-03-31T00:00:00Z");
    let future = ed(future.to_string().as_bytes());
    refused(
        select(None, None, Fetched::Bytes(future), None),
        ISSUE_LIMIT,
    );

    for sign in [&ed as &dyn Fn(&[u8]) -> Vec<u8>, &gha] {
        let current = sign(&payload(10));
        let fetch = |bytes| select(Some(&current), Some(10), Fetched::Bytes(bytes), None);
        // Move the clock so the workflow signature stays tied to its log time.
        let ahead = |bytes, seconds| {
            select_at(
                now - Duration::from_secs(seconds),
                None,
                None,
                Fetched::Bytes(bytes),
                None,
            )
        };
        for seconds in [23 * 3600, 86_400] {
            assert_eq!(ahead(current.clone(), seconds).write, Some(current.clone()));
        }
        refused(ahead(current.clone(), 86_401), ISSUE_LIMIT);

        let mut doc = parse(&payload(11)).unwrap();
        doc["expires_at"] = json!("2027-03-21T00:00:00Z");
        let limit = sign(doc.to_string().as_bytes());
        refused(ahead(limit.clone(), 86_400), EXPIRY_LIMIT);
        refused(ahead(limit, 1), EXPIRY_LIMIT);
        doc["sequence"] = json!(1010);
        let limit = sign(doc.to_string().as_bytes());
        assert_eq!(fetch(limit.clone()).write, Some(limit));
        doc["expires_at"] = json!("2027-03-21T00:00:01Z");
        refused(fetch(sign(doc.to_string().as_bytes())), LIFETIME_LIMIT);
        doc["expires_at"] = doc["issued_at"].clone();
        refused(fetch(sign(doc.to_string().as_bytes())), LIFETIME_LIMIT);
        let jump = sign(&payload(1011));
        refused(fetch(jump.clone()), SEQUENCE_LIMIT);
        refused(
            select(Some(&jump), Some(10), Fetched::NoSource, None),
            SEQUENCE_LIMIT,
        );
        let recovery = sign(&payload(11));
        assert_eq!(
            select(
                Some(&jump),
                Some(10),
                Fetched::Bytes(recovery.clone()),
                None
            )
            .write,
            Some(recovery)
        );
        refused(
            select(None, Some(10), Fetched::Explicit(jump.clone()), None),
            SEQUENCE_LIMIT,
        );
        refused(
            select(None, None, Fetched::NoSource, Some(&jump)),
            SEQUENCE_LIMIT,
        );
        // The advance bound is relative to the compiled floor (sequence 0):
        // +1000 lands exactly on the bound, +1001 is refused.
        let bound = sign(&payload(1000));
        assert_eq!(
            select(None, None, Fetched::Bytes(bound.clone()), None).write,
            Some(bound)
        );
        refused(
            select(None, None, Fetched::Bytes(sign(&payload(1001))), None),
            SEQUENCE_LIMIT,
        );
        let max = sign(&payload(u64::MAX));
        refused(fetch(max.clone()), SEQUENCE_LIMIT);
        refused(
            select(None, Some(u64::MAX - 1), Fetched::Bytes(max.clone()), None),
            SEQUENCE_LIMIT,
        );
        let next = sign(&payload(11));
        assert_eq!(fetch(next.clone()).write, Some(next.clone()));
        assert_eq!(
            select(Some(&max), Some(10), Fetched::Bytes(next.clone()), None).write,
            Some(next)
        );
    }
}
