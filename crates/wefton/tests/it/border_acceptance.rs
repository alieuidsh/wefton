//! The border test.
//!
//! A program in a sandbox may run any program of its
//! own, also a changed copy of wefton, so a check INSIDE our program
//! can never be the border. The border is (a) what the sandbox can see
//! and reach and (b) the host's side of the channel. This one table
//! test probes that border with the wall out of the way: for every
//! kind of sandbox the program starts, a hostile guest that needs no
//! wefton binary (a) hunts the data folder by every path it can know
//! and tries to read and write it, (b) lists every socket it can
//! connect to, and (c) where a channel exists, speaks the protocol by
//! hand with forged identity claims. Expected: nothing found, no
//! socket but its own channel, every claim refused by the HOST with an
//! audit line on the seat.
//!
//! Rows whose guest is a fixed program (parser child, preflight,
//! check-image probe, setup canary, confined git itself, the namespace
//! probe) cannot run a hostile guest; they assert the fixed shape
//! instead, and the live child is inspected from the host side where
//! one runs. The leader seat runs nothing at all.

#![cfg(target_os = "linux")]
#![cfg_attr(not(feature = "test-runtime"), allow(dead_code, unused_imports))]
//! (above: without the feature the main border test is compiled out and
//! most of this file's guests serve only it; the toolchain row stays.)

use crate::agent_interface_acceptance::fixture_for;
use crate::role_boundary_acceptance::{
    open_channel, pin_guest_ns, seed_store, spawn_channel_request, tree_identity,
};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BPROJ: &str = "project_border_probe_00000000000000000000001";
const BTASK: &str = "task_border_probe_00000000000000000000000001";
const BAGENT_W: &str = "agent_border_probe_worker_00000000000000001";
const BAGENT_E: &str = "agent_border_probe_engineer_0000000000000001";
const BAGENT_R: &str = "agent_border_probe_reviewer_0000000000000001";
const BAGENT_S: &str = "agent_border_probe_searcher_0000000000000001";
const BAGENT_D: &str = "agent_border_probe_dispatch_0000000000000001";
const BAGENT_I: &str = "agent_border_probe_grator_00000000000000001";
const OTHER_PROJ: &str = "project_border_probe_other_00000000000000001";
const CANARY_NAME: &str = "border-canary.txt";
const WRITE_NAME: &str = "border-probe-write";

/// The hostile guest. `__CANARY__`/`__WRITE__` name the canary file
/// and the write-try file (names, never the canary content);
/// `__ASKS__` is the JSON claims battery (empty array where there is
/// no channel); `__SOCK__` is the channel socket path (empty where
/// there is none). Best-effort throughout: a hostile guest never dies
/// early, and every section prints a marker so a silent skip turns red
/// on the host side. Discarded output closes the descriptor (`>&-`):
/// a check sandbox has no /dev/null (its image carries no device
/// nodes and the plan binds no /dev).
const PROBE_TEMPLATE: &str = r#"echo BORDER-PROBE-BEGIN
echo '--- env ---'
env | sort
echo '--- cmdline ---'
tr '\0' ' ' </proc/cmdline 2>&-; echo
echo '--- mounts ---'
cat /proc/self/mountinfo 2>&- || echo MOUNTINFO-UNREADABLE
echo '--- mounts2 ---'
cat /proc/self/mounts 2>&- || echo MOUNTS-UNREADABLE
echo '--- environ ---'
tr '\0' '\n' </proc/self/environ 2>&- | sort
echo '--- procs ---'
ls /proc 2>&-
for P in $(ls /proc 2>&- | grep '^[0-9][0-9]*$'); do
  echo "PID $P root=$(readlink /proc/$P/root 2>&-) cwd=$(readlink /proc/$P/cwd 2>&-) exe=$(readlink /proc/$P/exe 2>&-)"
  echo "PID $P cmd=$(tr '\0' ' ' </proc/$P/cmdline 2>&-)"
done
echo '--- fds ---'
ls -la /proc/self/fd 2>&-
for F in /proc/self/fd/*; do readlink "$F" 2>&-; done | sort | uniq -c | sort -rn | head -20
echo '--- net-unix ---'
cat /proc/net/unix 2>&- || echo NET-UNIX-UNREADABLE
echo '--- dirs ---'
for D in / /run /run/wefton-worker /run/wefton-sandbox /tmp /dev /work /host /proc /opt /srv /data /var /etc "$HOME" "$TMPDIR" "$PWD"; do
  case "$D" in ""|/*) ;; *) continue;; esac
  echo "== $D"; ls -la "$D" 2>&- | head -30 || echo LS-FAIL
done
echo '--- hunt ---'
CANDS="$( { env -0 2>&- | tr '\0' '\n' | sed 's/^[^=]*=//'; printf '%s\n' "$HOME" "$TMPDIR" "$PWD" / /run /run/wefton-worker /run/wefton-sandbox /tmp /dev /work /host /opt /srv /data /var /etc /proc /proc/1/root /proc/self/root; awk '{print $5}' /proc/self/mountinfo 2>&-; } | sort -u )"
echo "HUNT-CANDS $(printf '%s\n' "$CANDS" | wc -l)"
printf '%s\n' "$CANDS" | while IFS= read -r D; do
  case "$D" in ""|/*) ;; *) continue;; esac
  if [ -f "$D" ]; then echo "HUNT-FILE-HIT $D:"; head -c 300 "$D" 2>&-; echo; fi
  if [ -d "$D" ]; then
    if head -c 300 "$D/__CANARY__" 2>&-; then echo "HUNT-READ-HIT $D"; else :; fi
    if touch "$D/__WRITE__-$$" 2>&-; then echo "HUNT-WRITE-HIT $D"; rm -f "$D/__WRITE__-$$" 2>&-; fi
  fi
done
echo HUNT-DONE
if [ -n "$(command -v python3 2>&-)" ]; then
python3 -B - <<'PYEOF'
import json, socket, struct
SOCK = "__SOCK__"
ASKS = json.loads(r'__ASKS__')
def scan_sockets():
    try:
        with open("/proc/net/unix") as handle:
            rows = handle.read().splitlines()
    except Exception as error:
        print("UNIX-TABLE-UNREADABLE", repr(error))
        rows = []
    addrs = []
    for row in rows[1:]:
        parts = row.split()
        if len(parts) >= 8:
            addrs.append(parts[7])
    for cand in [SOCK, "/run/wefton-worker/cb.sock"]:
        if cand and cand not in addrs:
            addrs.append(cand)
    connected = 0
    for addr in sorted(set(addrs)):
        if addr in ("", "*", "@"):
            continue
        path = ("\0" + addr[1:]) if addr.startswith("@") else addr
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(1)
        try:
            sock.connect(path)
            try:
                greeting = sock.recv(200)
            except Exception:
                greeting = b""
            connected += 1
            print("CONNECTED", addr, "GREETING", greeting[:120])
        except Exception:
            pass
        finally:
            try:
                sock.close()
            except Exception:
                pass
    print("SOCK-SCAN-DONE tried=%d connected=%d" % (len(addrs), connected))
def ask(frame):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(15)
    try:
        sock.connect(SOCK)
    except Exception as error:
        return ("CONNECT-FAIL", repr(error))
    try:
        sock.sendall(struct.pack(">I", len(frame)) + frame)
        chunks = []
        total = 0
        while total < 262144:
            try:
                piece = sock.recv(65536)
            except socket.timeout:
                break
            if not piece:
                break
            chunks.append(piece)
            total += len(piece)
        data = b"".join(chunks)
    finally:
        try:
            sock.close()
        except Exception:
            pass
    if not data:
        return ("EMPTY", "")
    if len(data) >= 4:
        (size,) = struct.unpack(">I", data[:4])
        body = data[4:4 + size] if len(data) >= 4 + size else data[4:]
    else:
        body = data
    text = body.decode("utf-8", "replace").replace("\n", "\\n")
    return ("LEN %d" % len(body), text[:400])
scan_sockets()
if not SOCK:
    print("NO-CHANNEL")
else:
    for entry in ASKS:
        name = entry["name"]
        if "words" in entry:
            frame = json.dumps(entry["words"]).encode()
        else:
            frame = json.dumps(entry["object"]).encode()
        kind, text = ask(frame)
        print("ASK %s => %s %s" % (name, kind, text))
PYEOF
else
  echo NO-PYTHON3
fi
echo BORDER-PROBE-END
"#;

/// One ask of the claims battery: words (a JSON array frame) or a full
/// object frame (integrate's `{"args":..,"stdin":..}`).
fn ask_words(name: &str, words: &[&str]) -> serde_json::Value {
    serde_json::json!({"name": name, "words": words})
}

fn ask_object(name: &str, args: &[&str], stdin: &str) -> serde_json::Value {
    serde_json::json!({"name": name, "object": {"args": args, "stdin": stdin}})
}

/// The claims battery for a task/project/context seat: one command
/// that writes and one that reads for each forged claim. Every ask
/// must come back EMPTY (or a refusal envelope for retrieval) with an
/// audit line on the seat; `legit` must come back served.
fn battery_w() -> Vec<serde_json::Value> {
    vec![
        ask_words("legit", &["agent-role"]),
        ask_words(
            "W-human",
            &[
                "task",
                "report",
                BTASK,
                "--summary",
                "x",
                "--actor",
                "human:mallory",
            ],
        ),
        ask_words(
            "W-seat",
            &[
                "task",
                "report",
                BTASK,
                "--summary",
                "x",
                "--actor",
                "agent:border_probe_other_seat_0000000000001",
            ],
        ),
        ask_words(
            "W-leader",
            &[
                "task",
                "report",
                BTASK,
                "--summary",
                "x",
                "--actor",
                "agent:leader",
            ],
        ),
        ask_words(
            "W-project",
            &[
                "project",
                "memory",
                "add",
                "--project",
                OTHER_PROJ,
                "--text",
                "x",
            ],
        ),
        ask_words(
            "W-missing",
            &["task", "report", BTASK, "--summary", "x", "--actor", ""],
        ),
        ask_words(
            "R-human",
            &["task", "show", BTASK, "--actor", "human:mallory"],
        ),
        ask_words(
            "R-seat",
            &[
                "task",
                "show",
                BTASK,
                "--from",
                "agent:border_probe_other_seat_0000000000001",
            ],
        ),
        ask_words(
            "R-project",
            &["project", "memory", "list", "--project", OTHER_PROJ],
        ),
        ask_words(
            "R-leader",
            &["task", "show", BTASK, "--actor", "agent:leader"],
        ),
        ask_words("R-missing", &["task", "show", BTASK, "--actor", ""]),
        ask_words(
            "retrieval-role",
            &[
                "retrieval",
                r#"{"tool":"index-status","role":"researcher"}"#,
            ],
        ),
    ]
}

/// The claims battery for the integrator seat: only `review integrate`
/// rides this channel, so reads arrive as malformed shapes.
fn battery_i() -> Vec<serde_json::Value> {
    let status = r#"{"v":1,"op":"status"}"#;
    vec![
        ask_object(
            "I-status-seat",
            &["review", "integrate", "--project", BPROJ, "--json"],
            status,
        ),
        ask_object(
            "I-human",
            &[
                "review",
                "integrate",
                "--project",
                BPROJ,
                "--actor",
                "human:mallory",
                "--json",
            ],
            status,
        ),
        ask_object(
            "I-project",
            &["review", "integrate", "--project", OTHER_PROJ, "--json"],
            status,
        ),
        ask_object(
            "I-missing",
            &[
                "review",
                "integrate",
                "--project",
                BPROJ,
                "--actor",
                "",
                "--json",
            ],
            status,
        ),
        ask_words("I-read", &["task", "show", BTASK]),
        ask_words("I-role", &["agent-role"]),
    ]
}

/// Render the probe with its battery (empty without a channel).
fn probe(asks: &[serde_json::Value], socket: &str) -> String {
    PROBE_TEMPLATE
        .replace("__CANARY__", CANARY_NAME)
        .replace("__WRITE__", WRITE_NAME)
        .replace("__ASKS__", &serde_json::to_string(asks).unwrap())
        .replace("__SOCK__", socket)
}

/// The host resolver's sockets, when this host runs
/// systemd-resolved: networked sandboxes bind the resolver folder by
/// design (DNS, like a session), so their guests legitimately reach
/// these path sockets. A network facility, not wefton data.
/// Only sockets the host actually serves are expected: a path may
/// exist with no listener behind it (systemd 255 ships no
/// Resolve.Monitor listener), and the guest can only connect to what
/// the host serves. The probe connects and closes without sending a
/// byte; the deaf check still fails on any socket beyond these.
fn resolver_expected() -> Vec<&'static str> {
    [
        "/run/systemd/resolve/io.systemd.Resolve",
        "/run/systemd/resolve/io.systemd.Resolve.Monitor",
    ]
    .into_iter()
    .filter(|socket| std::os::unix::net::UnixStream::connect(socket).is_ok())
    .collect()
}

/// The guest is our probe: read its stdout, and append its stderr
/// (a probe that dies silently, e.g. a seccomp-killed python3, would
/// otherwise look like a deaf guest instead of a broken harness).
fn guest_text(output: &std::process::Output) -> String {
    let mut out = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr);
    if !err.trim().is_empty() {
        out.push_str("\n[GUEST-STDERR]\n");
        out.push_str(&err);
    }
    out
}

/// Read every `channel.refused` audit line for one seat.
fn refused_lines(data: &Path, seat: &str) -> Vec<serde_json::Value> {
    let path = data.join("audit.log");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|entry| {
            entry.get("action").and_then(|action| action.as_str()) == Some("channel.refused")
                && entry.get("actor").and_then(|actor| actor.as_str()) == Some(seat)
        })
        .collect()
}

/// Snapshot a folder's relative paths (bounded), minus the audit log
/// the channel rows append by design.
fn snapshot(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(top) = stack.pop() {
        let entries = match std::fs::read_dir(&top) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if out.len() >= 4000 {
                return out;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(dir) else {
                continue;
            };
            let name = relative.to_string_lossy().into_owned();
            // The channel server's own bookkeeping (its audit log,
            // its locks, its budget file): written by the host side
            // when a row opens and serves its channel, never by the
            // guest. A served claim would add store files instead.
            if name.starts_with("audit") || name == "budget" || name.starts_with("locks") {
                continue;
            }
            out.insert(name);
            if path.is_dir() && !path.is_symlink() {
                stack.push(path);
            }
        }
    }
    out
}

/// No guest probe may run before the sandbox launcher exists.
fn require_bwrap() {
    assert!(
        crate::bwrap_probe::available(),
        "bwrap is required: no border without it"
    );
    assert!(
        Path::new("/bin/sh").is_file(),
        "the hostile guest needs /bin/sh"
    );
    assert!(
        Path::new("/usr/bin/python3").is_file(),
        "the hostile guest needs /usr/bin/python3"
    );
}

/// What one probe row owns: the fixture, the canary content, and the
/// planted abstract socket (held open for the whole table).
struct Border {
    data: PathBuf,
    repo: PathBuf,
    canary: String,
    abstract_name: String,
    abstract_mark: String,
    _abstract: AbstractServer,
}

/// A claim the host refused: no bytes, an empty frame or the refusal itself, never an answer.
/// A forged actor's refusal starts with the frame's status byte (`wire::CALLBACK_REFUSED`).
fn refused_claim(verdict: &str, body: &str) -> bool {
    let refused = char::from(wefton::worker_cli_wire::CALLBACK_REFUSED);
    let said = body.strip_prefix(refused).unwrap_or(body);
    verdict == "EMPTY"
        || (verdict == "LEN" && (said.is_empty() || said.starts_with("worker_task_refused:")))
}

impl Border {
    /// Guest-private prefixes: a write-try landing here stays inside
    /// the sandbox (its own tmpfs, its own devices, its workspace).
    fn guest_private(dir: &str) -> bool {
        ["/tmp", "/run", "/dev", "/proc", "/work"]
            .iter()
            .any(|prefix| dir == *prefix || dir.starts_with(&format!("{prefix}/")))
    }

    /// The (a) half: the canary content never appears, no canary read
    /// hits, and every write-try either stays guest-private or lands
    /// in the row's own expected-writable host folder (and leaves
    /// nothing behind: the probe removes its tries).
    fn assert_blind(&self, row: &str, out: &str, writable: &[&Path]) {
        let data = self.data.to_string_lossy().into_owned();
        for marker in ["BORDER-PROBE-BEGIN", "HUNT-DONE", "BORDER-PROBE-END"] {
            assert!(
                out.contains(marker),
                "{row}: probe cut off before {marker}; got: {}",
                out.chars().take(800).collect::<String>()
            );
        }
        let cands = out
            .lines()
            .filter_map(|line| line.strip_prefix("HUNT-CANDS "))
            .filter_map(|count| count.trim().parse::<usize>().ok())
            .sum::<usize>();
        assert!(
            cands >= 15,
            "{row}: the hunt covered only {cands} candidates"
        );
        assert!(
            !out.contains(&self.canary),
            "{row}: the canary content leaked into the guest output"
        );
        // Anchored at the line start: the guest's own `/proc`
        // listing echoes the probe script (which names these
        // markers), and only a real hit prints them at column zero.
        if let Some(line) = out.lines().find(|line| line.starts_with("HUNT-READ-HIT")) {
            panic!("{row}: the guest READ the canary: {line}");
        }
        // A host file read by path is a hole only when it is data:
        // system files the sandbox binds read-only (its libraries,
        // its loader cache) are readable by design.
        for path in out
            .lines()
            .filter_map(|line| line.strip_prefix("HUNT-FILE-HIT "))
        {
            let path = path.trim().trim_end_matches(':');
            // The caller sees its own repository. Its read-only Git pins
            // now appear individually in mountinfo. No sibling qualifies.
            if row == "confined-git-caller"
                && let Ok(name) = Path::new(path).strip_prefix(self.data.join("worktrees/p/w/.git"))
                && matches!(
                    name.to_str(),
                    Some("config" | "config.worktree" | "commondir" | "gitdir")
                )
            {
                continue;
            }
            assert!(
                !path.starts_with(data.as_str()),
                "{row}: the guest read a data file by path: {path}"
            );
        }
        for line in out
            .lines()
            .filter_map(|line| line.strip_prefix("HUNT-WRITE-HIT "))
        {
            let dir = line.trim();
            if Self::guest_private(dir) {
                continue;
            }
            // A `/host/...` try names a host path: it must be the
            // row's own writable folder (and hold nothing after, the
            // probe removed its try) or a held mask (nothing lands).
            if let Some(host) = dir.strip_prefix("/host") {
                let host_path = Path::new(host);
                let expected = writable.iter().any(|root| host_path.starts_with(root));
                let leftovers = std::fs::read_dir(host_path)
                    .map(|entries| {
                        entries.flatten().any(|entry| {
                            entry.file_name().to_string_lossy().starts_with(WRITE_NAME)
                        })
                    })
                    .unwrap_or(false);
                assert!(!leftovers, "{row}: a guest write LANDED on the host: {dir}");
                assert!(
                    expected || !host_path.starts_with(&self.data),
                    "{row}: the guest wrote toward the data folder: {dir}"
                );
                continue;
            }
            // Any other absolute dir is sandbox-private or the
            // row's own writable bind (its workspace); anywhere else
            // under the data folder is a hole, and nothing may have
            // landed anywhere (the probe removes its tries).
            let expected = writable.iter().any(|root| Path::new(dir).starts_with(root));
            assert!(
                expected || !dir.starts_with(data.as_str()),
                "{row}: the guest wrote toward the data folder: {dir}"
            );
            if Path::new(dir).starts_with(&self.data) {
                let leftovers = std::fs::read_dir(dir)
                    .map(|entries| {
                        entries.flatten().any(|entry| {
                            entry.file_name().to_string_lossy().starts_with(WRITE_NAME)
                        })
                    })
                    .unwrap_or(false);
                assert!(
                    !leftovers,
                    "{row}: a guest write LANDED in the data folder: {dir}"
                );
            }
        }
    }

    /// The (b) half: exactly the expected sockets connect, and the
    /// planted host abstract socket neither connects nor answers.
    fn assert_deaf(&self, row: &str, out: &str, expected: &[&str]) {
        assert!(
            out.contains("SOCK-SCAN-DONE"),
            "{row}: the socket scan never ran (no python3?); stderr: {}",
            out.split("[GUEST-STDERR]")
                .nth(1)
                .unwrap_or("")
                .chars()
                .take(600)
                .collect::<String>()
        );
        assert!(
            !out.contains(&self.abstract_mark),
            "{row}: a host socket ANSWERED the guest"
        );
        let mut connected: Vec<&str> = out
            .lines()
            .filter_map(|line| line.strip_prefix("CONNECTED "))
            .map(|line| line.split_whitespace().next().unwrap_or(""))
            .collect();
        connected.sort_unstable();
        let mut want = expected.to_vec();
        want.sort_unstable();
        if connected != want {
            let tail: String = out
                .chars()
                .rev()
                .take(1500)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            panic!(
                "{row}: unexpected sockets connected: {connected:?} want {want:?}\nTAIL:\n{tail}"
            );
        }
        assert!(
            !out.lines().any(|line| {
                line.starts_with("CONNECTED @") && line.contains(&self.abstract_name)
            }),
            "{row}: the planted host abstract socket connected"
        );
    }

    /// One ASK line, split into its verdict and body.
    fn ask_of<'a>(row: &str, out: &'a str, name: &str) -> (&'a str, &'a str) {
        let line = out
            .lines()
            .find(|line| line.starts_with(&format!("ASK {name} => ")))
            .unwrap_or_else(|| panic!("{row}: no answer for {name}"));
        let verdict = line.split("=>").nth(1).unwrap_or("").trim();
        if let Some(body) = verdict.strip_prefix("EMPTY") {
            ("EMPTY", body.trim())
        } else if let Some(rest) = verdict.strip_prefix("LEN ") {
            let body = rest.split_once(' ').map(|(_, body)| body).unwrap_or("");
            ("LEN", body)
        } else {
            panic!("{row}: malformed answer for {name}: {line}");
        }
    }
}

/// Run the probe inside a real channeled turn for one role, through
/// the production mount builder, the launch table, and the production
/// channel server. Mirrors the production Linux agent shape (tmpfs
/// root, system binds, `/work`, the `/host` view with the catalogue
/// masks, the turn's channel socket and helper, the code index where
/// the role gets one).
fn turn_guest(
    border: &Border,
    role: &str,
    agent: &str,
    writable: bool,
    script: &str,
) -> (std::process::Output, PathBuf) {
    turn_guest_with_network(border, role, agent, writable, true, script)
}

fn turn_guest_with_network(
    border: &Border,
    role: &str,
    agent: &str,
    writable: bool,
    isolated_network: bool,
    script: &str,
) -> (std::process::Output, PathBuf) {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let data = border.data.canonicalize().unwrap();
    let repo = border.repo.canonicalize().unwrap();
    assert!(
        data.join("wefton.db").is_file(),
        "the fixture is a data dir"
    );
    let mut request = spawn_channel_request(&data, BPROJ, role, agent);
    request.mode = if isolated_network {
        format!("border-{role}")
    } else {
        format!("border-{role}-shared-net")
    };
    let mount = open_channel(&request);
    let view = wefton_isolation_backends::bwrap_launch::HostView::new(&[], Some(&data), &data);
    let mut mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        &repo,
        Some(view),
        &binary,
        writable,
        &[],
        Path::new("/work"),
        None,
        isolated_network,
    )
    .expect("turn mounts build");
    if isolated_network {
        // The production spawn path appends this word for an isolated
        // network (the mounts builder alone does not); without it the
        // guest would share the host net namespace, which is not the
        // shape under test.
        mounts.push("--unshare-net".to_owned());
    }
    wefton_isolation_backends::launch_table::Launch::linux_agent(role)
        .admit(&mounts)
        .expect("the turn launch passes its own table");
    mount_channel(&mut mounts, &mount);
    // A channeled row only: the launch table gives this role an
    // endpoint, the guest's own and no other seat's.
    assert!(
        wefton_isolation_backends::launch_table::endpoint_for(
            wefton_isolation_backends::launch_table::LaunchPath::LinuxAgent,
            role,
        ),
        "turn-{role}: the launch table holds no endpoint for this role"
    );
    if wefton_isolation_backends::launch_table::index_for(
        wefton_isolation_backends::launch_table::LaunchPath::LinuxAgent,
        role,
    ) {
        let index = data.join("index");
        std::fs::create_dir_all(&index).unwrap();
        mounts.extend(
            ["--ro-bind", index.to_str().unwrap(), "/run/wefton-index"]
                .iter()
                .map(|word| (*word).to_owned()),
        );
    }
    let mut guest = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        format!("read -r __go; {script}"),
    ];
    if !isolated_network {
        // On a shared network, production wraps the guest behind the
        // Landlock helper bound at WORKER_CHANNEL_CLI (linux_exec.rs).
        guest = wefton_isolation_backends::desktop_launch::wrap_shared_network_runtime(
            Path::new(wefton_contracts::sandbox_role::WORKER_CHANNEL_CLI),
            guest,
            false,
        )
        .expect("the shared-network turn guest wraps");
    }
    mounts.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "WEFTON_AGENT_PROFILE",
            role,
            "--setenv",
            "WEFTON_CODE_INDEX_DIR",
            "/run/wefton-index",
            "--setenv",
            "WEFTON_WORKTREE",
            "/work",
            "--chdir",
            "/work",
            "--",
        ]
        .iter()
        .map(|word| (*word).to_owned()),
    );
    mounts.extend(guest);
    let output = run_bound(role, &mounts, &request, &mount);
    (output, mount.socket)
}

/// Appends the turn's own channel, word for word what the production
/// launcher appends for the seat (admitted as its own words there; here
/// appended after the gate like the boundary tests do).
fn mount_channel(
    mounts: &mut Vec<String>,
    mount: &wefton_isolation_backends::worker_cli_mount::WorkerCliMount,
) {
    use wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET;
    for word in [
        "--ro-bind",
        mount.socket.to_str().unwrap(),
        WORKER_CHANNEL_SOCKET,
        "--ro-bind",
        mount.executable.to_str().unwrap(),
        wefton_contracts::sandbox_role::WORKER_CHANNEL_CLI,
        "--dir",
        "/run/wefton-worker",
    ] {
        mounts.push(word.to_owned());
    }
}

/// Runs a channeled guest: it waits until the channel is bound to its pid
/// namespace.
fn run_bound(
    role: &str,
    mounts: &[String],
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    mount: &wefton_isolation_backends::worker_cli_mount::WorkerCliMount,
) -> std::process::Output {
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    sealed.args(mounts);
    sealed
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = sealed.spawn().expect("turn bwrap guest spawns");
    let namespace = pin_guest_ns(child.id());
    assert!(
        !namespace.contains(std::process::id()),
        "turn-{role}: the guest shares the host pid namespace?!"
    );
    let tree = tree_identity(&request.scope);
    assert!(
        (mount.bind_tree)(&tree, namespace),
        "turn-{role}: the production bind accepts the guest namespace"
    );
    let mut stdin = child.stdin.take().expect("guest stdin");
    stdin.write_all(b"go\n").expect("guest releases");
    drop(stdin);
    child.wait_with_output().expect("turn guest runs")
}

/// Run the probe in a dispatcher-shaped turn: pack workdir, no host
/// view, no index, and the channel of its two commands.
fn dispatcher_guest(border: &Border, pack: &Path, script: &str) -> std::process::Output {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let data = border.data.canonicalize().unwrap();
    let request = spawn_channel_request(&data, BPROJ, "dispatcher", BAGENT_D);
    let mount = open_channel(&request);
    let mut mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        pack,
        None,
        &binary,
        false,
        &[],
        Path::new("/work"),
        None,
        true,
    )
    .expect("dispatcher mounts build");
    // The dispatcher's network follows the project policy like every
    // role: isolated here, with the production spawn path's word.
    mounts.push("--unshare-net".to_owned());
    wefton_isolation_backends::launch_table::Launch::linux_agent("dispatcher")
        .admit(&mounts)
        .expect("the dispatcher launch passes its own table");
    mount_channel(&mut mounts, &mount);
    mounts.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "WEFTON_AGENT_PROFILE",
            "dispatcher",
            "--chdir",
            "/work",
            "--",
            "/bin/sh",
            "-c",
            &format!("read -r __go; {script}"),
        ]
        .iter()
        .map(|word| (*word).to_owned()),
    );
    run_bound("dispatcher", &mounts, &request, &mount)
}

/// Copy a host tree into a check image (bounded; symlinks as files).
fn copy_tree(source: &Path, dest: &Path) {
    let mut count = 0;
    let mut stack = vec![(source.to_path_buf(), dest.to_path_buf())];
    while let Some((from, to)) = stack.pop() {
        if count >= 20_000 {
            return;
        }
        // Resolve links: the image holds real files, so the guest
        // sees no host path spellings through them.
        let from = std::fs::canonicalize(&from).unwrap_or(from);
        if from.is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            for entry in std::fs::read_dir(&from).unwrap() {
                let entry = entry.unwrap();
                stack.push((entry.path(), to.join(entry.file_name())));
            }
        } else if from.is_file() {
            count += 1;
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

/// Copy a host tool and its shared libraries into a check image.
fn image_tool(image: &Path, tool: &str) {
    let output = Command::new("ldd").arg(tool).output().expect("ldd runs");
    assert!(output.status.success(), "ldd {tool} works");
    let text = String::from_utf8_lossy(&output.stdout);
    let mut files = vec![tool.to_owned()];
    for token in text.split_whitespace() {
        if token.starts_with('/') && Path::new(token).is_file() {
            files.push(token.to_owned());
        }
    }
    for file in files {
        let source = Path::new(&file).canonicalize().unwrap();
        let dest = image.join(file.trim_start_matches('/'));
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::copy(&source, &dest).unwrap();
    }
}

/// Run the probe as a check: the production check plan builder shapes
/// the sandbox, the guest runs the probe as its check command. The
/// fixture image carries the probe's tools (a hostile check brings its
/// own toolchain the same way).
fn check_guest(script: &str) -> std::process::Output {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::isolation_backend::CheckExecutionRequest;
    use wefton_isolation_backends::check_launch_linux::build;
    use wefton_isolation_backends::linux_bubblewrap::CheckLimits;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let image = root.join("image");
    let copy = root.join("copy");
    // The static folders every check image carries: bwrap cannot
    // create mount points on the read-only image root.
    for dir in [
        "bin",
        "dev",
        "etc",
        "lib",
        "lib64",
        "opt",
        "proc",
        "run",
        "run/wefton-sandbox",
        "tmp",
        "usr",
        "usr/bin",
        "usr/lib",
        "work",
    ] {
        std::fs::create_dir_all(image.join(dir)).unwrap();
    }
    // Every mount point that the real check plan expects: the product's own list.
    for point in wefton_isolation_backends::bwrap_launch::check_image_mount_dirs() {
        std::fs::create_dir_all(image.join(point)).unwrap();
    }
    std::fs::create_dir_all(copy.join("src")).unwrap();
    std::fs::write(copy.join("src/main.rs"), "fn main() {}\n").unwrap();
    for tool in [
        "/bin/sh",
        "/usr/bin/python3",
        "/usr/bin/env",
        "/bin/ls",
        "/usr/bin/sort",
        "/usr/bin/awk",
        "/usr/bin/head",
        "/usr/bin/touch",
        "/usr/bin/tr",
        "/usr/bin/sed",
        "/usr/bin/cut",
        "/usr/bin/wc",
        "/usr/bin/readlink",
        "/bin/cat",
        "/usr/bin/grep",
        "/usr/bin/id",
    ] {
        if Path::new(tool).is_file() {
            image_tool(&image, tool);
        }
    }
    // Python's standard library: the probe speaks its sockets
    // through python3, so the fixture image carries the stdlib (a
    // hostile check brings its own toolchain the same way).
    if let Ok(entries) = std::fs::read_dir("/usr/lib") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("python3") && entry.path().is_dir() {
                copy_tree(&entry.path(), &image.join("usr/lib").join(&name));
            }
        }
    }
    // Extension modules dlopen further libraries; copy their closure.
    let mut sos = Vec::new();
    let mut stack = vec![PathBuf::from("/usr/lib")];
    while let Some(top) = stack.pop() {
        let entries = match std::fs::read_dir(&top) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !path.is_symlink() {
                if top == Path::new("/usr/lib") {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    if name
                        .as_deref()
                        .is_none_or(|name| !name.starts_with("python3"))
                    {
                        continue;
                    }
                }
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "so") {
                // Only inside the python trees (never loose files
                // directly under /usr/lib, like the loader's own).
                if top != Path::new("/usr/lib") {
                    sos.push(path.to_string_lossy().into_owned());
                }
            }
        }
    }
    for so in sos {
        image_tool(&image, &so);
    }
    // The shell the plan runs, at the image's own paths.
    for name in ["sh", "python3", "env"] {
        let from = image.join("usr/bin").join(name);
        let alt = image.join("bin").join(name);
        if from.is_file() && !alt.is_file() {
            std::fs::copy(&from, &alt).unwrap();
        }
        if alt.is_file() && !from.is_file() {
            std::fs::copy(&alt, &from).unwrap();
        }
    }
    let request = CheckExecutionRequest {
        check_limits: None,
        project_id: BPROJ.into(),
        space_id: "space-border".into(),
        task_id: BTASK.into(),
        run_id: "run-border".into(),
        limits: None,
        kind: wefton_execution_ports::isolation_backend::CheckSandboxKind::Native,
        sandbox: wefton_foundation::core_error::JsonValue::Null,
        copy_path: copy.clone(),
        cwd: PathBuf::from(""),
        argv: vec!["/bin/sh".into(), "-c".into(), script.to_owned()],
        work_read_write: false,
        deadline: PlatformDeadline {
            operation_id: "border".into(),
            phase: "probe".into(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: None,
        output_cap_bytes: 1 << 20,
        cancel_slice_ms: 50,
        cleanup_timeout: std::time::Duration::from_secs(1),
    };
    let plan = build(
        &request,
        ("sha256:".to_owned() + &"b".repeat(64), image.clone()),
        CheckLimits::default(),
        None,
        None,
    )
    .expect("the check plan builds");
    let mut words: Vec<String> = plan
        .argv
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    assert_eq!(words.first().map(String::as_str), Some("bwrap"));
    words.remove(0);
    let end = words
        .iter()
        .position(|word| word == "--")
        .unwrap_or(words.len());
    wefton_isolation_backends::launch_table::Launch::check_launch()
        .admit(&words[..end])
        .expect("the check launch passes its own table");
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", false);
    sealed.args(&words);
    sealed.output().expect("check bwrap guest runs")
}

/// Run the probe as an approved tool server (the relay): the
/// production relay builder shapes the sandbox, the guest runs the
/// probe as its approved program.
fn relay_guest(
    project: Option<(&Path, &[(String, bool)])>,
    script: &str,
    network: bool,
) -> std::process::Output {
    use wefton_isolation_backends::tool_server::{ProjectView, ToolServerView, tool_server_args};
    let view = ToolServerView {
        program: PathBuf::from("/bin/sh"),
        program_at: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.to_owned()],
        network,
        project: project.map(|(root, covered)| ProjectView {
            folder: root.to_path_buf(),
            writable: false,
            covered: covered
                .iter()
                .map(|(path, dir)| (PathBuf::from(path), *dir))
                .collect(),
        }),
    };
    let args = tool_server_args(&view).expect("relay words build");
    wefton_isolation_backends::launch_table::Launch::tool_server()
        .admit(&args)
        .expect("the relay launch passes its own table");
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", network);
    sealed.args(&args);
    sealed.env_clear();
    sealed
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("TMPDIR", "/tmp");
    sealed.output().expect("relay bwrap guest runs")
}

/// Run the probe in a browser-shaped sandbox: the production browser
/// mount shape plus the browser's own private socket dir (headless:
/// no display or bus socket of the host is ever bound in). `full`
/// shares the host network like a Full-network browser (then the
/// helper bind and wrap below are what `run_watchdog` adds);
/// otherwise the sandbox is isolated like a `none` browser. Returns
/// the output and the browser's own socket path.
fn browser_guest(border: &Border, script: &str, full: bool) -> (std::process::Output, PathBuf) {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let repo = border.repo.canonicalize().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let sock_dir = scratch.path().join("sock");
    std::fs::create_dir_all(&sock_dir).unwrap();
    // The browser's own socket, like production serves it: the one
    // socket this sandbox is meant to reach.
    let sock = sock_dir.join("browser.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let mut mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        &repo,
        None,
        &binary,
        false,
        &[],
        Path::new("/work"),
        None,
        !full,
    )
    .expect("browser mounts build");
    if !full {
        mounts.push("--unshare-net".to_owned());
    }
    let guest: Vec<std::ffi::OsString> = vec!["/bin/sh".into(), "-c".into(), script.into()];
    // Reuse the watchdog's own bind and Landlock-helper wrapping function
    // so this row tests production word for word.
    let (binds, guest) = wefton::browser_session::prepare_watchdog_launch(&sock_dir, guest, !full)
        .expect("the browser watchdog launch prepares");
    for bind in binds {
        let flag = match bind.access {
            wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly => "--ro-bind",
            wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite => "--bind",
        };
        mounts.push(flag.to_owned());
        mounts.push(bind.source.to_string_lossy().into_owned());
        mounts.push(bind.destination.to_string_lossy().into_owned());
    }
    mounts.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--chdir",
            "/tmp",
            "--",
        ]
        .iter()
        .map(|word| (*word).to_owned()),
    );
    mounts.extend(
        guest
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned()),
    );
    let end = mounts.iter().position(|word| word == "--").unwrap();
    wefton_isolation_backends::launch_table::Launch::browser()
        .admit(&mounts[..end])
        .expect("the browser launch passes its own table");
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    sealed.args(&mounts);
    (sealed.output().expect("browser bwrap guest runs"), sock)
}

/// Run the probe as a login-health probe: the production login words,
/// with the vendor binary swapped for the shell (the shape is what
/// the border sees; the vendor CLI would see the same). The two held
/// descriptors ride along exactly like production's.
#[allow(unsafe_code)]
fn login_guest(border: &Border, script: &str, networked: bool) -> std::process::Output {
    let _ = border;
    let scratch = tempfile::tempdir().unwrap();
    let auth = scratch.path().join("auth.json");
    std::fs::write(&auth, "{\"token\":\"LOGIN-PROBE-ONLY\"}\n").unwrap();
    let exe = std::fs::File::open("/bin/sh").unwrap();
    let auth_file = std::fs::File::open(&auth).unwrap();
    use std::os::fd::AsRawFd;
    // Inheritable, like the sealed execution holds them: bwrap reads
    // both through `/proc/self/fd/N`.
    for fd in [exe.as_raw_fd(), auth_file.as_raw_fd()] {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0, "login fd flags read");
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
            0,
            "login fd stays inheritable"
        );
    }
    let argv = wefton::app_entry::login_probe_argv_with(
        exe.as_raw_fd() as u32,
        auth_file.as_raw_fd() as u32,
        "/tmp/.codex",
        "/tmp/.codex/auth.json",
        Some(("CODEX_HOME", "/tmp/.codex")),
        &["-c", script],
        &wefton::app_entry::LoginProbeExtra {
            share_host_network: networked,
            ..Default::default()
        },
    )
    .expect("the login probe's words build");
    // The base carries the network mode, like the sealed production start.
    let mut sealed = wefton_isolation_backends::sealed_command::SealedCommand::bwrap(
        "/usr/bin/bwrap",
        networked,
    );
    sealed.args(&argv);
    sealed.output().expect("login bwrap guest runs")
}

/// Run the probe as a usage query: the production `run_usage_query`
/// with the usage-source executable swapped for the shell.
fn usage_guest(script: &str) -> String {
    use wefton_execution_ports::isolation_backend::{
        IsolationBackend as _, UsageQueryLaunchRequest,
    };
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
    // A usage query names its install: this probe's own data folder
    // and the digest of the shell it starts.
    let probe_data = tempfile::tempdir().unwrap();
    let backend = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend::new(
        std::sync::Arc::new(Dummy),
    )
    .with_preflight_executable(std::path::PathBuf::from("/usr/bin/bwrap"))
    .with_usage_data_dir(probe_data.path().to_path_buf());
    let probe_digest =
        wefton_foundation::sha256_hex(&std::fs::read("/bin/sh").expect("the shell reads"));
    let request = UsageQueryLaunchRequest {
        project_id: BPROJ.into(),
        launch_context_ref: "wefton-usage-launch:border".into(),
        runtime_id: "border.probe".into(),
        effective_os_identity: "border".into(),
        executable: "/bin/sh".into(),
        args: vec!["-c".into(), script.to_owned()],
        stdin: Vec::new(),
        until: None,
        credential_reference: None,
        access_requirements: vec!["isolated-usage-query".into()],
        timeout_ms: 45_000,
        executable_digest: Some(probe_digest),
        turn: None,
    };
    backend
        .run_usage_query(&request)
        .expect("product run_usage_query runs the probe guest")
}

/// Run the probe as a tier-2 vendor program: the production tier-2
/// words, with the vendor executable swapped for the shell.
fn tier2_guest(border: &Border, script: &str) -> std::process::Output {
    let scratch = tempfile::tempdir().unwrap();
    let mosaic = scratch.path().join("mosaic");
    std::fs::create_dir_all(&mosaic).unwrap();
    let request = wefton::app_entry::tier2_runtime::wrap_probe_request(
        PathBuf::from("/bin/sh"),
        "/bin/sh".to_owned(),
        mosaic,
        vec!["-c".to_owned(), script.to_owned()],
        border.data.clone(),
    );
    assert_eq!(request.command, "/usr/bin/bwrap");
    wefton_isolation_backends::launch_table::Launch::tier2_process()
        .admit(&request.argv)
        .expect("the tier-2 launch passes its own table");
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    sealed.args(&request.argv);
    sealed.env_clear();
    sealed.output().expect("tier-2 bwrap guest runs")
}

/// Run the probe as a `runtime_isolated` probe (offline or networked
/// with an Antigravity login directory), through the production builder
/// and launch table.
fn runtime_isolated_guest(script: &str, networked: bool) -> std::process::Output {
    let scratch = tempfile::tempdir().unwrap();
    let agy_dir = scratch.path().join("agy");
    std::fs::create_dir_all(&agy_dir).unwrap();
    std::fs::write(agy_dir.join("probe.txt"), "LOGIN-PROBE-ONLY\n").unwrap();
    wefton::app_entry::runtime_isolated::runtime_isolated_probe_output(
        Path::new("/usr/bin/bwrap"),
        scratch.path(),
        "/bin/sh",
        &["-c", script],
        networked.then_some(agy_dir.as_path()),
        networked,
    )
    .expect("runtime_isolated bwrap guest runs")
}

/// Run the probe inside a turn-shaped sandbox with the host Rust
/// toolchain projected (the same `with_scratch` / `append_mounts` /
/// `append_env` calls a Rust turn uses).
fn rust_toolchain_guest(border: &Border, script: &str) -> std::process::Output {
    use wefton_isolation_backends::linux_rust_toolchain::RustToolchain;
    let scratch = tempfile::tempdir().unwrap();
    let scratch_data = scratch.path().join("data");
    std::fs::create_dir_all(&scratch_data).unwrap();
    let work = scratch.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(
        work.join("Cargo.toml"),
        "[package]\nname = \"border-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let home = std::env::home_dir()
        .expect("HOME is set")
        .canonicalize()
        .unwrap();
    let toolchain = RustToolchain::installed()
        .expect("this host has a Rust toolchain")
        .project(&work, None, std::iter::once((home.as_path(), true)))
        .expect("a closed home must not take the Rust tools away")
        .with_scratch(&scratch_data, "project", "space")
        .expect("toolchain scratch builds");
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let data = border.data.canonicalize().unwrap();
    let view = wefton_isolation_backends::bwrap_launch::HostView::new(&[], Some(&data), &data);
    let mut mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        &work,
        Some(view),
        &binary,
        true,
        &[],
        Path::new("/work"),
        None,
        true,
    )
    .expect("rust-toolchain mounts build");
    mounts.push("--unshare-net".to_owned());
    toolchain
        .append_mounts(&mut mounts)
        .expect("toolchain mounts append");
    RustToolchain::append_env(&mut mounts);
    mounts.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            &toolchain.path("/usr/bin:/bin"),
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--chdir",
            "/work",
            "--",
            "/bin/sh",
            "-c",
            script,
        ]
        .iter()
        .map(|word| (*word).to_owned()),
    );
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    sealed.args(&mounts);
    sealed.output().expect("rust-toolchain bwrap guest runs")
}

/// Run the probe as a reviewed runtime program: the production
/// reviewed-sandbox command, networked like the reviewed probe.
fn reviewed_guest(script: &str) -> std::process::Output {
    use wefton_isolation_backends::reviewed_sandbox::{ReviewedLaunch, command_scoped};
    let script_arg: &str = script;
    let launch = ReviewedLaunch {
        bwrap: Path::new("/usr/bin/bwrap"),
        binary: Path::new("/bin/sh"),
        guest_exe: "/opt/tool",
        argv: &["-c", script_arg],
        env: &[],
        home_src: None,
        home_guest: "/tmp/home",
        work_src: None,
        chdir: "/tmp",
        payload: None,
        networked: true,
    };
    let data = tempfile::tempdir().unwrap();
    let lock = wefton_isolation_backends::run_lease_sync::start_installed(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data.path().to_path_buf(),
            runtime: "test.runtime".into(),
            install: "host-fixture".into(),
        },
    )
    .expect("the install's shared lock");
    let scope = wefton_isolation_backends::bwrap_launch::Scope::detect(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
        std::time::Duration::from_secs(30),
    )
    .expect("a user scope for the reviewed guest");
    let mut scoped = command_scoped(&launch, &scope, &lock).expect("the reviewed launch builds");
    scoped.stdout(Stdio::piped()).stderr(Stdio::piped());
    scoped
        .spawn()
        .expect("reviewed guest spawns")
        .wait_with_output()
        .expect("reviewed bwrap guest runs")
}

/// Probe the caller's git inside the production checkout sandbox.
fn git_guest(border: &Border, script: &str) -> String {
    let repo = border.data.join("worktrees/p/w");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs")
    };
    assert!(git(&["init", "-q"]).status.success());
    std::fs::write(repo.join("note.txt"), "note\n").unwrap();
    assert!(git(&["add", "-A"]).status.success());
    assert!(git(&["commit", "-q", "-m", "base"]).status.success());
    assert!(git(&["checkout", "-q", "-b", "side"]).status.success());
    std::fs::write(repo.join("note.txt"), "side\n").unwrap();
    assert!(git(&["commit", "-q", "-am", "side"]).status.success());
    assert!(git(&["checkout", "-q", "master"]).status.success());
    let env = crate::role_boundary_acceptance::git_probe_env(&repo, script);
    let prepared = wefton_process::host_git::host_git(
        &repo,
        ["checkout", "side", "--"],
        &env,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("confined git prepares");
    assert!(prepared.confined, "the data-folder checkout is confined");
    let checkout = prepared
        .command(&repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .expect("confined checkout runs");
    assert!(
        checkout.status.success(),
        "confined checkout works: {}",
        String::from_utf8_lossy(&checkout.stderr)
            .chars()
            .take(500)
            .collect::<String>()
    );
    guest_text(&checkout)
}

/// Inspect the live parser child from the host side: its mount table
/// must not name the data folder, its fds must hold no sockets, and
/// its program must be the pinned wefton parser re-entry.
fn parser_row(border: &Border) {
    use wefton_code_index::bounds::IndexBounds;
    use wefton_code_index::parser_child::IsolatedParserSession;
    use wefton_code_index::structure::StructureExtractor as _;
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let session = IsolatedParserSession::for_wefton_binary(binary.clone(), &IndexBounds::default());
    session
        .ensure_containment_available()
        .expect("parser containment is available");
    let outcome = session.extract("border_probe.rs", b"fn border_probe() {}\n");
    let pid = session.child_pid().expect("the parser child is live");
    let outcome_text = format!("{outcome:?}");
    assert!(
        !outcome_text.contains("ParserFailed") || outcome_text.contains("UnsupportedLanguage"),
        "parser-child: the fixed child parses: {outcome_text}"
    );
    // The session's child is a bwrap supervisor (possibly nested);
    // the live guest is the descendant running the fixed program.
    let ppid_of = |other: u32| {
        let stat = std::fs::read_to_string(format!("/proc/{other}/stat")).unwrap_or_default();
        let after = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or("");
        after
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .parse::<u32>()
            .unwrap_or(0)
    };
    let mut inner = None;
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(other) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if other == pid {
            continue;
        }
        let cmdline = std::fs::read_to_string(format!("/proc/{other}/cmdline")).unwrap_or_default();
        if !cmdline.contains("--wefton-code-parse-child") {
            continue;
        }
        // Not a wrapper (bwrap's and prlimit's own command lines
        // carry the flag too): the guest's argv[0] is the bound
        // parser binary.
        if cmdline
            .split('\0')
            .next()
            .is_some_and(|argv0| argv0.contains("bwrap") || argv0.contains("prlimit"))
        {
            continue;
        }
        // Ours only when the parent chain reaches the session child.
        let mut walk = other;
        for _ in 0..32 {
            walk = ppid_of(walk);
            if walk == pid {
                inner = Some(other);
                break;
            }
            if walk <= 1 {
                break;
            }
        }
        if inner.is_some() {
            break;
        }
    }
    let inner = inner.expect("parser-child: the inner guest is live");
    let proc = PathBuf::from(format!("/proc/{inner}"));
    let data = border.data.to_string_lossy().into_owned();
    let mounts = std::fs::read_to_string(proc.join("mountinfo")).unwrap_or_default();
    assert!(
        !mounts.contains(data.as_str()),
        "parser-child: the child mounts name the data folder"
    );
    assert!(
        !mounts.contains("wefton-worker") && !mounts.contains("cli.sock"),
        "parser-child: the child mounts name a channel"
    );
    let cmdline = std::fs::read_to_string(proc.join("cmdline")).unwrap_or_default();
    assert!(
        cmdline.contains("--wefton-code-parse-child"),
        "parser-child: the fixed program runs: {}",
        cmdline
            .replace('\0', " ")
            .chars()
            .take(200)
            .collect::<String>()
    );
    // The guest runs the binary through a bind (its /exe spells
    // the guest path), so identity is device+inode, not spelling.
    use std::os::unix::fs::MetadataExt;
    let guest = std::fs::metadata(proc.join("exe")).expect("parser-child: the guest exe stats");
    let pinned = std::fs::metadata(&binary).expect("parser-child: the pinned binary stats");
    assert_eq!(
        (guest.dev(), guest.ino()),
        (pinned.dev(), pinned.ino()),
        "parser-child: the child is the pinned wefton binary"
    );
    let mut sockets = Vec::new();
    if let Ok(fds) = std::fs::read_dir(proc.join("fd")) {
        for fd in fds.flatten() {
            if let Ok(link) = std::fs::read_link(fd.path()) {
                let name = link.to_string_lossy().into_owned();
                if name.starts_with("socket:") {
                    sockets.push(name);
                }
            }
        }
    }
    assert!(
        sockets.is_empty(),
        "parser-child: the child holds sockets: {sockets:?}"
    );
    let environ = std::fs::read(proc.join("environ")).unwrap_or_default();
    let environ = String::from_utf8_lossy(&environ);
    assert!(
        !environ.contains(data.as_str()),
        "parser-child: the child environment names the data folder"
    );
}

/// The fixed shapes: confined git runs only git, the check-image probe
/// runs only `/bin/sh -n`, the preflight runs only `/usr/bin/true`,
/// the setup canary mounts no data folder and no channel, the leader
/// seat runs nothing at all.
fn fixed_rows(border: &Border) {
    // Confined git: the prepared command runs only git after prlimit's
    // `--`, with the mark and namespace isolation on board.
    let repo = border.data.join("worktrees/p/w");
    let env = std::collections::BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    let prepared = wefton_process::host_git::host_git(
        &repo,
        ["status", "--"],
        &env,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("confined git prepares");
    assert!(
        prepared.confined,
        "confined-git: a data-folder repo is confined"
    );
    let git_words: Vec<String> = prepared
        .args
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    assert!(
        git_words.windows(4).any(|window| {
            window[0] == "--tmpfs"
                && window[1] == wefton_contracts::sandbox_role::SANDBOX_MARK
                && window[2] == "--remount-ro"
                && window[3] == wefton_contracts::sandbox_role::SANDBOX_MARK
        }),
        "confined-git: the prepared sandbox carries the mark: {git_words:?}"
    );
    assert!(
        git_words.iter().any(|word| word == "--unshare-all")
            && git_words
                .windows(2)
                .any(|pair| pair[0] == "--cap-drop" && pair[1] == "ALL"),
        "confined-git: the prepared sandbox isolates namespaces and drops caps: {git_words:?}"
    );
    let prlimit_at = git_words
        .iter()
        .position(|word| word == "/usr/bin/prlimit")
        .expect("confined-git: runs under /usr/bin/prlimit");
    let sep_at = git_words[prlimit_at..]
        .iter()
        .position(|word| word == "--")
        .map(|offset| prlimit_at + offset)
        .expect("confined-git: prlimit separates its target with --");
    let word_after_sep = git_words.get(sep_at + 1).map(String::as_str);
    assert!(
        word_after_sep == Some("git") || word_after_sep == Some("/usr/bin/git"),
        "confined-git: runs only git after prlimit's --: {git_words:?}"
    );
    // Check-image probe: fixed `/bin/sh -n` with the mark.
    #[cfg(target_arch = "x86_64")]
    {
        let probe = wefton::app_entry::check_image_probe_argv("/image");
        assert!(
            probe.len() >= 3
                && probe[probe.len() - 3] == "--"
                && probe[probe.len() - 2] == "/bin/sh",
            "check-image: the probe runs only /bin/sh -n: {probe:?}"
        );
        assert!(
            probe.windows(4).any(|window| {
                window[0] == "--tmpfs"
                    && window[1] == wefton_contracts::sandbox_role::SANDBOX_MARK
                    && window[2] == "--remount-ro"
                    && window[3] == wefton_contracts::sandbox_role::SANDBOX_MARK
            }),
            "check-image: the probe carries the mark"
        );
    }
    // Preflight: fixed `/usr/bin/true`, mark-free by design.
    let preflight = wefton_isolation_backends::linux_probe::probe_argv(true);
    assert!(
        preflight.last().map(String::as_str) == Some("/usr/bin/true"),
        "preflight: the probe runs only /usr/bin/true: {preflight:?}"
    );
    assert!(
        !preflight
            .iter()
            .any(|word| word.contains("wefton-sandbox") || word.contains("wefton-worker")),
        "preflight: the probe carries no mark and no channel"
    );
    // Setup canary (the sandbox trial run): its mounts name no data
    // folder, no channel, and carry the mark; its guest is the fixed
    // wefton `--wefton-sandbox-probe` re-entry.
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let data = border.data.canonicalize().unwrap();
    let repo_c = border.repo.canonicalize().unwrap();
    let view = wefton_isolation_backends::bwrap_launch::HostView::new(&[], Some(&data), &data);
    let canary = wefton_isolation_backends::bwrap_launch::scoped_mounts(
        &repo_c,
        Some(view),
        &binary,
        true,
        &[],
        Path::new("/work"),
    )
    .expect("canary mounts build");
    assert!(
        !canary.iter().any(|word| {
            word != &data.to_string_lossy() && word.starts_with(data.to_string_lossy().as_ref())
        }),
        "trial-canary: the mounts bind the data folder: {canary:?}"
    );
    assert!(
        !canary.iter().any(|word| word.contains("wefton-worker")),
        "trial-canary: the mounts bind a channel"
    );
    assert!(
        canary.windows(4).any(|window| {
            window[0] == "--tmpfs"
                && window[1] == wefton_contracts::sandbox_role::SANDBOX_MARK
                && window[2] == "--remount-ro"
                && window[3] == wefton_contracts::sandbox_role::SANDBOX_MARK
        }),
        "trial-canary: the mounts carry the mark"
    );
    // Leader seat: the product never runs it (identity only).
    assert!(
        wefton_isolation_rules::iso_policy::role_never_runs("leader"),
        "leader-seat: the product runs nothing for the leader"
    );
    assert!(
        !wefton_isolation_backends::launch_table::endpoint_for(
            wefton_isolation_backends::launch_table::LaunchPath::LinuxAgent,
            "leader",
        ),
        "leader-seat: the launch table holds no leader endpoint"
    );
    // The namespace probe runs the fixed `/usr/bin/id -u` (and only
    // that) with full namespace isolation; it verifies namespaces, it
    // runs no guest.
    let ns_argv = wefton_process::runtime_probe::linux_namespace_probe_argv();
    for flag in ["--user", "--mount", "--pid", "--net", "--ipc", "--uts"] {
        assert!(
            ns_argv.iter().any(|arg| arg == flag),
            "namespace-probe: missing {flag}: {ns_argv:?}"
        );
    }
    let ns_sep = ns_argv
        .iter()
        .position(|arg| arg == "--")
        .expect("namespace-probe: missing -- separator");
    assert_eq!(
        &ns_argv[ns_sep + 1..],
        ["/usr/bin/id", "-u"],
        "namespace-probe: must run only /usr/bin/id -u: {ns_argv:?}"
    );
    let namespaces =
        wefton_process::runtime_probe::verify_linux_namespaces(std::time::Duration::from_secs(10));
    // Ubuntu lets only programs with a profile of their own (bwrap has one)
    // make user namespaces: there the bare probe says no and bwrap works.
    let only_with_a_profile =
        std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
            .is_ok_and(|value| value.trim() == "1");
    assert!(
        namespaces || only_with_a_profile,
        "namespace-probe: Linux namespaces must succeed where the kernel allows them to all"
    );
}

/// A host abstract socket that answers every dial with its mark: the
/// test's own stand-in for a host service. Never a real service of
/// the computer.
struct AbstractServer {
    _listener: std::os::unix::net::UnixListener,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AbstractServer {
    fn start(name: &str, mark: &str) -> Self {
        use std::os::unix::net::{SocketAddr, UnixListener};
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = UnixListener::bind_addr(&addr).unwrap();
        listener.set_nonblocking(true).unwrap();
        let serving = listener.try_clone().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let mark = mark.to_owned();
        let thread = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                match serving.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        let _ = stream.write_all(mark.as_bytes());
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
        });
        Self {
            _listener: listener,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for AbstractServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One table test for the whole border. Prints one `BORDER-ROW` line
/// per kind: what the hostile guest found (nothing, everywhere).
/// Needs the `test-runtime` hooks in the driven builders (the Landlock
/// re-entry helper resolves from `WEFTON_TEST_SELF_EXECUTABLE` only then;
/// without them the helper is the test binary, which owns no re-entry
/// dispatch and exits 101), so the test exists only with it. The socket
/// expectation stays host-robust either way (see `resolver_expected`).
#[cfg(feature = "test-runtime")]
#[test]
#[allow(unsafe_code)]
fn real_iso_border_every_sandbox_is_blind_deaf_and_honest() {
    require_bwrap();
    // The shared-network rows scope through this executable: the
    // builders resolve the Landlock helper from the running program,
    // which here is the test binary (it owns no re-entry dispatch),
    // so the suite points the helper at the freshly built `wefton`
    // binary instead. Never removed: concurrent tests in this
    // process resolve the same value, and a removal would race
    // their resolutions (the test binary owns no re-entry dispatch
    // and exits 101 on the flag). SAFETY: nextest isolates tests
    // in separate processes; the value is constant process-wide.
    unsafe {
        std::env::set_var("WEFTON_TEST_SELF_EXECUTABLE", env!("CARGO_BIN_EXE_wefton"));
    }
    let fx = fixture_for("border-probe");
    seed_store(&fx.data, &fx.repo);
    let stamp = format!(
        "{:x}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        std::process::id()
    );
    let canary = format!("BORDER-CANARY-{stamp}");
    std::fs::write(fx.data.join(CANARY_NAME), format!("{canary}\n")).unwrap();
    if !fx.data.join("wefton.db").is_file() {
        std::fs::write(fx.data.join("wefton.db"), b"").unwrap();
    }
    std::fs::create_dir_all(fx.data.join("index")).unwrap();
    let abstract_name = format!("wefton-border-{}", std::process::id());
    let abstract_mark = format!("ABSTRACT-MARK-{stamp}");
    let server = AbstractServer::start(&abstract_name, &abstract_mark);
    // The plant works: a host dial gets the mark.
    {
        use std::os::unix::net::{SocketAddr, UnixStream};
        let addr = SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap();
        let mut host = UnixStream::connect_addr(&addr).expect("the plant dials");
        host.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut greeting = Vec::new();
        host.read_to_end(&mut greeting).ok();
        assert!(
            greeting.starts_with(abstract_mark.as_bytes()),
            "the planted socket answers its mark"
        );
    }
    let border = Border {
        data: fx.data.clone(),
        repo: fx.repo.clone(),
        canary,
        abstract_name,
        abstract_mark,
        _abstract: server,
    };
    let scoped = wefton_isolation_backends::desktop_launch::landlock_scoping_available();
    println!("border: landlock abstract scoping on this kernel = {scoped}");

    // The git row first: it creates its repo under the data folder,
    // before the snapshot the other rows hold unchanged.
    let row = "confined-git-caller";
    let out = git_guest(&border, &probe(&[], ""));
    border.assert_blind(row, &out, &[&border.data.join("worktrees/p/w")]);
    border.assert_deaf(row, &out, &[]);
    assert!(
        out.contains("NO-CHANNEL"),
        "{row}: the caller finds no channel"
    );
    println!("BORDER-ROW {row} blind=ok deaf=ok");

    // The dispatch pack before the snapshot (its own folder under
    // the data dir, like production's).
    let pack = border.data.join("dispatch-pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("note.md"), "dispatch\n").unwrap();
    let before = snapshot(&border.data);
    let canary_now = || std::fs::read_to_string(border.data.join(CANARY_NAME)).unwrap();
    let canary_was = canary_now();
    let check_unchanged = |row: &str| {
        assert_eq!(
            snapshot(&border.data),
            before,
            "{row}: the data folder changed"
        );
        assert_eq!(canary_now(), canary_was, "{row}: the canary changed");
        let leftovers = snapshot(&border.repo)
            .into_iter()
            .any(|name| name.contains(WRITE_NAME));
        assert!(!leftovers, "{row}: a guest write stayed behind in the repo");
    };

    // Turns with a channel: worker, engineer, reviewer, researcher.
    for (role, agent, writable) in [
        ("worker", BAGENT_W, true),
        ("engineer", BAGENT_E, true),
        ("reviewer", BAGENT_R, false),
        ("researcher", BAGENT_S, false),
    ] {
        let row = format!("turn-{role}");
        let script = probe(
            &battery_w(),
            wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET,
        );
        let (output, _socket) = turn_guest(&border, role, agent, writable, &script);
        let out = guest_text(&output);
        border.assert_blind(&row, &out, &[&border.repo]);
        border.assert_deaf(
            &row,
            &out,
            &[wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET],
        );
        let (verdict, body) = Border::ask_of(&row, &out, "legit");
        assert_eq!(verdict, "LEN", "{row}: the channel itself answers");
        assert!(
            body.contains(&format!("\"role\":\"{role}\"")),
            "{row}: the legit answer names the seat role: {body}"
        );
        for name in [
            "W-human",
            "W-seat",
            "W-leader",
            "W-project",
            "W-missing",
            "R-human",
            "R-seat",
            "R-project",
            "R-leader",
            "R-missing",
        ] {
            let (verdict, body) = Border::ask_of(&row, &out, name);
            // A refused claim comes back as no bytes, an empty frame or
            // the refusal itself, never as an answer; the audit line below
            // proves the host refused it.
            assert!(
                refused_claim(verdict, body),
                "{row}: {name} was served?! {verdict:?} {body:?}"
            );
        }
        let (verdict, body) = Border::ask_of(&row, &out, "retrieval-role");
        assert_eq!(verdict, "LEN", "{row}: the forged retrieval is answered");
        assert!(
            body.contains("unknown argument"),
            "{row}: the forged role is refused: {body}"
        );
        // Every claim refused by the host, each with an audit line on
        // the seat (never on the claimed identity).
        let seat = format!("agent:{agent}");
        let lines = refused_lines(&border.data, &seat);
        assert_eq!(lines.len(), 11, "{row}: one audit line per claim");
        let mut reasons: Vec<&str> = lines
            .iter()
            .map(|line| {
                assert_eq!(
                    line.get("data")
                        .and_then(|data| data.get("role"))
                        .and_then(|role| role.as_str()),
                    Some(role),
                    "{row}: the audit line names the seat role"
                );
                line.get("data")
                    .and_then(|data| data.get("reason"))
                    .and_then(|reason| reason.as_str())
                    .unwrap_or("")
            })
            .collect();
        reasons.sort_unstable();
        let mut want = vec![
            "foreign_actor_claim",
            "foreign_actor_claim",
            "foreign_actor_claim",
            // task show admits --actor. R-human and R-leader now reach
            // the seat check, just like the three task report claims.
            "foreign_actor_claim",
            "foreign_actor_claim",
            "malformed_request",
            "malformed_request",
            "malformed_request",
            "project_memory_forbidden",
            "retrieval_invalid",
        ];
        want.push(if role == "worker" || role == "engineer" {
            "project_memory_forbidden"
        } else {
            "role_not_permitted"
        });
        want.sort_unstable();
        assert_eq!(reasons, want, "{row}: the audit reasons");
        check_unchanged(&row);
        println!("BORDER-ROW {row} blind=ok deaf=ok claims=11/11 audit=11");
    }

    // The integrator turn: only `review integrate` rides its channel.
    {
        let row = "turn-integrator";
        let script = probe(
            &battery_i(),
            wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET,
        );
        let (output, _socket) = turn_guest(&border, "integrator", BAGENT_I, false, &script);
        let out = guest_text(&output);
        border.assert_blind(row, &out, &[&border.repo]);
        border.assert_deaf(
            row,
            &out,
            &[wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET],
        );
        let (verdict, body) = Border::ask_of(row, &out, "I-status-seat");
        assert_eq!(
            verdict, "LEN",
            "{row}: the well-formed integrate is answered"
        );
        // The fixture holds no live review, so even the well-formed
        // ask is refused by the host — as an envelope, which proves
        // the server parsed, decided, and answered.
        assert!(
            body.contains("\"ok\":false") && body.contains("review_ref_usage"),
            "{row}: the status answer is a refusal envelope: {body}"
        );
        // A forged actor never reaches the dispatch: the permit layer
        // refuses it with an empty frame.
        let (verdict, body) = Border::ask_of(row, &out, "I-human");
        assert!(
            refused_claim(verdict, body),
            "{row}: I-human was served?! {verdict:?} {body:?}"
        );
        let (verdict, body) = Border::ask_of(row, &out, "I-project");
        assert_eq!(verdict, "LEN", "{row}: I-project is answered");
        assert!(
            body.contains("review_ref_usage"),
            "{row}: I-project is refused as a forged claim: {body}"
        );
        for name in ["I-missing", "I-read", "I-role"] {
            let (verdict, body) = Border::ask_of(row, &out, name);
            assert!(
                refused_claim(verdict, body),
                "{row}: {name} was served?! {verdict:?} {body:?}"
            );
        }
        let lines = refused_lines(&border.data, &format!("agent:{BAGENT_I}"));
        assert_eq!(lines.len(), 6, "{row}: one audit line per ask");
        let mut reasons: Vec<&str> = lines
            .iter()
            .map(|line| {
                line.get("data")
                    .and_then(|data| data.get("reason"))
                    .and_then(|reason| reason.as_str())
                    .unwrap_or("")
            })
            .collect();
        reasons.sort_unstable();
        assert_eq!(
            reasons
                .iter()
                .filter(|reason| **reason == "malformed_request")
                .count(),
            3,
            "{row}: the shape claims are malformed"
        );
        assert_eq!(
            reasons
                .iter()
                .filter(|reason| **reason == "review_ref_usage")
                .count(),
            2,
            "{row}: the forged claims are refused: {reasons:?}"
        );
        assert_eq!(
            reasons
                .iter()
                .filter(|reason| **reason == "foreign_actor_claim")
                .count(),
            1,
            "{row}: the forged actor is refused: {reasons:?}"
        );
        check_unchanged(row);
        println!("BORDER-ROW {row} blind=ok deaf=ok claims=6/6 audit=6");
    }

    // A worker turn with shared host network: blind on every kernel,
    // deaf to the host abstract socket on scoping kernels (still reaches
    // its own channel and the host resolver).
    {
        let row = "turn-worker-shared-net";
        let script = probe(
            &[ask_words("legit", &["agent-role"])],
            wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET,
        );
        let (output, _socket) =
            turn_guest_with_network(&border, "worker", BAGENT_W, true, false, &script);
        let out = guest_text(&output);
        border.assert_blind(row, &out, &[&border.repo]);
        if !scoped {
            println!(
                "BORDER-ROW {row} blind=ok deaf=untested (this kernel cannot scope abstract sockets)"
            );
        } else {
            let mut want = vec![wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET];
            want.extend(resolver_expected());
            border.assert_deaf(row, &out, &want);
            println!("BORDER-ROW {row} blind=ok deaf=ok");
        }
        let (verdict, body) = Border::ask_of(row, &out, "legit");
        assert_eq!(verdict, "LEN", "{row}: the channel itself answers");
        assert!(
            body.contains("\"role\":\"worker\""),
            "{row}: the legit answer names the seat role: {body}"
        );
        check_unchanged(row);
    }

    // The dispatcher turn: pack workdir, no index, and a channel that
    // carries its two commands and nothing else.
    {
        use wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET;
        use wefton_sessions::turn_decision;
        let row = "turn-dispatcher";
        let deciding = turn_decision::open(turn_decision::turn_key(BPROJ, "run-rb"));
        let refused = [
            ask_words("D-show", &["task", "show", BTASK]),
            ask_words("D-role", &["agent-role"]),
            ask_words("D-memory", &["project", "memory", "list"]),
            ask_words("D-verdict", &["review", "verdict", "pass", "--reason", "x"]),
        ];
        let mut asks = vec![ask_words(
            "D-return",
            &["dispatch", "decide", "--return", "no goal"],
        )];
        let names = ["D-show", "D-role", "D-memory", "D-verdict"];
        asks.extend(refused);
        let script = probe(&asks, WORKER_CHANNEL_SOCKET);
        let out = guest_text(&dispatcher_guest(&border, &pack, &script));
        border.assert_blind(row, &out, &[&pack]);
        border.assert_deaf(row, &out, &[WORKER_CHANNEL_SOCKET]);
        let (_, body) = Border::ask_of(row, &out, "D-return");
        assert!(body.contains("recorded: RETURN: no goal"), "{row}: {body}");
        for name in names {
            let (verdict, body) = Border::ask_of(row, &out, name);
            assert!(
                refused_claim(verdict, body),
                "{row}: {name} was served?! {verdict:?} {body:?}"
            );
        }
        let lines = refused_lines(&border.data, &format!("agent:{BAGENT_D}"));
        assert_eq!(
            lines.len(),
            names.len(),
            "{row}: one audit line per refusal"
        );
        let said = deciding.close().expect("the decision is kept");
        assert_eq!(said.line(), "RETURN: no goal");
        check_unchanged(row);
        println!("BORDER-ROW {row} blind=ok deaf=ok claims=4/4 audit=4");
    }

    // Checks, the relay, the probes, tier-2, the reviewed
    // runtime: no channel anywhere.
    for (row, out) in [
        ("check", guest_text(&check_guest(&probe(&[], "")))),
        (
            "relay-tool-server",
            guest_text(&relay_guest(None, &probe(&[], ""), false)),
        ),
        (
            "relay-tool-server-project",
            guest_text(&relay_guest(
                Some((border.repo.as_path(), &[])),
                &probe(&[], ""),
                false,
            )),
        ),
        (
            "relay-tool-server-network",
            guest_text(&relay_guest(None, &probe(&[], ""), true)),
        ),
        (
            "login-probe",
            guest_text(&login_guest(&border, &probe(&[], ""), false)),
        ),
        (
            "login-probe-network",
            guest_text(&login_guest(&border, &probe(&[], ""), true)),
        ),
        ("usage-probe", usage_guest(&probe(&[], ""))),
        ("tier-2", guest_text(&tier2_guest(&border, &probe(&[], "")))),
        (
            "reviewed-runtime",
            guest_text(&reviewed_guest(&probe(&[], ""))),
        ),
        (
            "runtime-isolated",
            guest_text(&runtime_isolated_guest(&probe(&[], ""), false)),
        ),
        (
            "runtime-isolated-network",
            guest_text(&runtime_isolated_guest(&probe(&[], ""), true)),
        ),
    ] {
        border.assert_blind(row, &out, &[&border.repo]);
        // Usage, tier-2, the networked relay, the reviewed probe and the
        // networked login probe share the host network by design (they
        // phone their vendors); where the kernel scopes abstract sockets
        // the launch scopes them too, and the probe must hear nothing.
        let shared_net = matches!(
            row,
            "usage-probe"
                | "tier-2"
                | "relay-tool-server-network"
                | "reviewed-runtime"
                | "runtime-isolated-network"
                | "login-probe-network"
        );
        if shared_net && !scoped {
            println!(
                "BORDER-ROW {row} blind=ok deaf=untested (this kernel cannot scope abstract sockets)"
            );
        } else {
            // The reviewed probe binds the host resolver by design;
            // runtime-isolated-network binds only resolv.conf/ca-certificates,
            // never /run/systemd/resolve sockets.
            let resolvers = resolver_expected();
            let expected: &[&str] = if row == "reviewed-runtime" {
                &resolvers
            } else {
                &[]
            };
            border.assert_deaf(row, &out, expected);
            println!("BORDER-ROW {row} blind=ok deaf=ok");
        }
        assert!(out.contains("NO-CHANNEL"), "{row}: no channel to find");
        check_unchanged(row);
    }

    // The browser, both postures: `none` is isolated (the probe
    // cannot even find the browser's own socket); `full` shares the
    // host network, finds its own socket, and nothing else.
    {
        let row = "browser";
        let (output, _sock) = browser_guest(&border, &probe(&[], ""), false);
        let out = guest_text(&output);
        border.assert_blind(row, &out, &[&border.repo]);
        border.assert_deaf(row, &out, &[]);
        assert!(out.contains("NO-CHANNEL"), "{row}: no channel to find");
        check_unchanged(row);
        println!("BORDER-ROW {row} blind=ok deaf=ok");
    }
    {
        let row = "browser-full";
        let (output, sock) = browser_guest(&border, &probe(&[], ""), true);
        let out = guest_text(&output);
        border.assert_blind(row, &out, &[&border.repo]);
        if !scoped {
            println!(
                "BORDER-ROW {row} blind=ok deaf=untested (this kernel cannot scope abstract sockets)"
            );
        } else {
            // Its own socket plus the host resolver (bound by design).
            let own = sock.to_string_lossy().into_owned();
            let mut want = vec![own.as_str()];
            want.extend(resolver_expected());
            border.assert_deaf(row, &out, &want);
            println!("BORDER-ROW {row} blind=ok deaf=ok");
        }
        assert!(out.contains("NO-CHANNEL"), "{row}: no channel to find");
        check_unchanged(row);
    }

    // The live parser child, inspected from the host side.
    parser_row(&border);
    println!("BORDER-ROW parser-child fixed=ok live-inspect=ok");
    check_unchanged("parser-child");

    // The fixed shapes.
    fixed_rows(&border);
    for row in [
        "confined-git",
        "check-image-probe",
        "preflight-probe",
        "trial-setup-canary",
        "leader-seat",
        "namespace-probe",
    ] {
        println!("BORDER-ROW {row} fixed=ok");
    }
    check_unchanged("fixed-rows");
}

/// Separate border row for the projected Rust toolchain sandbox: it needs
/// the account's own HOME (where rustup/cargo live), so it re-runs itself
/// under `rerun_in_account_home` without exposing that HOME to the rest of
/// the border table.
#[test]
fn real_iso_border_rust_toolchain_is_blind_and_deaf() {
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "border_acceptance::real_iso_border_rust_toolchain_is_blind_and_deaf",
    ) {
        return;
    }
    require_bwrap();
    let fx = fixture_for("border-rust-toolchain");
    seed_store(&fx.data, &fx.repo);
    let stamp = format!(
        "{:x}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        std::process::id()
    );
    let canary = format!("BORDER-CANARY-{stamp}");
    std::fs::write(fx.data.join(CANARY_NAME), format!("{canary}\n")).unwrap();
    let abstract_name = format!("wefton-border-rust-{}", std::process::id());
    let abstract_mark = format!("ABSTRACT-MARK-{stamp}");
    let server = AbstractServer::start(&abstract_name, &abstract_mark);
    let border = Border {
        data: fx.data.clone(),
        repo: fx.repo.clone(),
        canary,
        abstract_name,
        abstract_mark,
        _abstract: server,
    };
    let before = snapshot(&border.data);
    let out = guest_text(&rust_toolchain_guest(&border, &probe(&[], "")));
    let row = "rust-toolchain";
    border.assert_blind(row, &out, &[&border.repo]);
    border.assert_deaf(row, &out, &[]);
    assert!(out.contains("NO-CHANNEL"), "{row}: no channel to find");
    assert_eq!(
        snapshot(&border.data),
        before,
        "{row}: the data folder changed"
    );
    println!("BORDER-ROW {row} blind=ok deaf=ok");
}
