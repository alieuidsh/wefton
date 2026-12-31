use std::collections::BTreeMap;
use std::time::Duration;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

fn input(id: &str) -> InsertRecord {
    InsertRecord {
        id: id.to_string(),
        fields: BTreeMap::new(),
    }
}

#[test]
fn runtime_probes_route_in_both_scopes_and_scoped_collections_stay_refused() {
    let root = tempfile::tempdir().unwrap();
    let bind = |dir| {
        open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        })
    };
    let global = bind(root.path().to_path_buf());
    let project = bind(root.path().join("projects").join("p1"));

    assert!(global.list("runtime-probes", &|_| true).unwrap().is_empty());
    assert!(
        project
            .list("runtime-probes", &|_| true)
            .unwrap()
            .is_empty()
    );
    global.insert("runtime-probes", &input("probe-1")).unwrap();
    project.insert("runtime-probes", &input("probe-1")).unwrap();
    assert_eq!(global.list("runtime-probes", &|_| true).unwrap().len(), 1);
    assert_eq!(project.list("runtime-probes", &|_| true).unwrap().len(), 1);

    let refused = global.insert("tasks", &input("t1")).unwrap_err();
    assert_eq!(
        refused.message,
        "collection requires a different store scope"
    );
    let refused = project.insert("projects", &input("p1")).unwrap_err();
    assert_eq!(
        refused.message,
        "collection requires a different store scope"
    );
}

#[test]
fn seat_refresh_operations_are_machine_scoped() {
    let root = tempfile::tempdir().unwrap();
    let bind = |dir| {
        open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        })
    };
    let global = bind(root.path().to_path_buf());
    let project = bind(root.path().join("projects").join("p1"));
    global
        .insert("seat-refresh-operations", &input("op-1"))
        .unwrap();
    assert!(
        global
            .get("seat-refresh-operations", "op-1")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        project
            .get("seat-refresh-operations", "op-1")
            .unwrap_err()
            .message,
        "collection requires a different store scope"
    );
}
