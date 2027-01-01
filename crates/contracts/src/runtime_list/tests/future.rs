//! Lists from the future: what a release must still make of a list that is
//! written after it. Each file holds a list and the expected answer. They
//! are read against a small floor of their own, so they never need a change
//! when the reviewed floor moves. A release cannot be taught later: do not
//! relax or delete a file here once a release has shipped with it.
use super::super::document::{ListDocument, parse_document};
use super::super::merge::merge;
use super::super::refresh::{
    Fetched, ListSource, check_release_list, decide_at_durable, load_envelope,
};
use super::{TestSigner, list_time};
use serde_json::{Value, json};

macro_rules! files {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("future/", $name, ".json")))),*]
    };
}

const FILES: [(&str, &str); 19] = files![
    "unknown_keys",
    "unknown_evidence_kind",
    "unknown_evidence_kind_of_a_compiled_runtime",
    "unknown_evidence_kind_raises_a_policy_minimum",
    "unknown_evidence_kind_without_minimum",
    "unknown_admission",
    "unknown_admission_of_a_compiled_row",
    "unknown_policy_key",
    "unknown_policy_key_in_a_platform",
    "unknown_policy_evidence_of_a_compiled_policy",
    "schema_2",
    "deny_unknown_key",
    "deny_unknown_word",
    "second_row_with_an_unknown_key",
    "second_row_with_an_unknown_key_first",
    "second_row_fully_known",
    "client",
    "client_hostile",
    "client_huge",
];

fn floor() -> ListDocument {
    let floor = parse_document(include_bytes!("future/floor.json")).unwrap();
    assert!(floor.skipped.is_empty());
    floor
}

fn list(name: &str) -> Value {
    let (_, text) = FILES.iter().find(|(file, _)| *file == name).unwrap();
    serde_json::from_str::<Value>(text).unwrap()["list"].clone()
}

/// What a person's wefton has after it took the list.
fn answer(document: &ListDocument) -> Value {
    let merged = merge(&floor(), Some(document));
    let rows: Vec<String> = merged
        .clis
        .iter()
        .flat_map(|block| block.versions.iter().map(move |row| (block, row)))
        .flat_map(|(block, row)| {
            row.platforms.iter().map(move |platform| {
                let hash = &platform.executable.sha256[..1];
                format!("{} {} {hash}", block.runtime_id, row.version)
            })
        })
        .collect();
    let minimums: serde_json::Map<String, Value> = merged
        .clis
        .iter()
        .map(|block| (block.runtime_id.clone(), block.min_version.clone().into()))
        .collect();
    json!({
        "skipped": merged.skipped.iter().map(|part| part.name()).collect::<Vec<_>>(),
        "rows": rows,
        "minimums": minimums,
        "policies": merged.policies.iter().map(|policy| &policy.runtime_id).collect::<Vec<_>>(),
        "client": merged.client.map(|client| json!({
            "latest": client.latest,
            "min": client.min,
            "notes": client.notes.iter().map(|note| {
                json!([note.runtime_id, note.since, note.en, note.zh])
            }).collect::<Vec<_>>(),
        })),
    })
}

#[test]
fn every_list_from_the_future_gets_its_expected_answer() {
    let signer = TestSigner::new("test-list-key");
    for (name, text) in FILES {
        let file: Value = serde_json::from_str(text).unwrap();
        let envelope = signer.envelope(&serde_json::to_vec(&file["list"]).unwrap());
        let read = load_envelope(&floor(), &[signer.key()], &envelope);
        match (file["expect"]["refused"].as_str(), read) {
            (Some(why), Err(error)) => {
                assert!(error.detail.contains(why), "{name}: {error}");
            }
            (None, Ok(document)) => assert_eq!(answer(&document), file["expect"], "{name}"),
            (_, read) => panic!("{name}: {read:?}"),
        }
    }
}

#[test]
fn skipped_admissions_only_separate_printable_name_parts() {
    let signer = TestSigner::new("test-list-key");
    for (version, expected) in [
        (None, "example.tool"),
        (Some("?!"), "example.tool"),
        (Some("1.2.3+test"), "example.tool 1.2.3+test"),
    ] {
        let mut list = list("unknown_admission");
        let row = list["clis"][0]["versions"][1].as_object_mut().unwrap();
        row.remove("version");
        if let Some(version) = version {
            row.insert("version".into(), version.into());
        }
        let envelope = signer.envelope(&serde_json::to_vec(&list).unwrap());
        let document = load_envelope(&floor(), &[signer.key()], &envelope).unwrap();
        assert_eq!(answer(&document)["skipped"], json!([expected]));
    }
}

/// People's programs leave out unknown words; signing and packing do not.
#[test]
fn a_list_with_unknown_words_is_never_signed_or_packed() {
    let signer = TestSigner::new("test-list-key");
    let check = |name: &str| {
        let envelope = signer.envelope(&serde_json::to_vec(&list(name)).unwrap());
        check_release_list(&floor(), &[signer.key()], &envelope, list_time()).map(|_| ())
    };
    assert_eq!(check("client"), Ok(()));
    for name in ["unknown_admission", "unknown_policy_key", "client_hostile"] {
        assert_eq!(check(name), Err(super::super::LIST_REJECTED), "{name}");
    }
}

#[test]
fn a_part_that_is_too_new_never_lowers_a_minimum_in_force() {
    let signer = TestSigner::new("test-list-key");
    let envelope = |sequence: u64, minimum: &str, kind: &str| {
        let mut list = list("unknown_keys");
        list["sequence"] = sequence.into();
        let other = &mut list["clis"][1];
        other["min_version"] = minimum.into();
        other["vendor_evidence_kind"] = kind.into();
        other["versions"] = json!([]);
        signer.envelope(&serde_json::to_vec(&list).unwrap())
    };
    let take = |stored: &[u8], next: Vec<u8>| {
        decide_at_durable(
            &floor(),
            &[signer.key()],
            Some(stored),
            Fetched::Bytes(next),
            list_time(),
            false,
            None,
        )
        .source
    };
    for (was, is) in [("none", "later"), ("later", "none"), ("later", "later")] {
        let stored = envelope(7, "2.5.0", was);
        assert_eq!(
            take(&stored, envelope(8, "2.4.0", is)),
            ListSource::Cached,
            "{was} {is}"
        );
        assert_eq!(
            take(&stored, envelope(8, "2.5.0", is)),
            ListSource::Fetched,
            "{was} {is}"
        );
    }
}
