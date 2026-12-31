#![allow(dead_code)]

/// Pin the fixed test environment for the whole test process, before any
/// test runs: the file-creation mask, the language, the time zone, and the
/// auto-start switch.
///
/// In-process command entries (`maintenance`, `context`, ...) install the
/// queued-work hook in THIS process, and a later in-process message send in
/// ANY test would then fire it with a possibly stale data dir. No test
/// needs an in-process auto-start (the auto-start suite drives separate CLI
/// processes that opt back in per command), so the override is forced off
/// process-wide here. Child CLI spawns set it per command on top of this
/// default; `env_clear` spawns re-add it explicitly. Overwritten
/// unconditionally so an ambient export cannot change test results.
///
/// Home and the XDG folders stay ambient here on purpose: tests
/// re-execute this binary with a chosen home, and a process pin would
/// clobber it. Children get theirs from the starter instead (see
/// `wefton_testkit::test_lang`). Linux-only: elsewhere the product has no
/// auto-start to suppress. (The wefton lib test binary carries the same
/// defaults; see `lib.rs`.)
///
/// check-test-lang: pre-main umask pin — the mask below is set once
/// before main, never mid-run beside neighbours.
#[cfg(target_os = "linux")]
mod test_process_defaults {
    // SAFETY: placing a plain function pointer in the platform init array is
    // the documented way to run code before main; the target only calls
    // setenv/umask with valid arguments and needs no runtime.
    #[allow(unsafe_code)]
    #[used]
    #[unsafe(link_section = ".init_array")]
    static PIN: unsafe extern "C" fn() = pin;

    #[allow(unsafe_code)]
    unsafe extern "C" fn pin() {
        // SAFETY: runs single-threaded before main, with valid
        // NUL-terminated arguments; the Rust runtime is not needed.
        unsafe {
            libc::umask(0o022);
            libc::setenv(c"WEFTON_RUNNER_AUTO_START".as_ptr(), c"0".as_ptr(), 1);
            // Absent only: a deliberate ambient language still wins, and
            // the product then never reads the host locale.
            libc::setenv(c"WEFTON_LANG".as_ptr(), c"en".as_ptr(), 0);
            libc::setenv(c"TZ".as_ptr(), c"UTC".as_ptr(), 1);
        }
    }

    #[test]
    fn it_process_defaults_are_pinned() {
        // `exec` keeps our environment: the defaults also reach children
        // that start from a cleared one, see
        // `wefton_testkit::test_lang::pin_child_lang`. No test in this
        // binary mutates these names, so they still hold what the pin
        // set before main.
        assert_eq!(
            std::env::var("WEFTON_RUNNER_AUTO_START").as_deref(),
            Ok("0")
        );
        assert_eq!(std::env::var("TZ").as_deref(), Ok("UTC"));
        assert!(
            !std::env::var("WEFTON_LANG")
                .as_deref()
                .unwrap_or_default()
                .is_empty(),
            "a language stays pinned"
        );
    }
}

pub mod agent_rig;
pub mod channel_host;
pub mod cli;
#[cfg(target_os = "linux")]
pub mod code_index_space;
pub mod ext;
#[path = "../support/git_repo.rs"]
pub mod git_repo;
#[cfg(target_os = "linux")]
pub mod keyring_guard;
#[cfg(target_os = "linux")]
pub mod keyring_skip;
pub mod lock_loss;
pub mod lock_loss_support;
pub mod maintenance;
pub mod mcp_cmd;
pub mod messages;
pub mod msglog;
pub mod plugins;
pub mod readable_fs;
pub mod real_helper;
pub mod review;
pub mod review_loop;
#[cfg(target_os = "linux")]
pub mod sandbox_skip;
pub mod sessions;
pub mod snapshot_dir;
#[cfg(target_os = "linux")]
pub mod spinhost;
pub mod stall_fixture;
pub mod time_fmt;
pub mod usage;

#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::GlobalContext;
#[cfg(target_os = "linux")]
use wefton_feature_ports::compose::ServiceHandles;

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Production,
}

#[cfg(target_os = "linux")]
fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
}

#[cfg(target_os = "linux")]
pub struct Prod {
    _dir: tempfile::TempDir,
    set: wefton_cli::compose::ServiceSet,
    binding: Binding,

    harness_transports: Option<wefton::HarnessTransportOverride>,
}

#[cfg(target_os = "linux")]
impl Drop for Prod {
    fn drop(&mut self) {
        remove_tree(self._dir.path());
    }
}
#[cfg(target_os = "linux")]
impl Prod {
    pub fn new() -> Self {
        Self::build(None)
    }

    pub fn new_with_scripted_runtime() -> Self {
        Self::build(Some(ext::scripted_transports))
    }

    #[cfg(feature = "stall-zero-a")]
    pub(crate) fn new_with_stall_rpc() -> Self {
        Self::build(Some(ext::stall_transports))
    }

    pub(crate) fn new_with_scripted_runtime_in(root: &std::path::Path) -> Self {
        let dir = tempfile::tempdir_in(root).expect("harness temp dir");
        Self::build_in(dir, Some(ext::scripted_transports))
    }

    pub(crate) fn new_in(root: &std::path::Path) -> Self {
        let dir = tempfile::tempdir_in(root).expect("harness temp dir");
        Self::build_in(dir, None)
    }

    pub(crate) fn build(harness_transports: Option<wefton::HarnessTransportOverride>) -> Self {
        let dir = tempfile::tempdir().expect("harness temp dir");
        Self::build_in(dir, harness_transports)
    }

    fn build_in(
        dir: tempfile::TempDir,
        harness_transports: Option<wefton::HarnessTransportOverride>,
    ) -> Self {
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let context = GlobalContext {
            data_dir: root,
            data_source: "harness".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let factories = match harness_transports {
            Some(make) => wefton::n01_service_factories_with_harness_transports(make),
            None => wefton::n01_service_factories(),
        };
        let set =
            wefton_cli::compose::compose(&factories, &context, None).unwrap_or_else(|failure| {
                panic!(
                    "harness compose failed: {} ({:?})",
                    failure.cause.message, failure.cause.code
                )
            });
        wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap_or_else(
            |error| {
                panic!(
                    "harness data-dir layout failed: {} ({:?})",
                    error.message, error.code
                )
            },
        );
        Prod {
            _dir: dir,
            set,
            binding: Binding::Production,
            harness_transports,
        }
    }

    pub fn has_scripted_runtime(&self) -> bool {
        self.harness_transports.is_some()
    }

    pub fn binding(&self) -> Binding {
        self.binding
    }

    pub fn data_dir(&self) -> &std::path::Path {
        self.state_inputs().data_dir.as_path()
    }

    pub fn handles(&self) -> Arc<ServiceHandles> {
        self.set.handles()
    }

    pub fn state_inputs(&self) -> &wefton_state_ports::compose::StateInputs {
        self.set.state_inputs().expect("harness state inputs")
    }

    pub fn execution_inputs(&self) -> &wefton_execution_ports::compose::ExecutionInputs {
        self.set
            .execution_inputs()
            .expect("harness execution inputs")
    }

    pub fn seed_project(&self, project_id: &str) {
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::InsertRecord;
        let store = self.state_inputs().state.store();
        if store
            .get("projects", project_id)
            .expect("seed project read")
            .is_some()
        {
            return;
        }
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "name".into(),
            JsonValue::String(format!("harness-{project_id}")),
        );
        fields.insert(
            "createdAt".into(),
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        );
        // No background runner: a CLI child that queues work would
        // otherwise start a detached runner that outlives the test's temp
        // dir and recreates the database after cleanup.
        //
        // The vendor answer is `prefer`: the rig predates the vendor
        // question, and tests that are not about it keep main's old
        // unset behavior (another vendor first, the same one when
        // there is no other). Tests about the question set their own
        // answer after seeding.
        fields.insert(
            "policy".into(),
            JsonValue::Object(
                [
                    (
                        "limits".into(),
                        JsonValue::Object(
                            [(
                                "runner".into(),
                                JsonValue::Object(
                                    [("auto_start".into(), JsonValue::Bool(false))].into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                    (
                        "review".into(),
                        JsonValue::Object(
                            [("diversity".into(), JsonValue::String("prefer".into()))].into(),
                        ),
                    ),
                ]
                .into(),
            ),
        );
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: project_id.into(),
                    fields,
                },
            )
            .expect("seed project insert");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn compose_after_interrupted_database_creation() {
    for wal in [false, true] {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = dir.path().join("wefton.db");
        if wal {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=0")
                .unwrap();
        } else {
            std::fs::File::create(&path).unwrap();
        }
        let start = std::time::Instant::now();
        let host = Prod::build_in(dir, None);
        assert!(start.elapsed() < std::time::Duration::from_secs(60));
        host.seed_project("project_a17c0100112233445566778899aabbcd");
        let db = rusqlite::Connection::open(path).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
    }
}
