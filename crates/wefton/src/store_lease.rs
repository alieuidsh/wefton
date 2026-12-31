use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_state_ports::store::object_lease::{
    ObjectLeaseConfig, OwnerIdentityProbe, OwnerLiveness,
};
use wefton_storage::st_store::object_lease::ObjectLeaseService;

pub fn store_lease_ttl() -> Duration {
    Duration::from_secs(60)
}

pub fn store_lease_lock_timeout() -> Duration {
    wefton_state_ports::store::default_lock_options().timeout
}

pub struct NativeOwnerProbe;

impl OwnerIdentityProbe for NativeOwnerProbe {
    fn current(&self) -> (u32, Option<SystemTime>) {
        let pid = std::process::id();
        (
            pid,
            wefton_process::process_identity::query_process_start_time(pid),
        )
    }

    fn probe(&self, pid: u32, started_at: Option<SystemTime>) -> OwnerLiveness {
        let status = wefton_process::process_identity::process_identity_status(
            &wefton_process::process_identity::ProcessIdentityQuery {
                pid,
                process_started_at: started_at,
                fresh: false,
            },
        );
        match status {
            wefton_process::process_identity::ProcessIdentityStatus::Match
            | wefton_process::process_identity::ProcessIdentityStatus::Possible => {
                OwnerLiveness::Alive
            }
            wefton_process::process_identity::ProcessIdentityStatus::Dead => OwnerLiveness::Dead,
            wefton_process::process_identity::ProcessIdentityStatus::Mismatch => {
                OwnerLiveness::Mismatch
            }
            wefton_process::process_identity::ProcessIdentityStatus::Unconfirmed => {
                OwnerLiveness::Unconfirmed
            }
        }
    }
}

pub fn native_owner_probe() -> Arc<dyn OwnerIdentityProbe> {
    Arc::new(NativeOwnerProbe)
}

pub fn open_store_lease_service(data_dir: &Path) -> ObjectLeaseService {
    // Unpinned: every write pins the root on the spot and a gone root
    // fails instead of being rebuilt. Long-lived callers attach their
    // own pin with `with_pin` so a replaced root is told apart too.
    wefton_storage::st_store::object_lease::open_object_lease_service(
        data_dir.join("object-leases"),
        ObjectLeaseConfig {
            ttl: store_lease_ttl(),
            lock_timeout: store_lease_lock_timeout(),
        },
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(NativeOwnerProbe),
    )
}

#[cfg(test)]
mod tests {
    use super::{open_store_lease_service, store_lease_ttl};
    use wefton_state_ports::store::object_lease::{ObjectLeasePort, ObjectLiveness};

    #[test]
    fn production_service_takes_and_retires_a_lease() {
        assert_eq!(store_lease_ttl(), std::time::Duration::from_secs(60));
        let dir = tempfile::Builder::new()
            .prefix("wefton-store-lease-compose-")
            .tempdir()
            .unwrap();
        let service = open_store_lease_service(dir.path());
        let guard = service.take("compose-obj").expect("take lease");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dir.path().join("object-leases"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o7777,
                0o700
            );
        }
        assert!(matches!(
            service.liveness("compose-obj"),
            ObjectLiveness::Live { .. }
        ));
        guard.release().expect("release lease");
        assert!(matches!(
            service.liveness("compose-obj"),
            ObjectLiveness::Dead
        ));
    }

    #[test]
    fn take_on_a_removed_root_fails_and_recreates_nothing() {
        let dir = tempfile::Builder::new()
            .prefix("wefton-store-lease-gone-")
            .tempdir()
            .unwrap();
        let root = dir.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = wefton_storage::st_must_exist::pin_data_dir(&root).unwrap();
        let service = open_store_lease_service(&root).with_pin(&pin);
        std::fs::remove_dir_all(&root).unwrap();
        let Err(error) = service.take("gone-obj") else {
            panic!("take on a gone root fails");
        };
        assert!(
            wefton_storage::st_must_exist::is_data_dir_gone(&error),
            "take on a gone root reports data_dir_gone: {error:?}"
        );
        assert!(!root.exists());
    }

    #[test]
    fn take_without_a_pin_on_a_removed_root_fails_and_recreates_nothing() {
        let dir = tempfile::Builder::new()
            .prefix("wefton-store-lease-gone-lazy-")
            .tempdir()
            .unwrap();
        let root = dir.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let service = open_store_lease_service(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let Err(error) = service.take("gone-obj") else {
            panic!("unpinned take on a gone root fails");
        };
        assert!(
            wefton_storage::st_must_exist::is_data_dir_gone(&error),
            "unpinned take on a gone root reports data_dir_gone: {error:?}"
        );
        assert!(!root.exists());
    }

    #[test]
    fn take_on_a_replaced_root_fails_and_writes_nothing() {
        let dir = tempfile::Builder::new()
            .prefix("wefton-store-lease-replaced-")
            .tempdir()
            .unwrap();
        let root = dir.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = wefton_storage::st_must_exist::pin_data_dir(&root).unwrap();
        let service = open_store_lease_service(&root).with_pin(&pin);
        std::fs::rename(&root, dir.path().join("away")).unwrap();
        std::fs::create_dir(&root).unwrap();
        let Err(error) = service.take("replaced-obj") else {
            panic!("take on a replaced root fails");
        };
        assert!(
            wefton_storage::st_must_exist::is_data_dir_gone(&error),
            "take on a replaced root reports data_dir_gone: {error:?}"
        );
        assert!(
            !root.join("object-leases").exists(),
            "take on a replaced root writes nothing"
        );
    }
}
