use super::*;
use wefton_state_ports::store::StatePorts;

struct Projects {
    one: Arc<Memory>,
    two: Arc<Memory>,
    global: Arc<Memory>,
}
impl StatePorts for Projects {
    fn store(&self) -> &dyn StorePort {
        self.global.as_ref()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials")
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        match project {
            "s15-project" => Ok(self.one.as_ref()),
            "other-project" => Ok(self.two.as_ref()),
            _ => Err(super::super::failure(ErrorCode::NotFound)),
        }
    }
}

#[test]
fn crartifacts_15_concurrent_close() {
    for same in [false, true] {
        let projects = Arc::new(Projects {
            one: Arc::new(Memory::default()),
            two: Arc::new(Memory::default()),
            global: Arc::new(Memory::default()),
        });
        let mut a = fixture(7);
        a.purpose = LeasePurpose::RunUse;
        let mut b = a.clone();
        b.lease_id = "lease-b".into();
        b.fencing_revision = 8;
        let key = super::super::group_key(&a.runtime_id, &a.install_id).unwrap();
        let leases = if same {
            vec![a.clone()]
        } else {
            vec![a.clone(), b.clone()]
        };
        let fields = super::super::encode_group(8, 0, &leases).unwrap();
        let collection = super::super::COLLECTION;
        projects
            .one
            .insert(
                collection,
                &InsertRecord {
                    id: key.clone(),
                    fields,
                },
            )
            .unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        *projects.one.barrier.lock().unwrap() = Some(barrier.clone());
        let release = |grant: &InstallationLease| {
            let (tree, close) = release_evidence(grant);
            crate::native_version::lease_release::release(projects.as_ref(), grant, &tree, &close)
        };
        std::thread::scope(|s| {
            let worker = s.spawn(|| release(if same { &a } else { &b }));
            barrier.wait();
            let first = release(&a);
            barrier.wait();
            assert_eq!(first, Ok(true));
            assert_eq!(worker.join().unwrap(), Ok(!same));
        });
        let row = projects.one.get(collection, &key).unwrap().unwrap();
        assert_eq!(
            super::super::decode_group(row.fields).unwrap(),
            (8, 0, vec![])
        );
    }
}

#[test]
fn project_group_release_keeps_fence_and_other_leases() {
    let projects = Projects {
        one: Arc::new(Memory::default()),
        two: Arc::new(Memory::default()),
        global: Arc::new(Memory::default()),
    };
    let mut grant = fixture(7);
    grant.purpose = LeasePurpose::RunUse;
    let mut other = grant.clone();
    other.lease_id = "lease-other".into();
    other.fencing_revision = 9;
    let key = super::super::group_key(&grant.runtime_id, &grant.install_id).unwrap();
    let fields = super::super::encode_group(9, 3, &[grant.clone(), other.clone()]).unwrap();
    projects
        .one
        .insert(
            super::super::COLLECTION,
            &InsertRecord {
                id: key.clone(),
                fields,
            },
        )
        .unwrap();
    let (tree, close) = release_evidence(&grant);
    let release = crate::native_version::lease_release::release;
    let original = projects.one.rows.lock().unwrap().clone();
    let mut stale = grant.clone();
    stale.fencing_revision -= 1;
    assert_eq!(
        release(&projects, &stale, &tree, &close).unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(*projects.one.rows.lock().unwrap(), original);
    let mut wrong_project = grant.clone();
    wrong_project.scope.project_id = Some("other-project".into());
    let (wrong_tree, wrong_close) = release_evidence(&wrong_project);
    assert_eq!(
        release(&projects, &wrong_project, &wrong_tree, &wrong_close),
        Ok(false)
    );
    assert_eq!(*projects.one.rows.lock().unwrap(), original);
    assert_eq!(release(&projects, &grant, &tree, &close), Ok(true));
    let row = projects
        .one
        .get(super::super::COLLECTION, &key)
        .unwrap()
        .unwrap();
    assert_eq!(row.version, 2);
    assert_eq!(
        super::super::decode_group(row.fields).unwrap(),
        (9, 3, vec![other])
    );
    assert_eq!(release(&projects, &grant, &tree, &close), Ok(false));
    assert!(projects.two.rows.lock().unwrap().is_empty());
    assert!(projects.global.rows.lock().unwrap().is_empty());
}

#[test]
fn conflict_with_changed_owner_is_stale_without_retry() {
    let projects = Arc::new(Projects {
        one: Arc::new(Memory::default()),
        two: Arc::new(Memory::default()),
        global: Arc::new(Memory::default()),
    });
    let mut grant = fixture(7);
    grant.purpose = LeasePurpose::RunUse;
    let key = super::super::group_key(&grant.runtime_id, &grant.install_id).unwrap();
    let fields = super::super::encode_group(7, 0, &[grant.clone()]).unwrap();
    projects
        .one
        .insert(
            super::super::COLLECTION,
            &InsertRecord {
                id: key.clone(),
                fields,
            },
        )
        .unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    *projects.one.barrier.lock().unwrap() = Some(barrier.clone());
    let worker_projects = projects.clone();
    let worker_grant = grant.clone();
    let worker = std::thread::spawn(move || {
        let (tree, close) = release_evidence(&worker_grant);
        crate::native_version::lease_release::release(
            worker_projects.as_ref(),
            &worker_grant,
            &tree,
            &close,
        )
    });
    barrier.wait();
    let mut replacement = grant.clone();
    replacement.owner_identity = "new-owner".into();
    let expected = {
        let mut rows = projects.one.rows.lock().unwrap();
        let row = rows.get_mut(&key).unwrap();
        row.fields = super::super::encode_group(7, 0, &[replacement]).unwrap();
        row.version += 1;
        row.clone()
    };
    barrier.wait();
    assert_eq!(
        worker.join().unwrap().unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(
        projects.one.get(super::super::COLLECTION, &key).unwrap(),
        Some(expected)
    );
}

#[test]
fn lease_components_round_trip() {
    let memory = Arc::new(Memory::default());
    let q = provider(memory.clone());
    let mut lease = fixture(0);
    lease.runtime_id = "unverified.--demo".into();
    lease.install_id = "install--one".into();
    let first = q.write(&lease, 0).unwrap();
    let mut other = fixture(0);
    other.lease_id = "lease-2".into();
    let second = q.write(&other, 0).unwrap();
    let q = provider(memory);
    assert_eq!(q.read("lease-1").unwrap(), Some(first.clone()));
    q.remove("lease-1", first.fencing_revision).unwrap();
    assert_eq!(q.read("lease-2").unwrap(), Some(second));
    assert_eq!(q.read("lease-1").unwrap(), None);
}

#[test]
fn legacy_install_separator_preserves_fence() {
    let memory = Arc::new(Memory::default());
    let mut old = fixture(7);
    old.runtime_id = "unverified.demo".into();
    old.install_id = "install--one".into();
    let key = format!("{}--{}", old.runtime_id, old.install_id);
    memory
        .insert(
            super::super::COLLECTION,
            &InsertRecord {
                id: key.clone(),
                fields: super::super::encode_group(7, 0, std::slice::from_ref(&old)).unwrap(),
            },
        )
        .unwrap();
    let q = provider(memory);
    assert_eq!(q.read("lease-1").unwrap(), Some(old.clone()));
    assert_eq!(q.write(&old, 7).unwrap().fencing_revision, 8);
    assert_ne!(
        super::super::group_key("unverified.demo--install", "one").unwrap(),
        key
    );
}
