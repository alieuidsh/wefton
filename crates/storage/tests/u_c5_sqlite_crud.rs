use std::collections::BTreeMap;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort, VersionedPatch};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

#[test]
fn real_crud_reopens_and_rolls_back() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("wefton-sqlite-crud-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let bind = |dir| {
        open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        })
    };
    let project_dir = root.join("projects").join("p1");
    let project = bind(project_dir.clone());
    let global = bind(root.clone());
    let input = |id: &str| InsertRecord {
        id: id.to_string(),
        fields: BTreeMap::new(),
    };
    for id in ["x", "10", "2"] {
        match project.insert("tasks", &input(id)) {
            Ok(commit) => assert_eq!(commit.value.version, 1),
            Err(error) => panic!("insert: {error:?}"),
        }
    }
    match global.insert("projects", &input("p1")) {
        Ok(commit) => assert_eq!(commit.value.id, "p1"),
        Err(error) => panic!("global insert: {error:?}"),
    }
    assert!(root.join("wefton.db").is_file());
    assert!(project_dir.join("wefton.db").is_file());
    let records = match project.list("tasks", &|_| true) {
        Ok(records) => records,
        Err(error) => panic!("list: {error:?}"),
    };
    assert_eq!(
        records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["2", "10", "x"]
    );
    let duplicate = match project.insert("tasks", &input("x")) {
        Ok(_) => panic!("duplicate accepted"),
        Err(error) => error,
    };
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(duplicate.message, "tasks/x already exists");
    assert_eq!(duplicate.details, BTreeMap::new());
    let result = project.update("tasks", "x", Some(1), &mut |draft| {
        draft
            .fields
            .insert("state".to_string(), JsonValue::String("ready".to_string()));
        Ok(None)
    });
    match result {
        Ok(commit) => assert_eq!(commit.value.version, 2),
        Err(error) => panic!("update: {error:?}"),
    }
    let conflict = match project.update("tasks", "x", Some(1), &mut |_| Ok(None)) {
        Ok(_) => panic!("stale update accepted"),
        Err(error) => error,
    };
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(conflict.message, "tasks/x version mismatch");
    let expected = conflict.details.get("expected");
    assert!(matches!(
        expected,
        Some(JsonValue::Number(JsonNumber::Unsigned(1)))
    ));
    let actual = conflict.details.get("actual");
    assert!(matches!(
        actual,
        Some(JsonValue::Number(JsonNumber::Unsigned(2)))
    ));
    assert_eq!(conflict.details.len(), 2);
    let patches = vec![
        VersionedPatch {
            id: "2".to_string(),
            version: 1,
            patch: BTreeMap::new(),
        },
        VersionedPatch {
            id: "x".to_string(),
            version: 1,
            patch: BTreeMap::new(),
        },
    ];
    match project.update_many("tasks", &patches) {
        Ok(_) => panic!("stale batch accepted"),
        Err(error) => assert_eq!(error, conflict),
    }
    let reopened = bind(project_dir);
    let row = match reopened.get("tasks", "2") {
        Ok(Some(row)) => row,
        other => panic!("reopen: {other:?}"),
    };
    assert_eq!(row.version, 1);
    match reopened.delete("tasks", "x", Some(2)) {
        Ok(commit) => assert!(commit.value),
        Err(error) => panic!("delete: {error:?}"),
    }
    assert_eq!(reopened.get("tasks", "x"), Ok(None));
    std::fs::remove_dir_all(root)?;
    Ok(())
}
