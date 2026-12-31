// Generate short-lived certificates and all signatures in memory. Mutate
// claims before issuance so each negative test still has a valid chain,
// DSSE signature, log entry, inclusion path and checkpoint.
use super::{Failure, Trust, Value, hex, trust};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{self, EcdsaKeyPair, KeyPair},
};
use serde_json::json;
use sha2::{Digest, Sha256};

pub const TIME: u64 = 1_797_811_200;
pub const WORKFLOW: &str =
    "https://github.com/alieuidsh/wefton/.github/workflows/runtime-list.yml@refs/heads/main";
pub const IDENTITY: trust::Identity = trust::Identity {
    workflow: WORKFLOW,
    repository: 1_449_253_898,
    owner: 127_293_456,
};

pub fn b64(bytes: impl AsRef<[u8]>) -> String {
    STANDARD.encode(bytes)
}

fn pair(ca: bool) -> EcdsaKeyPair {
    let rng = SystemRandom::new();
    let alg = if ca {
        &signature::ECDSA_P384_SHA384_ASN1_SIGNING
    } else {
        &signature::ECDSA_P256_SHA256_ASN1_SIGNING
    };
    let key = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    EcdsaKeyPair::from_pkcs8(alg, key.as_ref(), &rng).unwrap()
}

fn sign(pair: &EcdsaKeyPair, data: &[u8]) -> Vec<u8> {
    pair.sign(&SystemRandom::new(), data)
        .unwrap()
        .as_ref()
        .to_vec()
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = u16::try_from(content.len()).unwrap();
    let mut out = vec![tag];
    match len {
        0..=127 => out.push(len as u8),
        128..=255 => out.extend([0x81, len as u8]),
        _ => {
            out.push(0x82);
            out.extend(len.to_be_bytes());
        }
    }
    out.extend(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    der(0x30, &parts.concat())
}

fn bits(data: &[u8]) -> Vec<u8> {
    der(3, &[&[0][..], data].concat())
}

fn spki(pair: &EcdsaKeyPair) -> Vec<u8> {
    let point = pair.public_key().as_ref();
    let curve = if point.len() == 97 {
        der(6, &[0x2b, 0x81, 4, 0, 34])
    } else {
        der(6, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7])
    };
    seq(&[
        seq(&[der(6, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1]), curve]),
        bits(point),
    ])
}

fn name(value: &str) -> Vec<u8> {
    if value.is_empty() {
        return seq(&[]);
    }
    seq(&[der(
        0x31,
        &seq(&[der(6, &[0x55, 4, 3]), der(12, value.as_bytes())]),
    )])
}

fn extension(oid: &[u8], critical: bool, content: &[u8]) -> Vec<u8> {
    let mut fields = vec![der(6, oid)];
    if critical {
        fields.push(der(1, &[255]));
    }
    fields.push(der(4, content));
    seq(&fields)
}

fn leaf_extensions(change: Option<Failure>, run: &Run) -> Vec<Vec<u8>> {
    let san = if change == Some(Failure::San) {
        "https://github.com/example/other"
    } else {
        WORKFLOW
    };
    let mut fields = vec![
        extension(&[85, 29, 17], true, &seq(&[der(0x86, san.as_bytes())])),
        extension(&[85, 29, 15], true, &der(3, &[7, 128])),
    ];
    for (n, expected, failure) in [
        (
            8,
            "https://token.actions.githubusercontent.com",
            Failure::Issuer,
        ),
        (9, WORKFLOW, Failure::Signer),
        (11, "github-hosted", Failure::Runner),
        (14, "refs/heads/main", Failure::Ref),
        (15, "1449253898", Failure::Repository),
        (17, "127293456", Failure::Owner),
    ] {
        let claim = if change == Some(failure) {
            match failure {
                Failure::Repository => "1449253899",
                Failure::Owner => "127293457",
                _ => "different",
            }
        } else {
            expected
        };
        fields.push(extension(
            &[43, 6, 1, 4, 1, 131, 191, 48, 1, n],
            false,
            &der(12, claim.as_bytes()),
        ));
    }
    for (n, value) in [(18, run.caller), (20, run.event)] {
        if let Some(value) = value {
            fields.push(extension(
                &[43, 6, 1, 4, 1, 131, 191, 48, 1, n],
                false,
                &der(12, value.as_bytes()),
            ));
        }
    }
    if change == Some(Failure::Extensions) {
        fields.push(fields.last().unwrap().clone());
    }
    fields
}

fn cert(
    issuer: &str,
    signing: &EcdsaKeyPair,
    subject: &str,
    key: &EcdsaKeyPair,
    change: Option<Failure>,
    run: &Run,
) -> Vec<u8> {
    let alg = seq(&[der(6, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3])]);
    let (start, end, mut extensions) = if subject.is_empty() {
        (
            "261221000000Z",
            "261221001000Z",
            leaf_extensions(change, run),
        )
    } else {
        (
            "220101000000Z",
            "300101000000Z",
            vec![
                extension(&[85, 29, 19], true, &seq(&[der(1, &[255])])),
                extension(&[85, 29, 15], true, &der(3, &[1, 6])),
            ],
        )
    };
    if issuer != subject && change != Some(Failure::Usage) {
        extensions.push(extension(
            &[85, 29, 37],
            false,
            &seq(&[der(6, &[43, 6, 1, 5, 5, 7, 3, 3])]),
        ));
    }
    let tbs = seq(&[
        der(0xa0, &der(2, &[2])),
        der(2, &[1]),
        alg.clone(),
        name(issuer),
        seq(&[der(23, start.as_bytes()), der(23, end.as_bytes())]),
        name(subject),
        spki(key),
        der(0xa3, &seq(&extensions)),
    ]);
    let signature = sign(signing, &tbs);
    seq(&[tbs, alg, bits(&signature)])
}

pub struct Run {
    pub event: Option<&'static str>,
    pub caller: Option<&'static str>,
}

pub struct Fixture {
    pub run: Run,
    pub trust: Trust,
    intermediate: EcdsaKeyPair,
    log: EcdsaKeyPair,
}

impl Fixture {
    pub fn new() -> Self {
        let root = pair(true);
        let intermediate = pair(true);
        let log = pair(false);
        let run = Run {
            event: Some("schedule"),
            caller: Some(WORKFLOW),
        };
        Self {
            trust: Trust {
                identity: IDENTITY,
                root: cert("Root", &root, "Root", &root, None, &run),
                intermediate: cert("Root", &root, "CA", &intermediate, None, &run),
                log: spki(&log),
            },
            run,
            intermediate,
            log,
        }
    }

    pub fn note_signature(&self, note: &str) -> String {
        let id = Sha256::digest(&self.trust.log);
        let signature = [&id[..4], &sign(&self.log, note.as_bytes())].concat();
        format!("— rekor.sigstore.dev {}\n", b64(signature))
    }

    pub fn issue(&self, payload: &[u8], time: u64, change: Option<Failure>) -> Value {
        self.issue_with_log(payload, time, change, |_| {})
    }

    pub fn issue_with_log(
        &self,
        payload: &[u8],
        time: u64,
        change: Option<Failure>,
        edit: impl FnOnce(&mut Value),
    ) -> Value {
        let leaf = pair(change == Some(Failure::Key));
        let der = cert("CA", &self.intermediate, "", &leaf, change, &self.run);
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            b64(&der)
                .as_bytes()
                .chunks(64)
                .map(|s| std::str::from_utf8(s).unwrap())
                .collect::<Vec<_>>()
                .join("\n")
        );
        let statement = json!({
            "_type":"https://in-toto.io/Statement/v1",
            "predicateType":"https://slsa.dev/provenance/v1", "predicate":{},
            "subject":[{"name":"runtime-list.payload.json","digest":{"sha256":hex(&Sha256::digest(payload))}}]
        }).to_string();
        let pae = format!(
            "DSSEv1 28 application/vnd.in-toto+json {} {statement}",
            statement.len()
        );
        let sig = b64(sign(&leaf, pae.as_bytes()));
        let dsse = json!({"payloadType":"application/vnd.in-toto+json","payload":b64(&statement),"signatures":[{"sig":sig,"keyid":""}]});
        let mut body = json!({
            "apiVersion":"0.0.1","kind":"dsse","spec":{
                "envelopeHash":{"algorithm":"sha256","value":hex(&Sha256::digest(dsse.to_string()))},
                "payloadHash":{"algorithm":"sha256","value":hex(&Sha256::digest(&statement))},
                "signatures":[{"signature":sig,"verifier":b64(pem)}]
            }
        });
        edit(&mut body);
        let body = body.to_string();
        let id = Sha256::digest(&self.trust.log);
        let set =
            json!({"body":b64(&body),"integratedTime":time,"logID":hex(&id),"logIndex":123456})
                .to_string();
        // Five leaves. The target has one left and two right siblings.
        let node = |a: &[u8], b: &[u8]| Sha256::digest([&[1], a, b].concat());
        let hash = Sha256::digest([&[0], body.as_bytes()].concat());
        let root = node(&node(&node(&[2; 32], &hash), &[3; 32]), &[4; 32]);
        let note = format!("rekor.sigstore.dev - 123456789\n5\n{}\n", b64(root));
        let entry = json!({
            "logIndex":"123456", "logId":{"keyId":b64(id)}, "kindVersion":{"kind":"dsse","version":"0.0.1"},
            "integratedTime":time.to_string(), "canonicalizedBody":b64(body),
            "inclusionPromise":{"signedEntryTimestamp":b64(sign(&self.log,set.as_bytes()))},
            "inclusionProof":{"logIndex":"1","treeSize":"5","rootHash":b64(root),
                "hashes":[b64([2;32]),b64([3;32]),b64([4;32])],
                "checkpoint":{"envelope":format!("{note}\n{}",self.note_signature(&note))}}
        });
        json!({"key_id":"wefton-list-gha-1", "payload":b64(payload), "bundle":{
            "mediaType":"application/vnd.dev.sigstore.bundle.v0.3+json",
            "verificationMaterial":{"certificate":{"rawBytes":b64(der)},"tlogEntries":[entry]},
            "dsseEnvelope":dsse
        }})
    }
}
