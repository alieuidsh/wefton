use std::collections::BTreeMap;

use rusqlite::Connection;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

use super::{FileStore, sqlite_crud};

fn failure(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            ("committed".to_string(), JsonValue::Bool(false)),
            ("keys".to_string(), JsonValue::Array(Vec::new())),
        ]),
    }
}

fn lost() -> WeftonError {
    failure(ErrorCode::StaleEpoch, "work claim lost", "claim_lost")
}

fn unavailable() -> WeftonError {
    failure(
        ErrorCode::Unsupported,
        "audit fence unavailable",
        "audit_fence_unavailable",
    )
}

fn normalize_identity_path(path: &std::path::Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return std::path::PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

enum WorkFence {
    Work,
    Recovery,
}

impl WorkFence {
    fn collections(scope: &str, claim: &str) -> Result<Self, WeftonError> {
        match (scope, claim) {
            ("work-scopes", "work-claims") => Ok(Self::Work),
            ("recovery-work-scope", "recovery-dispatch-claims") => Ok(Self::Recovery),
            _ => Err(unavailable()),
        }
    }
}

pub(super) fn check(
    tx: &Connection,
    store: &FileStore,
    scope_collection: &str,
    scope_id: &str,
    claim_collection: &str,
    identity: &WorkIdentity,
) -> Result<(), WeftonError> {
    let expected_id = format!(
        "{}/{}/{}",
        identity.project_id, identity.agent_id, identity.run_id
    );
    let _kind = WorkFence::collections(scope_collection, claim_collection)?;
    let dir = &store._options.dir;
    let root = dir
        .parent()
        .filter(|path| path.file_name().is_some_and(|name| name == "projects"))
        .and_then(std::path::Path::parent)
        .ok_or_else(unavailable)?;
    let canonical_root = normalize_identity_path(&root.canonicalize().map_err(|_| unavailable())?);
    let canonical_dir = normalize_identity_path(&dir.canonicalize().map_err(|_| unavailable())?);
    if scope_id != expected_id
        || dir
            .file_name()
            .is_none_or(|name| name != identity.project_id.as_str())
        || identity.scope.project_id.as_deref() != Some(identity.project_id.as_str())
        || canonical_root
            != normalize_identity_path(std::path::Path::new(&identity.scope.data_dir_identity))
        || canonical_dir != canonical_root.join("projects").join(&identity.project_id)
    {
        return Err(unavailable());
    }
    let Some((scope, _)) = sqlite_crud::row(tx, scope_collection, scope_id)? else {
        return Err(lost());
    };
    let epoch = match scope.fields.get("ownerEpoch") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "work fence invalid",
                "audit_fence_invalid",
            ));
        }
    };
    let attempt = match scope.fields.get("activeAttemptId") {
        Some(JsonValue::String(value)) => value.as_str(),
        Some(JsonValue::Null) => return Err(lost()),
        _ => {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "work fence invalid",
                "audit_fence_invalid",
            ));
        }
    };
    if epoch != identity.owner_epoch || attempt != identity.attempt_id {
        return Err(lost());
    }
    let Some((claim, _)) = sqlite_crud::row(tx, claim_collection, &identity.attempt_id)? else {
        return Err(lost());
    };
    if claim.fields != wefton_state_ports::store::work_claim::claim_fields(identity) {
        return Err(lost());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use wefton_state_ports::store::{InsertRecord, StorePort};

    #[test]
    fn identity_normaliser_strips_only_local_drive_verbatim_prefix() {
        use std::path::Path;
        assert_eq!(
            normalize_identity_path(Path::new(r"\\?\C:\data\root")),
            Path::new(r"C:\data\root")
        );
        assert_eq!(
            normalize_identity_path(Path::new(r"C:\data\root")),
            Path::new(r"C:\data\root")
        );
        assert_eq!(
            normalize_identity_path(Path::new(r"\\?\UNC\server\share\root")),
            Path::new(r"\\?\UNC\server\share\root")
        );
        assert_eq!(
            normalize_identity_path(Path::new(r"\\?\Volume{guid}\root")),
            Path::new(r"\\?\Volume{guid}\root")
        );
        assert_eq!(
            normalize_identity_path(Path::new("/tmp/root")),
            Path::new("/tmp/root")
        );
    }

    #[test]
    fn changed_owner_epoch_refuses_inside_transaction() {
        let root = std::env::temp_dir().join(format!("wefton-fence-{}", std::process::id()));
        let dir = root.join("projects").join("p1");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        let scope = InsertRecord {
            id: "p1/a1/r1".to_string(),
            fields: BTreeMap::from([
                (
                    "ownerEpoch".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(8)),
                ),
                (
                    "activeAttemptId".to_string(),
                    JsonValue::String("b".to_string()),
                ),
            ]),
        };
        match store.insert("work-scopes", &scope) {
            Ok(result) => assert_eq!(result.value.version, 1),
            Err(error) => panic!("insert scope: {error:?}"),
        }
        let identity = WorkIdentity {
            interface_revision: "1".to_string(),
            schema_version: 1,
            request_id: "q1".to_string(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".to_string(),
                user_identity: "u".to_string(),
                data_dir_identity: root.to_string_lossy().into_owned(),
                project_id: Some("p1".to_string()),
            },
            reason_code: "test".to_string(),
            project_id: "p1".to_string(),
            agent_id: "a1".to_string(),
            run_id: "r1".to_string(),
            session_id: "s1".to_string(),
            turn_id: None,
            attempt_id: "a".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "runtime".to_string(),
            mode: "test".to_string(),
            context_identity_ref: "c".to_string(),
            owner_epoch: 7,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let mut db = match super::super::sqlite_engine::open(&dir, Duration::ZERO, false) {
            Ok(Some(db)) => db,
            Ok(None) => panic!("missing database"),
            Err(error) => panic!("open: {error:?}"),
        };
        let result = super::super::sqlite_engine::commit_in_transaction(
            &mut db,
            super::super::sqlite_engine::Budget::new(Duration::ZERO),
            |tx| {
                check(
                    tx,
                    &store,
                    "work-scopes",
                    "p1/a1/r1",
                    "work-claims",
                    &identity,
                )
            },
        );
        assert_eq!(result, Err(lost()));
        drop(db);
        assert_eq!(
            std::fs::remove_dir_all(root).map_err(|error| error.kind()),
            Ok(())
        );
    }
}

#[cfg(test)]
#[path = "st_sqlite_fence_tests.rs"]
mod fence_tests;
