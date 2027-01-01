use super::*;
use crate::model::MAX_FILE_BYTES;

const MANIFEST: &str = "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nmode = \"standard\"\nmax_rework_rounds = 3\n";

fn pack_with_manifest(manifest: &str) -> ModPack {
    let mut files = BTreeMap::new();
    for rel in mod_files() {
        let bytes = if rel == MANIFEST_FILE {
            manifest.as_bytes().to_vec()
        } else {
            format!("style for {rel}\n").into_bytes()
        };
        files.insert(rel, PackEntry::regular(bytes));
    }
    ModPack { files }
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("no reason: {other:?} {}", error.message),
    }
}

fn check_bilingual(error: &WeftonError, file: &str) {
    assert!(error.message.contains(file), "{}", error.message);
    assert!(error.message.contains(" / "), "{}", error.message);
    assert_eq!(
        error.details.get("file"),
        Some(&JsonValue::String(file.to_owned())),
        "{}",
        error.message
    );
}

#[test]
fn valid_pack_loads_with_defaults() {
    let loaded = load_pack(&pack_with_manifest(MANIFEST)).unwrap();
    assert_eq!(loaded.manifest.id, "mine");
    assert_eq!(loaded.manifest.version, "0.1.0");
    assert_eq!(loaded.manifest.review.mode, "standard");
    assert_eq!(loaded.manifest.review.max_rework_rounds, 3);
    assert_eq!(loaded.manifest.review.blocks_after_first, "serious");
    assert!(loaded.manifest.checks.rerun_failed_once);
    assert_eq!(loaded.texts.roles.len(), 4);
    assert_eq!(loaded.texts.details.len(), 5);
    assert_eq!(loaded.digest.len(), 64);
    let raw: BTreeMap<String, Vec<u8>> = pack_with_manifest(MANIFEST)
        .files
        .into_iter()
        .map(|(rel, entry)| (rel, entry.bytes))
        .collect();
    assert_eq!(content_digest(&raw), loaded.digest);
}

#[test]
fn builtin_matches_a_pack_copy() {
    let embedded = crate::builtin::builtin().unwrap();
    assert_eq!(embedded.manifest.id, "builtin");
    let pack = ModPack {
        files: crate::builtin::embedded_files()
            .into_iter()
            .map(|(rel, bytes)| (rel, PackEntry::regular(bytes)))
            .collect(),
    };
    let from_pack = load_pack(&pack).unwrap();
    assert_eq!(from_pack.digest, embedded.digest);
    assert_eq!(from_pack.manifest, embedded.manifest);
    assert_eq!(from_pack.texts, embedded.texts);
}

#[test]
fn missing_entry_refuses_the_whole_mod() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.remove("roles/reviewer.md");
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_missing");
    check_bilingual(&error, "roles/reviewer.md");

    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/reviewer.md".to_owned(),
        PackEntry::status(PackEntryKind::Missing),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_missing");
    check_bilingual(&error, "roles/reviewer.md");
}

#[test]
fn unknown_top_key_names_file_line_reason() {
    let error = load_pack(&pack_with_manifest(
        "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\nzzz = 1\n",
    ))
    .unwrap_err();
    assert_eq!(reason_of(&error), "mod_key_unknown");
    check_bilingual(&error, "mod.toml");
    assert!(error.message.contains("mod.toml:4"), "{}", error.message);
}

#[test]
fn unknown_review_key_names_its_line() {
    let error = load_pack(&pack_with_manifest(
        "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nmode = \"off\"\nzzz = 1\n",
    ))
    .unwrap_err();
    assert_eq!(reason_of(&error), "mod_key_unknown");
    assert!(error.message.contains("mod.toml:6"), "{}", error.message);
}

#[test]
fn unknown_checks_key_is_refused() {
    let error = load_pack(&pack_with_manifest(
        "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[checks]\nzzz = true\n",
    ))
    .unwrap_err();
    assert_eq!(reason_of(&error), "mod_key_unknown");
    check_bilingual(&error, "mod.toml");
}

#[test]
fn bad_format_version_is_refused() {
    let error = load_pack(&pack_with_manifest(
        "format_version = 2\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n",
    ))
    .unwrap_err();
    assert_eq!(reason_of(&error), "mod_format_unsupported");
    check_bilingual(&error, "mod.toml");
}

#[test]
fn bad_ids_are_refused() {
    for id in [
        "",
        "Mine",
        "has space",
        "under_score",
        "semi;colon",
        &"a".repeat(41),
    ] {
        let error = load_pack(&pack_with_manifest(&format!(
            "format_version = 1\nid = \"{id}\"\nmin_wefton = \"0.1.0\"\n"
        )))
        .unwrap_err();
        assert_eq!(reason_of(&error), "mod_id_invalid", "{id}");
    }
}

#[test]
fn second_look_mod_accepts_whole_percentages_only() {
    for value in ["0", "100", "12", "-1", "101", "2.5", "true"] {
        let manifest = format!(
            "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nsecond_look_percent = {value}\n"
        );
        let result = load_pack(&pack_with_manifest(&manifest));
        if let Ok(rate) = value.parse::<u8>()
            && rate <= 100
        {
            assert_eq!(result.unwrap().manifest.review.second_look_percent, rate);
        } else {
            let error = result.unwrap_err();
            assert_eq!(reason_of(&error), "mod_key_type");
            check_bilingual(&error, "mod.toml");
        }
    }
}

#[test]
fn bad_review_values_are_refused() {
    for (manifest, reason) in [
        (
            "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nmode = \"sometimes\"\n",
            "mod_review_mode_invalid",
        ),
        (
            "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nmax_rework_rounds = 21\n",
            "mod_review_rounds_invalid",
        ),
        (
            "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nmax_rework_rounds = -1\n",
            "mod_review_rounds_invalid",
        ),
        (
            "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nblocks_after_first = \"never\"\n",
            "mod_blocks_invalid",
        ),
    ] {
        let error = load_pack(&pack_with_manifest(manifest)).unwrap_err();
        assert_eq!(reason_of(&error), reason, "{manifest}");
        check_bilingual(&error, "mod.toml");
    }
}

#[test]
fn future_wefton_is_refused() {
    let error = load_pack(&pack_with_manifest(
        "format_version = 1\nid = \"mine\"\nmin_wefton = \"99.0.0\"\n",
    ))
    .unwrap_err();
    assert_eq!(reason_of(&error), "mod_wefton_too_old");
    check_bilingual(&error, "mod.toml");
}

#[test]
fn broken_toml_names_its_line() {
    let error = load_pack(&pack_with_manifest("format_version = 1\nid = \n")).unwrap_err();
    assert_eq!(reason_of(&error), "mod_manifest_invalid");
    check_bilingual(&error, "mod.toml");
}

#[test]
fn duplicate_key_is_refused() {
    let error = load_pack(&pack_with_manifest(
        "format_version = 1\nid = \"mine\"\nid = \"yours\"\nmin_wefton = \"0.1.0\"\n",
    ))
    .unwrap_err();
    assert_eq!(reason_of(&error), "mod_manifest_invalid");
}

#[test]
fn non_utf8_names_file_and_line() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/worker.md".to_owned(),
        PackEntry::regular(b"first\nsec\xffond\n".to_vec()),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_not_utf8");
    assert!(
        error.message.contains("roles/worker.md:2"),
        "{}",
        error.message
    );
}

#[test]
fn symlink_kind_is_refused() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/worker.md".to_owned(),
        PackEntry::status(PackEntryKind::Symlink),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_path_is_link");
    check_bilingual(&error, "roles/worker.md");
}

#[test]
fn other_kind_is_refused() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/worker.md".to_owned(),
        PackEntry::status(PackEntryKind::Other),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_path_not_file");
    check_bilingual(&error, "roles/worker.md");
}

#[test]
fn unreadable_kind_is_refused() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/worker.md".to_owned(),
        PackEntry::status(PackEntryKind::Unreadable),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_unreadable");
    check_bilingual(&error, "roles/worker.md");
}

#[test]
fn empty_file_is_refused() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "details/shared.md".to_owned(),
        PackEntry::regular(Vec::new()),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_empty");
}

#[test]
fn too_large_kind_is_refused() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/worker.md".to_owned(),
        PackEntry::status(PackEntryKind::TooLarge {
            size: MAX_FILE_BYTES + 1,
        }),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_too_large");
    check_bilingual(&error, "roles/worker.md");
    assert!(
        error.message.contains(&(MAX_FILE_BYTES + 1).to_string()),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&MAX_FILE_BYTES.to_string()),
        "{}",
        error.message
    );
}

#[test]
fn both_values_of_blocking_and_rerun_load_as_written() {
    for (blocks, rerun) in [("all", false), ("serious", true)] {
        let loaded = load_pack(&pack_with_manifest(&format!(
            "format_version = 1\nid = \"mine\"\nmin_wefton = \"0.1.0\"\n[review]\nblocks_after_first = \"{blocks}\"\n[checks]\nrerun_failed_once = {rerun}\n",
        )))
        .unwrap();
        assert_eq!(loaded.manifest.review.blocks_after_first, blocks);
        assert_eq!(loaded.manifest.checks.rerun_failed_once, rerun);
    }
}

#[test]
fn digest_changes_with_content_only() {
    let raw = |shared: &[u8]| {
        let mut files = BTreeMap::new();
        for rel in mod_files() {
            let bytes = if rel == "details/shared.md" {
                shared.to_vec()
            } else if rel == MANIFEST_FILE {
                MANIFEST.as_bytes().to_vec()
            } else {
                format!("style for {rel}\n").into_bytes()
            };
            files.insert(rel, bytes);
        }
        files
    };
    let first = content_digest(&raw(b"shared\n"));
    assert_eq!(first, content_digest(&raw(b"shared\n")));
    assert_ne!(first, content_digest(&raw(b"changed\n")));
}

#[test]
fn folder_name_ids() {
    assert_eq!(id_from_folder_name("My Mod_2"), Some("my-mod-2".into()));
    assert_eq!(id_from_folder_name("---"), None);
    assert_eq!(id_from_folder_name("a"), Some("a".into()));
    assert!(id_from_folder_name(&"b".repeat(60)).unwrap().len() <= 40);
}

#[test]
fn file_at_exact_limit_passes() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "details/worker.md".to_owned(),
        PackEntry::regular(vec![b'x'; MAX_FILE_BYTES as usize]),
    );
    let loaded = load_pack(&pack).unwrap();
    assert_eq!(
        loaded.files["details/worker.md"].len(),
        MAX_FILE_BYTES as usize
    );
}

#[test]
fn file_one_over_limit_names_file_size_and_limit() {
    let mut pack = pack_with_manifest(MANIFEST);
    pack.files.insert(
        "roles/worker.md".to_owned(),
        PackEntry::regular(vec![b'x'; MAX_FILE_BYTES as usize + 1]),
    );
    let error = load_pack(&pack).unwrap_err();
    assert_eq!(reason_of(&error), "mod_file_too_large");
    check_bilingual(&error, "roles/worker.md");
    assert!(
        error.message.contains(&(MAX_FILE_BYTES + 1).to_string()),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&MAX_FILE_BYTES.to_string()),
        "{}",
        error.message
    );
}

#[test]
fn oversized_regular_bytes_are_refused() {
    let mut files = crate::builtin::embedded_files();
    files.insert(
        "roles/worker.md".to_owned(),
        vec![b'x'; crate::model::MAX_FILE_BYTES as usize + 1],
    );
    let error = load_embedded(files).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("mod_file_too_large".into()))
    );
}

#[test]
fn repair_settings_are_bounded_and_loaded_from_the_manifest() {
    let manifest =
        format!("{MANIFEST}confirm_repair = false\nrepair_files = 7\nrepair_lines = 120\n");
    let loaded = load_pack(&pack_with_manifest(&manifest)).unwrap();
    assert!(!loaded.manifest.review.confirm_repair);
    assert_eq!(
        (
            loaded.manifest.review.repair_files,
            loaded.manifest.review.repair_lines
        ),
        (7, 120)
    );
    let texts = loaded.into_effective_texts();
    for text in [&texts.roles["reviewer"], &texts.details["reviewer"]] {
        assert!(
            text.contains("at most 7 files and 120 changed lines"),
            "{text}"
        );
        assert!(text.contains("Worker confirmation: not required"), "{text}");
    }
    for item in [
        "confirm_repair = 1",
        "repair_files = -1",
        "repair_files = 101",
        "repair_lines = 5001",
        "repair_lines = '60'",
    ] {
        let invalid = format!("{MANIFEST}{item}\n");
        assert!(load_pack(&pack_with_manifest(&invalid)).is_err(), "{item}");
    }
}
