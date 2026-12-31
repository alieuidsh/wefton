use super::fixtures::{expected_error, private_error};
use crate::app_entry::probe_inputs::{Reader, SelectedFacts, SelectedSource};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
#[cfg(target_os = "linux")]
use wefton_contracts::usage_records::RuntimeProbeContextInput;
use wefton_execution_ports::transport::RuntimeProbeInputPort;
use wefton_feature_ports::signin::{
    CredentialReference, LoginPlan, LoginStatus, LoginStoreRecord, SigninService,
};
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
const READY: &str = "capprobe-v1:1081b95e222dc1374b2f51aa8ddd3d3b06c2b6ff9a9c58c3498d8ccb3d83f8d5";
#[cfg(target_os = "linux")]
const CHANGED: &str =
    "capprobe-v1:ae004d5e40c5ced862e4f44e49122366eea9488f663dee14303fd2f8a772516e";
struct Source {
    calls: AtomicUsize,
    missing: bool,
}
impl SelectedSource for Source {
    fn selected(&self) -> Result<Option<SelectedFacts>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(SelectedFacts {
            runtime: "test-runtime".into(),
            artifact_runtime: "test-runtime".into(),
            version_hash: if self.missing {
                None
            } else {
                Some("vhash-1".into())
            },
            manifest_revision: "mrev-1".into(),
            mode: "exec".into(),
            protocol_version: None,
            isolation_profile: "default".into(),
            model: None,
            effort: None,
        }))
    }
}
struct Signin {
    folder: Mutex<String>,
    detail: Mutex<String>,
    calls: Mutex<Vec<&'static str>>,
    effects: AtomicUsize,
}
impl SigninService for Signin {
    fn plan_login(&self, _: &str) -> Result<LoginPlan, WeftonError> {
        self.calls.lock().unwrap().push("plan");
        Ok(LoginPlan {
            status_command: "ignored".into(),
            status_args: vec![],
            login_dir: Some(self.folder.lock().unwrap().as_str().into()),
        })
    }
    fn login_status(&self, _: &str) -> Result<LoginStatus, WeftonError> {
        self.calls.lock().unwrap().push("status");
        Ok(LoginStatus {
            signed_in: true,
            detail: self.detail.lock().unwrap().clone(),
        })
    }
    fn credential_reference(&self, _: &str) -> Result<CredentialReference, WeftonError> {
        self.effects.fetch_add(1, Ordering::SeqCst);
        Err(private_error())
    }
    fn earlier_login_store(&self, _: &str) -> Result<Option<LoginStoreRecord>, WeftonError> {
        self.effects.fetch_add(1, Ordering::SeqCst);
        Err(private_error())
    }
}
fn setup(missing: bool) -> (Reader, Arc<Source>, Arc<Signin>) {
    let source = Arc::new(Source {
        calls: AtomicUsize::new(0),
        missing,
    });
    let signin = Arc::new(Signin {
        folder: Mutex::new("/fake/login".into()),
        detail: Mutex::new("account-SECRET-7".into()),
        calls: Mutex::new(vec![]),
        effects: AtomicUsize::new(0),
    });
    let service: Arc<dyn SigninService> = signin.clone();
    let reader = Reader::new(source.clone(), service, "linux".into(), "x86_64".into());
    (reader, source, signin)
}
#[cfg(target_os = "linux")]
fn expected(marker: &str) -> RuntimeProbeContextInput {
    RuntimeProbeContextInput {
        runtime: "test-runtime".into(),
        version_hash: "vhash-1".into(),
        manifest_revision: "mrev-1".into(),
        mode: "exec".into(),
        protocol_version: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        isolation_profile: "default".into(),
        auth_principal: marker.into(),
        model: None,
        effort: None,
    }
}
fn calls(source: &Source, signin: &Signin, count: usize, sequence: &[&str]) -> bool {
    source.calls.load(Ordering::SeqCst) == count
        && *signin.calls.lock().unwrap() == sequence
        && signin.effects.load(Ordering::SeqCst) == 0
}
#[cfg(target_os = "linux")]
pub(super) fn app_context_lazy_complete() -> bool {
    let (reader, source, signin) = setup(false);
    calls(&source, &signin, 0, &[])
        && reader.context("test-runtime") == Ok(expected(READY))
        && calls(&source, &signin, 1, &["plan", "status"])
}
pub(super) fn app_context_missing_fact() -> bool {
    let (reader, source, signin) = setup(true);
    reader.context("test-runtime") == Err(expected_error()) && calls(&source, &signin, 1, &[])
}
pub(super) fn app_context_foreign_runtime() -> bool {
    let (reader, source, signin) = setup(false);
    reader.context("other-runtime") == Err(expected_error()) && calls(&source, &signin, 1, &[])
}
#[cfg(target_os = "linux")]
pub(super) fn app_context_second_read() -> bool {
    let (reader, source, signin) = setup(false);
    let unchanged = reader.context("test-runtime") == Ok(expected(READY))
        && reader.context("test-runtime") == Ok(expected(READY))
        && calls(&source, &signin, 2, &["plan", "status", "plan", "status"]);
    let (reader, source, signin) = setup(false);
    let first = reader.context("test-runtime") == Ok(expected(READY));
    *signin.folder.lock().unwrap() = "/fake/login-2".into();
    unchanged
        && first
        && reader.context("test-runtime") == Ok(expected(CHANGED))
        && calls(&source, &signin, 2, &["plan", "status", "plan", "status"])
}
#[cfg(target_os = "linux")]
pub(super) fn app_context_detail_privacy() -> bool {
    if std::env::var_os("WEFTON_CONTEXT_PRIVACY_CHILD").is_none() {
        let output = std::env::current_exe().and_then(|exe| {
            wefton_testkit::command_from(exe)
                .args([
                    "--exact",
                    "app_entry_tests::u_n01_app_entry::app_context_detail_privacy",
                    "--nocapture",
                ])
                .env("WEFTON_CONTEXT_PRIVACY_CHILD", "1")
                .output()
        });
        return match output {
            Ok(output) => {
                output.status.success()
                    && [&output.stdout, &output.stderr].iter().all(|stream| {
                        [
                            b"account-SECRET-7".as_slice(),
                            b"changed-detail-8",
                            b"/fake/login",
                            b"capprobe-principal-v1",
                        ]
                        .iter()
                        .all(|secret| !stream.windows(secret.len()).any(|window| window == *secret))
                    })
            }
            Err(_) => false,
        };
    }
    let (reader, source, signin) = setup(false);
    let first = reader.context("test-runtime");
    *signin.detail.lock().unwrap() = "changed-detail-8".into();
    let second = reader.context("test-runtime");
    first == Ok(expected(READY))
        && second == Ok(expected(READY))
        && calls(&source, &signin, 2, &["plan", "status", "plan", "status"])
}

struct Scripted {
    calls: AtomicUsize,
    result: Result<Option<SelectedFacts>, WeftonError>,
}
impl SelectedSource for Scripted {
    fn selected(&self) -> Result<Option<SelectedFacts>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.result.clone()
    }
}
fn facts() -> SelectedFacts {
    setup(false).1.selected().unwrap().unwrap()
}
fn selected_reader(source: &Arc<Scripted>, signin: &Arc<Signin>) -> Reader {
    Reader::new(
        source.clone(),
        signin.clone(),
        "linux".into(),
        "x86_64".into(),
    )
}
#[test]
fn source_refusals() {
    for case in 0..5 {
        let result = match case {
            0 => Ok(None),
            1 => Ok(Some(SelectedFacts {
                runtime: "other".into(),
                ..facts()
            })),
            2 => Ok(Some(SelectedFacts {
                artifact_runtime: "other".into(),
                ..facts()
            })),
            3 => Ok(Some(SelectedFacts {
                version_hash: None,
                ..facts()
            })),
            _ => Err(private_error()),
        };
        let source = Arc::new(Scripted {
            calls: AtomicUsize::new(0),
            result,
        });
        let (_, _, signin) = setup(false);
        let reader = selected_reader(&source, &signin);
        let wanted = if case == 4 {
            private_error()
        } else {
            expected_error()
        };
        assert!(
            reader.context("test-runtime") == Err(wanted),
            "whole source refusal"
        );
        assert!(
            source.calls.load(Ordering::SeqCst) == 1
                && signin.calls.lock().unwrap().is_empty()
                && signin.effects.load(Ordering::SeqCst) == 0,
            "one selection and no signin effects"
        );
    }
}
#[test]
fn constructors_are_lazy() {
    let source = Arc::new(Scripted {
        calls: AtomicUsize::new(0),
        result: Ok(Some(facts())),
    });
    let (_, _, signin) = setup(false);
    let _reader = Arc::new(selected_reader(&source, &signin));
    assert!(
        source.calls.load(Ordering::SeqCst) == 0
            && signin.calls.lock().unwrap().is_empty()
            && signin.effects.load(Ordering::SeqCst) == 0,
        "construction performs no calls"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn borrowed_sync_owned_output() {
    let mut f = facts();
    f.protocol_version = Some("p1".into());
    f.model = Some("m1".into());
    f.effort = Some("e1".into());
    let source = Arc::new(Scripted {
        calls: AtomicUsize::new(0),
        result: Ok(Some(f)),
    });
    let (_, _, signin) = setup(false);
    let reader: Arc<dyn RuntimeProbeInputPort> = Arc::new(selected_reader(&source, &signin));
    let clone = reader.clone();
    assert!(
        Arc::ptr_eq(&reader, &clone) && source.calls.load(Ordering::SeqCst) == 0,
        "clone is lazy and identical"
    );
    let runtime = String::from("test-runtime");
    let actual = reader.context(&runtime);
    assert!(source.calls.load(Ordering::SeqCst) == 1, "selected once");
    drop(runtime);
    drop(reader);
    drop(clone);
    drop(source);
    drop(signin);
    let mut wanted = expected(READY);
    wanted.protocol_version = Some("p1".into());
    wanted.model = Some("m1".into());
    wanted.effort = Some("e1".into());
    assert!(actual == Ok(wanted), "owned complete output");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn principal_is_unavailable_without_signin_calls() {
    let fixture = Arc::new(super::fixtures::Fixture::ready());
    let service: Arc<dyn SigninService> = fixture.clone();
    assert!(
        crate::app_entry::principal::read_principal(&Arc::downgrade(&service), "test-runtime")
            == Err(expected_error())
    );
    assert!(fixture.counts(0, 0));
}
