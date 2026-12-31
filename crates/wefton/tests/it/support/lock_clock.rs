//! Advance a child process's monotonic clock after its target lock is contended.
use std::{path::Path, process::Command};

pub(super) struct InjectedClock {
    directory: tempfile::TempDir,
    // Keeps a staged preload copy alive while the child runs; the loader
    // splits LD_PRELOAD on spaces and colons, which a TMPDIR may carry.
    _staged: wefton_testkit::preload::StagedPreload,
}

impl InjectedClock {
    pub(super) fn assert_triggered(&self) {
        assert!(
            self.directory.path().join("triggered").is_file(),
            "the target lock was not contended"
        );
        assert!(
            self.directory.path().join("clock-used").is_file(),
            "the injected clock was not read"
        );
    }
}

pub(super) fn inject(command: &mut Command, lock: &Path) -> InjectedClock {
    let directory = tempfile::tempdir().unwrap();
    let library = directory.path().join("lock_clock.so");
    let output = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/support/lock_clock.c"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let jump = wefton_state_ports::store::default_lock_options()
        .timeout
        .as_secs()
        + 1;
    let staged = wefton_testkit::preload::stage_preload_library(&library).unwrap();
    command
        .env("LD_PRELOAD", staged.path())
        .env("WEFTON_TEST_CLOCK_LOCK", lock.canonicalize().unwrap())
        .env(
            "WEFTON_TEST_CLOCK_MARKER",
            directory.path().join("triggered"),
        )
        .env(
            "WEFTON_TEST_CLOCK_USED",
            directory.path().join("clock-used"),
        )
        .env("WEFTON_TEST_CLOCK_JUMP", jump.to_string());
    InjectedClock {
        directory,
        _staged: staged,
    }
}
