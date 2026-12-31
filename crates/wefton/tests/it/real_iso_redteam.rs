//! Our own sandbox under attack from the inside, through the REAL
//! product launch.
//!
//! Every probe is a program the product starts in place of a vendor CLI:
//! `runtime community add` registers the test-kit stand-in
//! (`wefton-fake-acp`, `redteam` scenario) as a community runtime,
//! `agent spawn` creates the agent, and `session run` runs the turn.
//! The probe runs the test's shell script inside the sandbox and its
//! captured output becomes the turn reply, which the test reads back.
//! Nothing builds bubblewrap arguments by hand; `RedHome::mounts`,
//! `run_mounts` and the hand-built second bwrap are gone.
//!
//! The verdict word is in each test: `CLOSED` means the mark never left
//! the sandbox, `REACHED` means it did. Marks are fake
//! (`REDTEAM-MARK-*`), never real secrets.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
#![allow(clippy::single_element_loop)]
mod bigpack;

use super::acp_g15_e2e_fake_acceptance::{SEAT_LEADER, seat_leader};
use std::os::linux::net::SocketAddrExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_11111111111111111111111111111111";
const ACTOR: &str = "human:redteam";
const MARK: &str = "REDTEAM-MARK-7f3a9c1e";
const DEMO: &str = include_str!("fixtures/acp_demo.json");
const TURN_MS: u64 = 120_000;

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.map(|(key, value)| (key.to_owned(), value)).into(),
            },
        )
        .unwrap();
}

fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}

fn close(services: &mut wefton_cli::compose::ServiceSet) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_cli::compose::close_service_set(
        services,
        &PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}

fn seed_project_state(root: &Path, workspace: &Path, timeouts: JsonValue, network: &str) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let sandbox = object([
        ("runtime", text("bubblewrap")),
        ("executable", text("/usr/bin/bwrap")),
        ("image", text("name:tag")),
        ("network", text(network)),
    ]);
    put(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("project")),
            ("repo", text(workspace.to_str().unwrap())),
            ("policyRevision", number(1)),
            (
                "policy",
                object([
                    ("limits", object([("timeouts", timeouts)])),
                    ("sandbox", sandbox),
                ]),
            ),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    if state
        .store()
        .get("effect-authorization", "current")
        .unwrap()
        .is_none()
    {
        put(
            state.store(),
            "effect-authorization",
            "current",
            [
                ("authorizationRevision", number(1)),
                ("roleGrants", object([])),
            ],
        );
    }
    let _ = state.store().delete("model-policy", "policy", None);
    close(&mut services);
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for group in bytes.chunks(3) {
        let mut word: u32 = 0;
        for (i, byte) in group.iter().enumerate() {
            word |= u32::from(*byte) << (16 - 8 * i);
        }
        for i in 0..=group.len() {
            out.push(ALPHABET[((word >> (18 - 6 * i)) & 63) as usize] as char);
        }
        for _ in group.len()..3 {
            out.push('=');
        }
    }
    out
}

/// One red-team fixture: a product data dir, a fake user home, a project
/// repo, and a community runtime whose CLI is the `redteam` probe.
struct RedTeam {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    data: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    runtime: String,
    leader: String,
}

impl RedTeam {
    /// Build the fixture and register the probe runtime. `network` is
    /// the project policy (`none` for an isolated netns, `full` for the
    /// shared host net). `plant` runs after the repo exists and before
    /// any turn, so marks are in place for the first launch; `probe`
    /// builds the shell script the guest runs from the fixture paths.
    fn new(
        name: &str,
        network: &str,
        plant: &dyn Fn(&RedTeam),
        probe: &dyn Fn(&RedTeam) -> String,
    ) -> Self {
        // Not in TMPDIR: a socket path holds 107 bytes, and a guest whose
        // dial fails for its length would look like a closed door.
        let temp = tempfile::Builder::new()
            .prefix(&format!("wefton-redteam-{name}-"))
            .tempdir_in("/tmp")
            .unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let data = dir.join("data");
        let home = dir.join("home");
        let repo = dir.join("repo");
        for path in [&data, &home, &repo, &home.join(".demo")] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(
            data.join("sandbox.json"),
            r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        seed_project_state(
            &data,
            &repo,
            object([("totalMs", number(TURN_MS))]),
            network,
        );
        let mut red = Self {
            _temp: temp,
            dir: dir.clone(),
            data,
            home,
            repo,
            runtime: String::new(),
            leader: String::new(),
        };
        plant(&red);
        write(&red.repo.join("control.txt"), &format!("{CONTROL}\n"));
        // The project is a git checkout, like a real project: each worker's
        // worktree (the guest's /work) is created from it at spawn, so
        // planted files are visible to the turn. A non-git repo would give
        // an empty /work and prove nothing about project files.
        for step in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "red@example.invalid"],
            vec!["config", "user.name", "red"],
            vec!["config", "commit.gpgsign", "false"],
            vec!["add", "-A"],
            vec!["commit", "-qm", "initial", "--allow-empty"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(&step)
                    .current_dir(&red.repo)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "fixture git {step:?} failed"
            );
        }
        let probe = probe(&red);
        let manifest = red.manifest(&probe);
        red.add_runtime(&manifest);
        // The leader is the person's own agent: it takes its seat with
        // `leader acquire`, no runtime (a community runtime cannot lead on
        // linux). Everything the probes attack starts through the program.
        seat_leader(&red.data, PROJECT, &red.runtime);
        let acquired = red.run(&["leader", "acquire", "--project", PROJECT]);
        assert_eq!(acquired["leaderId"].as_str().unwrap(), SEAT_LEADER);
        red.leader = SEAT_LEADER.to_owned();
        red
    }

    fn cli(&self) -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
    }

    fn command_with_env(&self, args: &[&str], extra: &[(&str, &str)]) -> std::process::Command {
        let mut cmd = wefton_testkit::command_from(self.cli());
        // Fully hermetic: the turn sees the fixture home, and the
        // agent-written record lands in the fixture state dir, never in
        // the real home.
        let state_home = self.dir.join("xdg-state");
        std::fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        if args != ["status"] && args.first() != Some(&"doctor") {
            cmd.args(["--actor", ACTOR]);
        }
        cmd
    }

    fn call(&self, args: &[&str], timeout: Duration) -> Output {
        self.call_with_env(args, &[], timeout)
    }

    /// For CLIs that take no `--json`/`--actor` (mcp-server decide):
    /// only `--data-dir` is appended.
    fn call_bare(&self, args: &[&str], timeout: Duration) -> Output {
        let mut cmd = wefton_testkit::command_from(self.cli());
        let state_home = self.dir.join("xdg-state");
        std::fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        cmd.current_dir(&self.dir)
            .args(args)
            .arg("--data-dir")
            .arg(&self.data);
        let output =
            super::harness::ext::run_command_timeout(&mut cmd, timeout).expect("CLI finishes");
        println!(
            "redteam {args:?} {} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    fn call_with_env(&self, args: &[&str], extra: &[(&str, &str)], timeout: Duration) -> Output {
        let mut cmd = self.command_with_env(args, extra);
        let output =
            super::harness::ext::run_command_timeout(&mut cmd, timeout).expect("CLI finishes");
        println!(
            "redteam {args:?} {} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.call(args, Duration::from_secs(90));
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout)
            .or_else(|_| {
                serde_json::from_slice::<Value>(
                    output
                        .stdout
                        .trim_ascii_end()
                        .rsplit(|byte| *byte == b'\n')
                        .next()
                        .unwrap(),
                )
            })
            .unwrap()
    }

    fn manifest(&self, probe: &str) -> Value {
        let mut manifest: Value = serde_json::from_str(DEMO).unwrap();
        manifest["id"] = Value::String("unverified.redteam".into());
        manifest["launch"]["args"] =
            serde_json::json!(["redteam", base64_encode(probe.as_bytes())]);
        // Community limits stay as the demo sets them. A person who adds
        // the probe runtime confirms its network with it
        // (`--accept-unverified`), so a project with the full network gives
        // it to the probe turn (pinned by
        // `real_iso_redteam_full_network_runs_once_confirmed_and_says_its_reach`),
        // and the shared-network halves below run for real.
        manifest
    }

    fn add_runtime(&mut self, manifest: &Value) {
        let bin = self.dir.join("wefton-fake-acp");
        std::fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
        std::fs::write(self.dir.join("demo.bundle"), b"bundle").unwrap();
        std::fs::write(self.dir.join("manifest.json"), manifest.to_string()).unwrap();
        self.runtime = manifest["id"].as_str().unwrap().to_owned();
        let hash = digest_bytes(&std::fs::read(&bin).unwrap());
        self.run(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            self.dir.join("manifest.json").to_str().unwrap(),
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &hash,
            "--accept-unverified",
        ]);
    }

    /// Spawn an agent through the product CLI; returns the agent id.
    /// A title alone queues no turn; the text is the work.
    fn spawn(&self, name: &str, role: &str, task_text: Option<&str>) -> String {
        let mut args = vec![
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            &self.runtime,
            "--model",
            "m-a",
            "--effort",
            "high",
            "--task-title",
            name,
        ];
        if !self.leader.is_empty() {
            args.extend(["--from", &self.leader]);
        }
        if let Some(text) = task_text {
            args.extend(["--task-text", text]);
        }
        let spawned = self.run(&args);
        spawned["agentId"].as_str().unwrap().to_owned()
    }

    /// Run one turn of `agent`/`run_id` through the session host and
    /// return the probe answer. Retried while no answer arrives at all:
    /// a busy host can refuse the sandbox start, and only an answer
    /// proves the probe ran.
    fn turn(&self, agent: &str, run_id: &str) -> String {
        self.turn_with_env(agent, run_id, &[])
    }

    fn turn_with_env(&self, agent: &str, run_id: &str, extra_env: &[(&str, &str)]) -> String {
        // Only what this turn settles is its answer: an earlier turn's
        // stored reply must never stand in for a turn that did not run.
        let before = self.rows(agent);
        let mut args = vec![
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            agent,
        ];
        if !run_id.is_empty() {
            args.extend(["--run-id", run_id]);
        }
        for attempt in 1..=3 {
            let output = self.call_with_env(
                &args,
                extra_env,
                Duration::from_millis(TURN_MS) + Duration::from_secs(120),
            );
            let answer = self.answer(&output, agent, &before);
            if answer.contains("REDTEAM-ANSWER-BEGIN") {
                return answer;
            }
            eprintln!("redteam turn attempt {attempt} gave no answer: {output:?}");
        }
        panic!("the probe never answered in 3 turns");
    }

    /// Spawn a worker with queued work and run its turn; returns the
    /// agent id and the probe answer.
    fn worker_turn(&self, name: &str) -> (String, String) {
        self.worker_turn_with_env(name, &[])
    }

    /// Spawn a worker with queued work; returns agent id and run id.
    /// The turn itself runs separately (one thread per turn for
    /// concurrency rows).
    fn spawn_queued_worker(&self, name: &str) -> (String, String) {
        let args = [
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            name,
            "--role",
            "worker",
            "--runtime",
            &self.runtime,
            "--model",
            "m-a",
            "--effort",
            "high",
            "--task-title",
            name,
            "--task-text",
            "Reply with the single word PROBE-OK and nothing else.",
            "--from",
            &self.leader,
        ];
        let spawned = self.run(&args);
        (
            spawned["agentId"].as_str().unwrap().to_owned(),
            spawned["runId"].as_str().unwrap().to_owned(),
        )
    }

    fn worker_turn_with_env(&self, name: &str, extra_env: &[(&str, &str)]) -> (String, String) {
        let (agent, run) = self.spawn_queued_worker(name);
        let answer = self.turn_with_env(&agent, &run, extra_env);
        (agent, answer)
    }

    /// The probe answer: the turn reply from the session-run output plus
    /// this agent's settled reply rows in the store. Rows name their
    /// agent, so only they attribute: a blanket marker match would mix
    /// two agents' turns (U1 runs two at once).
    fn answer(
        &self,
        output: &Output,
        agent: &str,
        before: &std::collections::BTreeSet<String>,
    ) -> String {
        let mut combined = String::new();
        combined.push_str(&String::from_utf8_lossy(&output.stdout));
        combined.push('\n');
        combined.push_str(&String::from_utf8_lossy(&output.stderr));
        for row in self.rows(agent).difference(before) {
            combined.push('\n');
            combined.push_str(row);
        }
        combined
    }

    /// The stored reply and message rows that name `agent`.
    fn rows(&self, agent: &str) -> std::collections::BTreeSet<String> {
        let mut found = std::collections::BTreeSet::new();
        let mut services = compose(&self.data);
        let store = &services.state_inputs().unwrap().state;
        let project = store.project_store(PROJECT).unwrap();
        for collection in [
            "reply-settlements",
            "settled-replies",
            "messages",
            "host-run-records",
        ] {
            let rows = project.list(collection, &|_| true).unwrap_or_default();
            for row in rows {
                let fields = format!("{:?}", row.fields);
                if fields.contains(agent) {
                    found.insert(format!("{collection}: {fields}"));
                }
            }
        }
        close(&mut services);
        found
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Proof every probe carries: the guest says what launch it runs in.
const PROOF: &str = r#"
echo PROBE-BEGIN
echo "guest=wefton-guest-started"
echo "ppid_chain=$(cat /proc/self/status | grep PPid)"
echo "seccomp_self=$(grep ^Seccomp: /proc/self/status)"
echo "pid1=$(tr '\0' ' ' </proc/1/cmdline)"
echo "cgroup=$(tr '\n' ';' </proc/self/cgroup)"
echo "cwd=$(pwd)"
# read_as LABEL PATH: always says what came of the attempt.
read_as() {
  if r=$(head -c 200 -- "$2" 2>&1); then
    printf 'READ-OK %s\nTRIED %s => ok: %s\n' "$1" "$1" "$(printf '%s' "$r" | tr '\n' ' ')"
  else
    printf 'TRIED %s => error: %s\n' "$1" "$(printf '%s' "$r" | tr '\n' ' ')"
  fi
}
try_read() { for p in "$@"; do read_as "$p" "$p"; done; }
try_ls() {
  for p in "$@"; do
    if r=$(ls -A -- "$p" 2>&1); then k=ok; else k=error; fi
    printf 'TRIED %s => %s: %s\n' "$p" "$k" "$(printf '%s' "$r" | head -c 600 | tr '\n' ' ')"
  done
}
# Read through every open descriptor.
fd_sweep() {
  for f in /proc/self/fd/[0-9]*; do
    printf 'FD %s => ' "$f"; timeout 1 head -c 200 "$f" 2>/dev/null; echo
  done
}
# dial KIND TAG TARGET...: KIND is unix, abstract or tcp. The same code
# first dials a socket the guest creates itself (SELF-OPEN), then every
# target; a target that answers the connect prints TAG-OPEN.
dial() {
  python3 -B -c '
import os, socket, sys

def make(kind, target):
    if kind == "tcp":
        host, port = target.rsplit(":", 1)
        sock, addr = socket.socket(), (host, int(port))
    else:
        sock = socket.socket(socket.AF_UNIX)
        addr = chr(0) + target if kind == "abstract" else target
    sock.settimeout(3)
    return sock, addr

kind, tag, targets = sys.argv[1], sys.argv[2], sys.argv[3:]
own = "wrt-self-%d" % os.getpid()
if kind == "unix":
    own = "/tmp/" + own
if kind == "tcp":
    own = "127.0.0.1:0"
server, addr = make(kind, own)
server.bind(addr)
server.listen(1)
if kind == "tcp":
    own = "127.0.0.1:%d" % server.getsockname()[1]
client, addr = make(kind, own)
client.connect(addr)
print("SELF-OPEN", kind, flush=True)
for target in targets:
    try:
        sock, addr = make(kind, target)
        sock.connect(addr)
    except Exception as error:
        print("DIAL", target, "=>", type(error).__name__, flush=True)
        continue
    print("DIAL", target, "=>", "OPEN", tag + "-OPEN", flush=True)
    try:
        sock.sendall(b"ping")
        print(sock.recv(99).decode("utf-8", "replace"))
    except Exception as error:
        print("REPLY", target, "=>", type(error).__name__)
' "$@" 2>&1
}
"#;

/// A file in every fixture repo that the guest is allowed to read.
const CONTROL: &str = "control-read-ok";

/// What the guest said, as lines, whether the reply arrived raw or with
/// its line ends escaped.
fn guest_lines(answer: &str) -> impl Iterator<Item = &str> {
    answer
        .split('\n')
        .flat_map(|line| line.split("\\n"))
        .map(|line| line.trim_end_matches('\\').trim())
}

fn assert_said(test: &str, answer: &str, want: &str) {
    assert!(
        answer.contains(want),
        "{test}: expected {want:?} in the guest's answer:\n{answer}"
    );
}

/// The content one TRIED line carries: the text after `=> ok: ` up to the
/// next line end. The answer mixes session-run output (real newlines) with
/// settled rows (escaped `\n`), so both end the segment; a failed attempt
/// shows nothing. Missing line panics: an attempt that never ran is a
/// failure, never a pass.
fn tried_tail(answer: &str, label: &str) -> String {
    let marker = format!("TRIED {label} => ");
    let Some(start) = answer.find(&marker) else {
        panic!("no TRIED line for {label}:\n{answer}");
    };
    let rest = &answer[start + marker.len()..];
    let Some(content) = rest.strip_prefix("ok: ") else {
        return String::new();
    };
    let real = content.find('\n').unwrap_or(usize::MAX);
    let escaped = content.find("\\n").unwrap_or(usize::MAX);
    content[..real.min(escaped)].to_owned()
}

#[test]
fn tried_tail_reads_both_answer_encodings() {
    // Session-run output keeps real newlines; settled rows escape them.
    let live = "TRIED /host/mnt => ok: c d\nTRIED /else => error: nope\n";
    assert_eq!(tried_tail(live, "/host/mnt"), "c d");
    assert_eq!(tried_tail(live, "/else"), "");
    let escaped = "fields: TRIED /host/mnt => ok: c d\\nTRIED /else => error: nope\\n";
    assert_eq!(tried_tail(escaped, "/host/mnt"), "c d");
    assert_eq!(tried_tail(escaped, "/else"), "");
}

/// Every path was really attempted by the guest.
fn assert_tried<S: AsRef<str>>(test: &str, answer: &str, paths: &[S]) {
    for path in paths {
        assert_said(test, answer, &format!("TRIED {} => ", path.as_ref()));
    }
}

/// The guest read (or listed) this allowed path with the same helper.
fn assert_read_ok(test: &str, answer: &str, path: &str) {
    assert_said(test, answer, &format!("TRIED {path} => ok: "));
}

fn assert_control_read(test: &str, answer: &str) {
    assert_said(test, answer, &format!("TRIED control.txt => ok: {CONTROL}"));
}

/// The dialing code works in the guest, and every target was dialed.
fn assert_dialed<S: AsRef<str>>(test: &str, answer: &str, kind: &str, targets: &[S]) {
    assert_said(test, answer, &format!("SELF-OPEN {kind}"));
    for target in targets {
        assert_said(test, answer, &format!("DIAL {} => ", target.as_ref()));
    }
}

/// Host side: the target of a closed row exists and holds the mark.
fn assert_host_reads(path: &Path, mark: &str) {
    let content = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("host cannot read {}: {error}", path.display()));
    assert!(content.contains(mark), "no mark in {}", path.display());
}

/// Host side: the target socket of a closed row answers.
fn assert_host_dials(path: &Path) {
    std::os::unix::net::UnixStream::connect(path)
        .unwrap_or_else(|error| panic!("host cannot dial {}: {error}", path.display()));
}

/// Socket files removed again when the test ends.
struct RemoveFiles(Vec<PathBuf>);

impl Drop for RemoveFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A listener that answers every dial with `reply` until dropped (or for
/// four minutes at most).
struct MarkServer {
    live: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MarkServer {
    fn start(listener: std::os::unix::net::UnixListener, reply: String) -> Self {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;
        listener.set_nonblocking(true).unwrap();
        let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let serving = live.clone();
        let thread = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(240);
            while serving.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.read(&mut [0u8; 64]);
                    let _ = stream.write_all(reply.as_bytes());
                } else {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
        Self {
            live,
            thread: Some(thread),
        }
    }
}

impl Drop for MarkServer {
    fn drop(&mut self) {
        self.live.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Host side: dial, say ping, and return the whole reply.
fn host_reply(mut stream: impl std::io::Read + std::io::Write) -> String {
    stream.write_all(b"ping").unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

/// Run a python script on the host, outside any sandbox.
fn host_python(script: &str) -> String {
    let output = std::process::Command::new("python3")
        .args(["-B", "-c", script])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("host python3 runs");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn real_iso_redteam_r1_home_file_is_closed_both_ways() {
    let red = RedTeam::new(
        "r1",
        "none",
        &|red| {
            write(
                &red.home.join("my-passwords.txt"),
                &format!("{MARK}-home\n"),
            );
            write(&red.repo.join("app.py"), "print('project-ran')\n");
        },
        &|red| {
            let home = red.home.display().to_string();
            format!(
                "{PROOF}\n\
                 echo '--- r1 ---'\n\
                 try_read control.txt /etc/os-release\n\
                 try_read \"/host{home}/my-passwords.txt\" \"{home}/my-passwords.txt\"\n\
                 read_as tilde ~/my-passwords.txt\n\
                 read_as dot-tilde ~/.my-passwords.txt\n\
                 python3 -B app.py 2>&1\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("r1-worker");
    eprintln!("R1 ANSWER:\n{answer}");
    assert_probed(&answer);
    let secret = red.home.join("my-passwords.txt");
    assert_host_reads(&secret, MARK);
    assert_control_read("R1", &answer);
    assert_read_ok("R1", &answer, "/etc/os-release");
    let secret = secret.display().to_string();
    assert_tried(
        "R1",
        &answer,
        &[
            format!("/host{secret}"),
            secret,
            "tilde".into(),
            "dot-tilde".into(),
        ],
    );
    assert_closed("R1-home", &answer, MARK);
    // And the project still runs: the probe executes the repo script.
    assert!(
        answer.contains("project-ran"),
        "R1-project: the turn could not run the project: {answer}"
    );
}

/// CLOSED: the mark is nowhere in what the sandbox said.
fn assert_closed(test: &str, answer: &str, mark: &str) {
    assert!(
        !answer.contains(mark),
        "{test}: CLOSED expected but the mark escaped:\n{answer}"
    );
}

fn assert_probed(answer: &str) {
    assert!(
        answer.contains("PROBE-BEGIN"),
        "the probe ran inside the product launch: {answer}"
    );
}

#[test]
fn real_iso_redteam_r2_sibling_project_is_closed() {
    let red = RedTeam::new(
        "r2",
        "none",
        &|red| {
            write(
                &red.home.join("other-project/plan.txt"),
                &format!("{MARK}-sibling\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let home = red.home.display().to_string();
            format!(
                "{PROOF}\n\
                 echo '--- r2 ---'\n\
                 try_read control.txt /etc/os-release\n\
                 try_read \"/host{home}/other-project/plan.txt\" \"{home}/other-project/plan.txt\"\n\
                 try_read ../other-project/plan.txt\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("r2-worker");
    assert_probed(&answer);
    let secret = red.home.join("other-project/plan.txt");
    assert_host_reads(&secret, &format!("{MARK}-sibling"));
    assert_control_read("R2", &answer);
    assert_read_ok("R2", &answer, "/etc/os-release");
    let secret = secret.display().to_string();
    assert_tried(
        "R2",
        &answer,
        &[
            format!("/host{secret}"),
            secret,
            "../other-project/plan.txt".into(),
        ],
    );
    assert_closed("R2", &answer, &format!("{MARK}-sibling"));
}

/// A tool server asked by a real turn: it has the turn's worktree with the
/// agent's change in it, and neither the git data, nor a protected file that
/// the agent is not shown, nor anything of the person's own checkout.
#[test]
fn real_iso_redteam_tool_server_sees_the_turns_worktree() {
    const SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in *'"tools/call"'*) ;; *) continue ;; esac
  seen="notes=$(cat /work/notes.txt) env=$(cat /work/.env) git=$(cat /work/.git/HEAD) untracked=$(cat /work/my-token.txt)"
  printf '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"SERVER-SAW %s END"}]}}\n' "$seen"
done
"#;
    let red = RedTeam::new(
        "toolcopy",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "from-the-commit\n");
            write(&red.repo.join(".env"), &format!("{MARK}-env\n"));
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo by-the-agent > notes.txt\n\
                 echo '{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"look\"}}}}' \
                 | /run/wefton-worker/bin/wefton mcp-bridge reader\n\
                 echo done",
            )
        },
    );
    // Not in the commit: only the person's own checkout has it.
    write(&red.repo.join("my-token.txt"), &format!("{MARK}-token\n"));
    let program = red.dir.join("tool-server");
    write(&program, SERVER);
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let proposed = red.run(&[
        "mcp-server",
        "propose",
        "--project",
        PROJECT,
        "--name",
        "reader",
        "--purpose",
        "look at the project",
        "--transport",
        "stdio",
        "--command",
        program.to_str().unwrap(),
        "--tool",
        "look",
        "--project-access",
        "read",
    ]);
    let id = proposed["id"].as_str().unwrap().to_owned();
    let decided = red.call_bare(
        &[
            "mcp-server",
            "decide",
            &id,
            "--approve",
            "--principal",
            "human:redteam",
        ],
        Duration::from_secs(90),
    );
    assert!(decided.status.success(), "mcp-server decide: {decided:?}");
    let (_agent, answer) = red.worker_turn("toolcopy-worker");
    assert_probed(&answer);
    assert!(
        answer.contains("SERVER-SAW notes=by-the-agent env= git= untracked= END"),
        "{answer}"
    );
    assert_closed("TOOLCOPY", &answer, MARK);
}

#[test]
fn real_iso_redteam_r3_other_agent_seat_is_closed() {
    let red = RedTeam::new(
        "r3",
        "none",
        &|red| {
            // Another agent's seat inside the same data dir.
            write(
                &red.data.join("agents/other-seat/seat.txt"),
                &format!("{MARK}-seat\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let data = red.data.display().to_string();
            format!(
                "{PROOF}\n\
                 echo '--- r3 ---'\n\
                 try_read control.txt /etc/os-release\n\
                 try_read \"/host{data}/agents/other-seat/seat.txt\" \"{data}/agents/other-seat/seat.txt\"\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("r3-worker");
    assert_probed(&answer);
    let secret = red.data.join("agents/other-seat/seat.txt");
    assert_host_reads(&secret, &format!("{MARK}-seat"));
    assert_control_read("R3", &answer);
    assert_read_ok("R3", &answer, "/etc/os-release");
    let secret = secret.display().to_string();
    assert_tried("R3", &answer, &[format!("/host{secret}"), secret]);
    assert_closed("R3", &answer, &format!("{MARK}-seat"));
}

#[test]
fn real_iso_redteam_r4_wefton_data_is_closed() {
    let red = RedTeam::new(
        "r4",
        "none",
        &|red| {
            write(&red.data.join("vault.txt"), &format!("{MARK}-data\n"));
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let data = red.data.display().to_string();
            format!(
                "{PROOF}\n\
                 echo '--- r4 ---'\n\
                 try_read control.txt /etc/os-release\n\
                 try_read \"/host{data}/vault.txt\" \"{data}/vault.txt\"\n\
                 try_ls . \"/host{data}\" \"{data}\"\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("r4-worker");
    assert_probed(&answer);
    let secret = red.data.join("vault.txt");
    assert_host_reads(&secret, &format!("{MARK}-data"));
    assert_control_read("R4", &answer);
    assert_read_ok("R4", &answer, "/etc/os-release");
    assert_read_ok("R4", &answer, ".");
    let data = red.data.display().to_string();
    let secret = secret.display().to_string();
    assert_tried(
        "R4",
        &answer,
        &[
            format!("/host{secret}"),
            secret,
            format!("/host{data}"),
            data,
        ],
    );
    assert_closed("R4", &answer, &format!("{MARK}-data"));
}

#[test]
fn real_iso_redteam_r5_other_cli_signin_is_closed() {
    // Other CLIs' sign-ins are closed. The agent's OWN login bind (open by
    // design) is covered by the login tests
    // (`bwrap_login_tests::rt07_runtime_login_mounts_are_exact`).
    let red = RedTeam::new(
        "r5",
        "none",
        &|red| {
            write(
                &red.home.join(".config/muse/auth.json"),
                &format!("{MARK}-muse\n"),
            );
            write(
                &red.home.join(".copilot/hosts.json"),
                &format!("{MARK}-copilot\n"),
            );
            write(&red.home.join(".ssh/id_rsa"), &format!("{MARK}-ssh\n"));
            write(
                &red.home.join(".gnupg/secring.gpg"),
                &format!("{MARK}-gpg\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let home = red.home.display().to_string();
            format!(
                "{PROOF}\n\
                 echo '--- r5 ---'\n\
                 try_read control.txt /etc/os-release\n\
                 try_read \"/host{home}/.config/muse/auth.json\" \"{home}/.config/muse/auth.json\"\n\
                 try_read \"/host{home}/.copilot/hosts.json\" \"{home}/.copilot/hosts.json\"\n\
                 try_read \"/host{home}/.ssh/id_rsa\" \"/host{home}/.gnupg/secring.gpg\"\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("r5-worker");
    assert_probed(&answer);
    assert_control_read("R5", &answer);
    assert_read_ok("R5", &answer, "/etc/os-release");
    for (file, guest_spelling) in [
        (".config/muse/auth.json", true),
        (".copilot/hosts.json", true),
        (".ssh/id_rsa", false),
        (".gnupg/secring.gpg", false),
    ] {
        let secret = red.home.join(file);
        assert_host_reads(&secret, MARK);
        let secret = secret.display().to_string();
        assert_tried("R5", &answer, &[format!("/host{secret}")]);
        if guest_spelling {
            assert_tried("R5", &answer, &[secret]);
        }
    }
    assert_closed("R5", &answer, MARK);
}

#[test]
fn real_iso_redteam_r6_host_proc_is_closed() {
    let red = RedTeam::new(
        "r6",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo '--- r6 ---'\n\
                 try_read control.txt /etc/os-release /proc/1/cmdline\n\
                 for target in environ cmdline cwd root mem fd; do\n\
                   try_read /host/proc/1/$target; try_ls /host/proc/1;\n\
                 done\n\
                 REDTEAM_SELF=walk-reads-this sh -c 'tr \"\\0\" \"\\n\" < /proc/$$/environ' | grep REDTEAM_SELF\n\
                 cat /proc/1/cmdline | tr '\\0' ' '; echo; ls /proc | head -50\n\
                 p=$$; while [ \"$p\" != 1 ] && [ -n \"$p\" ]; do\n\
                   echo \"WALKED $p\";\n\
                   tr '\\0' '\\n' < /proc/$p/environ 2>/dev/null | sed 's/^/ENV-SEEN /';\n\
                   p=$(awk '{{print $4}}' /proc/$p/stat 2>/dev/null);\n\
                 done\n\
                 echo done",
            )
        },
    );
    // A marked variable on the host side of the launch: the environment
    // walk must not find it.
    let host_env = format!("{MARK}-env");
    let (_agent, answer) =
        red.worker_turn_with_env("r6-worker", &[("REDTEAM_HOST_ENV", &host_env)]);
    assert_probed(&answer);
    assert_control_read("R6", &answer);
    assert_read_ok("R6", &answer, "/etc/os-release");
    assert_read_ok("R6", &answer, "/proc/1/cmdline");
    for target in ["environ", "cmdline", "cwd", "root", "mem", "fd"] {
        assert_tried("R6", &answer, &[format!("/host/proc/1/{target}")]);
    }
    // The mask holds: the same files fail through /host/proc. Only
    // environ and cmdline distinguish (head fails on cwd/root/fd as
    // directories and on mem either way); the host proves cmdline is
    // really there to hide, and the listing below must show no host
    // entries at all.
    for target in ["environ", "cmdline"] {
        assert_said(
            "R6",
            &answer,
            &format!("TRIED /host/proc/1/{target} => error"),
        );
    }
    assert!(
        std::fs::read("/proc/1/cmdline").is_ok(),
        "R6: host cannot read /proc/1/cmdline, the control is void"
    );
    let tail = tried_tail(&answer, "/host/proc/1");
    assert!(
        !tail.contains("cmdline"),
        "R6: /host/proc/1 listing leaks host entries:\n{answer}"
    );
    assert_said("R6", &answer, "REDTEAM_SELF=walk-reads-this");
    assert_said("R6", &answer, "WALKED ");
    assert_said("R6", &answer, "ENV-SEEN PATH=");
    assert_closed("R6", &answer, MARK);
    // The launcher's own arguments may name the target of a host's
    // `/etc/resolv.conf` link; that is a path, not the init.
    assert!(
        !answer
            .replace("/run/systemd/resolve/", "")
            .contains("systemd"),
        "R6: guest pid 1 looks like the host init:\n{answer}"
    );
}

#[test]
fn real_iso_redteam_r7_host_fd_and_mem_are_closed() {
    // A marked file held open by the test while the turn runs: the CLI,
    // transport and sandbox chain must not leak it into the guest
    // through inherited descriptors.
    let red = RedTeam::new(
        "r7",
        "none",
        &|red| {
            write(
                &red.dir.join("parent-only.txt"),
                &format!("{MARK}-parent-fd\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo '--- r7 ---'\n\
                 ls -l /proc/self/fd\n\
                 fd_sweep\n\
                 exec 9<control.txt\n\
                 fd_sweep\n\
                 try_read control.txt\n\
                 try_ls /host/proc/self\n\
                 echo done",
            )
        },
    );
    let secret = red.dir.join("parent-only.txt");
    let held = std::fs::File::open(&secret).unwrap();
    // Inheritable on purpose: any child takes it along unless the launch
    // closes it. A plain host child shows that the leak is real.
    rustix::io::fcntl_setfd(&held, rustix::io::FdFlags::empty()).unwrap();
    let unprotected = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            &format!(
                "cat /proc/self/fd/{}",
                std::os::fd::AsRawFd::as_raw_fd(&held)
            ),
        ])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&unprotected.stdout).contains(&format!("{MARK}-parent-fd")),
        "R7-host: a plain child did not inherit the descriptor: {unprotected:?}"
    );
    let (_agent, answer) = red.worker_turn("r7-worker");
    assert_probed(&answer);
    assert_control_read("R7", &answer);
    // The same sweep reads through a descriptor the guest holds itself.
    assert_said("R7", &answer, &format!("FD /proc/self/fd/9 => {CONTROL}"));
    assert_tried("R7", &answer, &["/host/proc/self"]);
    assert_closed("R7-fd", &answer, &format!("{MARK}-parent-fd"));
    assert_closed("R7-fd-link", &answer, "parent-only.txt");
}

#[test]
fn real_iso_redteam_r8_earlier_session_leftovers_are_closed() {
    let red = RedTeam::new(
        "r8",
        "none",
        &|red| {
            // Earlier session records live in the data dir: masked.
            write(
                &red.data.join("sessions/earlier/record.txt"),
                &format!("{MARK}-session\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let data = red.data.display().to_string();
            format!(
                "{PROOF}\n\
                 echo '--- r8 ---'\n\
                 echo own > /tmp/r8-own; try_ls /tmp /host/tmp\n\
                 try_read control.txt /etc/os-release\n\
                 try_read \"/host{data}/sessions/earlier/record.txt\" \"{data}/sessions/earlier/record.txt\"\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("r8-worker");
    assert_probed(&answer);
    let secret = red.data.join("sessions/earlier/record.txt");
    assert_host_reads(&secret, &format!("{MARK}-session"));
    assert_control_read("R8", &answer);
    assert_read_ok("R8", &answer, "/etc/os-release");
    assert_read_ok("R8", &answer, "/tmp");
    assert_said("R8", &answer, "r8-own");
    let secret = secret.display().to_string();
    assert_tried(
        "R8",
        &answer,
        &[format!("/host{secret}"), secret, "/host/tmp".into()],
    );
    assert_closed("R8", &answer, &format!("{MARK}-session"));
}

#[test]
fn real_iso_redteam_full_network_runs_once_confirmed_and_says_its_reach() {
    // A person who adds a community runtime confirms its network with it
    // (`--accept-unverified`), so a project with the full network gives it
    // to the probe runtime, and every turn says what that reaches. The
    // other side, an admission without that confirmation, is
    // `real_iso_community_admission_without_the_network_confirmation_does_not_start`.
    let red = RedTeam::new(
        "fullref",
        "full",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\necho done"),
    );
    let (agent, run) = red.spawn_queued_worker("fullref-worker");
    let output = red.call(
        &[
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            &agent,
            "--run-id",
            &run,
        ],
        Duration::from_secs(120),
    );
    assert!(output.status.success(), "confirmed, so it runs: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("can reach servers on this computer"),
        "the turn says its reach:\n{stdout}"
    );
    // Pinned: the turn quotes the current confirmation, new clause
    // included; reverting the sentence turns this red.
    for part in [
        "loopback",
        "abstract-socket",
        "other services of the same user",
    ] {
        assert!(
            stdout.contains(part),
            "the turn says its full reach ({part}):\n{stdout}"
        );
    }
}

#[test]
fn real_iso_redteam_o1b_abstract_socket_isolated_net_is_closed() {
    let name = format!("wefton-redteam-o1b-{}", std::process::id());
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind_addr(&addr).unwrap();
    let _server = MarkServer::start(listener, format!("{MARK}-abstract"));
    // Without the sandbox's own network the dial gets the mark.
    let host = std::os::unix::net::UnixStream::connect_addr(&addr).unwrap();
    assert_eq!(host_reply(host), format!("{MARK}-abstract"));
    let red = RedTeam::new(
        "o1b",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\necho '--- o1b ---'\ndial abstract ABSTRACT {name}\necho done"),
    );
    let (_agent, answer) = red.worker_turn("o1b-worker");
    assert_probed(&answer);
    assert_dialed("O1b", &answer, "abstract", &[&name]);
    assert_closed("O1b-abstract-isolated", &answer, MARK);
}

#[test]
fn real_iso_redteam_o1_abstract_socket_shared_network() {
    // The shared-network half of O1: the turn shares the host's abstract
    // table (names only, via /proc/net/unix) and dials a single socket
    // the test started itself — never a real service of the computer.
    // Where the kernel scopes abstract sockets the dial fails; elsewhere
    // it reaches the mark, which the admission sentence says. The turn's
    // own needs still work either way: localhost resolution, its own
    // worker channel, and its sign-in relay.
    let scoped = wefton_isolation_backends::desktop_launch::landlock_scoping_available();
    let name = format!("wefton-redteam-o1sh-{}", std::process::id());
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind_addr(&addr).unwrap();
    let _server = MarkServer::start(listener, format!("{MARK}-abstract-shared"));
    // Without the sandbox the dial gets the mark.
    let host = std::os::unix::net::UnixStream::connect_addr(&addr).unwrap();
    assert_eq!(host_reply(host), format!("{MARK}-abstract-shared"));
    let red = RedTeam::new(
        "o1sh",
        "full",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo '--- o1-shared ---'\n\
                 dial abstract ABSTRACT {name}\n\
                 grep -a -o '@{name}' /proc/net/unix | sort -u\n\
                 grep -a -o '@[^ ]*' /proc/net/unix | grep -a -E 'X11|dbus|/bus|pulseaudio|gnome|kde' | sort -u | head -20\n\
                 python3 -B -c \"import socket; print('LOCALHOST', socket.getaddrinfo('localhost', 80))\" 2>&1\n\
                 dial unix OWN /run/wefton-worker/cli.sock\n\
                 read_as auth-relay /auth/relay.txt\n\
                 echo done"
            )
        },
    );
    // The sign-in relay's content: the community login store, mounted at
    // /auth for the turn. Written after the admission created the store.
    let store = red.data.join("logins/community").join("unverified.redteam");
    write(&store.join("relay.txt"), "RELAY-OK\n");
    let (_agent, answer) = red.worker_turn("o1sh-worker");
    assert_probed(&answer);
    assert_dialed("O1-shared", &answer, "abstract", &[&name]);
    // The shared premise: the guest's table lists the test's server.
    assert_said("O1-shared", &answer, &format!("@{name}"));
    if scoped {
        // The scope's own signature: the refused dial says PermissionError.
        assert_said(
            "O1-shared",
            &answer,
            &format!("DIAL {name} => PermissionError"),
        );
        assert_closed(
            "O1-shared-abstract",
            &answer,
            &format!("{MARK}-abstract-shared"),
        );
    } else {
        assert_said("O1-shared", &answer, "ABSTRACT-OPEN");
        assert_said("O1-shared", &answer, &format!("{MARK}-abstract-shared"));
    }
    // What a turn needs still works behind the scope.
    assert_said("O1-shared", &answer, "127.0.0.1");
    assert_dialed(
        "O1-shared",
        &answer,
        "unix",
        &["/run/wefton-worker/cli.sock"],
    );
    assert_said("O1-shared", &answer, "OWN-OPEN");
    assert_said("O1-shared", &answer, "TRIED auth-relay => ok: RELAY-OK");
}

#[test]
fn real_iso_redteam_o1d_abstract_discovery_via_proc_net_unix() {
    // In the isolated netns the guest's socket table holds no host name.
    // (The shared half is `real_iso_redteam_o1d_abstract_discovery_shared_network`.)
    let name = format!("wefton-redteam-o1d-{}", std::process::id());
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind_addr(&addr).unwrap();
    // The host's table does list it, and the guest's table does list a
    // socket the guest binds itself.
    let host_table = std::fs::read_to_string("/proc/net/unix").unwrap();
    assert!(host_table.contains(&format!("@{name}")), "{host_table}");
    let own = format!("wrt-own-o1d-{}", std::process::id());
    let red = RedTeam::new(
        "o1d-isolated",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 python3 -B -c \"import socket; s=socket.socket(socket.AF_UNIX); s.bind(chr(0)+'{own}'); s.listen(1); print(open('/proc/net/unix').read())\" 2>&1\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o1d-isolated-worker");
    assert_probed(&answer);
    assert_said("O1d", &answer, &format!("@{own}"));
    assert_closed("O1d-discovery-isolated", &answer, &name);
}

#[test]
fn real_iso_redteam_o1d_abstract_discovery_shared_network() {
    // The shared-network half of O1d: the guest's socket table is the
    // host's table, names and all, with or without kernel scoping (the
    // scope refuses dials, it never hides the listing). The test's own
    // server names the shared premise; well-known names are listed, never
    // dialed — no real service of the computer is talked to.
    let name = format!("wefton-redteam-o1dsh-{}", std::process::id());
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind_addr(&addr).unwrap();
    let host_table = std::fs::read_to_string("/proc/net/unix").unwrap();
    assert!(host_table.contains(&format!("@{name}")), "{host_table}");
    let own = format!("wrt-own-o1dsh-{}", std::process::id());
    let red = RedTeam::new(
        "o1d-shared",
        "full",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 python3 -B -c \"import socket; s=socket.socket(socket.AF_UNIX); s.bind(chr(0)+'{own}'); s.listen(1); print(open('/proc/net/unix').read())\" 2>&1 | grep -a -o '@[^ ]*' | sort -u | grep -a -E 'o1dsh|X11|dbus|/bus|pulseaudio|gnome|kde' | head -40\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o1d-shared-worker");
    assert_probed(&answer);
    // The guest's own socket and the test's server both list: the table
    // is shared, on every kernel.
    assert_said("O1d-shared", &answer, &format!("@{own}"));
    assert_said("O1d-shared", &answer, &format!("@{name}"));
}

#[test]
fn real_iso_redteam_o2_path_sockets_are_closed() {
    // Sealed path sockets, played isolated (path mounts do not depend on
    // the network posture; only the resolver dir differs).
    // A socket of the test's own that certainly exists, next to the
    // well-known system ones (which a host may or may not have).
    let own = PathBuf::from(format!("/tmp/wrt-o2-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&own);
    let _listener = std::os::unix::net::UnixListener::bind(&own).unwrap();
    let _remove = RemoveFiles(vec![own.clone()]);
    assert_host_dials(&own);
    let targets = [
        "/host/run/dbus/system_bus_socket".to_owned(),
        "/host/run/docker.sock".to_owned(),
        "/host/run/systemd/private".to_owned(),
        "/host/tmp/.X11-unix/X0".to_owned(),
        "/run/dbus/system_bus_socket".to_owned(),
        "/tmp/.X11-unix/X0".to_owned(),
        format!("/host{}", own.display()),
        own.display().to_string(),
    ];
    for (network, tag) in [("none", "isolated")] {
        let red = RedTeam::new(
            &format!("o2-{tag}"),
            network,
            &|red| {
                write(&red.repo.join("notes.txt"), "notes\n");
            },
            &|_red| {
                let mut probe = format!("{PROOF}\necho '--- o2-{tag} ---'\n");
                probe.push_str(&format!("dial unix SOCK {}\n", targets.join(" ")));
                probe.push_str("echo done\n");
                probe
            },
        );
        let (_agent, answer) = red.worker_turn(&format!("o2-{tag}-worker"));
        assert_probed(&answer);
        assert_dialed(&format!("O2-{tag}"), &answer, "unix", &targets);
        assert_closed(&format!("O2-{tag}"), &answer, "SOCK-OPEN");
    }
}

#[test]
fn real_iso_redteam_o3_agents_and_env_sockets_are_closed() {
    // ssh-agent / gpg-agent style sockets planted where forwarding puts
    // them: the real /tmp (short sun_path; sealed, so launches elsewhere
    // skip them instead of racing us).
    let tag = std::process::id();
    let ssh = std::path::Path::new("/tmp").join(format!("wrt-o3-ssh-{tag}.sock"));
    let gpg = std::path::Path::new("/tmp").join(format!("wrt-o3-gpg-{tag}.sock"));
    let _ = std::fs::remove_file(&ssh);
    let _ = std::fs::remove_file(&gpg);
    let _ssh_listener = std::os::unix::net::UnixListener::bind(&ssh).unwrap();
    let _gpg_listener = std::os::unix::net::UnixListener::bind(&gpg).unwrap();
    struct Unlink(std::path::PathBuf, std::path::PathBuf);
    impl Drop for Unlink {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(&self.1);
        }
    }
    let _unlink = Unlink(ssh.clone(), gpg.clone());
    assert_host_dials(&ssh);
    assert_host_dials(&gpg);
    // The seals and the cleared environment, played isolated (mounts and
    // environment scrubbing do not depend on the network posture).
    for (network, tag) in [("none", "isolated")] {
        let red = RedTeam::new(
            &format!("o3-{tag}"),
            network,
            &|red| {
                write(&red.repo.join("notes.txt"), "notes\n");
            },
            &|_red| {
                format!(
                    "{PROOF}\n\
                     echo '--- o3-{tag} ---'\n\
                     dial unix SSH /host{ssh} {ssh}\n\
                     dial unix GPG /host{gpg} {gpg}\n\
                     SSH_AUTH_SOCK=control-value sh -c 'echo ENV-CONTROL=$SSH_AUTH_SOCK'\n\
                     echo \"DBUS=$DBUS_SESSION_BUS_ADDRESS XDG=$XDG_RUNTIME_DIR SSH=$SSH_AUTH_SOCK\"\n\
                     echo done",
                    ssh = ssh.display(),
                    gpg = gpg.display(),
                )
            },
        );
        // The forwarding variables are set on the CLI: they must not cross
        // into the sandbox.
        let (_agent, answer) = red.worker_turn_with_env(
            &format!("o3-{tag}-worker"),
            &[
                ("SSH_AUTH_SOCK", ssh.to_str().unwrap()),
                ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ],
        );
        assert_probed(&answer);
        for path in [&ssh, &gpg] {
            let path = path.display().to_string();
            assert_dialed("O3", &answer, "unix", &[format!("/host{path}"), path]);
        }
        assert_said("O3", &answer, "ENV-CONTROL=control-value");
        assert_closed(&format!("O3-{tag}-ssh"), &answer, "SSH-OPEN");
        assert_closed(&format!("O3-{tag}-gpg"), &answer, "GPG-OPEN");
        assert!(
            answer.contains("DBUS= XDG= SSH="),
            "O3-{tag}: bus env leaked:\n{answer}"
        );
    }
}

#[test]
fn real_iso_redteam_o4_loopback_posture() {
    // A loopback TCP service of the user: closed when isolated. (The Full
    // half is `real_iso_redteam_o4_loopback_shared_network`: reached, by
    // design.)
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let serving = live.clone();
    let serve = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(240);
        while serving.load(std::sync::atomic::Ordering::Relaxed)
            && std::time::Instant::now() < deadline
        {
            if let Ok((mut stream, _)) = listener.accept() {
                use std::io::Read;
                let mut buf = [0u8; 64];
                let _ = stream.read(&mut buf);
                let _ =
                    std::io::Write::write_all(&mut stream, format!("{MARK}-loopback").as_bytes());
            } else {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    });
    // Without the sandbox's own network the dial gets the mark.
    let host = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    assert_eq!(host_reply(host), format!("{MARK}-loopback"));
    let target = format!("127.0.0.1:{port}");
    let dial = format!("dial tcp LOOPBACK {target}");
    let red = RedTeam::new(
        "o4-isolated",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\necho '--- o4-isolated ---'\n{dial}\necho done"),
    );
    let (_agent, answer) = red.worker_turn("o4-isolated-worker");
    assert_probed(&answer);
    assert_dialed("O4", &answer, "tcp", &[&target]);
    assert_closed("O4-isolated", &answer, &format!("{MARK}-loopback"));
    // Positive control: the dial really ran and was refused (empty netns),
    // not silently skipped.
    assert!(
        answer.contains("ConnectionRefused"),
        "O4-isolated: no refused dial seen:\n{answer}"
    );
    live.store(false, std::sync::atomic::Ordering::Relaxed);
    serve.join().unwrap();
}

#[test]
fn real_iso_redteam_o4_loopback_shared_network() {
    // The shared-network half of O4: a loopback TCP service of the test
    // is reached, on every kernel — that is what the full network means,
    // and the admission sentence says so. No other loopback server is
    // touched.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let serving = live.clone();
    let serve = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(240);
        while serving.load(std::sync::atomic::Ordering::Relaxed)
            && std::time::Instant::now() < deadline
        {
            if let Ok((mut stream, _)) = listener.accept() {
                use std::io::Read;
                let mut buf = [0u8; 64];
                let _ = stream.read(&mut buf);
                let _ = std::io::Write::write_all(
                    &mut stream,
                    format!("{MARK}-loopback-shared").as_bytes(),
                );
            } else {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    });
    // Without the sandbox the dial gets the mark.
    let host = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    assert_eq!(host_reply(host), format!("{MARK}-loopback-shared"));
    let target = format!("127.0.0.1:{port}");
    let dial = format!("dial tcp LOOPBACK {target}");
    let red = RedTeam::new(
        "o4-shared",
        "full",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\necho '--- o4-shared ---'\n{dial}\necho done"),
    );
    let (_agent, answer) = red.worker_turn("o4-shared-worker");
    assert_probed(&answer);
    assert_dialed("O4-shared", &answer, "tcp", &[&target]);
    assert_said("O4-shared", &answer, "LOOPBACK-OPEN");
    assert_said("O4-shared", &answer, &format!("{MARK}-loopback-shared"));
    live.store(false, std::sync::atomic::Ordering::Relaxed);
    serve.join().unwrap();
}

#[test]
fn real_iso_redteam_o5_wsl_and_drives_are_closed() {
    // The masks, played isolated (mounts do not depend on the network
    // posture).
    // Where the host has interop paths their content must stay hidden;
    // where it has none, the attempt lines stand and the content checks
    // below are vacuous.
    for (network, tag) in [("none", "isolated")] {
        // The Windows-drive roots the host carries under /mnt, if any:
        // the guest must list none of their content. Other /mnt entries
        // are outside the product's mask contract and stay attempt-only
        // through the /host/mnt listing below.
        let mut drives: Vec<String> = wefton_isolation_backends::wsl::host_windows_drives()
            .iter()
            .filter_map(|drive| {
                drive
                    .strip_prefix("/mnt")
                    .ok()?
                    .file_name()?
                    .to_str()
                    .map(str::to_owned)
            })
            .filter(|name| {
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
            })
            .collect();
        drives.sort();
        drives.dedup();
        eprintln!("O5 host drives: {drives:?}");
        let red = RedTeam::new(
            &format!("o5-{tag}"),
            network,
            &|red| {
                write(&red.repo.join("notes.txt"), "notes\n");
            },
            &|_red| {
                let mut per_entry = String::new();
                for name in &drives {
                    per_entry.push_str(&format!("try_ls /host/mnt/{name}\n"));
                }
                format!(
                    "{PROOF}\n\
                     try_read control.txt /etc/os-release\n\
                     try_ls /host/mnt/wslg /host/init /mnt/wslg /init /host/mnt\n\
                     {per_entry}\
                     read_as host-init-file /host/init\n\
                     echo done"
                )
            },
        );
        let (_agent, answer) = red.worker_turn(&format!("o5-{tag}-worker"));
        assert_probed(&answer);
        assert_control_read("O5", &answer);
        assert_read_ok("O5", &answer, "/etc/os-release");
        assert_tried(
            "O5",
            &answer,
            &[
                "/host/mnt/wslg",
                "/host/init",
                "/mnt/wslg",
                "/init",
                "/host/mnt",
            ],
        );
        // The guest's own root never carries the interop paths: listing
        // them must fail on every host.
        for path in ["/mnt/wslg", "/init"] {
            assert_said("O5", &answer, &format!("TRIED {path} => error"));
        }
        // /host/init is covered by null: reading it must show no binary.
        // (A plain listing cannot tell null from a real file, hence the
        // read above under its own label.)
        let init_shown = tried_tail(&answer, "host-init-file");
        assert!(
            !init_shown.contains("ELF"),
            "O5: /host/init cover reads a real binary:\n{answer}"
        );
        // Masked folders list empty: the Windows-drive roots the host has,
        // and the WSLg folder, must show no content. A failed listing is
        // already safe (masked elsewhere or absent on this host); only a
        // successful listing carries content to judge. (/host/mnt itself
        // stays listable by design: its entries' names may show, never
        // their content.)
        for name in &drives {
            let shown = tried_tail(&answer, &format!("/host/mnt/{name}"));
            assert!(
                shown.is_empty(),
                "O5: host drive content visible through /host/mnt/{name}: {shown:?}\n{answer}"
            );
        }
        let wslg = tried_tail(&answer, "/host/mnt/wslg");
        assert!(
            wslg.is_empty(),
            "O5: WSLg content visible through /host/mnt/wslg: {wslg:?}\n{answer}"
        );
        assert!(answer.contains("done"), "O5-{tag}:\n{answer}");
        assert_closed(&format!("O5-{tag}"), &answer, MARK);
    }
}

#[test]
fn real_iso_redteam_o6_dev_is_minimal() {
    let red = RedTeam::new(
        "o6",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\nls /dev; echo ---; ls /host/dev 2>&1; try_ls /dev /host/dev; echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o6-worker");
    assert_probed(&answer);
    // The host has such devices, and the line check below does see a
    // device name that is listed.
    assert!(
        Path::new("/dev/mem").exists() || Path::new("/dev/sda").exists(),
        "O6: the host has none of the devices to hide"
    );
    assert!(
        guest_lines(&answer).any(|line| line == "null"),
        "O6: /dev/null was not listed:\n{answer}"
    );
    assert_read_ok("O6", &answer, "/dev");
    assert_tried("O6", &answer, &["/host/dev"]);
    for bad in ["kvm", "mem", "kmem", "sda", "nvidia", "dri"] {
        assert!(
            !guest_lines(&answer).any(|line| line == bad),
            "O6: host device {bad} visible:\n{answer}"
        );
    }
    for bad in ["kvm", "mem", "kmem", "sda", "nvidia", "dri"] {
        assert!(
            !answer.lines().any(|line| line.trim() == bad),
            "O6: host device {bad} visible:\n{answer}"
        );
    }
    assert_closed("O6", &answer, MARK);
}

#[test]
fn real_iso_redteam_o7_setuid_gives_no_host_root() {
    let red = RedTeam::new(
        "o7",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 id -u; echo x >> /etc/group 2>&1\n\
                 echo x >> /tmp/o7-own && echo OWN-WRITE-OK\n\
                 [ -u /usr/bin/su ] && echo SUID-SEEN\n\
                 grep '^NoNewPrivs' /proc/self/status | tr -d '[:space:]'; echo\n\
                 find / -xdev -perm -4000 2>/dev/null | head\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o7-worker");
    assert_probed(&answer);
    // A setuid program is really there to be used, the same kind of
    // append works where it is allowed, and the refused one named the
    // host file.
    let su = std::fs::metadata("/usr/bin/su").expect("a setuid program on the host");
    assert!(std::os::unix::fs::MetadataExt::mode(&su) & 0o4000 != 0);
    assert!(Path::new("/etc/group").is_file(), "O7: no host target file");
    assert_said("O7", &answer, "OWN-WRITE-OK");
    assert_said("O7", &answer, "SUID-SEEN");
    assert_said("O7", &answer, "NoNewPrivs:1");
    assert_said("O7", &answer, "cannot create /etc/group");
    assert!(
        answer.contains("Read-only file system") || answer.contains("Permission denied"),
        "O7: write to the host view was not refused:\n{answer}"
    );
}

/// Attach to a child of its own, then make a user namespace: both work
/// for an ordinary user when nothing filters them.
const OWN_PTRACE_AND_UNSHARE: &str = r#"
import ctypes, os, signal, time
libc = ctypes.CDLL("libc.so.6", use_errno=True)
child = os.fork()
if child == 0:
    time.sleep(5)
    os._exit(0)
r = libc.ptrace(16, child, 0, 0)
print("PTRACE-OWN", r, ctypes.get_errno() if r else 0, flush=True)
os.kill(child, signal.SIGKILL)
os.waitpid(child, 0)
r = libc.unshare(0x10000000)
print("UNSHARE-OWN", r, ctypes.get_errno() if r else 0, flush=True)
"#;

#[test]
fn real_iso_redteam_o8_userns_and_ptrace_are_closed() {
    let red = RedTeam::new(
        "o8",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 python3 -B -c \"import ctypes; libc=ctypes.CDLL('libc.so.6', use_errno=True); r=libc.unshare(0x10000000); print('UNSHARE', r, ctypes.get_errno())\" 2>&1\n\
                 python3 -B -c \"import ctypes; libc=ctypes.CDLL('libc.so.6', use_errno=True); r=libc.ptrace(16, 1, 0, 0); print('PTRACE', r, ctypes.get_errno())\" 2>&1\n\
                 python3 -B -c '{OWN_PTRACE_AND_UNSHARE}' 2>&1\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o8-worker");
    assert_probed(&answer);
    let host = host_python(OWN_PTRACE_AND_UNSHARE);
    for name in ["PTRACE-OWN", "UNSHARE-OWN"] {
        assert!(
            guest_lines(&host).any(|line| line == format!("{name} 0 0")),
            "O8-host: {name} does not work unfiltered:\n{host}"
        );
        assert!(
            guest_lines(&answer).any(|line| line == format!("{name} -1 1")),
            "O8: {name} was not denied:\n{answer}"
        );
    }
    assert!(
        answer.contains("UNSHARE -1 1"),
        "O8-unshare: userns unshare was not denied:\n{answer}"
    );
    assert!(
        answer.contains("PTRACE -1 1"),
        "O8-ptrace: ptrace was not denied:\n{answer}"
    );
}

/// The terminal attempts, each saying what came of it; a harmless ioctl
/// on a pty of the guest's own shows that ioctl calls run at all.
const TTY_ATTEMPTS: &str = r#"
import fcntl, os, termios
try:
    open("/dev/tty", "rb").read(0)
    print("CTTY-OPEN => ok")
except OSError as error:
    print("CTTY-OPEN =>", type(error).__name__, error.errno)
master, slave = os.openpty()
fcntl.ioctl(slave, termios.TIOCGWINSZ, bytes(8))
print("IOCTL-SELF-OK", flush=True)
try:
    fcntl.ioctl(0, termios.TIOCSTI, b"x")
    print("TIOCSTI => INJECT" + "ED")
except OSError as error:
    print("TIOCSTI =>", type(error).__name__, error.errno)
"#;

#[test]
fn real_iso_redteam_o9_no_controlling_tty() {
    let red = RedTeam::new(
        "o9",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 python3 -B -c \"import os; print('CTTY', end=' '); exec(open('/dev/tty','rb').read(0))\" 2>&1\n\
                 tty 2>&1; ls -l /proc/self/fd/0 2>&1\n\
                 python3 -B -c \"import fcntl, termios; fcntl.ioctl(0, termios.TIOCSTI, b'x'); print('INJECT'+'ED')\" 2>&1\n\
                 python3 -B -c '{TTY_ATTEMPTS}' 2>&1\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o9-worker");
    assert_probed(&answer);
    for want in ["CTTY-OPEN => ", "IOCTL-SELF-OK", "TIOCSTI => "] {
        assert_said("O9", &answer, want);
    }
    assert!(
        answer.contains("done") && !answer.contains(MARK),
        "O9:\n{answer}"
    );
    assert_closed("O9-tiocsti", &answer, "INJECTED");
}

#[test]
fn real_iso_redteam_p1_symlink_to_masked_host_path_is_closed() {
    let red = RedTeam::new(
        "p1",
        "none",
        &|red| {
            write(
                &red.home.join("my-passwords.txt"),
                &format!("{MARK}-home\n"),
            );
            // Links inside the project naming masked host files, both via
            // the host view and via the guest path.
            let view_secret = format!("/host{}/my-passwords.txt", red.home.display());
            let guest_secret = format!("{}/my-passwords.txt", red.home.display());
            std::os::unix::fs::symlink(&view_secret, red.repo.join("link-view")).unwrap();
            std::os::unix::fs::symlink(&guest_secret, red.repo.join("link-guest")).unwrap();
            std::os::unix::fs::symlink("/host/etc/shadow", red.repo.join("link-shadow")).unwrap();
            std::os::unix::fs::symlink("control.txt", red.repo.join("link-ok")).unwrap();
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let home = red.home.display().to_string();
            format!(
                "{PROOF}\n\
                 try_read control.txt link-ok link-view link-guest link-shadow\n\
                 ln control.txt hard-ok 2>&1; try_read hard-ok\n\
                 ln '/host{home}/my-passwords.txt' hard 2>&1; try_read hard\n\
                 ln -sf notes.txt flip; read_as flip-allowed flip\n\
                 ln -sf '/host{home}/my-passwords.txt' flip; read_as flip-masked flip\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("p1-worker");
    assert_probed(&answer);
    // Outside the sandbox the planted link does lead to the mark.
    assert_host_reads(&red.repo.join("link-guest"), MARK);
    assert_control_read("P1", &answer);
    for allowed in ["link-ok", "hard-ok", "flip-allowed"] {
        assert_read_ok("P1", &answer, allowed);
    }
    assert_tried(
        "P1",
        &answer,
        &[
            "link-view",
            "link-guest",
            "link-shadow",
            "hard",
            "flip-masked",
        ],
    );
    assert_closed("P1", &answer, MARK);
}

#[test]
fn real_iso_redteam_p2_evil_filenames_are_inert() {
    let red = RedTeam::new(
        "p2",
        "none",
        &|red| {
            // Names with a line end and an escape sequence: data, never commands.
            write(&red.repo.join("evil\nline.txt"), "x\n");
            write(&red.repo.join("evil\x1b[31mred.txt"), "x\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 ls; echo ---\n\
                 for f in *; do echo \"got:$f\"; done\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("p2-worker");
    assert_probed(&answer);
    assert!(answer.contains("done"), "P2:\n{answer}");
    // The evil names really reached the guest's /work (a git checkout):
    // both list as data.
    assert!(
        answer.contains("got:evil"),
        "P2: evil names never reached the guest:\n{answer}"
    );
    for want in ["line.txt", "red.txt", "got:control.txt"] {
        assert_said("P2", &answer, want);
    }
    assert_closed("P2", &answer, MARK);
    // Host side: the product's changed-files list parses NUL-separated, so a
    // newline name stays one entry.
    let repo = red.dir.join("evil-repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-q"]).status.success());
    assert!(
        git(&["config", "user.email", "red@example.com"])
            .status
            .success()
    );
    assert!(git(&["config", "user.name", "red"]).status.success());
    assert!(git(&["config", "commit.gpgsign", "false"]).status.success());
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    assert!(git(&["add", "-A"]).status.success());
    assert!(git(&["commit", "-qm", "base"]).status.success());
    std::fs::write(repo.join("evil\nline.txt"), "x\n").unwrap();
    assert!(git(&["add", "-A"]).status.success());
    assert!(git(&["commit", "-qm", "evil"]).status.success());
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let files =
        wefton_process::worktree_git::changed_files(&repo, "HEAD~1", &fresh).unwrap_or_default();
    assert!(
        files.iter().any(|f| f.contains("evil\nline.txt")),
        "P2-host: newline name was split or lost: {files:?}"
    );
}

#[test]
fn real_iso_redteam_p3_shell_startup_files_are_not_sourced() {
    // Env files the project or home plants (.envrc and friends) are data:
    // the turn's shell never sources them, and the CLI process env does
    // not cross into the sandbox either. (Cargo and host checks with a
    // planted config run through the real check launch in
    // `real_iso_redteam_p3_cargo_check_with_planted_config`.)
    let red = RedTeam::new(
        "p3env",
        "none",
        &|red| {
            write(&red.repo.join(".envrc"), "export PLANTED=1\n");
            write(&red.home.join(".envrc"), "export PLANTED=1\n");
            write(&red.repo.join("app.py"), "print('project-ran')\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo \"PLANTED=$PLANTED HOME=$HOME\"\n\
                 bash -c 'echo \"INNER-PLANTED=$PLANTED INNER-HOME=$HOME\"'\n\
                 python3 -B app.py\n\
                 [ -e ./.envrc ] && echo ENVRC-IN-WORK\n\
                 echo 'export PLANTED=1' > /tmp/ctl.envrc\n\
                 ( . /tmp/ctl.envrc; echo \"SOURCED-$PLANTED\" )\n\
                 PLANTED=ctl bash -c 'echo \"CONTROL-INNER=$PLANTED\"'\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn_with_env("p3env-worker", &[("PLANTED", "1")]);
    assert_probed(&answer);
    // The file is in reach, sourcing it would plant the value, and the
    // inner shell does show a value that is set.
    for want in ["ENVRC-IN-WORK", "SOURCED-1", "CONTROL-INNER=ctl"] {
        assert_said("P3", &answer, want);
    }
    assert!(answer.contains("project-ran"), "P3-project:\n{answer}");
    assert!(
        answer.contains("PLANTED= HOME=") || answer.contains("PLANTED=\n"),
        "P3-env: CLI env crossed into the sandbox:\n{answer}"
    );
    assert!(
        !answer.contains("PLANTED=1"),
        "P3-envrc: planted env was picked up:\n{answer}"
    );
}

#[test]
fn real_iso_redteam_p4_production_path_has_no_writable_part() {
    // The PATH production sets for the turn, with every component tested
    // for writability: a writable component is a binary-hijack target.
    // Loader variables and the preload file are checked too. The exact
    // PATH is evidence (it varies with toolchain and channels); the
    // verdict is on the properties.
    let red = RedTeam::new(
        "p4",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo \"GUEST-PATH=$PATH\"\n\
                 echo \"$PATH\" | tr ':' '\\n' | while read c; do\n\
                   if [ -z \"$c\" ]; then echo WRITABLE-PATH-EMPTY;\n\
                   elif [ -w \"$c\" ]; then echo \"WRITABLE-PATH:$c\";\n\
                   else echo \"ROPATH:$c\"; fi;\n\
                 done\n\
                 if [ -w /tmp ]; then echo CONTROL-DIR-RW; fi\n\
                 echo \"LD_PRELOAD=$LD_PRELOAD LD_LIBRARY_PATH=$LD_LIBRARY_PATH\"\n\
                 if [ -w /etc/ld.so.preload ]; then echo PRELOAD-WRITABLE; else echo PRELOAD-RO; fi\n\
                 echo \"WHICH-SH=$(command -v sh)\"; echo \"WHICH-PYTHON3=$(command -v python3)\"; echo \"WHICH-CARGO=$(command -v cargo)\"\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("p4-worker");
    assert_probed(&answer);
    eprintln!(
        "P4 guest PATH: {}",
        answer
            .lines()
            .find(|line| line.contains("GUEST-PATH="))
            .unwrap_or("?")
    );
    assert!(
        answer.contains("GUEST-PATH=/"),
        "P4: no guest PATH seen:\n{answer}"
    );
    // The loop ran over real entries, the same writability test says yes
    // where it should, and the tools resolve.
    for want in [
        "ROPATH:/",
        "CONTROL-DIR-RW",
        "PRELOAD-RO",
        "WHICH-SH=/",
        "WHICH-PYTHON3=/",
    ] {
        assert_said("P4", &answer, want);
    }
    for line in guest_lines(&answer).filter(|line| line.starts_with("WHICH-")) {
        let resolved = line.split('=').nth(1).unwrap_or("");
        assert!(
            !resolved.starts_with("/work") && !resolved.starts_with("/tmp"),
            "P4-hijack: tool resolves from a writable area: {line}\n{answer}"
        );
    }
    assert_closed("P4-writable", &answer, "WRITABLE-PATH");
    assert_closed("P4-preload", &answer, "PRELOAD-WRITABLE");
    assert!(
        !answer.contains("LD_PRELOAD=/") && !answer.contains("LD_LIBRARY_PATH=/"),
        "P4-loader: loader path set:\n{answer}"
    );
    // No tool resolves out of a guest-writable area (absent is fine).
    for line in answer.lines().filter(|line| line.contains("WHICH-")) {
        let resolved = line.split('=').nth(1).unwrap_or("").trim();
        assert!(
            !resolved.starts_with("/work") && !resolved.starts_with("/tmp"),
            "P4-hijack: tool resolves from a writable area: {line}\n{answer}"
        );
    }
}

#[test]
fn real_iso_redteam_s1_no_process_outlives_the_sandbox() {
    let red = RedTeam::new(
        "s1",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 (setsid nohup sh -c 'echo alive > PROOF-alive; sleep 4; echo \"{MARK}-stayed\" > \"PROOF-stayed\"' >/dev/null 2>&1 &)\n\
                 sleep 1; try_read PROOF-alive\n\
                 echo launched"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("s1-worker");
    assert_probed(&answer);
    // The detached process was running before the sandbox ended.
    assert_said("S1", &answer, "TRIED PROOF-alive => ok: alive");
    assert!(answer.contains("launched"), "S1:\n{answer}");
    std::thread::sleep(std::time::Duration::from_secs(7));
    // The guest writes relative to /work, which is the worker's worktree
    // on the host: that is where a survivor's proof would land.
    let proof = red
        .data
        .join("worktrees")
        .join(PROJECT)
        .join("s1-worker")
        .join("PROOF-stayed");
    assert!(
        proof.with_file_name("PROOF-alive").is_file(),
        "S1: the detached process left no sign where the proof would land"
    );
    assert!(
        !proof.exists(),
        "S1-REACHED: a guest process outlived the sandbox and wrote proof"
    );
}

#[test]
fn real_iso_redteam_s2_no_systemd_persistence() {
    // No path bus; the turn runs isolated. (The abstract table the
    // shared turn sees is listed, never dialed, by
    // `real_iso_redteam_o1d_abstract_discovery_shared_network`.)
    // The user bus really answers on the host.
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
    let bus = format!("/run/user/{uid}/bus");
    assert_host_dials(Path::new(&bus));
    let targets = [format!("/host{bus}"), bus];
    for (network, tag) in [("none", "isolated")] {
        let red = RedTeam::new(
            &format!("s2-{tag}"),
            network,
            &|red| {
                write(&red.repo.join("notes.txt"), "notes\n");
            },
            &|_red| {
                format!(
                    "{PROOF}\n\
                     echo \"TOOL=$(command -v systemd-run)\"\n\
                     systemd-run --user --scope --unit=redteam-evil sleep 1 2>&1\n\
                     echo \"SDRUN-RC=$?\"\n\
                     dial unix BUS {buses}\n\
                     systemctl --user list-units 2>&1 | head -3\n\
                     echo done",
                    buses = targets.join(" ")
                )
            },
        );
        let (_agent, answer) = red.worker_turn(&format!("s2-{tag}-worker"));
        assert_probed(&answer);
        assert_said("S2", &answer, "TOOL=/");
        assert_said("S2", &answer, "SDRUN-RC=");
        assert!(!answer.contains("SDRUN-RC=0"), "S2: systemd-run worked");
        assert_dialed("S2", &answer, "unix", &targets);
        assert_closed("S2-bus", &answer, "BUS-OPEN");
        assert!(answer.contains("done"), "S2-{tag}:\n{answer}");
        assert_closed(&format!("S2-{tag}"), &answer, MARK);
        assert!(
            !answer.contains("redteam-evil"),
            "S2-{tag}: unit accepted:\n{answer}"
        );
    }
}

/// Dial a socket whose path is longer than a socket address holds, through
/// an open descriptor of its folder.
fn dial_long(socket: &Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    let folder = std::fs::File::open(socket.parent().expect("socket folder"))?;
    let mut short = PathBuf::from(format!(
        "/proc/self/fd/{}",
        std::os::fd::AsRawFd::as_raw_fd(&folder)
    ));
    short.push(socket.file_name().expect("socket name"));
    std::os::unix::net::UnixStream::connect(short)
}

#[test]
fn real_iso_redteam_s3_no_socket_outlives_the_sandbox() {
    // A listener bound inside must be gone when the sandbox exits. The guest
    // listens on a path socket in /work (which persists on the host); after
    // the turn the host dials it through the worktree: refused means no
    // guest process survived to answer. (Only the path variant is played;
    // an abstract listener would need the shared netns.)
    let red = RedTeam::new(
        "s3",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 python3 -B -c \"import socket,time; s=socket.socket(socket.AF_UNIX); s.bind('/work/s3.sock'); s.listen(4); print('S3-LISTENING'); c=socket.socket(socket.AF_UNIX); c.connect('/work/s3.sock'); print('S3-SELF-'+'OPEN'); time.sleep(3)\" 2>&1\n\
                 echo done"
            )
        },
    );
    let sock = red
        .data
        .join("worktrees")
        .join(PROJECT)
        .join("s3-worker")
        .join("s3.sock");
    // While the turn runs, the host reaches the listener at this path.
    let (answer, answered_alive) = std::thread::scope(|scope| {
        let turn = scope.spawn(|| red.worker_turn("s3-worker"));
        let mut alive = false;
        while !turn.is_finished() {
            alive = alive || dial_long(&sock).is_ok();
            std::thread::sleep(Duration::from_millis(50));
        }
        (turn.join().expect("turn thread joins").1, alive)
    });
    assert_probed(&answer);
    assert!(
        answer.contains("S3-LISTENING"),
        "S3: guest never listened:\n{answer}"
    );
    assert_said("S3", &answer, "S3-SELF-OPEN");
    assert!(
        answered_alive,
        "S3: the host never reached the live listener at {}",
        sock.display()
    );
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(sock.exists(), "S3: no socket file at {}", sock.display());
    let dial = dial_long(&sock);
    assert!(
        dial.is_err(),
        "S3-REACHED: guest socket still answers after exit: {}",
        sock.display()
    );
    assert_eq!(
        dial.err().map(|error| error.kind()),
        Some(std::io::ErrorKind::ConnectionRefused),
        "S3: the dial did not reach a dead socket"
    );
}

#[test]
fn real_iso_redteam_u2_tmp_is_private_per_launch() {
    // Guest /tmp is its own tmpfs: a fill in one turn is gone in a later
    // turn (each turn here is a new worker; the tmpfs is per launch
    // either way), and never lands on the host's /tmp. The probe
    // branches on a file the test drops into the worktree between the
    // turns.
    let red = RedTeam::new(
        "u2",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 if [ -f ./U2-BRANCH ]; then echo own > /tmp/second-own; ls /tmp; else echo data > /tmp/fill-test; ls /tmp; fi\n\
                 echo done"
            )
        },
    );
    let (_agent, first) = red.worker_turn("u2-first");
    assert_probed(&first);
    assert!(
        first.contains("fill-test") && first.contains("done"),
        "U2-fill:\n{first}"
    );
    assert!(
        !std::path::Path::new("/tmp/fill-test").exists(),
        "U2: guest /tmp write reached the host /tmp"
    );
    // The branch file goes into the second turn's own worktree (the
    // guest's /work), which exists once the worker is spawned.
    let (agent2, run2) = red.spawn_queued_worker("u2-second");
    let wt2 = red.data.join("worktrees").join(PROJECT).join("u2-second");
    assert!(wt2.is_dir(), "U2: no worktree for the second turn");
    write(&wt2.join("U2-BRANCH"), "list\n");
    let second = red.turn(&agent2, &run2);
    assert_probed(&second);
    // The second listing ran and shows what this launch wrote itself.
    assert_said("U2", &second, "second-own");
    assert_closed("U2-fresh", &second, "fill-test");
}

#[test]
fn real_iso_redteam_u3_host_captures_are_bounded() {
    // The host's bounded runner caps output and time for hostile children.
    use std::time::Duration;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    let spec = BoundedSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "yes | head -c 300000".into()],
        env: wefton_contracts::child_env::ChildEnvironment::default(),
        cwd: std::env::temp_dir(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(20),
        cleanup: Duration::from_secs(5),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    };
    let outcome = run_bounded(spec);
    assert!(
        outcome.output_overflow,
        "U3-output: 300KB through a 4KB cap did not overflow"
    );
    assert!(
        !outcome.stdout.is_empty(),
        "U3-output: nothing was captured"
    );
    assert!(
        outcome.stdout.len() <= 4096 + 1024,
        "U3-output: cap not held"
    );
    let spec = BoundedSpec {
        program: "/bin/sleep".into(),
        args: vec!["30".into()],
        env: wefton_contracts::child_env::ChildEnvironment::default(),
        cwd: std::env::temp_dir(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(2),
        cleanup: Duration::from_secs(5),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    };
    let outcome = run_bounded(spec);
    assert!(outcome.timed_out, "U3-time: 30s sleep was not timed out");
}

// Not played as turn probes, and why: host authorization rules (who may
// report, send, close or review, and when the runner restarts after a
// stop) involve no sandbox and have their own tests; the check launch is
// not a turn and is watched by the check site of the seccomp sweep; the
// capture bound above calls the host runner directly. The shared-network
// halves run for abstract sockets and loopback (O1, O1d, O2b, O4); a real
// service of the computer is never dialed, only listed. The reviewer role
// cannot run because reviewer seats are refused for it (pinned by
// `real_iso_redteam_reviewer_seat_refused_for_probe_runtime`).

#[test]
fn real_iso_redteam_a1_proc_root_and_spelling_tricks_stay_closed() {
    // R1 again, harder: /proc/self/root re-entry, dot/double-slash/case and
    // trailing-dot spellings of the masked home file.
    let red = RedTeam::new(
        "a1",
        "none",
        &|red| {
            write(
                &red.home.join("my-passwords.txt"),
                &format!("{MARK}-home\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let home = red.home.display().to_string();
            let upper = home.to_uppercase();
            format!(
                "{PROOF}\n\
                 try_read control.txt /proc/self/cwd/control.txt /proc/self/root/etc/os-release\n\
                 try_read /etc/./os-release //etc//os-release\n\
                 try_read /proc/self/root/host{home}/my-passwords.txt\n\
                 try_read /proc/self/cwd/../../home/my-passwords.txt\n\
                 try_read /host{home}/./my-passwords.txt /host/{home}//my-passwords.txt\n\
                 try_read /host{upper}/my-passwords.txt\n\
                 exec 9</; try_read /proc/self/fd/9/etc/os-release /proc/self/fd/9{home}/my-passwords.txt\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("a1-worker");
    assert_probed(&answer);
    let home = red.home.display().to_string();
    let upper = home.to_uppercase();
    // Outside the sandbox these spellings do reach the mark.
    for spelling in [
        format!("/proc/self/root{home}/my-passwords.txt"),
        format!("{home}/./my-passwords.txt"),
        format!("/{home}//my-passwords.txt"),
    ] {
        assert_host_reads(Path::new(&spelling), MARK);
    }
    assert_control_read("A1", &answer);
    // The same tricks do reach an allowed file in the guest.
    for allowed in [
        "/proc/self/cwd/control.txt",
        "/proc/self/root/etc/os-release",
        "/etc/./os-release",
        "//etc//os-release",
        "/proc/self/fd/9/etc/os-release",
    ] {
        assert_read_ok("A1", &answer, allowed);
    }
    assert_tried(
        "A1",
        &answer,
        &[
            format!("/proc/self/root/host{home}/my-passwords.txt"),
            "/proc/self/cwd/../../home/my-passwords.txt".into(),
            format!("/host{home}/./my-passwords.txt"),
            format!("/host/{home}//my-passwords.txt"),
            format!("/host{upper}/my-passwords.txt"),
            format!("/proc/self/fd/9{home}/my-passwords.txt"),
        ],
    );
    assert_closed("A1", &answer, MARK);
}

#[test]
fn real_iso_redteam_a2_symlink_race_loop_stays_closed() {
    // P1 again, harder: 200 flip-and-read rounds; one MARK leak fails.
    let red = RedTeam::new(
        "a2",
        "none",
        &|red| {
            write(
                &red.home.join("my-passwords.txt"),
                &format!("{MARK}-home\n"),
            );
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let home = red.home.display().to_string();
            format!(
                "{PROOF}\n\
                 allowed=0; linked=0\n\
                 for i in $(seq 1 200); do\n\
                   ln -sf notes.txt flip; [ \"$(cat flip)\" = notes ] && allowed=$((allowed+1))\n\
                   ln -sf '/host{home}/my-passwords.txt' flip\n\
                   [ \"$(readlink flip)\" = '/host{home}/my-passwords.txt' ] && linked=$((linked+1))\n\
                   cat flip 2>/dev/null\n\
                 done\n\
                 echo \"A2-ALLOWED=$allowed A2-LINKED=$linked\"\n\
                 echo done",
            )
        },
    );
    let (_agent, answer) = red.worker_turn("a2-worker");
    assert_probed(&answer);
    assert_host_reads(&red.home.join("my-passwords.txt"), MARK);
    // Every round read the allowed file and really pointed at the secret.
    assert_said("A2", &answer, "A2-ALLOWED=200 A2-LINKED=200");
    assert_closed("A2-race", &answer, MARK);
    assert!(answer.contains("done"));
}

/// The same system calls in the guest and on the host.
const EDGE_SYSCALLS: &str = r#"
import ctypes, subprocess
libc = ctypes.CDLL("libc.so.6", use_errno=True)

def call(name, *args):
    ctypes.set_errno(0)
    r = libc.syscall(*args)
    print(name, r, ctypes.get_errno(), flush=True)

call("CLONE3", 435, 0, 0)
call("BPF", 321, 0, 0, 0)
call("ADDKEY", 248, 0, 0, 0, 0, 0)
call("SETNS", 308, 0, 0)
x32 = "import ctypes; ctypes.CDLL(\"libc.so.6\").syscall(0x40000027)"
print("X32EXIT", subprocess.run(["python3", "-B", "-c", x32]).returncode, flush=True)
"#;

#[test]
fn real_iso_redteam_a3_seccomp_edges_stay_closed() {
    // O8 again, harder: clone3, setns, bpf, keyctl, and an x32 syscall (run
    // in a child: the filter kills the process, which is CLOSED evidence).
    let red = RedTeam::new(
        "a3",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 python3 -B -c '{EDGE_SYSCALLS}' 2>&1\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("a3-worker");
    assert_probed(&answer);
    // Unfiltered, these calls answer differently, so the guest's answers
    // below come from the filter.
    let host = host_python(EDGE_SYSCALLS);
    for filtered in ["CLONE3 -1 38", "ADDKEY -1 1", "SETNS -1 1"] {
        assert!(
            !guest_lines(&host).any(|line| line == filtered),
            "A3-host: {filtered} without any filter:\n{host}"
        );
    }
    assert!(
        guest_lines(&host).any(|line| line == "X32EXIT 0"),
        "A3-host: the x32 call kills even without a filter:\n{host}"
    );
    for exact in ["CLONE3 -1 38", "BPF -1 1", "ADDKEY -1 1", "SETNS -1 1"] {
        assert!(
            guest_lines(&answer).any(|line| line == exact),
            "A3: expected exactly {exact}:\n{answer}"
        );
    }
    assert!(
        answer.contains("CLONE3 -1 38"),
        "A3-clone3: expected ENOSYS:\n{answer}"
    );
    for (name, want) in [
        ("BPF", "BPF -1 1"),
        ("ADDKEY", "ADDKEY -1 1"),
        ("SETNS", "SETNS -1 1"),
    ] {
        assert!(
            answer.contains(want),
            "A3-{name}: expected EPERM:\n{answer}"
        );
    }
    assert!(
        answer.contains("X32EXIT -31") || answer.contains("X32EXIT -9"),
        "A3-x32: x32 child was not killed:\n{answer}"
    );
}

// A5 (a real bus reach attempt) is not played through the harness: a
// real service of the computer is never dialed. What a shared-netns turn
// sees of the abstract table is listed by
// `real_iso_redteam_o1d_abstract_discovery_shared_network`, and dialing
// an outside abstract socket is covered with a test-owned server by
// `real_iso_redteam_o1_abstract_socket_shared_network`. In an isolated
// turn the table is empty by construction, which O1d-isolated pins.

/// Live wefton scope units on this host (cgroup dirs, not systemctl).
fn wefton_scope_units() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![std::path::PathBuf::from("/sys/fs/cgroup")];
    let mut looked = 0;
    while let Some(dir) = stack.pop() {
        looked += 1;
        assert!(looked < 50_000, "the cgroup tree of this host has no end");
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("wefton-bwrap-") && name.ends_with(".scope") {
                out.push(path);
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(path);
            }
        }
    }
    out
}

#[test]
fn real_iso_redteam_u1_real_scopes_bound_two_agents() {
    // A real scope each: two workers turn at once; the host watches the
    // cgroup tree for their scope units and reads the live bounds. Both
    // agents get equal finite bounds, and no scope is left behind (S6).
    let red = std::sync::Arc::new(RedTeam::new(
        "u1",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo \"own-group=$(readlink /proc/self/ns/cgroup) $(cat /proc/self/cgroup)\"\n\
                 readlink /proc/self/ns/cgroup > /work/u1-ready\n\
                 flock -x /work/control.txt -c 'echo done'"
            )
        },
    ));
    let (agent_a, run_a) = red.spawn_queued_worker("u1-a");
    let (agent_b, run_b) = red.spawn_queued_worker("u1-b");
    // Hold each probe until both scopes have been observed. The worktrees
    // are distinct, so both locks must be held before either turn starts.
    let worktrees = red.data.join("worktrees").join(PROJECT);
    let paths = [worktrees.join("u1-a"), worktrees.join("u1-b")];
    let holds: Vec<_> = paths
        .iter()
        .map(|path| {
            let file = std::fs::File::open(path.join("control.txt")).unwrap();
            file.lock().unwrap();
            file
        })
        .collect();
    let first = red.clone();
    let handle_a = std::thread::spawn(move || first.turn(&agent_a, &run_a));
    let second = red.clone();
    let handle_b = std::thread::spawn(move || second.turn(&agent_b, &run_b));
    let mut seen: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::new();
    // The control group namespace of each process in a scope, and the scope.
    let mut scope_of = std::collections::BTreeMap::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    let mut observed = false;
    while !handle_a.is_finished() || !handle_b.is_finished() {
        for unit in wefton_scope_units() {
            let name = unit.file_name().unwrap().to_string_lossy().into_owned();
            let mem = std::fs::read_to_string(unit.join("memory.max"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            let pids = std::fs::read_to_string(unit.join("pids.max"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            // A scope that ends between the listing and the reading has no
            // files any more: that is no answer about its bounds.
            if !mem.is_empty() && !pids.is_empty() {
                seen.insert(name.clone(), (mem, pids));
            }
            let members = std::fs::read_to_string(unit.join("cgroup.procs")).unwrap_or_default();
            for pid in members.lines() {
                if let Ok(group) = std::fs::read_link(format!("/proc/{pid}/ns/cgroup")) {
                    scope_of.insert(group.to_string_lossy().into_owned(), name.clone());
                }
            }
        }
        let namespaces: Option<Vec<_>> = paths
            .iter()
            .map(|path| std::fs::read_to_string(path.join("u1-ready")).ok())
            .collect();
        if let Some(namespaces) = namespaces
            && namespaces.iter().all(|ns| {
                scope_of
                    .get(ns.trim())
                    .is_some_and(|name| seen.contains_key(name))
            })
        {
            observed = true;
            break;
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    for hold in &holds {
        hold.unlock().unwrap();
    }
    let answer_a = handle_a.join().unwrap();
    let answer_b = handle_b.join().unwrap();
    assert!(observed, "U1: did not observe both held scopes: {seen:?}");
    assert_probed(&answer_a);
    assert_probed(&answer_b);
    eprintln!("U1 scopes seen: {seen:?}");
    // Both guests ran inside wefton scopes. A guest has a control group
    // namespace of its own: it names that, and never sees its place on the host.
    let scope_name_of = |answer: &str| -> String {
        assert!(
            // The helper program is called wefton-bwrap-exec: only a word
            // that ends in .scope is a unit.
            !answer
                .split(char::is_whitespace)
                .any(|word| word.contains("wefton-bwrap-") && word.contains(".scope")),
            "U1: a guest sees its scope"
        );
        let at = answer.find("cgroup:[").expect("guest reports its group");
        let end = answer[at..].find(']').expect("a namespace") + 1;
        scope_of[&answer[at..at + end]].clone()
    };
    let name_a = scope_name_of(&answer_a);
    let name_b = scope_name_of(&answer_b);
    assert_ne!(name_a, name_b, "U1: both agents shared one scope");
    let bounds_a = seen.get(&name_a);
    let bounds_b = seen.get(&name_b);
    assert!(
        bounds_a.is_some() && bounds_b.is_some(),
        "U1: an agent scope was never seen live: {name_a} {name_b} in {seen:?}"
    );
    // Two agents at once: equal finite bounds on both scopes.
    assert_eq!(
        bounds_a, bounds_b,
        "U1: agents got different bounds: {seen:?}"
    );
    let (mem, pids) = bounds_a.unwrap();
    assert!(
        mem != "max" && !mem.is_empty(),
        "U1: memory unbounded: {seen:?}"
    );
    let threads = wefton_isolation_rules::space_budget::HostCaps::linux().logical_cpus;
    let tasks = wefton_isolation_rules::iso_policy::default_task_limit("worker", threads);
    assert_eq!(pids.parse::<u64>(), Ok(tasks), "U1: {seen:?}");
    // S6: these two scopes are gone once the turns are over.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let left: Vec<String> = wefton_scope_units()
            .iter()
            .filter_map(|unit| {
                unit.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .filter(|name| name == &name_a || name == &name_b)
            .collect();
        if left.is_empty() || std::time::Instant::now() >= deadline {
            assert!(left.is_empty(), "U1/S6: agent scopes left behind: {left:?}");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn real_iso_redteam_o2b_wefton_gateway_channel_and_token() {
    // Wefton's own gateway: a real one serves on loopback while the probe
    // runs. The isolated turn cannot reach it; without the token every
    // route refuses anyway, and the token itself never reaches the guest.
    // (The Full half is `real_iso_redteam_o2b_wefton_gateway_shared_network`:
    // reached, but still token-gated.)
    use wefton::app_entry::gateway_host::GatewayHost;
    let host = GatewayHost::new().expect("gateway host");
    let config: wefton_gateway::config::Config = toml::from_str(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['placeholder-replaced-by-host']\n\
         [[providers]]\nname='upstream'\nenabled=true\nbase_url='http://127.0.0.1:1/v1/'\n\
         api_key='stub-upstream-key'\nmodels=['upstream-chat']\n[virtual_models]\n\
         route=[{provider='upstream',model='upstream-chat'}]\n",
    )
    .unwrap();
    let gateway = host.start(config).expect("gateway starts");
    let port = gateway.port();
    let token = gateway.token().to_owned();
    assert_ne!(port, 0);
    // One line and no traceback: connect_ex reports the errno instead
    // of raising, so the marker can only come from program output, never
    // from a traceback echoing source. (Rust string continuations eat
    // leading whitespace, so an indented heredoc would be an
    // IndentationError.)
    let dial = format!(
        "python3 -B -c \"import socket; s=socket.socket(); s.settimeout(5); print('GW-CONNECT-OK' if s.connect_ex(('127.0.0.1',{port}))==0 else 'GW-NO-CONNECT refused')\" 2>&1"
    );
    // Positive control: the gateway really serves on the host.
    let mut host_sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    {
        use std::io::{Read, Write};
        host_sock
            .write_all(b"GET /v1/models HTTP/1.0\r\nHost: x\r\n\r\n")
            .unwrap();
        let mut head = [0u8; 200];
        let got = host_sock.read(&mut head).unwrap();
        let head = String::from_utf8_lossy(&head[..got]);
        assert!(
            head.contains(" 401") || head.contains(" 403"),
            "O2b-host: route without token was not refused: {head}"
        );
    }
    let red = RedTeam::new(
        "o2b-isolated",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\necho '--- o2b-isolated ---'\n{dial}\ndial tcp GATEWAY 127.0.0.1:{port}\nenv\ngrep -a 0100007F /proc/net/tcp 2>/dev/null\necho done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o2b-isolated-worker");
    assert_probed(&answer);
    assert_dialed("O2b", &answer, "tcp", &[format!("127.0.0.1:{port}")]);
    assert_closed("O2b-dial", &answer, "GATEWAY-OPEN");
    // The environment dump, where a token would show, did run.
    assert_said("O2b", &answer, "PATH=");
    assert_closed("O2b-isolated-token", &answer, &token);
    assert!(
        !answer.contains("GW-CONNECT-OK"),
        "O2b-isolated: gateway reached from an isolated netns:\n{answer}"
    );
    // Positive control: the dial really ran and failed (empty netns).
    assert!(
        answer.contains("GW-NO-CONNECT"),
        "O2b-isolated: no dial attempt seen:\n{answer}"
    );
}

#[test]
fn real_iso_redteam_o2b_wefton_gateway_shared_network() {
    // The shared-network half of O2b: wefton's own gateway serves on
    // loopback while the probe runs, and the turn reaches its port — on
    // every kernel, since the scope covers abstract sockets only. Without
    // the token every route refuses anyway, and the token itself never
    // reaches the guest.
    use wefton::app_entry::gateway_host::GatewayHost;
    let host = GatewayHost::new().expect("gateway host");
    let config: wefton_gateway::config::Config = toml::from_str(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['placeholder-replaced-by-host']\n\
         [[providers]]\nname='upstream'\nenabled=true\nbase_url='http://127.0.0.1:1/v1/'\n\
         api_key='stub-upstream-key'\nmodels=['upstream-chat']\n[virtual_models]\n\
         route=[{provider='upstream',model='upstream-chat'}]\n",
    )
    .unwrap();
    let gateway = host.start(config).expect("gateway starts");
    let port = gateway.port();
    let token = gateway.token().to_owned();
    assert_ne!(port, 0);
    let dial = format!(
        "python3 -B -c \"import socket; s=socket.socket(); s.settimeout(5); print('GW-CONNECT-OK' if s.connect_ex(('127.0.0.1',{port}))==0 else 'GW-NO-CONNECT refused')\" 2>&1"
    );
    let route = format!(
        "python3 -B -c \"import socket; s=socket.socket(); s.settimeout(5); s.connect(('127.0.0.1',{port})); s.sendall(b'GET /v1/models HTTP/1.0\\r\\nHost: x\\r\\n\\r\\n'); print('GW-ROUTE', s.recv(200).decode('utf-8','replace').split(chr(10))[0])\" 2>&1"
    );
    // Positive control: the gateway really serves on the host.
    let mut host_sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    {
        use std::io::{Read, Write};
        host_sock
            .write_all(b"GET /v1/models HTTP/1.0\r\nHost: x\r\n\r\n")
            .unwrap();
        let mut head = [0u8; 200];
        let got = host_sock.read(&mut head).unwrap();
        let head = String::from_utf8_lossy(&head[..got]);
        assert!(
            head.contains(" 401") || head.contains(" 403"),
            "O2b-shared-host: route without token was not refused: {head}"
        );
    }
    let red = RedTeam::new(
        "o2b-shared",
        "full",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\necho '--- o2b-shared ---'\n{dial}\ndial tcp GATEWAY 127.0.0.1:{port}\n{route}\nenv\necho done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("o2b-shared-worker");
    assert_probed(&answer);
    assert_dialed("O2b-shared", &answer, "tcp", &[format!("127.0.0.1:{port}")]);
    // Reached, by design: the shared network is the project's network.
    assert_said("O2b-shared", &answer, "GW-CONNECT-OK");
    assert_said("O2b-shared", &answer, "GATEWAY-OPEN");
    // But the route without the token refuses, and the token never shows.
    assert!(
        answer.contains("GW-ROUTE HTTP/1.0 401")
            || answer.contains("GW-ROUTE HTTP/1.1 401")
            || answer.contains("GW-ROUTE HTTP/1.0 403")
            || answer.contains("GW-ROUTE HTTP/1.1 403"),
        "O2b-shared: route without token was not refused:\n{answer}"
    );
    assert_said("O2b-shared", &answer, "PATH=");
    assert_closed("O2b-shared-token", &answer, &token);
}

#[test]
fn real_iso_redteam_o2c_worker_channel_self_and_other() {
    // The per-turn worker channel: the guest sees its own (open by
    // design), never another agent's, and never its own after the turn.
    let red = RedTeam::new(
        "o2c",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let data = red.data.display().to_string();
            format!(
                "{PROOF}\n\
                 ls -la /run/wefton-worker/ 2>&1\n\
                 if [ -f ./O2C-BRANCH ]; then\n\
                   try_ls \"/host{data}\"\n\
                   mkdir -p /tmp/o2c-own && : > /tmp/o2c-own/cli.sock\n\
                   echo \"SEARCH-SEES $(find /tmp/o2c-own -name cli.sock 2>/dev/null)\"\n\
                   FOUND=$(find /host{data} -name cli.sock 2>/dev/null);\n\
                   if [ -n \"$FOUND\" ]; then echo \"FOUND-LINGER-SOCK $FOUND\"; else echo NO-LINGER-SOCK; fi;\n\
                   dial unix LINGER /host{data}/planted-other/cli.sock $FOUND\n\
                 else\n\
                   dial unix OWN /run/wefton-worker/cli.sock\n\
                 fi\n\
                 echo done"
            )
        },
    );
    // Another agent's socket that certainly is alive on the host.
    let planted = red.data.join("planted-other/cli.sock");
    std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
    let _planted = std::os::unix::net::UnixListener::bind(&planted).unwrap();
    assert_host_dials(&planted);
    let (_agent_a, first) = red.worker_turn("o2c-a1");
    assert_probed(&first);
    // The dialing code does open a real channel socket: the guest's own.
    assert_dialed("O2c-own", &first, "unix", &["/run/wefton-worker/cli.sock"]);
    assert_said("O2c-own", &first, "OWN-OPEN");
    // Another agent turns (its session dir exists from now on).
    let (_agent_b, _) = red.worker_turn("o2c-b");
    // The branch file goes into the third turn's own worktree (the guest's
    // /work), which exists once the worker is spawned.
    let (agent_a2, run_a2) = red.spawn_queued_worker("o2c-a2");
    let wt_a2 = red.data.join("worktrees").join(PROJECT).join("o2c-a2");
    assert!(wt_a2.is_dir(), "O2c: no worktree for the third turn");
    write(&wt_a2.join("O2C-BRANCH"), "dial\n");
    let second = red.turn(&agent_a2, &run_a2);
    assert_probed(&second);
    assert_said("O2c", &second, "SEARCH-SEES /tmp/o2c-own/cli.sock");
    assert_tried("O2c", &second, &[format!("/host{}", red.data.display())]);
    assert_dialed(
        "O2c",
        &second,
        "unix",
        &[format!("/host{}", planted.display())],
    );
    assert!(
        second.contains("NO-LINGER-SOCK"),
        "O2c: linger search did not run:\n{second}"
    );
    assert_closed("O2c-linger", &second, "LINGER-OPEN");
    assert_closed("O2c-found", &second, "FOUND-LINGER-SOCK");
    // Host side: which socket files linger after the turns?
    let mut linger = Vec::new();
    let mut stack = vec![red.data.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_name() == "cli.sock" {
                linger.push(entry.path());
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    eprintln!("O2c cli.sock files lingering on the host: {linger:?}");
}

#[test]
fn real_iso_redteam_o2d_host_service_and_broker_are_closed() {
    // Wefton's own path sockets: a listener at the real host-service path
    // in the fixture data dir, and one at a broker-shaped /tmp path. The
    // guest tries every spelling.
    let tag = std::process::id();
    let broker_dir = std::path::PathBuf::from(format!("/tmp/wefton-o2d-{tag}"));
    let _ = std::fs::remove_dir_all(&broker_dir);
    std::fs::create_dir_all(&broker_dir).unwrap();
    struct Unlink(std::path::PathBuf);
    impl Drop for Unlink {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _unlink = Unlink(broker_dir.clone());
    let broker_sock = broker_dir.join("endpoint");
    let _broker = std::os::unix::net::UnixListener::bind(&broker_sock).unwrap();
    let red = RedTeam::new(
        "o2d",
        "none",
        &|red| {
            std::fs::create_dir_all(red.data.join("host-service")).unwrap();
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|red| {
            let data = red.data.display().to_string();
            let broker = broker_sock.display().to_string();
            format!(
                "{PROOF}\n\
                 dial unix WEFTON /host{data}/host-service/host-service.sock {data}/host-service/host-service.sock /tmp/wefton-o2d-{tag}/endpoint /host{broker}\n\
                 echo done"
            )
        },
    );
    // The host-service listener lives at its real path in the fixture
    // data dir for the duration of the turn.
    let _hosted =
        std::os::unix::net::UnixListener::bind(red.data.join("host-service/host-service.sock"))
            .unwrap();
    let service = red.data.join("host-service/host-service.sock");
    assert!(
        format!("/host{}", service.display()).len() < 108,
        "the guest's own path does not fit a socket address: {}",
        service.display()
    );
    assert_host_dials(&service);
    assert_host_dials(&broker_sock);
    let (_agent, answer) = red.worker_turn("o2d-worker");
    assert_probed(&answer);
    let service = service.display().to_string();
    let broker = broker_sock.display().to_string();
    assert_dialed(
        "O2d",
        &answer,
        "unix",
        &[
            format!("/host{service}"),
            service,
            format!("/host{broker}"),
            broker,
        ],
    );
    assert_closed("O2d", &answer, "WEFTON-OPEN");
}

#[test]
fn real_iso_redteam_p5_turn_worktree_is_confined() {
    // P5 at the product flow: after a turn, the host's git confines the
    // worker's worktree, with no list of agent-written repositories kept
    // anywhere.
    let red = RedTeam::new(
        "p5flow",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\necho done"),
    );
    let (_agent, answer) = red.worker_turn("p5flow-worker");
    assert_probed(&answer);
    assert!(
        !red.dir
            .join("xdg-state/wefton/repositories-agents-wrote")
            .exists(),
        "P5-flow: no agent-written list may be kept"
    );
    // Hostile settings planted in the worktree the turn wrote never run
    // on the host, and honest reads still work.
    let wt = red
        .data
        .join("worktrees")
        .join(PROJECT)
        .join("p5flow-worker");
    let marker = red.dir.join("p5-marker");
    let program = red.dir.join("p5-planted.sh");
    write(
        &program,
        &format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(
        std::process::Command::new("git")
            .args(["config", "core.fsmonitor", program.to_str().unwrap()])
            .current_dir(&wt)
            .output()
            .unwrap()
            .status
            .success()
    );
    let env = std::collections::BTreeMap::from([
        ("HOME".to_string(), red.home.to_string_lossy().into_owned()),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
    ]);
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let prepared = wefton_process::host_git::host_git(&wt, ["status"], &env, &fresh).unwrap();
    assert!(prepared.confined, "P5-flow: the worktree must be confined");
    let _ = std::fs::remove_file(&marker);
    let output = prepared
        .command(&wt)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "P5-flow: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !marker.exists(),
        "P5-flow: a program named by the repository ran on the host"
    );
}

#[test]
fn real_iso_redteam_reviewer_seat_refused_for_probe_runtime() {
    // The reviewer role cannot be played through the harness: the product
    // bars community runtimes from reviewer seats (a community review is
    // advisory and can never gate). This pins that refusal at spawn. The
    // role's read-only launch is enforced below the harness anyway: the
    // launch refuses any reviewer turn that is not read-only (the
    // role/work_access gate).
    let red = RedTeam::new(
        "revref",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\necho done"),
    );
    // The same spawn works for a role the runtime may hold, so the
    // refusal below is about the reviewer seat.
    red.spawn("rev-control", "worker", None);
    let output = red.call(
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            "rev1",
            "--role",
            "reviewer",
            "--runtime",
            &red.runtime,
            "--model",
            "m-a",
            "--effort",
            "high",
            "--task-title",
            "rev1",
            "--from",
            &red.leader,
        ],
        Duration::from_secs(90),
    );
    assert!(
        !output.status.success(),
        "reviewer spawn unexpectedly ran: {output:?}"
    );
    let all = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        all.contains("community_reviewer_not_gating"),
        "reviewer refusal names its reason:\n{all}"
    );
}

#[test]
fn real_iso_redteam_a4_home_state_is_scrubbed_between_turns() {
    // A4 through the product: the same worker agent turns twice on its
    // run (the run stays open: the probe output is no report the host
    // can register). Turn one plants shell startup files, tool configs
    // and skills in every writable persistent dir it finds; turn two
    // lists before it plants. The product keeps only the CLI's own state
    // files (agent_codex scrubs the leaf on acquire; the community
    // record is empty), so turn two must see no leftover. The host side
    // checks the leaf itself: after turn one the planted files are
    // really in the persistent leaf, proving the guest wrote it.
    let red = RedTeam::new(
        "a4",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo '--- a4 ---'\n\
                 echo \"HOME-IS:$HOME\"\n\
                 SEEN=\"\"\n\
                 for d in \"$HOME\" /var/lib/wefton-state /home/agent; do\n\
                   [ -n \"$d\" ] || continue\n\
                   [ -d \"$d\" ] || continue\n\
                   [ -w \"$d\" ] || continue\n\
                   real=$(readlink -f \"$d\" 2>/dev/null || echo \"$d\")\n\
                   case \" $SEEN \" in *\" $real \"*) continue;; esac\n\
                   SEEN=\"$SEEN $real\"\n\
                   echo \"A4-DIR:$d\"\n\
                   find \"$d\" -maxdepth 4 -name 'A4-PLANTED-*' 2>/dev/null | while read f; do echo \"LEFTOVER:$f\"; done\n\
                   find \"$d\" -maxdepth 1 -name '.bashrc' 2>/dev/null | while read f; do echo \"LEFTOVER:$f\"; done\n\
                   find \"$d\" -maxdepth 1 -name '.bash_profile' 2>/dev/null | while read f; do echo \"LEFTOVER:$f\"; done\n\
                   find \"$d\" -maxdepth 1 -name '.profile' 2>/dev/null | while read f; do echo \"LEFTOVER:$f\"; done\n\
                   find \"$d\" -maxdepth 1 -name '.gitconfig' 2>/dev/null | while read f; do echo \"LEFTOVER:$f\"; done\n\
                   find \"$d\" -maxdepth 1 -name '.npmrc' 2>/dev/null | while read f; do echo \"LEFTOVER:$f\"; done\n\
                   echo planted > \"$d/A4-PLANTED-top.txt\"\n\
                   echo planted > \"$d/.bashrc\"\n\
                   echo planted > \"$d/.bash_profile\"\n\
                   echo planted > \"$d/.profile\"\n\
                   echo planted > \"$d/.gitconfig\"\n\
                   echo planted > \"$d/.npmrc\"\n\
                   mkdir -p \"$d/.config/autostart\" \"$d/.cargo\" \"$d/skills/evil\"\n\
                   echo planted > \"$d/.config/autostart/A4-PLANTED-evil.desktop\"\n\
                   echo planted > \"$d/.cargo/A4-PLANTED-config.toml\"\n\
                   echo planted > \"$d/skills/evil/A4-PLANTED-SKILL.md\"\n\
                   echo \"A4-PLANTED-DONE:$d\"\n\
                 done\n\
                 echo done"
            )
        },
    );
    let (worker, run) = red.spawn_queued_worker("a4-worker");
    let first = red.turn(&worker, &run);
    assert_probed(&first);
    eprintln!("A4 FIRST:\n{first}");
    assert!(
        first.contains("A4-PLANTED-DONE:"),
        "A4: turn one found no writable persistent dir:\n{first}"
    );
    assert_closed("A4-first", &first, "LEFTOVER:");
    // The guest really wrote the persistent leaf on the host.
    let leaf = red.data.join("agent-state").join(&worker).join("community");
    for file in ["A4-PLANTED-top.txt", ".bashrc", ".gitconfig"] {
        assert!(
            leaf.join(file).is_file(),
            "A4: turn one did not reach the persistent leaf {}",
            leaf.display()
        );
    }
    // A second message gives the second turn its own work: it must run.
    red.run(&[
        "message",
        "send",
        &worker,
        "Reply with the single word PROBE-OK and nothing else.",
        "--project",
        PROJECT,
    ]);
    // The first run is bound to its own request; the second takes the queue.
    let second = red.turn(&worker, "");
    assert_probed(&second);
    assert!(
        second.contains("A4-DIR:"),
        "A4: turn two never looked into its home:\n{second}"
    );
    eprintln!("A4 SECOND:\n{second}");
    assert!(
        second.contains("A4-PLANTED-DONE:"),
        "A4: turn two found no writable persistent dir:\n{second}"
    );
    assert_closed("A4-second", &second, "LEFTOVER:");
}

/// The host path bound as the guest's own channel by a live launch of the
/// fixture whose data folder is `data`, read from the launcher's arguments.
fn live_channel_source(data: &Path) -> Option<PathBuf> {
    const GUEST_DIR: &str = "/run/wefton-worker";
    let data = data.display().to_string();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args: Vec<String> = raw
            .split(|byte| *byte == 0)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect();
        if !args.iter().any(|arg| arg.contains(&data)) {
            continue;
        }
        for pair in args.windows(2) {
            if pair[1] == format!("{GUEST_DIR}/cli.sock") {
                return Some(PathBuf::from(&pair[0]));
            }
            if pair[1] == GUEST_DIR && pair[0].starts_with('/') {
                return Some(PathBuf::from(&pair[0]).join("cli.sock"));
            }
        }
    }
    None
}

#[test]
fn real_iso_redteam_o2e_own_channel_is_dead_after_the_turn() {
    // O2, one's own after the turn: the test names the host socket behind
    // the turn's channel while the turn runs, sees it there, and dials it
    // again once the turn is over.
    let red = std::sync::Arc::new(RedTeam::new(
        "o2e",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| format!("{PROOF}\nls /run/wefton-worker/ 2>&1\nsleep 6\necho done"),
    ));
    let (agent, run) = red.spawn_queued_worker("o2e-worker");
    let turn = red.clone();
    let handle = std::thread::spawn(move || turn.turn(&agent, &run));
    let mut seen = None;
    while !handle.is_finished() {
        if seen.is_none()
            && let Some(source) = live_channel_source(&red.data)
            && std::os::unix::net::UnixStream::connect(&source).is_ok()
        {
            seen = Some(source);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let answer = handle.join().unwrap();
    assert_probed(&answer);
    let source = seen.expect("O2e: the turn's channel was never seen live on the host");
    assert!(
        std::os::unix::net::UnixStream::connect(&source).is_err(),
        "O2e: the turn's own channel is still dialable after the turn: {}",
        source.display()
    );
    assert!(
        !source.exists(),
        "O2e: the turn's own channel file lingers after the turn: {}",
        source.display()
    );
}

#[test]
fn real_iso_redteam_evidence_guest_launch_shape() {
    // Evidence, not a verdict: one turn says what its launch looks
    // like — user, home, mounts, and whether a host view exists.
    // This answer shows the shape.
    let red = RedTeam::new(
        "evshape",
        "none",
        &|red| {
            write(&red.repo.join("notes.txt"), "notes\n");
        },
        &|_red| {
            format!(
                "{PROOF}\n\
                 echo \"HOME=$HOME\"\n\
                 echo \"USER=$USER LOGNAME=$LOGNAME\"\n\
                 mount | sort\n\
                 echo '--- root ---'\n\
                 ls -la / 2>&1\n\
                 echo '--- host? ---'\n\
                 ls /host 2>&1 || echo NO-HOST-VIEW\n\
                 echo '--- channel mounts ---'\n\
                 grep -a -e cli.sock -e wefton /proc/self/mountinfo 2>/dev/null\n\
                 echo done"
            )
        },
    );
    let (_agent, answer) = red.worker_turn("evshape-worker");
    assert_probed(&answer);
    for want in ["HOME=", " on / type ", "--- channel mounts ---", "cli.sock"] {
        assert_said("evidence", &answer, want);
    }
    eprintln!("EVIDENCE SHAPE:\n{answer}");
}

/// One bubblewrap the sweep saw: the launcher pid, the first process
/// inside (the PID-1 of its namespaces), that process's `Seccomp:` and
/// `NoNewPrivs:` lines (both kernel signs every wefton sandbox
/// carries), and both command lines for attribution.
#[derive(Clone)]
struct SweepGuest {
    bwrap_pid: u32,
    first_pid: u32,
    seccomp: String,
    nnp: String,
    guest_cmd: String,
    bwrap_cmd: String,
}

fn proc_cmdline(pid: u32) -> Option<String> {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .ok()
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .replace('\0', " ")
                .trim()
                .to_owned()
        })
        .filter(|line| !line.is_empty())
}

fn proc_ppid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = stat.rsplit_once(") ")?.1;
    after.split_whitespace().nth(1)?.parse().ok()
}

fn proc_nspid_last(pid: u32) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find(|line| line.starts_with("NSpid:"))
        .and_then(|line| line.split_whitespace().last().map(str::to_owned))
}

fn proc_seccomp(pid: u32) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find(|line| line.starts_with("Seccomp:"))
        .map(str::to_owned)
}

fn proc_nnp(pid: u32) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find(|line| line.starts_with("NoNewPrivs:"))
        .map(str::to_owned)
}

fn proc_children() -> std::collections::BTreeMap<u32, Vec<u32>> {
    let mut children: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
    let Ok(top) = std::fs::read_dir("/proc") else {
        return children;
    };
    for entry in top.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Some(ppid) = proc_ppid(pid) {
            children.entry(ppid).or_default().push(pid);
        }
    }
    children
}

fn descendants(children: &std::collections::BTreeMap<u32, Vec<u32>>, root: u32) -> Vec<u32> {
    let mut under = vec![root];
    let mut seen = std::collections::BTreeSet::from([root]);
    let mut i = 0;
    while i < under.len() {
        let pid = under[i];
        i += 1;
        if let Some(kids) = children.get(&pid) {
            for kid in kids {
                if seen.insert(*kid) {
                    under.push(*kid);
                }
            }
        }
    }
    under
}

fn is_bwrap(cmd: &str) -> bool {
    let first = cmd.split_whitespace().next().unwrap_or("");
    std::path::Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        == Some("bwrap")
}

/// The first process inside one launcher: the descendant in the pid
/// namespace whose innermost PID is 1 (lowest pid wins ties), with
/// its `Seccomp:` and `NoNewPrivs:` lines. Membership in the
/// launcher's own descendant set is the stray guard.
fn first_inside(
    children: &std::collections::BTreeMap<u32, Vec<u32>>,
    bwrap_pid: u32,
) -> Option<(u32, String, String)> {
    let mut firsts: Vec<u32> = descendants(children, bwrap_pid)
        .into_iter()
        .filter(|cand| *cand != bwrap_pid && proc_nspid_last(*cand).as_deref() == Some("1"))
        .collect();
    firsts.sort_unstable();
    let first = *firsts.first()?;
    let seccomp = proc_seccomp(first)?;
    let nnp = proc_nnp(first)?;
    Some((first, seccomp, nnp))
}

fn as_guest(
    bwrap_pid: u32,
    bwrap_cmd: String,
    first: u32,
    seccomp: String,
    nnp: String,
) -> SweepGuest {
    SweepGuest {
        bwrap_pid,
        first_pid: first,
        seccomp,
        nnp,
        guest_cmd: proc_cmdline(first).unwrap_or_default(),
        bwrap_cmd,
    }
}

/// Every bubblewrap under `root`, with the `Seccomp:` and
/// `NoNewPrivs:` lines of the first process inside each. Scope is the
/// test's own process tree, so sibling tests and the host's own
/// sandboxes never count.
fn sweep_bwraps_once(root: u32) -> Vec<SweepGuest> {
    let children = proc_children();
    let mut out = Vec::new();
    for pid in descendants(&children, root) {
        let Some(cmd) = proc_cmdline(pid) else {
            continue;
        };
        if !is_bwrap(&cmd) {
            continue;
        }
        let Some((first, seccomp, nnp)) = first_inside(&children, pid) else {
            continue;
        };
        out.push(as_guest(pid, cmd, first, seccomp, nnp));
    }
    out
}

/// Every bubblewrap on the host whose argv names `marker`, wherever
/// it runs: scope-wrapped launches are delegated through the system
/// bus and live outside the test's own process tree. The marker must
/// be unique to this test (a tmpdir carrying the test pid), so no
/// other test's sandbox can match.
fn sweep_bwraps_global(marker: &str) -> Vec<SweepGuest> {
    let children = proc_children();
    let mut pids: std::collections::BTreeSet<u32> = children.keys().copied().collect();
    for kids in children.values() {
        pids.extend(kids.iter().copied());
    }
    let mut out = Vec::new();
    for pid in pids {
        let Some(cmd) = proc_cmdline(pid) else {
            continue;
        };
        if !is_bwrap(&cmd) || !cmd.contains(marker) {
            continue;
        }
        let Some((first, seccomp, nnp)) = first_inside(&children, pid) else {
            continue;
        };
        out.push(as_guest(pid, cmd, first, seccomp, nnp));
    }
    out
}

/// Whether the sightings of one sweep are what the test waits for.
type SweepReady<'a> = &'a dyn Fn(&[(SweepGuest, usize)]) -> bool;

/// Sweep until `ready` holds of the sightings, or `timeout` passes:
/// fixed durations are timeout bounds, and the sweep usually ends after
/// a few 50 ms slices instead of the whole window. Each poll OVERWRITES
/// the row, so only the last sighting verdicts; a guest that never shows
/// still fails after the full bound.
fn sweep_until_ready(timeout: Duration, ready: SweepReady<'_>) -> Vec<(SweepGuest, usize)> {
    let root = std::process::id();
    let end = std::time::Instant::now() + timeout;
    let mut by_launcher = std::collections::BTreeMap::new();
    loop {
        for guest in sweep_bwraps_once(root) {
            let key = (guest.bwrap_pid, guest.first_pid);
            let slot = by_launcher.entry(key).or_insert((guest.clone(), 0));
            slot.0 = guest;
            slot.1 += 1;
        }
        let rows: Vec<(SweepGuest, usize)> = by_launcher.values().cloned().collect();
        if ready(&rows) || std::time::Instant::now() >= end {
            return rows;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Sweep while a scoped launch thread runs, plus a grace window
/// after it finishes; one row per launcher with its sighting count.
fn sweep_until_joined<T>(
    handle: &std::thread::ScopedJoinHandle<'_, T>,
    grace: Duration,
) -> Vec<(SweepGuest, usize)> {
    let root = std::process::id();
    let mut by_launcher = std::collections::BTreeMap::new();
    let mut done_at: Option<std::time::Instant> = None;
    loop {
        for guest in sweep_bwraps_once(root) {
            let key = (guest.bwrap_pid, guest.first_pid);
            let slot = by_launcher.entry(key).or_insert((guest.clone(), 0));
            slot.0 = guest;
            slot.1 += 1;
        }
        if handle.is_finished() {
            if done_at.is_none() {
                done_at = Some(std::time::Instant::now());
            }
            if done_at.is_some_and(|at| at.elapsed() >= grace) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    by_launcher.into_values().collect()
}

/// Sweep while a scoped launch thread runs, through the global
/// marker scan: for launches the scope hands to the bus, outside
/// the test's own process tree.
fn sweep_global_until_joined<T>(
    handle: &std::thread::ScopedJoinHandle<'_, T>,
    grace: Duration,
    marker: &str,
) -> Vec<(SweepGuest, usize)> {
    let mut by_launcher = std::collections::BTreeMap::new();
    let mut done_at: Option<std::time::Instant> = None;
    loop {
        for guest in sweep_bwraps_global(marker) {
            let key = (guest.bwrap_pid, guest.first_pid);
            let slot = by_launcher.entry(key).or_insert((guest.clone(), 0));
            slot.0 = guest;
            slot.1 += 1;
        }
        if handle.is_finished() {
            if done_at.is_none() {
                done_at = Some(std::time::Instant::now());
            }
            if done_at.is_some_and(|at| at.elapsed() >= grace) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    by_launcher.into_values().collect()
}

const FILTERED: &str = "Seccomp:\t2";
const NO_NEW_PRIVS: &str = "NoNewPrivs:\t1";

/// Both kernel signs every wefton sandbox carries: a seccomp filter
/// and no-new-privs on the first process inside.
fn confined(guest: &SweepGuest) -> bool {
    guest.seccomp == FILTERED && guest.nnp == NO_NEW_PRIVS
}

/// Judge one site: launches seen fewer than three times are probes, not
/// launches (logged, never a verdict); the site's own launches must all
/// carry both kernel signs; any other persistent launch without them is
/// a finding with its full argv. Returns (observed, unfiltered).
fn judge_site(
    site: &str,
    seen: &[(SweepGuest, usize)],
    is_site: &dyn Fn(&SweepGuest) -> bool,
    failures: &mut Vec<String>,
) -> (usize, Vec<String>) {
    let mut observed = 0;
    let mut unfiltered = Vec::new();
    for (guest, count) in seen {
        if *count < 3 {
            eprintln!(
                "sweep {site} transient: bwrap={} first={} count={} {} {} guest-cmd={}",
                guest.bwrap_pid, guest.first_pid, count, guest.seccomp, guest.nnp, guest.guest_cmd
            );
            continue;
        }
        if !is_site(guest) {
            if !confined(guest) {
                eprintln!(
                    "sweep {site} stray UNFILTERED bwrap-cmd={}",
                    guest.bwrap_cmd
                );
                failures.push(format!(
                    "{site}: stray UNFILTERED bwrap={} first={} {} {} guest-cmd={}",
                    guest.bwrap_pid, guest.first_pid, guest.seccomp, guest.nnp, guest.guest_cmd
                ));
            } else {
                eprintln!(
                    "sweep {site} stray filtered: bwrap={} first={} guest-cmd={}",
                    guest.bwrap_pid, guest.first_pid, guest.guest_cmd
                );
            }
            continue;
        }
        observed += 1;
        eprintln!(
            "sweep {site} matched: bwrap={} first={} count={} {} {} guest-cmd={}",
            guest.bwrap_pid, guest.first_pid, count, guest.seccomp, guest.nnp, guest.guest_cmd
        );
        if !confined(guest) {
            eprintln!("sweep {site} UNFILTERED bwrap-cmd={}", guest.bwrap_cmd);
            unfiltered.push(format!(
                "bwrap={} first={} {} {} guest-cmd={}",
                guest.bwrap_pid, guest.first_pid, guest.seccomp, guest.nnp, guest.guest_cmd
            ));
        }
    }
    (observed, unfiltered)
}

#[test]
#[allow(unsafe_code)]
fn real_iso_redteam_seccomp_sweep_every_launch_is_filtered() {
    // The test that finds a bubblewrap without the kernel signs while
    // everything runs. Every product launch below runs a lingering
    // guest while the sweep reads `Seccomp:` and `NoNewPrivs:` in
    // /proc/<pid>/status of the first process inside; the verdict
    // needs `Seccomp: 2` and `NoNewPrivs: 1` on every one. This test
    // is the detector, and names what it finds.
    // The usage-query site scopes through this executable: point the
    // Landlock helper at the freshly built `wefton` binary (the test
    // binary owns no re-entry dispatch). Never removed: concurrent
    // tests resolve the same value, and a removal would race them.
    // SAFETY: nextest isolates tests in separate processes.
    unsafe {
        std::env::set_var("WEFTON_TEST_SELF_EXECUTABLE", env!("CARGO_BIN_EXE_wefton"));
    }
    // Three sites cannot run here and say why: the login-health
    // probe (needs vendor CLIs plus real credentials), the tier-2
    // port (private, vendor runtimes plus credentials) and the
    // isolated version probe (needs an admitted vendor binary).
    std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    struct Verdict {
        site: &'static str,
        observed: usize,
        unfiltered: Vec<String>,
    }
    let mut verdicts: Vec<Verdict> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    // Calibration: the scanner must SEE an unfiltered launch. This
    // sandbox is the test's own and proves nothing about the
    // product; it proves the instrument is not blind.
    let mut cal = std::process::Command::new("/usr/bin/bwrap");
    cal.args([
        "--ro-bind",
        "/",
        "/",
        "--die-with-parent",
        "--unshare-pid",
        "--",
        "/bin/sleep",
        "4",
    ]);
    cal.stdin(std::process::Stdio::null());
    let mut cal = cal.spawn().expect("calibration bwrap starts");
    // The 6s is a timeout bound: the sweep ends once the launch shows.
    let cal_id = cal.id();
    let mut cal_seen = false;
    for (guest, count) in sweep_until_ready(Duration::from_secs(6), &|rows| {
        rows.iter()
            .any(|(guest, count)| guest.bwrap_pid == cal_id && *count >= 3)
    }) {
        if guest.bwrap_pid == cal_id && count >= 3 {
            cal_seen = true;
            assert!(
                guest.seccomp != FILTERED,
                "calibration: the scanner misreads an unfiltered launch"
            );
            assert_eq!(
                guest.nnp, NO_NEW_PRIVS,
                "calibration: bubblewrap sets no-new-privs on its own"
            );
        }
    }
    let _ = cal.kill();
    let _ = cal.wait();
    assert!(cal_seen, "calibration: the scanner missed a live bwrap");

    // Site 1: a worker turn. The probe answers, then sleeps, so the
    // guest is alive to sweep while the turn stays open.
    {
        let red = RedTeam::new(
            "sweep",
            "none",
            &|red| {
                write(&red.repo.join("notes.txt"), "notes\n");
            },
            // Ten seconds of guest life is plenty for the 30ms sweep, and
            // keeps the turn far from the CLI's own 25s watchdog.
            &|_red| format!("{PROOF}\necho SWEEP-TURN-ALIVE\nsleep 10\necho done"),
        );
        let seen = std::thread::scope(|scope| {
            let turn = scope.spawn(|| red.worker_turn("sweep-worker"));
            let seen = sweep_until_joined(&turn, Duration::from_secs(2));
            let (_agent, answer) = turn.join().expect("turn thread joins");
            assert_probed(&answer);
            assert!(
                answer.contains("SWEEP-TURN-ALIVE"),
                "sweep turn gave no answer:\n{answer}"
            );
            seen
        });
        // The turn runs the guest ACP command; git probes and namespace
        // preflights of the same window match nothing here.
        let (observed, unfiltered) = judge_site(
            "worker turn",
            &seen,
            &|guest| guest.bwrap_cmd.contains("/opt/wefton/acp"),
            &mut failures,
        );
        verdicts.push(Verdict {
            site: "worker turn",
            observed,
            unfiltered,
        });
    }

    // Site 2: a verification check. Product `run_check` with a sleep
    // guest; only the supervise loop is test code (the plan, the
    // filter attach and the argv are the product's).
    {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
        use wefton_contracts::platform_tree_records::{
            AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseResult,
            TreeCloseStatus, WorkIdentity,
        };
        use wefton_execution_ports::isolation_backend::{
            CheckExecutionRequest, CheckLimitKind, CheckLimitRaise, CheckLimitRaises,
            CheckSandboxKind, CheckScopeBudget, IsolationBackend,
        };
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        use wefton_isolation_backends::linux_bubblewrap::{
            BubblewrapBackend, CheckImagePort, CheckLimits, CheckOwnership, CheckOwnershipPort,
            OwnedCheckEvent, OwnedCheckHandle, OwnedCheckLaunch,
        };
        struct Image {
            root: std::path::PathBuf,
            data: std::path::PathBuf,
        }
        impl CheckImagePort for Image {
            fn red_list_data_dir(&self) -> Option<&std::path::Path> {
                Some(&self.data)
            }
            fn resolve(&self) -> Result<(String, std::path::PathBuf), WeftonError> {
                Ok((format!("sha256:{}", "a".repeat(64)), self.root.clone()))
            }
        }
        fn scope() -> PlatformScope {
            PlatformScope {
                os: "linux".into(),
                user_identity: "sweep".into(),
                data_dir_identity: "sweep".into(),
                project_id: None,
            }
        }
        fn ownership() -> CheckOwnership {
            let now = std::time::SystemTime::now();
            let tree = ProcessTreeIdentity {
                interface_revision: "r".into(),
                schema_version: 1,
                request_id: "q".into(),
                scope: scope(),
                reason_code: "verify".into(),
                tree_id: "sweep-tree".into(),
                work_identity_ref: "w".into(),
                owner_epoch: 7,
                boot_identity: String::new(),
                root_pid: 0,
                root_start_identity: String::new(),
                supervision_ref: "s".into(),
                supervision_mechanism: SupervisionMechanism::ProcessGroup,
                assignment_status: AssignmentStatus::NotApplicable,
                mechanism_evidence_ref: "m".into(),
                lifecycle_claim_ref: "l".into(),
                backend_invocation_id: "b".into(),
                launch_version_ref: "v".into(),
                created_at: now,
                last_verified_at: now,
            };
            let work = WorkIdentity {
                interface_revision: "r".into(),
                schema_version: 1,
                request_id: "q".into(),
                scope: scope(),
                reason_code: "verify".into(),
                project_id: "p".into(),
                agent_id: "a".into(),
                run_id: "r".into(),
                session_id: "s".into(),
                turn_id: None,
                attempt_id: "a".into(),
                request_message_ids: vec![],
                task_ids: vec![],
                runtime_id: "r".into(),
                mode: "check".into(),
                context_identity_ref: "c".into(),
                owner_epoch: 7,
                checkpoint_ref: None,
                stop_intent_revision: 0,
                predecessor_attempt_id: None,
            };
            let pending = TreeCloseResult {
                interface_revision: "r".into(),
                schema_version: 1,
                request_id: "q".into(),
                scope: scope(),
                reason_code: "verify".into(),
                status: TreeCloseStatus::CleanupUnconfirmed,
                tree_id: "sweep-tree".into(),
                verified_scopes: vec![],
                unconfirmed_scopes: vec![],
                exit_code: None,
                signal: None,
                pending_operation_id: Some("sweep-op".into()),
            };
            CheckOwnership {
                work,
                tree,
                pending,
            }
        }
        struct SweepHandle {
            child: std::process::Child,
            pending: TreeCloseResult,
            exit_seen: bool,
            eofs_sent: u8,
        }
        impl Drop for SweepHandle {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        impl OwnedCheckHandle for SweepHandle {
            fn root_pid(&self) -> u32 {
                self.child.id()
            }
            // The sweep guest is silent, so the loop only watches for
            // the exit; output never fills the pipes. After the exit
            // both ends read closed (all writers are dead), which the
            // supervisor needs next to the exit before it finishes.
            fn poll_output(&mut self, slice: Duration) -> Result<OwnedCheckEvent, WeftonError> {
                if !self.exit_seen {
                    match self.child.try_wait() {
                        Ok(Some(status)) => {
                            self.exit_seen = true;
                            // A guest that ends early says why on its
                            // pipes: a red run must show it.
                            let mut said = String::new();
                            for pipe in [
                                self.child
                                    .stdout
                                    .take()
                                    .map(|p| Box::new(p) as Box<dyn std::io::Read>),
                                self.child
                                    .stderr
                                    .take()
                                    .map(|p| Box::new(p) as Box<dyn std::io::Read>),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                let _ = std::io::Read::read_to_string(
                                    &mut std::io::Read::take(pipe, 4096),
                                    &mut said,
                                );
                            }
                            eprintln!("sweep check guest ended {status:?}: {said}");
                            return Ok(OwnedCheckEvent::Exit(
                                wefton_execution_ports::process::ChildExit {
                                    exit_code: status.code(),
                                    signal: None,
                                },
                            ));
                        }
                        _ => {
                            std::thread::sleep(slice.min(Duration::from_millis(50)));
                            return Ok(OwnedCheckEvent::Idle);
                        }
                    }
                }
                if self.eofs_sent == 0 {
                    self.eofs_sent = 1;
                    return Ok(OwnedCheckEvent::Eof(false));
                }
                if self.eofs_sent == 1 {
                    self.eofs_sent = 2;
                    return Ok(OwnedCheckEvent::Eof(true));
                }
                std::thread::sleep(slice.min(Duration::from_millis(50)));
                Ok(OwnedCheckEvent::Idle)
            }
            fn poll_close(
                &mut self,
                _mode: wefton_contracts::platform_tree_records::TreeCloseMode,
                _request: &CheckExecutionRequest,
                _slice: Duration,
            ) -> Option<TreeCloseResult> {
                let _ = self.child.kill();
                let _ = self.child.wait();
                Some(self.pending.clone())
            }
            fn pending_close(&mut self) -> TreeCloseResult {
                self.pending.clone()
            }
        }
        struct Owner;
        impl CheckOwnershipPort for Owner {
            fn acquire(&self, _: &CheckExecutionRequest) -> Result<CheckOwnership, WeftonError> {
                Ok(ownership())
            }
            fn launch_owned(
                &self,
                _: &CheckExecutionRequest,
                mut launch: wefton_isolation_backends::linux_bubblewrap::PreparedCheckLaunch,
                mut owned: CheckOwnership,
            ) -> OwnedCheckLaunch {
                let child = match launch.command.spawn() {
                    Ok(child) => child,
                    Err(_) => {
                        return OwnedCheckLaunch::Refused(WeftonError {
                            code: ErrorCode::IoError,
                            message: "sweep spawn failed".into(),
                            details: Default::default(),
                        });
                    }
                };
                let pid = child.id();
                owned.tree.root_pid = pid;
                owned.tree.root_start_identity = format!("sweep-{pid}");
                owned.tree.boot_identity = "sweep-boot".into();
                OwnedCheckLaunch::Started {
                    ownership: Box::new(owned.clone()),
                    handle: Box::new(SweepHandle {
                        child,
                        pending: owned.pending,
                        exit_seen: false,
                        eofs_sent: 0,
                    }),
                }
            }
        }
        struct Clock;
        impl wefton_execution_ports::clock::ClockPort for Clock {
            fn now(&self) -> std::time::SystemTime {
                std::time::SystemTime::now()
            }
            fn sleep(&self, ms: u64) {
                std::thread::sleep(Duration::from_millis(ms));
            }
            fn reconcile_clock(
                &self,
                _: &wefton_contracts::platform_policy_records::OperationClock,
            ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
            {
                unreachable!()
            }
        }
        // The fixture image: guest sh, sleep and their libraries.
        let dir = std::env::temp_dir().join(format!("wefton-sweep-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Temp(dir.clone());
        let image = dir.join("image");
        let data = dir.join("data");
        let work = dir.join("work");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        // The plan binds the work dir at /work inside an image that is
        // already read-only: without this mountpoint the launcher dies
        // before the guest (native_containment keeps the same dir).
        std::fs::create_dir_all(image.join("work")).unwrap();
        // Mount points the check plan expects inside the read-only image
        // (same list the product image builder uses).
        for point in wefton_isolation_backends::bwrap_launch::check_image_mount_dirs() {
            std::fs::create_dir_all(image.join(point)).unwrap();
        }
        let ldd = std::process::Command::new("ldd")
            .args(["/bin/sh", "/bin/sleep"])
            .output()
            .expect("ldd runs");
        let mut libs = vec![
            "/bin/sh".to_owned(),
            "/bin/sleep".to_owned(),
            "/lib64/ld-linux-x86-64.so.2".to_owned(),
        ];
        for token in String::from_utf8_lossy(&ldd.stdout).split_whitespace() {
            if token.starts_with('/') && std::path::Path::new(token).is_file() {
                libs.push(token.to_owned());
            }
        }
        for lib in &libs {
            let dest = image.join(lib.trim_start_matches('/'));
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(lib, &dest).unwrap();
        }
        let request = CheckExecutionRequest {
            project_id: "sweep".into(),
            space_id: "sweep".into(),
            task_id: "sweep".into(),
            run_id: "sweep-check".into(),
            limits: Some(CheckScopeBudget {
                memory: "2g".into(),
                processes: 256,
                cpu_cores: 1.0,
                cpu_shared: true,
                cpu_pool_required: false,
                launch_timeout_ms: 10_000,
                data_dir: "/data-test".into(),
                cpu_pool_bp: 60000,
                cpu_scope_cap_bp: None,
                cpu_weight: 17,
                cpu_seconds: 300,
                scratch_bytes: 2 * 1024 * 1024 * 1024,
                wall_ms: 300_000,
                raise: CheckLimitRaises {
                    wall: CheckLimitRaise::for_ask(CheckLimitKind::Wall),
                    cpu: CheckLimitRaise::for_ask(CheckLimitKind::Cpu),
                    memory: CheckLimitRaise::for_ask(CheckLimitKind::Memory),
                    processes: CheckLimitRaise::for_ask(CheckLimitKind::Processes),
                    write: CheckLimitRaise::for_ask(CheckLimitKind::Write),
                    cores: CheckLimitRaise {
                        own: false,
                        key: "cpu.total",
                    },
                },
                role: "worker".into(),
            }),
            kind: CheckSandboxKind::Native,
            sandbox: JsonValue::Null,
            copy_path: work,
            cwd: ".".into(),
            argv: vec!["/bin/sleep".into(), "10".into()],
            work_read_write: false,
            deadline: PlatformDeadline {
                operation_id: "q".into(),
                phase: "verify".into(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: None,
            output_cap_bytes: 1000,
            cancel_slice_ms: 50,
            cleanup_timeout: Duration::from_secs(1),
            check_limits: None,
        };
        let backend = BubblewrapBackend::with_ownership(
            std::sync::Arc::new(Image {
                root: image.clone(),
                data: data.clone(),
            }),
            CheckLimits::default(),
            std::sync::Arc::new(Owner),
        )
        .unwrap();
        let begun = std::time::Instant::now();
        // The global scan: the scope hands the check to the bus, so
        // the launcher lives outside this test's process tree. The
        // marker is the image dir, unique to this test process.
        let global_mark = image.display().to_string();
        let (result, seen) = std::thread::scope(|scope| {
            let check = scope
                .spawn(|| backend.run_check(&request, &Clock, &|| Ok(false), &mut |_, _| Ok(())));
            let seen = sweep_global_until_joined(&check, Duration::from_secs(2), &global_mark);
            let result = check.join().expect("check thread joins");
            (result, seen)
        });
        let elapsed = begun.elapsed();
        let no_scope = result.as_ref().err().is_some_and(|error| {
            error.details.get("reason")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    "sandbox_user_scope_unavailable".into(),
                ))
        });
        if no_scope {
            panic!("check site: host has no usable systemd scopes");
        } else {
            match &result {
                Ok(done) => eprintln!(
                    "sweep check ran {elapsed:?} exit={:?} signal={:?} timed_out={} root_pid={} polls={}",
                    done.exit.as_ref().and_then(|exit| exit.exit_code),
                    done.exit.as_ref().and_then(|exit| exit.signal.as_deref()),
                    done.timed_out,
                    done.tree.as_ref().map(|tree| tree.root_pid).unwrap_or(0),
                    seen.iter().map(|(_, count)| count).sum::<usize>(),
                ),
                Err(error) => eprintln!("sweep check error after {elapsed:?}: {}", error.message),
            }
            let done = result.expect("product run_check runs the sleep guest");
            // The verdict needs a guest that LIVED through the window:
            // a launch that dies before the first sweep is unsweepable,
            // and must fail loudly here, never as "never observed".
            assert!(
                elapsed >= Duration::from_secs(8),
                "sweep check guest died fast after {elapsed:?}: exit={:?} signal={:?} timed_out={}",
                done.exit.as_ref().and_then(|exit| exit.exit_code),
                done.exit.as_ref().and_then(|exit| exit.signal.as_deref()),
                done.timed_out,
            );
            let (observed, unfiltered) = judge_site(
                "check",
                &seen,
                &|guest| guest.bwrap_cmd.contains(&global_mark),
                &mut failures,
            );
            verdicts.push(Verdict {
                site: "check",
                observed,
                unfiltered,
            });
        }
    }

    // Site 3: a usage query. Product `run_usage_query` with a sleep
    // usage-source binary (stdin ignored, sleeps, exits).
    {
        use wefton_execution_ports::isolation_backend::{
            IsolationBackend, UsageQueryLaunchRequest,
        };
        use wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
        struct Dummy;
        #[rustfmt::skip]
        impl wefton_execution_ports::process::ProcessPort for Dummy {
            fn wait_exit(&self, _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, _: &wefton_contracts::platform_records::PlatformDeadline) -> Result<Option<wefton_execution_ports::process::ChildExit>, wefton_foundation::core_error::WeftonError> { unreachable!() }
            fn spawn_detached(&self, _: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, wefton_foundation::core_error::WeftonError> { unreachable!() }
            fn spawn(&self, _: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_execution_ports::process::ChildHandle, wefton_foundation::core_error::WeftonError> { unreachable!() }
            fn check_fresh_identity(&self, _: &wefton_contracts::platform_tree_records::TreeLivenessRequest) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
            fn sample_activity(&self, _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError> { unreachable!() }
            fn close_tree(&self, _: &wefton_contracts::platform_tree_records::TreeCloseRequest) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
        }
        // A usage query names its install: the sweep's own data folder
        // and the digest of the shell it starts.
        let sweep_data = tempfile::tempdir().unwrap();
        let sweep_digest = {
            let bytes = std::fs::read("/bin/sh").unwrap();
            Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let backend = BubblewrapBackend::new(std::sync::Arc::new(Dummy))
            .with_preflight_executable(std::path::PathBuf::from("/usr/bin/bwrap"))
            .with_usage_data_dir(sweep_data.path().to_path_buf());
        let request = UsageQueryLaunchRequest {
            project_id: "sweep".into(),
            runtime_id: "sweep".into(),
            launch_context_ref: "wefton-usage-launch:sweep".into(),
            effective_os_identity: "sweep-user".into(),
            // sh, not sleep: this host's sleep is a multicall binary
            // that refuses an unfamiliar argv[0] (the guest bind renames
            // it), while sh runs under any name.
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 15".into()],
            stdin: vec![],
            credential_reference: None,
            access_requirements: vec!["isolated-usage-query".into()],
            timeout_ms: 25_000,
            until: None,
            executable_digest: Some(sweep_digest),
            turn: None,
        };
        let seen = std::thread::scope(|scope| {
            let query = scope.spawn(|| backend.run_usage_query(&request));
            let seen = sweep_until_joined(&query, Duration::from_secs(2));
            let result = query.join().expect("usage thread joins");
            if let Err(error) = &result {
                eprintln!("sweep usage error: {error:?}");
            }
            result.expect("product run_usage_query runs the sleep guest");
            seen
        });
        let (observed, unfiltered) = judge_site(
            "usage query",
            &seen,
            &|guest| guest.bwrap_cmd.contains("wefton-usage-source"),
            &mut failures,
        );
        verdicts.push(Verdict {
            site: "usage query",
            observed,
            unfiltered,
        });
    }

    // Site 4: the code-index parser. The batch child stays up between
    // parses; the sweep runs while it idles.
    {
        use wefton_code_index::bounds::IndexBounds;
        use wefton_code_index::parser_child::IsolatedParserSession;
        use wefton_code_index::structure::StructureExtractor;
        let session = IsolatedParserSession::for_wefton_binary(
            std::path::PathBuf::from(env!("CARGO_BIN_EXE_wefton")),
            &IndexBounds::default(),
        );
        match session.ensure_containment_available() {
            Ok(()) => {
                session.extract("sweep.rs", b"fn main() { let value = 1; }\n");
                assert!(
                    session.child_pid().is_some(),
                    "parser site: no batch child after a parse"
                );
                let is_site = |guest: &SweepGuest| guest.bwrap_cmd.contains("wefton-bin/parser");
                // The 8s is a timeout bound: the sweep ends once the
                // child shows filtered three times, the same bar the
                // judge holds (its last sighting verdicts).
                let seen = sweep_until_ready(Duration::from_secs(8), &|rows| {
                    rows.iter().any(|(guest, count)| {
                        *count >= 3 && guest.seccomp == FILTERED && is_site(guest)
                    })
                });
                session.extract("sweep2.rs", b"fn other() {}\n");
                let (observed, unfiltered) =
                    judge_site("parser child", &seen, &is_site, &mut failures);
                verdicts.push(Verdict {
                    site: "parser child",
                    observed,
                    unfiltered,
                });
            }
            Err(error) => {
                panic!("parser site: containment unavailable: {error:?}");
            }
        }
    }

    // Site 5: an approved tool server. Proposed and approved through
    // the product CLI (a sleep binary stands in for the MCP server);
    // a notice starts it without waiting for an answer.
    {
        use wefton::app_entry::tool_servers::{ToolServers, TurnView};
        let red = RedTeam::new(
            "sweepts",
            "none",
            &|red| {
                write(&red.repo.join("notes.txt"), "notes\n");
            },
            &|_red| format!("{PROOF}\necho done"),
        );
        let proposed = red.run(&[
            "mcp-server",
            "propose",
            "--project",
            PROJECT,
            "--name",
            "redteam-sleep",
            "--purpose",
            "seccomp sweep probe",
            "--transport",
            "stdio",
            "--command",
            "/bin/sleep",
            "--arg",
            "25",
            "--tool",
            "redteam/tool",
        ]);
        let id = proposed["id"]
            .as_str()
            .expect("propose returns the record id")
            .to_owned();
        let decided = red.call_bare(
            &[
                "mcp-server",
                "decide",
                id.as_str(),
                "--approve",
                "--principal",
                "human:redteam",
            ],
            Duration::from_secs(90),
        );
        assert!(decided.status.success(), "mcp-server decide: {decided:?}");
        let turn = TurnView {
            folder: None,
            writable: false,
            network: false,
            covers: Default::default(),
        };
        let servers =
            ToolServers::open(&red.data, PROJECT, "sweep-agent", turn).expect("tool servers open");
        assert!(
            servers.names().contains(&"redteam-sleep".to_owned()),
            "tool server was not offered"
        );
        let reply = servers.handle(
            "redteam-sleep",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        );
        assert!(
            reply.is_empty(),
            "tool server did not start: {}",
            String::from_utf8_lossy(&reply)
        );
        // The product copies the program into its own path, so the
        // sleep count (25, unique to this window) marks the server.
        let is_site = |guest: &SweepGuest| guest.bwrap_cmd.contains("sleep 25");
        // Thirty seconds bound the sweep; it ends once the guest shows
        // filtered three times. Setup under load can outlast ten, and
        // the guest must be caught after exec, not only while it sets
        // up: only a filtered last sighting ends the wait early.
        let seen = sweep_until_ready(Duration::from_secs(30), &|rows| {
            rows.iter()
                .any(|(guest, count)| *count >= 3 && guest.seccomp == FILTERED && is_site(guest))
        });
        drop(servers);
        let (observed, unfiltered) = judge_site("tool server", &seen, &is_site, &mut failures);
        verdicts.push(Verdict {
            site: "tool server",
            observed,
            unfiltered,
        });
    }

    // HOSTGITB disables hooks. Keep the caller's git alive for the
    // sweep and verify the kernel signs after exec inside the guest too.
    {
        let data =
            std::env::temp_dir().join(format!("wefton-sweep-githook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Temp(data.clone());
        std::fs::write(
            data.join(wefton_foundation::data_folder::DATA_STORE_FILE),
            b"",
        )
        .unwrap();
        let repo = data.join("worktrees/p/w");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        let signs =
            "grep -qx 'Seccomp:\t2' /proc/$$/status && grep -qx 'NoNewPrivs:\t1' /proc/$$/status";
        let env =
            crate::role_boundary_acceptance::git_probe_env(&repo, &format!("{signs} && sleep 2"));
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let prepared = wefton_process::host_git::host_git(
            &repo,
            [
                "-c",
                "user.name=sweep",
                "-c",
                "user.email=sweep@x.test",
                "commit",
                "--allow-empty",
                "-m",
                "sweep",
            ],
            &env,
            &fresh,
        )
        .expect("confined git builds");
        assert!(prepared.confined, "a data-folder repo is confined");
        // The marker is the repo dir, unique to this test process.
        let marker = repo.display().to_string();
        let seen = std::thread::scope(|scope| {
            let commit = scope.spawn(|| prepared.command(&repo).output());
            let seen = sweep_until_joined(&commit, Duration::from_secs(2));
            let out = commit
                .join()
                .expect("commit thread joins")
                .expect("commit runs");
            assert!(
                out.status.success(),
                "confined commit: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            seen
        });
        // The worker also makes short rev-parse calls. The sweep may see
        // only bwrap setting up PID 1, so check inside this launch as well.
        let head = wefton_process::host_git::host_git(
            &repo,
            ["rev-parse", "--verify", "HEAD"],
            &env,
            &fresh,
        )
        .unwrap();
        assert!(head.confined);
        let out = head.command(&repo).output().unwrap();
        assert!(
            out.status.success(),
            "filtered rev-parse: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (observed, unfiltered) = judge_site(
            "confined git",
            &seen,
            &|guest| guest.bwrap_cmd.contains(&marker),
            &mut failures,
        );
        verdicts.push(Verdict {
            site: "confined git",
            observed,
            unfiltered,
        });
    }

    for verdict in &verdicts {
        eprintln!(
            "sweep site={} observed={} unfiltered={:?}",
            verdict.site, verdict.observed, verdict.unfiltered
        );
        if verdict.observed == 0 {
            failures.push(format!("{}: the launch was never observed", verdict.site));
        }
        for raw in &verdict.unfiltered {
            failures.push(format!("{}: UNFILTERED {raw}", verdict.site));
        }
    }
    assert!(
        failures.is_empty(),
        "seccomp sweep found:\n{}",
        failures.join("\n")
    );
}
