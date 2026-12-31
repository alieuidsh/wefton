use std::path::PathBuf;
use std::sync::Arc;
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError};
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::ChildHandle;

struct Fake;
impl LinuxLaunchLease for Fake {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        unreachable!()
    }
}
impl AdmittedLinuxProfile for Fake {
    fn values(&self) -> &LinuxProfileValues {
        unreachable!()
    }
}
impl VerifiedLinuxExecutable for Fake {
    fn values(&self) -> &LinuxExecutableValues {
        unreachable!()
    }
}
impl AuthorizedLinuxValues for Fake {
    fn values(&self) -> &LinuxAuthorizedValues {
        unreachable!()
    }
}
impl LinuxProfilePort for Fake {
    fn acquire_profile(
        &self,
        _: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        unreachable!()
    }
}
impl LinuxExecutablePort for Fake {
    fn acquire_executable(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        unreachable!()
    }
}
impl LinuxAuthorizationPort for Fake {
    fn acquire_authorized_values(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
        _: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        unreachable!()
    }
}
impl StdioRetentionPort for Fake {
    fn preflight(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        unreachable!()
    }
    fn retain(
        &self,
        _: &BackendSpawnRequest,
        _: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure> {
        unreachable!()
    }
    fn take(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
        _: &[String],
    ) -> Result<ChildHandle, PlatformError> {
        unreachable!()
    }
    fn release(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError> {
        unreachable!()
    }
}

#[test]
fn public_ports_are_object_safe_and_failures_preserve_child_type() {
    let _: Box<dyn AdmittedLinuxProfile> = Box::new(Fake);
    let _: Box<dyn VerifiedLinuxExecutable> = Box::new(Fake);
    let _: Box<dyn AuthorizedLinuxValues> = Box::new(Fake);
    let fake = Arc::new(Fake);
    let inputs = LinuxLaunchInputs {
        admissions: Default::default(),
        profiles: fake.clone(),
        executables: fake.clone(),
        authorization: fake.clone(),
        stdio: fake,
    };
    assert_eq!(Arc::strong_count(&inputs.profiles), 4);
    fn failure_fields(failure: StdioRetentionFailure) -> (PlatformError, ChildHandle) {
        (failure.error, failure.child)
    }
    let _: fn(StdioRetentionFailure) -> (PlatformError, ChildHandle) = failure_fields;
    fn retained_fields(retained: RetainedStdio) -> (ProcessTreeIdentity, Vec<String>) {
        (retained.tree, retained.stdio_refs)
    }
    let _: fn(RetainedStdio) -> (ProcessTreeIdentity, Vec<String>) = retained_fields;
}

#[test]
fn projections_carry_the_published_values() {
    let bind = LinuxBind {
        source_identity: "opaque".into(),
        source: PathBuf::from("/source"),
        destination: PathBuf::from("/guest"),
        access: LinuxMountAccess::ReadOnly,
    };
    let profile = LinuxProfileValues {
        profile_revision_ref: "revision".into(),
        executable_ref: "install:codex".into(),
        argv_template: vec!["app-server".into()],
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/state".into(),
        state_home_env: "CODEX_HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/state/auth.json".into(),
            link_target: "/auth/auth.json".into(),
            refresh_access: LinuxMountAccess::ReadWrite,
        },
        extra_read_refs: vec![],
        extra_write_refs: vec![],
        extra_enumeration_refs: vec![],
        env_fixes: Default::default(),
        additional_env_fixes: Default::default(),
        transport_settings_ref: "transport".into(),
        guest_path: "/opt/wefton/codex-path:/usr/bin:/bin".into(),
    };
    let executable = LinuxExecutableValues {
        bubblewrap_host_executable: "/bwrap".into(),
        runtime_guest_executable: "/guest/codex".into(),
        runtime_executable_identity: "identity".into(),
        installation_mounts: vec![bind],
    };
    let authorized = LinuxAuthorizedValues {
        host_cwd: "/host".into(),
        runtime_cwd: "/work".into(),
        state_identity: "state".into(),
        mounts: vec![],
        credential: LinuxCredentialProjection {
            store_access_ref: "store".into(),
            destination: "/auth".into(),
            state_link: "/state/auth.json".into(),
            link_target: "/auth/auth.json".into(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    assert_eq!(profile.executable_ref, "install:codex");
    assert_eq!(
        profile.sign_in.link_target,
        authorized.credential.link_target
    );
    assert_eq!(executable.installation_mounts[0].source_identity, "opaque");
    assert_eq!(authorized.runtime_cwd, profile.cwd_alias);
}
