use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};

type R<T> = Result<T, WeftonError>;
struct DefaultStore;
struct EmptyStore;

macro_rules! fake_store {
    ($ty:ty; $($visit:item)*) => {
        impl StorePort for $ty {
            fn get(&self, _: &str, _: &str) -> R<Option<StoredRecord>> { panic!("get") }
            fn list(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> {
                panic!("list")
            }
            fn insert(&self, _: &str, _: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
                panic!("insert")
            }
            fn update(&self, _: &str, _: &str, _: Option<u64>,
                _: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
            ) -> R<DurableCommit<StoredRecord>> { panic!("update") }
            fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
                panic!("update_many")
            }
            fn delete(&self, _: &str, _: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
                panic!("delete")
            }
            fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
                panic!("prune")
            }
            fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool,
                _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
            ) -> R<DurableCommit<Vec<String>>> { panic!("archive_and_prune") }
            fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> R<DurableCommit<()>> {
                panic!("commit_audited")
            }
            fn acquire_file_lock(&self, _: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
                panic!("acquire_file_lock")
            }
            $($visit)*
        }
    };
}
fake_store!(DefaultStore;);
fake_store!(EmptyStore;
    fn visit(&self, collection: &str, _: &mut dyn FnMut(&StoredRecord) -> R<()>) -> R<()> {
        assert_eq!(collection, "gpu-jobs");
        Ok(())
    }
);

#[test]
fn store_port_visit_default_refuses_after_name_check() {
    let calls = Cell::new(0);
    let mut visitor = |_: &StoredRecord| {
        calls.set(calls.get() + 1);
        Ok(())
    };
    for original in [
        "", "Gpu-jobs", "1jobs", "gpu_jobs", "a.b", "é", "a\n", "a\0",
    ] {
        assert_eq!(
            DefaultStore.visit(original, &mut visitor),
            Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: format!("invalid collection name: {original}"),
                details: BTreeMap::new(),
            })
        );
    }
    for valid in [
        "gpu-jobs",
        "a",
        "a0-",
        "guidance_versions",
        "guidance_heads",
        "budget_reservations",
        "review_copy_bindings",
        "review_copy_sequences",
        "guidance-versions",
        "guidance-heads",
        "budget-reservations",
        "review-copy-bindings",
        "review-copy-sequences",
    ] {
        assert_eq!(
            DefaultStore.visit(valid, &mut visitor),
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "StorePort.visit is unsupported".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("store_visit_unsupported".into()),
                )]),
            })
        );
    }
    assert_eq!(calls.get(), 0);
    assert_eq!(EmptyStore.visit("gpu-jobs", &mut visitor), Ok(()));
    assert_eq!(calls.get(), 0);
}
