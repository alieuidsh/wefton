use super::super::support::{Env, build_standin_from, id_in, signed_list_for};
use super::super::{VENDORS, plant_binary_and_helpers};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek};
use std::net::TcpListener;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::JsonValue;
use wefton_process::kill_tree::{TreeEndMode, TreeEndVerdict, end_recorded_tree};
use wefton_process::proc_ref::{AdoptResult, ProcRef};
use wefton_state_ports::store::StoredRecord;

const PROGRAM: &str = env!("CARGO_BIN_EXE_wefton");
const HUMAN: &str = "human:test";
const VENDOR: &str = include_str!("vendor.py");
const CAPTURE_LIMIT: u64 = 512 * 1024;
const COMMAND_LIMIT: Duration = Duration::from_secs(20);

pub(super) struct Process {
    pub(super) child: Child,
    output: File,
}

impl Process {
    fn start(mut cmd: Command) -> Self {
        let output = tempfile::tempfile().unwrap();
        cmd.process_group(0)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output.try_clone().unwrap());
        let child = cmd.spawn().unwrap_or_else(|err| panic!("{cmd:?}: {err}"));
        Self { child, output }
    }

    fn status(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let end = Instant::now() + timeout;
        // Output goes to a file. Wait for this command's exit even when
        // the runner it launched still has the file open. Only pin an
        // unreaped child; try_wait below also handles interrupted polls.
        if let Some(status) = self.child.try_wait().unwrap() {
            return Some(status);
        }
        if let Some(child) = wefton_testkit::testproc::pin_process(self.child.id()) {
            child.wait(end.saturating_duration_since(Instant::now()));
        }
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(20)));
        }
    }

    fn output(&mut self) -> String {
        self.output.rewind().unwrap();
        read_bounded(&self.output)
    }

    fn finish(mut self, words: &[&str], budget: Duration) -> (bool, String) {
        let status = self.status(budget);
        let out = self.output();
        let status = status.unwrap_or_else(|| panic!("{words:?} timed out: {out}"));
        (status.success(), out)
    }

    pub(super) fn power_loss(mut self) {
        let pid = self.child.id();
        assert!(pid > 1);
        assert!(self.child.try_wait().unwrap().is_none());
        let AdoptResult::Live(tree) = ProcRef::adopt_current(pid) else {
            panic!("the test's own unreaped child must be live");
        };
        assert_eq!(
            end_recorded_tree(
                &tree,
                TreeEndMode::Kill,
                Instant::now() + Duration::from_secs(5)
            ),
            TreeEndVerdict::ProvenEmpty,
            "every process in the test's child tree must die"
        );
        let status = self
            .status(Duration::from_secs(2))
            .expect("reap the killed child");
        assert!(!status.success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // This is the child this test spawned, still unreaped.
            assert!(self.child.id() > 1);
            if let AdoptResult::Live(tree) = ProcRef::adopt_current(self.child.id()) {
                let _ = end_recorded_tree(
                    &tree,
                    TreeEndMode::Kill,
                    Instant::now() + Duration::from_secs(2),
                );
            }
            if matches!(self.child.try_wait(), Ok(None)) {
                let _ = self.child.kill();
            }
            let _ = self.status(Duration::from_secs(2));
        }
    }
}

fn read_bounded(file: &File) -> String {
    assert!(file.metadata().unwrap().is_file());
    let mut bytes = Vec::new();
    file.take(CAPTURE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() as u64 <= CAPTURE_LIMIT);
    String::from_utf8(bytes).unwrap()
}

fn open_bounded(path: &Path) -> std::io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    Ok(read_bounded(&file))
}

pub(super) fn git(repo: &Path, words: &[&str]) -> String {
    let mut cmd = Command::new("/usr/bin/git");
    cmd.args(words)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Otherday Fixture")
        .env("GIT_AUTHOR_EMAIL", "otherday@example.invalid")
        .env("GIT_COMMITTER_NAME", "Otherday Fixture")
        .env("GIT_COMMITTER_EMAIL", "otherday@example.invalid")
        .current_dir(repo);
    let (ok, out) = Process::start(cmd).finish(words, COMMAND_LIMIT);
    assert!(ok, "git {words:?}: {out}");
    out.trim().to_owned()
}

pub(super) fn main_oid(repo: &Path) -> String {
    git(repo, &["rev-parse", "refs/heads/main"])
}

pub(super) struct Day {
    pub(super) env: Env,
    canary: TcpListener,
    path: String,
    actor: String,
    runner: Option<Runner>,
    deadline: Instant,
}

enum Runner {
    Daemon,
    TestOwned(Process),
}

impl Day {
    pub(super) fn new() -> Self {
        let deadline = Instant::now() + Duration::from_secs(150);
        let row = &VENDORS[0];
        let folders = [(); 3].map(|()| wefton_testkit::ForceTempDir::new().unwrap());
        let [data, home, repo] = folders.each_ref().map(|f| f.path().canonicalize().unwrap());
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(repo.join("value.txt"), "seed\n").unwrap();
        fs::write(
            repo.join("check.sh"),
            "if grep -q BAD_REVIEWER_REPAIR value.txt; then echo otherday-bad-repair >&2; exit 1; fi\n",
        )
        .unwrap();
        git(&repo, &["init", "--quiet", "--template=", "-b", "main"]);
        git(&repo, &["add", "--all"]);
        git(&repo, &["commit", "--quiet", "-m", "fixture"]);

        let install = data
            .join("runtimes/fetched")
            .join(row.runtime)
            .join(format!(
                "{}-{}-{}",
                row.version,
                std::env::consts::OS,
                std::env::consts::ARCH,
            ));
        let (binary, digest, executable, helpers) =
            plant_binary_and_helpers(&install, row, build_standin_from(row.cli, VENDOR));
        let receipt = serde_json::json!({
            "runtime_id": row.runtime,
            "version": row.version,
            "executable": binary.strip_prefix(&install).unwrap(),
        });
        fs::write(install.join("fetch-receipt.json"), receipt.to_string()).unwrap();
        let list_path = data.join("list.json");
        fs::write(
            &list_path,
            signed_list_for(row, &digest, executable, helpers),
        )
        .unwrap();
        // Seed only the synthetic Codex sign-in owned by this installation.
        let login = wefton_isolation_backends::login_holder::ensure_private_dir(&data, row.runtime)
            .unwrap()
            .join("auth.json");
        fs::write(&login, row.login_body).unwrap();
        fs::set_permissions(&login, fs::Permissions::from_mode(0o600)).unwrap();
        let path = "/usr/bin:/bin".into();
        let mut day = Self {
            env: Env {
                _folders: folders,
                data,
                home,
                repo,
                list_path,
                project: String::new(),
                lead_id: String::new(),
                has_keys: false,
            },
            canary: TcpListener::bind("127.0.0.1:0").unwrap(),
            path,
            actor: HUMAN.into(),
            runner: None,
            deadline,
        };
        eprintln!("OTHERDAY installed program {PROGRAM}");
        let (_, readme) = include_str!("../../../../../../README.md")
            .split_once("<!-- WALK: setup -->")
            .unwrap();
        let published = readme.split("```").nth(1).unwrap();
        let setup_words: Vec<_> = published
            .lines()
            .nth(1)
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(setup_words, ["wefton", "setup"]);
        let setup = day.raw_ok(&setup_words[1..]);
        let summary: Value = serde_json::from_str(setup.lines().last().expect("setup summary"))
            .expect("piped setup prints its readiness as JSON");
        assert_eq!(summary["ready"], true, "{setup}");
        let data = day.env.data.to_str().unwrap().to_owned();
        let quoted = wefton_foundation::next_command::quote(&data);
        assert_eq!(
            summary["next"],
            format!("wefton guide --data-dir {quoted}"),
            "{setup}"
        );
        day.env.project = id_in(&day.raw_ok(&["status"]), "proj_");
        let checks = day.env.data.join("checks.json");
        fs::write(
            &checks,
            r#"{"otherday":{"argv":["sh","./check.sh"],"wall_s":5}}"#,
        )
        .unwrap();
        day.ok(&[
            "project",
            "checks",
            "set",
            "--file",
            checks.to_str().unwrap(),
        ]);
        let guide = day.raw_ok(&["guide", "--data-dir", &data]);
        assert!(guide.contains("wefton task create --brief-file"));
        let lead = id_in(
            &day.ok(&[
                "agent", "spawn", "--name", "lead", "--role", "leader", "--seat",
            ]),
            "agent_",
        );
        day.actor = format!("agent:{lead}");
        day.ok(&["leader", "acquire", "--agent", &lead, "--ttl", "300"]);
        day.ok(&["settings", "set", "runtimes.auto_update", "false"]);
        day.ok(&["project", "limits", "set", "review.start_retry_s=1"]);
        day.observe("setup");
        day
    }

    pub(super) fn command(&self, words: &[&str]) -> Command {
        let mut cmd = wefton_testkit::command_from("/bin/sh");
        cmd.args(["-c", "umask 0002\nexec \"$0\" \"$@\"", PROGRAM])
            .args(words)
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", &self.env.home)
            .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
            .env("WEFTON_DATA_DIR", &self.env.data)
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
            .env(
                "WEFTON_CANARY_CONNECT",
                self.canary.local_addr().unwrap().to_string(),
            )
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env("WEFTON_TEST_RUNTIME_LIST_EMBEDDED", &self.env.list_path)
            .env("WEFTON_RUNTIME_LIST_URL", "http://127.0.0.1:1/offline")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&self.env.repo);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        cmd
    }

    pub(super) fn start_command(&self, words: &[&str], edit: impl FnOnce(&mut Command)) -> Process {
        let all = self.scoped(words);
        let mut cmd = self.command(&all);
        edit(&mut cmd);
        Process::start(cmd)
    }

    pub(super) fn raw(&self, words: &[&str]) -> (bool, String) {
        let budget = COMMAND_LIMIT.min(self.deadline.saturating_duration_since(Instant::now()));
        assert!(!budget.is_zero(), "OTHERDAY deadline before {words:?}");
        let result = Process::start(self.command(words)).finish(words, budget);
        eprintln!("OTHERDAY CLI {words:?} success={}\n{}", result.0, result.1);
        result
    }

    fn raw_ok(&self, words: &[&str]) -> String {
        let (ok, text) = self.raw(words);
        assert!(ok, "{words:?}: {text}");
        text
    }

    fn scoped<'a>(&'a self, words: &[&'a str]) -> Vec<&'a str> {
        [
            words,
            &["--project", &self.env.project, "--actor", &self.actor],
        ]
        .concat()
    }

    pub(super) fn call(&self, words: &[&str]) -> (bool, String) {
        self.raw(&self.scoped(words))
    }

    pub(super) fn ok(&self, words: &[&str]) -> String {
        self.raw_ok(&self.scoped(words))
    }

    pub(super) fn start(&mut self) {
        assert!(self.runner.is_none());
        self.ok(&["runner", "start", "--interval", "0.25", "--daemon"]);
        self.runner = Some(Runner::Daemon);
    }

    pub(super) fn start_test_owned(&mut self) {
        assert!(self.runner.is_none());
        let runner = self.start_command(
            &[
                "runner",
                "start",
                "--interval",
                "0.25",
                "--daemon",
                "--no-restart",
            ],
            |_| {},
        );
        let id = runner.child.id().to_string();
        self.runner = Some(Runner::TestOwned(runner));
        self.wait("test-owned runner", Duration::from_secs(5), || {
            let row = self.row("runner-control", &self.env.project)?;
            (field(&row, "holder_pid").as_deref() == Some(id.as_str())).then_some(())
        });
    }

    pub(super) fn lose_runner(&mut self) {
        let Some(Runner::TestOwned(runner)) = self.runner.take() else {
            panic!("power-loss test must own the runner it starts");
        };
        runner.power_loss();
    }

    pub(super) fn promotion_with_pause(&self, task: &str, base: &str) -> (Process, PathBuf) {
        // The real git advances main, then the shim withholds its reply.
        // Its marker is inside the fixture repository's Git directory.
        let latch = self.env.repo.join(".git/otherday-cas-landed");
        let bin = self.env.data.join("promote-shim");
        fs::create_dir(&bin).unwrap();
        let shim = format!(
            r#"#!/bin/sh
if printf '%s\n' "$@" | grep -qx 'update-ref' && printf '%s\n' "$@" | grep -qx -- '--stdin'; then
    /usr/bin/git "$@" || exit "$?"
    touch '{}'
    exec /usr/bin/sleep 25
fi
exec /usr/bin/git "$@"
"#,
            latch.display()
        );
        wefton_testkit::exec_fixture::write_executable(&bin.join("git"), shim.as_bytes(), 0o700)
            .unwrap();
        let child = self.start_command(
            &["review", "promote", "--task", task, "--expect-main", base],
            |cmd| {
                cmd.env("PATH", format!("{}:{}", bin.display(), self.path));
            },
        );
        (child, latch)
    }

    pub(super) fn observe(&self, step: &str) {
        eprintln!("OTHERDAY checkpoint {step}");
        self.raw(&["status", "--human"]);
        self.raw(&["doctor", "--no-canary"]);
        self.raw(&["report"]);
        self.call(&["usage", "report", "--limit", "8"]);
        self.call(&["runner", "status"]);
        self.ok(&["task", "list"]);
        self.ok(&["inbox"]);
    }

    pub(super) fn seat(&self, name: &str, role: &str) -> String {
        let row = &VENDORS[0];
        let model = if role == "reviewer" {
            row.reviewer_model
        } else {
            row.worker_model
        };
        id_in(
            &self.ok(&[
                "agent",
                "spawn",
                "--role",
                role,
                "--name",
                name,
                "--seat",
                "--runtime",
                row.runtime,
                "--model",
                model,
                "--effort",
                "high",
            ]),
            "agent_",
        )
    }

    pub(super) fn task(&self, case: &str, tier: &str, path: &str, depends: Option<&str>) -> String {
        let brief = self.env.data.join(format!("{case}-brief.md"));
        let entry = if path == "value.txt" {
            path.to_owned()
        } else {
            format!("new:{path}")
        };
        fs::write(&brief, format!(
            "TIER: {tier}\nGOAL: Deliver otherday-{case}.\nENTRIES: {entry}\nCHECKS: sh check.sh.\nLIMITS: only this file.\nREPORT: name the tip.\n"
        )).unwrap();
        let mut words = vec![
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            tier,
        ];
        if let Some(dependency) = depends {
            words.extend(["--depends-on", dependency]);
        }
        id_in(&self.ok(&words), "task_")
    }

    pub(super) fn ask(&self, agent: &str, task: &str) -> String {
        self.ok(&["agent", "ask", "--agent", agent, "--task", task])
    }

    pub(super) fn row(&self, collection: &str, id: &str) -> Option<StoredRecord> {
        let mut set = self.env.compose();
        let row = set
            .state_inputs()
            .unwrap()
            .state
            .project_store(&self.env.project)
            .unwrap()
            .get(collection, id)
            .unwrap();
        Env::close_set(&mut set);
        row
    }

    pub(super) fn state(&self, task: &str, want: &str) {
        self.wait(
            &format!("{task} reaches {want}"),
            Duration::from_secs(30),
            || {
                let row = self.row("tasks", task)?;
                (field(&row, "state").as_deref() == Some(want)).then_some(())
            },
        );
    }

    pub(super) fn report_once(&self, task: &str) -> StoredRecord {
        self.state(task, "REPORTED");
        let row = self.row("tasks", task).unwrap();
        assert_eq!(
            field(&row, "reportRevision").as_deref(),
            Some("1"),
            "{row:?}"
        );
        row
    }

    pub(super) fn wait_for_reviewer_seat(&self, task: &str) {
        self.wait("reviewer seat wait", Duration::from_secs(22), || {
            let row = self.row("tasks", task)?;
            row.fields
                .contains_key(wefton_contracts::review_wait::SEAT_WAIT)
                .then_some(())
        });
    }

    pub(super) fn next_t1_is_sampled(&self) {
        use wefton_foundation::core_error::JsonNumber;
        use wefton_state_ports::store::InsertRecord;
        let mut set = self.env.compose();
        let store = set
            .state_inputs()
            .unwrap()
            .state
            .project_store(&self.env.project)
            .unwrap();
        let count = JsonValue::Number(JsonNumber::Unsigned(4));
        if let Some(row) = store.get("review-sampling", &self.env.project).unwrap() {
            store
                .update("review-sampling", &row.id, Some(row.version), &mut |row| {
                    row.fields.insert("count".into(), count.clone());
                    Ok(Some(row.clone()))
                })
                .unwrap();
        } else {
            store
                .insert(
                    "review-sampling",
                    &InsertRecord {
                        id: self.env.project.clone(),
                        fields: [
                            ("count".into(), count),
                            ("decisions".into(), JsonValue::Object(Default::default())),
                        ]
                        .into(),
                    },
                )
                .unwrap();
        }
        Env::close_set(&mut set);
    }

    pub(super) fn release_leader(&mut self) -> String {
        let leader = self.actor.strip_prefix("agent:").unwrap().to_owned();
        self.ok(&["leader", "release"]);
        self.actor = HUMAN.into();
        leader
    }

    pub(super) fn acquire_leader(&mut self, leader: &str) {
        self.actor = format!("agent:{leader}");
        self.ok(&["leader", "acquire", "--agent", leader, "--ttl", "300"]);
    }

    pub(super) fn verify(&self, task: &str) {
        self.wait("passing review", Duration::from_secs(30), || {
            let (ok, output) = self.call(&["review", "verify", "--task", task]);
            (ok && output.contains("\"state\":\"fresh\"")).then_some(())
        });
    }

    pub(super) fn delivery(&self, task: &str) -> StoredRecord {
        self.wait("leader delivery", Duration::from_secs(22), || {
            self.row("messages", &format!("auto-review:{task}:1:delivery"))
        })
    }

    pub(super) fn assert_one_unreviewed_report(&self, task: &str, mode: &str) {
        let mut set = self.env.compose();
        let state = &set.state_inputs().unwrap().state;
        let tail = state.audit().read_tail(128, &mut |_| {}).unwrap();
        let task = JsonValue::String(task.into());
        let mode = JsonValue::String(mode.into());
        let count = tail.iter().filter(|event| {
            event.action == "auto_review.unreviewed"
                && matches!(&event.scope, JsonValue::Object(fields) if fields.get("taskId") == Some(&task))
                && matches!(&event.data, JsonValue::Object(fields) if fields.get("mode") == Some(&mode))
        }).count();
        Env::close_set(&mut set);
        assert_eq!(count, 1, "unreviewed report {task:?} under {mode:?}");
    }

    pub(super) fn assert_one_unreviewed_promotion(&self, task: &str, reason: &str) {
        let mut set = self.env.compose();
        let state = &set.state_inputs().unwrap().state;
        let tail = state.audit().read_tail(128, &mut |_| {}).unwrap();
        let expected = format!("{task} not reviewed: {reason}");
        let count = tail
            .iter()
            .filter(|event| {
                event.action == "review.promote_unreviewed"
                    && matches!(&event.data, JsonValue::Object(fields)
                    if fields.get("note") == Some(&JsonValue::String(expected.clone())))
            })
            .count();
        Env::close_set(&mut set);
        assert_eq!(count, 1, "{expected}");
    }

    pub(super) fn wait<T>(
        &self,
        what: &str,
        budget: Duration,
        mut get: impl FnMut() -> Option<T>,
    ) -> T {
        let limit = self.deadline.min(Instant::now() + budget);
        loop {
            if let Some(value) = get() {
                return value;
            }
            if Instant::now() >= limit {
                if Instant::now() + COMMAND_LIMIT < self.deadline {
                    self.call(&["runner", "status"]);
                    self.call(&["task", "list"]);
                }
                panic!("OTHERDAY timed out waiting for {what}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub(super) fn captures(&self, agent: &str) -> Vec<Value> {
        let dir = self.session_dir(agent);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => panic!("{}: {error}", dir.display()),
        };
        let mut files = Vec::new();
        for (index, entry) in entries.take(129).enumerate() {
            assert!(index < 128, "too many session files in {}", dir.display());
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("otherday-") && name.ends_with(".json"))
            {
                files.push(entry.path());
            }
        }
        files.sort_unstable();
        files
            .iter()
            .map(|file| serde_json::from_str(&open_bounded(file).unwrap()).unwrap())
            .collect()
    }

    pub(super) fn session_dir(&self, agent: &str) -> PathBuf {
        self.env
            .data
            .join("agent-state")
            .join(agent)
            .join("codex/sessions")
    }

    pub(super) fn interrupted_tip(&self, agent: &str) -> String {
        let file = self.session_dir(agent).join("committed-before-power-loss");
        self.wait(
            "durable commit before power loss",
            Duration::from_secs(8),
            || {
                let tip = open_bounded(&file).ok()?;
                (tip.len() == 40 && tip.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(tip)
            },
        )
    }

    pub(super) fn capture(&self, agent: &str, case: &str, nth: usize, finished: bool) -> Value {
        let value = self.wait(
            &format!("{agent} {case} vendor capture {nth}"),
            Duration::from_secs(40),
            || {
                let captures = self.captures(agent);
                for capture in &captures {
                    assert!(
                        capture["fixture_error"].is_null(),
                        "vendor fixture failed: {capture}"
                    );
                }
                captures
                    .into_iter()
                    .filter(|v| v["case"] == case)
                    .nth(nth)
                    .filter(|v| !finished || v["ended"].is_u64())
            },
        );
        eprintln!("OTHERDAY vendor {agent} {case} {nth}\n{value}");
        value
    }
}

impl Drop for Day {
    fn drop(&mut self) {
        let Some(runner) = self.runner.take() else {
            return;
        };
        if matches!(runner, Runner::Daemon) || !std::thread::panicking() {
            let words = self.scoped(&["runner", "stop"]);
            let mut stop = Process::start(self.command(&words));
            let status = stop.status(COMMAND_LIMIT);
            eprintln!("OTHERDAY stop {status:?}: {}", stop.output());
        }
        if let Runner::TestOwned(mut process) = runner
            && (std::thread::panicking() || process.status(Duration::from_secs(2)).is_none())
        {
            eprintln!("OTHERDAY runner output {}", process.output());
        }
    }
}

pub(super) fn field(row: &StoredRecord, name: &str) -> Option<String> {
    match row.fields.get(name)? {
        JsonValue::String(value) => Some(value.clone()),
        JsonValue::Number(value) => value.as_u64().map(|n| n.to_string()),
        _ => None,
    }
}
