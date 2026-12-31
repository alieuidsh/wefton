//! What the resident runner leaves behind: how often it starts a vendor's
//! program just to look, and whether every child it started is reaped, also
//! when the host gives it no time.

use super::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use wefton_testkit::runner_guard::{children, ended};

/// The installed `runner start`, and the sign-in checks seen below it.
struct Resident {
    runner: std::process::Child,
    services: wefton_cli::compose::ServiceSet,
    checks: BTreeSet<u32>,
    others: BTreeSet<u32>,
}

impl Drop for Resident {
    fn drop(&mut self) {
        assert!(self.runner.id() > 1);
        let _ = self.runner.kill();
        let _ = self.runner.wait();
        close(&mut self.services);
    }
}

/// A process as the runner's test owner: its id and its start time.
fn owner(pid: u32) -> String {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let start = stat.rsplit_once(')').unwrap().1.split_whitespace().nth(19);
    format!("{pid}:{}", start.unwrap())
}

impl Resident {
    fn start(root: &Path) -> Self {
        // A cancelled test takes this runner with it.
        Self::owned_by(root, &owner(std::process::id()), "0.1")
    }

    fn owned_by(root: &Path, owner: &str, interval: &str) -> Self {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .args(["runner", "start", "--no-restart", "--daemon"])
            .args(["--project", PROJECT, "--actor", "human:test"])
            .args(["--interval", interval, "--data-dir"])
            .arg(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("WEFTON_TEST_RUNNER_OWNER", owner)
            .env("WEFTON_LANG", "en")
            .current_dir(root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        Self {
            runner: command.spawn().unwrap(),
            services: compose(root),
            checks: BTreeSet::new(),
            others: BTreeSet::new(),
        }
    }

    fn rounds(&self) -> u64 {
        let state = &self.services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        match project
            .get("runner-control", PROJECT)
            .unwrap()
            .and_then(|row| row.fields.get("holder_rounds_done").cloned())
        {
            Some(JsonValue::Number(JsonNumber::Unsigned(rounds))) => rounds,
            _ => 0,
        }
    }

    /// Look at the runner's children until `rounds` rounds are done. Each
    /// new sign-in check is given to `seen` with its place in the count.
    fn watch(&mut self, rounds: u64, mut seen: impl FnMut(&Self, usize)) {
        let limit = Instant::now() + Duration::from_secs(600);
        let mut looked = Instant::now();
        loop {
            assert!(
                self.runner.try_wait().unwrap().is_none(),
                "the runner ended"
            );
            for child in children(self.runner.id()) {
                if self.checks.contains(&child) || self.others.contains(&child) {
                    continue;
                }
                let line = fs::read(format!("/proc/{child}/cmdline")).unwrap_or_default();
                let line = String::from_utf8_lossy(&line);
                if line.contains("--unshare-net") && line.contains("app-server") {
                    self.checks.insert(child);
                    seen(self, self.checks.len());
                } else if line.is_empty() {
                    // Ended before it was looked at, or not a program yet.
                    if ended(child) {
                        self.others.insert(child);
                    }
                }
            }
            if looked.elapsed() > Duration::from_millis(200) {
                looked = Instant::now();
                if self.rounds() >= rounds {
                    return;
                }
            }
            assert!(Instant::now() < limit, "{} rounds", self.rounds());
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}

/// A project whose only message waits for `to`.
fn waiting_for(root: &Path, to: &str, sign_in: &str) {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    waiting_with(root, to, sign_in, &bwrap);
}

fn waiting_with(root: &Path, to: &str, sign_in: &str, bwrap: &Path) {
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(root, &workspace, bwrap, true);
    fs::write(root.join("logins/openai.codex/auth.json"), sign_in).unwrap();
    let mut services = compose(root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    if to == LEADER {
        project.delete("messages", MESSAGE, None).unwrap();
        seat(project, LEADER, "leader");
        queued(project, LEADER_MESSAGE, LEADER, "INFO", 1);
    }
    drop(state);
    close(&mut services);
}

/// The leader is the user's own agent: its unread message starts nothing.
#[test]
fn real_iso_an_unread_message_to_the_leader_starts_no_vendor_program() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    waiting_for(&root, LEADER, "{}");
    let mut resident = Resident::start(&root);
    resident.watch(12, |_, _| {});
    assert_eq!(resident.checks.len(), 0);
}

/// A message that waits for a seat of the runner's own: one check, and the
/// next one only when the sign-in file changed.
#[test]
fn real_iso_the_sign_in_is_asked_again_only_when_it_changed() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    waiting_for(&root, AGENT, r#"{"expired":true}"#);
    let mut resident = Resident::start(&root);
    let begun = Instant::now();
    resident.watch(12, |_, _| {});
    // "Not signed in" is asked again after half a minute.
    let most = 1 + begun.elapsed().as_secs() as usize / 30;
    let first = resident.checks.len();
    assert!(
        (1..=most).contains(&first),
        "{first} checks, at most {most}"
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let auth = root.join("logins/openai.codex/auth.json");
        fs::write(&auth, r#"{"expired": true}"#).unwrap();
        fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let rounds = resident.rounds();
    resident.watch(rounds + 6, |_, _| {});
    assert!(resident.checks.len() > first);
}

/// Two hundred rounds in which every check is a new one, and the runner gets
/// no time while some of them end: no ended child stays, and no other either.
#[test]
fn real_iso_two_hundred_rounds_leave_no_ended_child() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    waiting_for(&root, AGENT, r#"{"expired":true}"#);
    // The start gate keys on the holder bytes, so each new
    // check needs new bytes in the watched holder file itself.
    let sign_in = root.join("logins/openai.codex/auth.json");
    // Count real completed rounds. Only the pauses that starve the
    // runner of CPU need to outlast the check and cleanup deadlines.
    let mut resident = Resident::owned_by(&root, &owner(std::process::id()), "0.001");
    let mut frozen = 0;
    resident.watch(200, |resident, count| {
        if count % 12 == 3 && frozen < 6 {
            frozen += 1;
            // Longer than the check's limit and the time for its cleanup.
            assert!(resident.runner.id() > 1);
            let runner = rustix::process::Pid::from_child(&resident.runner);
            rustix::process::kill_process(runner, rustix::process::Signal::STOP).unwrap();
            std::thread::sleep(Duration::from_millis(3_800));
            rustix::process::kill_process(runner, rustix::process::Signal::CONT).unwrap();
        }
        // The next round finds another file and asks again.
        fs::write(&sign_in, format!(r#"{{"expired":true,"n":{count}}}"#)).unwrap();
    });
    assert!(
        frozen == 6 && resident.checks.len() > 50,
        "{frozen} {}",
        resident.checks.len()
    );
    wefton_testkit::runner_guard::assert_children_collected(resident.runner.id());
    // Nothing is asked any more; a check that is under way ends.
    let limit = Instant::now() + Duration::from_secs(60);
    while !children(resident.runner.id()).is_empty() {
        assert!(
            Instant::now() < limit,
            "left: {:?}",
            children(resident.runner.id())
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The daemon of a test ends with the test program, however that one ends.
#[test]
fn a_runner_ends_when_the_test_program_that_owns_it_is_gone() {
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let root = data.path().canonicalize().unwrap();
    // Keep the resident busy without starting a worker session. A session
    // finishing after its owner dies can legitimately start another runner.
    waiting_with(&root, LEADER, "{}", &broken_bubblewrap(&root));
    let mut test = std::process::Command::new("/bin/sleep");
    wefton_process::die_with_parent::arm(&mut test);
    let mut test = test.arg("600").spawn().unwrap();
    let mut resident = Resident::owned_by(&root, &owner(test.id()), "0.1");
    resident.watch(2, |_, _| {});
    let pid = rustix::process::Pid::from_child(&resident.runner);
    let handle = wefton_process::proc_ref::open_poll_pidfd(pid).unwrap();
    assert!(test.id() > 1);
    test.kill().unwrap();
    test.wait().unwrap();
    let mut watched = [rustix::event::PollFd::new(
        &handle,
        rustix::event::PollFlags::IN,
    )];
    let limit = rustix::event::Timespec {
        tv_sec: 60,
        tv_nsec: 0,
    };
    assert_eq!(
        rustix::event::poll(&mut watched, Some(&limit)).unwrap(),
        1,
        "the runner goes on without its test"
    );
    assert!(resident.runner.try_wait().unwrap().unwrap().success());
}

/// Five minutes with one waiting message each: for the leader no check, for a
/// busy worker one. Run by name; the short tests above guard the same.
#[test]
#[ignore = "takes five minutes"]
fn real_iso_five_minutes_count_the_checks() {
    let counted = [LEADER, AGENT].map(|to| {
        std::thread::spawn(move || {
            let data = tempfile::tempdir().unwrap();
            let root = data.path().canonicalize().unwrap();
            waiting_for(&root, to, "{}");
            if to == AGENT {
                // Its message waits for the turn that it is in.
                let mut services = compose(&root);
                let state = services.state_inputs().unwrap().state.clone();
                let project = state.project_store(PROJECT).unwrap();
                project
                    .update("agents", AGENT, None, &mut |row| {
                        row.fields.insert("status".into(), text("BUSY"));
                        Ok(Some(row.clone()))
                    })
                    .unwrap();
                close(&mut services);
            }
            let mut resident = Resident::start(&root);
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_secs(300) {
                let rounds = resident.rounds();
                resident.watch(rounds + 1, |_, _| {});
            }
            let left = children(resident.runner.id())
                .into_iter()
                .filter(|&child| ended(child))
                .count();
            (to, resident.checks.len(), left, resident.rounds())
        })
    });
    let counted = counted.map(|run| run.join().unwrap());
    eprintln!("seat, checks, ended children left, rounds: {counted:?}");
    assert_eq!((counted[0].1, counted[1].1), (0, 1), "{counted:?}");
    assert_eq!((counted[0].2, counted[1].2), (0, 0), "{counted:?}");
}
