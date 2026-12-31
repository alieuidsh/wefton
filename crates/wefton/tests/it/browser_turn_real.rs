//! The browser worker belongs to the TURN. One long-lived
//! sandbox holds the turn: the helper starts the agent inside it and keeps
//! the door, and every `wefton browser` call runs in its own process group
//! AND its own session (as real CLIs do) and ends that group after the
//! call. The page still lives on, because the worker is the helper's
//! child in its own session, not the call's.
//!
//! The stand-in agent is a small script inside the sandbox: it runs each
//! call as `setsid wefton browser ...`, then ends every stray of that
//! call's group (never by group or by name: every stray is signalled by
//! its own positive process id). On the branch before the turn worker
//! (5dd1159d07) the worker is the call's child, so the flow test below is
//! red there; with the door it stays green.
//!
//! The engine binary comes from `WEFTON_ENGINE_PROGRAM` (a published
//! build with the engine linked in); without it the tests skip, because
//! the main-workspace binary has no engine linked in. With
//! `WEFTON_REQUIRE_REAL_BWRAP=1` a sandbox failure fails the test.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::path::PathBuf;

fn require_real() -> bool {
    std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1")
}

fn engine_program() -> Option<PathBuf> {
    std::env::var_os("WEFTON_ENGINE_PROGRAM").map(PathBuf::from)
}

fn unique_base(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "wefton-turn-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ))
}

fn skip(what: &str) -> bool {
    if require_real() {
        panic!("real bubblewrap run required but {what}");
    }
    eprintln!("SKIP browser turn test: {what}");
    true
}

/// The stand-in agent: it runs inside the turn sandbox, serves one call
/// at a time from `req/`, and reports to `res/`. Every browser call runs
/// in its own session; after the call every stray of that call is ended
/// by its own process id, the way real CLIs end the call's group.
const AGENT_PY: &str = r#"
import fcntl, json, os, signal, socket, struct, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
BASE = sys.argv[1]
REQ = BASE + '/req'
RES = BASE + '/res'
BIN = BASE + '/bin/wefton'
WORK = BASE + '/work'
ROOT = '/run/wefton-turn'
TURN = os.path.join(ROOT if os.path.isdir(ROOT) else os.environ.get('TMPDIR', '/tmp'), 'wefton-turn-browser')
DOOR = TURN + '/door.sock'
os.makedirs('/run/wefton-worker', exist_ok=True)
open('/run/wefton-worker/cli.sock', 'w').close()
def children_of(root):
    kids = {}
    try:
        names = os.listdir('/proc')
    except OSError:
        return []
    for name in names:
        if not name.isdigit():
            continue
        pid = int(name)
        if pid <= 1 or pid == os.getpid():
            continue
        try:
            with open('/proc/%d/stat' % pid) as handle:
                stat = handle.read()
        except OSError:
            continue
        close = stat.rfind(')')
        if close < 0:
            continue
        try:
            ppid = int(stat[close + 2:].split()[1])
        except (IndexError, ValueError):
            continue
        kids.setdefault(ppid, []).append(pid)
    tree = [root]
    index = 0
    while index < len(tree):
        for child in kids.get(tree[index], []):
            if child not in tree:
                tree.append(child)
        index += 1
    return [pid for pid in tree if pid != root]
def kill_pids(pids, sig):
    done = []
    for pid in pids:
        if pid <= 1 or pid == os.getpid():
            continue
        try:
            os.kill(pid, sig)
            done.append(pid)
        except OSError:
            pass
    return done
def run_call(argv, env):
    full = dict(os.environ)
    full.update(env or {})
    proc = subprocess.Popen(['setsid', BIN, 'browser'] + argv, cwd=WORK, env=full,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = proc.communicate(timeout=120)
    except subprocess.TimeoutExpired:
        proc.kill()
        out, err = proc.communicate()
    for stray in children_of(proc.pid):
        kill_pids([stray], signal.SIGKILL)
    code = proc.returncode
    text = out.decode('utf-8', 'replace').strip()
    try:
        reply = json.loads(text)
    except ValueError:
        message = err.decode('utf-8', 'replace').strip()
        reason = ''
        at = message.rfind('(reason=')
        if at >= 0:
            reason = message[at + 8:].split(')')[0]
        reply = {'ok': False, 'reason': reason, 'message': message, 'code': code}
    return {'code': code, 'reply': reply}
def cmdline_of(pid):
    try:
        with open('/proc/%d/cmdline' % pid, 'rb') as handle:
            return handle.read().replace(b'\0', b' ').decode('utf-8', 'replace')
    except OSError:
        return ''
SERVER = {}
def link_up_lo():
    # The unshared network namespace starts with loopback down; as root in
    # the user namespace this agent may raise it for its own tests.
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        fcntl.ioctl(sock.fileno(), 0x8914, struct.pack('16sh', b'lo', 0x1 | 0x40))
        sock.close()
    except OSError:
        pass
def serve_http(spec):
    link_up_lo()
    routes = spec.get('routes', {})
    collected = []
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass
        def _send(self, code, ctype, body):
            if isinstance(body, str):
                body = body.encode()
            self.send_response(code)
            self.send_header('Content-Type', ctype)
            self.send_header('Content-Length', str(len(body)))
            # The file-page probes fetch the http controls cross-origin.
            self.send_header('Access-Control-Allow-Origin', '*')
            self.end_headers()
            self.wfile.write(body)
        def do_POST(self):
            self.connection.settimeout(5)
            if self.path != '/signin' or '/signin' not in routes:
                return self.send_error(404)
            body = self.rfile.read(min(256, int(self.headers.get('Content-Length', '0'))))
            if body != b'user=demo&pw=orchid47':
                return self._send(403, 'text/plain', 'Wrong account')
            self.send_response(303)
            self.send_header('Set-Cookie', 'demo_session=active; HttpOnly; Path=/')
            self.send_header('Location', '/home')
            self.end_headers()
        def do_GET(self):
            path = self.path.split('?')[0]
            if '/signin' in routes and path in ('/home', '/account'):
                if self.headers.get('Cookie') != 'demo_session=active':
                    return self._send(200, 'text/html', '<body>Guest</body>')
            if path == '/collect':
                collected.append(self.path)
                self._send(200, 'text/plain', 'ok')
                return
            route = routes.get(path)
            if route is None:
                self._send(404, 'text/plain', 'no route')
                return
            if 'redirect' in route:
                self.send_response(302)
                self.send_header('Location', route['redirect'])
                self.send_header('Access-Control-Allow-Origin', '*')
                self.end_headers()
                return
            # A route may name delay_ms (OBSCURA r11: the first of many
            # ordered scripts answers late); the threading server keeps
            # serving the other routes while it sleeps.
            delay = route.get('delay_ms', 0)
            if delay:
                time.sleep(delay / 1000.0)
            self._send(200, route.get('type', 'text/html'), route.get('body', ''))
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    SERVER['server'] = server
    SERVER['collected'] = collected
    return {'port': port}
def list_workers():
    hosts, engines = [], []
    try:
        names = os.listdir('/proc')
    except OSError:
        return {'hosts': hosts, 'engines': engines}
    for name in names:
        if not name.isdigit():
            continue
        pid = int(name)
        line = cmdline_of(pid)
        if BASE not in line:
            continue
        if '--wefton-browser-in-sandbox' in line:
            hosts.append(pid)
        if '--wefton-browser-engine' in line:
            engines.append(pid)
    return {'hosts': sorted(hosts), 'engines': sorted(engines)}
def door_once(payload, wait_reply):
    try:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(5)
        sock.connect(DOOR)
        sock.sendall(payload)
        if not wait_reply:
            sock.close()
            return 'sent'
        out = b''
        try:
            while not out.endswith(b'\n'):
                chunk = sock.recv(4096)
                if not chunk:
                    break
                out += chunk
        except socket.timeout:
            pass
        sock.close()
        return out.decode('utf-8', 'replace') if out else 'dropped'
    except OSError as error:
        return 'failed: %s' % error
def door_stat():
    try:
        mode = oct(os.stat(DOOR).st_mode & 0o777)
        parent = oct(os.stat(os.path.dirname(DOOR)).st_mode & 0o777)
        return {'sock_mode': mode, 'dir_mode': parent}
    except OSError as error:
        return {'error': str(error)}
def turn_tree():
    root = os.getpid()
    while True:
        try:
            with open('/proc/%d/stat' % root) as handle:
                stat = handle.read()
            ppid = int(stat[stat.rfind(')') + 2:].split()[1])
        except (OSError, IndexError, ValueError):
            break
        if ppid <= 1:
            break
        if BASE not in cmdline_of(ppid):
            break
        root = ppid
    members = [root] + children_of(root)
    return {'root': root, 'members': sorted(members)}
def proc_state(pid):
    try:
        with open('/proc/%d/stat' % pid) as handle:
            stat = handle.read()
        return stat[stat.rfind(')') + 2:].split()[2]
    except (OSError, IndexError):
        return '?'
def fd_targets(pid):
    out = {}
    try:
        names = os.listdir('/proc/%d/fd' % pid)
    except OSError:
        return out
    for name in names:
        try:
            out[name] = os.readlink('/proc/%d/fd/%s' % (pid, name))
        except OSError:
            pass
    return out
def cgroup_of(pid):
    try:
        with open('/proc/%d/cgroup' % pid) as handle:
            return handle.read().strip()
    except OSError:
        return ''
def rss_kb(pid):
    try:
        with open('/proc/%d/status' % pid) as handle:
            for line in handle:
                if line.startswith('VmRSS:'):
                    return int(line.split()[1])
    except (OSError, IndexError, ValueError):
        pass
    return 0
def wefton_env(pid):
    try:
        with open('/proc/%d/environ' % pid, 'rb') as handle:
            raw = handle.read()
    except OSError:
        return {}
    out = {}
    keep = (b'WEFTON_', b'HTTP_PROXY=', b'HTTPS_PROXY=', b'NO_PROXY=', b'SSL_CERT_FILE=', b'SSL_CERT_DIR=')
    for item in raw.split(b'\0'):
        if item.startswith(keep) and b'=' in item:
            key, value = item.split(b'=', 1)
            out[key.decode()] = value.decode('utf-8', 'replace')
    return out
n = 0
open(RES + '/ready.done', 'w').close()
while True:
    want = REQ + '/%03d.json' % n
    if not os.path.exists(want):
        time.sleep(0.02)
        continue
    with open(want) as handle:
        job = json.load(handle)
    if 'call' in job:
        answer = run_call(job['call'], job.get('env'))
    elif 'exit' in job:
        answer = {'bye': True}
        with open(RES + '/%03d.json' % n, 'w') as handle:
            json.dump(answer, handle)
        open(RES + '/%03d.done' % n, 'w').close()
        sys.exit(job['exit'])
    elif 'kill_pids' in job:
        answer = {'killed': kill_pids(job['kill_pids'], job.get('sig', signal.SIGKILL))}
    elif 'list_workers' in job:
        answer = list_workers()
    elif 'door_send' in job:
        answer = {'replies': [door_once(line.encode() + b'\n', True) for line in job['door_send']]}
    elif 'door_many' in job:
        outs = []
        def one():
            outs.append(door_once(b'wefton-turn-browser-v1\n', True))
        threads = [threading.Thread(target=one) for _ in range(job['door_many'])]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        answer = {'replies': outs}
    elif 'calls' in job:
        outs = [None] * len(job['calls'])
        def one(index, argv):
            outs[index] = run_call(argv, None)
        threads = [threading.Thread(target=one, args=(index, argv))
                   for index, argv in enumerate(job['calls'])]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        answer = {'replies': [item['reply'] for item in outs]}
    elif 'worker_fds' in job:
        answer = {'fds': {str(pid): fd_targets(pid) for pid in list_workers()['hosts']}}
    elif 'cgroups' in job:
        workers = list_workers()
        answer = {'self': cgroup_of(os.getpid()),
                  'hosts': {str(pid): cgroup_of(pid) for pid in workers['hosts']},
                  'engines': {str(pid): cgroup_of(pid) for pid in workers['engines']},
                  'rss': {str(pid): rss_kb(pid) for pid in workers['hosts'] + workers['engines']}}
    elif 'tree_states' in job:
        members = turn_tree()['members']
        answer = {'states': {str(pid): proc_state(pid) for pid in members}}
    elif 'worker_env' in job:
        workers = list_workers()
        answer = {'hosts': {str(pid): wefton_env(pid) for pid in workers['hosts']},
                  'agent': wefton_env(os.getpid())}
    elif 'serve_http' in job:
        answer = serve_http(job['serve_http'])
    elif 'collected' in job:
        answer = {'hits': list(SERVER.get('collected', []))}
    elif 'door_stat' in job:
        answer = door_stat()
    elif 'tree' in job:
        answer = turn_tree()
    elif 'ppid' in job:
        answer = {'ppid': os.getppid()}
    elif 'self' in job:
        answer = {'pid': os.getpid()}
    else:
        answer = {'error': 'unknown job'}
    with open(RES + '/%03d.json' % n, 'w') as handle:
        json.dump(answer, handle)
    open(RES + '/%03d.done' % n, 'w').close()
    n += 1
"#;

/// One turn: one long-lived sandbox whose helper runs the stand-in agent
/// and keeps the browser door for the whole turn.
struct Turn {
    base: PathBuf,
    next: u32,
    child: std::process::Child,
}

impl Turn {
    fn start(name: &str) -> Option<Turn> {
        Turn::start_inner(name, false)
    }

    /// A degraded turn: the launcher-made turn folder is a file, so the
    /// supervisor cannot make its door and the agent runs without one.
    fn start_degraded(name: &str) -> Option<Turn> {
        Turn::start_inner(name, true)
    }

    fn start_inner(name: &str, degrade: bool) -> Option<Turn> {
        if engine_program().is_none() {
            eprintln!("SKIP browser turn test: no WEFTON_ENGINE_PROGRAM in this run");
            return None;
        }
        let probe = std::process::Command::new("bwrap")
            .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
            .output();
        if probe.is_ok_and(|output| !output.status.success()) && skip("bubblewrap unusable") {
            return None;
        }
        let base = unique_base(name);
        let _ = std::fs::remove_dir_all(&base);
        use std::os::unix::fs::DirBuilderExt as _;
        for dir in ["work", "tmp", "run", "home", "bin", "req", "res"] {
            // The turn socket requires private ancestors even under umask 0002.
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(base.join(dir))
                .unwrap();
        }
        std::fs::copy(engine_program().unwrap(), base.join("bin/wefton")).unwrap();
        std::fs::write(
            base.join("work/index.html"),
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>engine page</title></head>\
             <body><h1>\u{6587}\u{50b3}\u{5b57}\u{6e2c}\u{9a57} engine marker</h1>\
             <button id=\"go\" onclick=\"location='page2.html'\">press</button></body></html>",
        )
        .unwrap();
        std::fs::write(
            base.join("work/page2.html"),
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>second</title></head>\
             <body><h1>second page \u{7b2c}\u{4e8c}\u{9801}</h1></body></html>",
        )
        .unwrap();
        std::fs::write(base.join("agent.py"), AGENT_PY).unwrap();
        // The helper's start pipe, the way the launcher holds it.
        let (mut reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        use std::os::fd::AsRawFd as _;
        let fd = writer.as_raw_fd();
        // The guest command is built by the ONE production builder, so
        // the test starts its turn exactly the way the production
        // launcher does (helper with launcher-made turn arguments, then
        // the agent); only the mounts stay test-made, because they inject
        // the engine binary and the stand-in agent. A degraded turn names
        // a file as its turn folder, so no door can ever bind there.
        let turn_arg = if degrade {
            base.join("work/index.html")
        } else {
            base.join("tmp/wefton-turn-browser")
        };
        let guest = wefton_isolation_backends::bwrap_launch::supervised_guest_argv(
            &base.join("bin/wefton"),
            &fd.to_string(),
            &wefton_isolation_backends::bwrap_launch::TurnOpts::new(
                turn_arg.to_string_lossy().into_owned(),
                1024,
                300,
            ),
            &[
                "/usr/bin/python3".to_owned(),
                base.join("agent.py").to_string_lossy().into_owned(),
                base.to_string_lossy().into_owned(),
            ],
        );
        let mut command = std::process::Command::new("bwrap");
        command
            .args([
                "--unshare-user",
                "--unshare-net",
                "--unshare-uts",
                "--unshare-ipc",
                "--uid",
                "0",
                "--gid",
                "0",
                "--tmpfs",
                "/",
                "--tmpfs",
                "/tmp",
                "--tmpfs",
                "/run",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--die-with-parent",
            ])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--ro-bind", "/bin", "/bin"])
            .args(["--ro-bind", "/sbin", "/sbin"])
            .args(["--ro-bind", "/lib", "/lib"])
            .args(["--ro-bind", "/lib64", "/lib64"])
            .args(["--ro-bind", "/etc", "/etc"])
            .arg("--bind")
            .arg(&base)
            .arg(&base)
            // Production starts the sandbox in the work folder (--chdir):
            // the supervisor reads its work folder from there, like the
            // agent reads its own.
            .arg("--chdir")
            .arg(base.join("work"))
            .env("TMPDIR", base.join("tmp"))
            .env("XDG_RUNTIME_DIR", base.join("run"))
            .env("HOME", base.join("home"))
            .env("PATH", "/usr/bin:/bin")
            // The sandbox proxy and certificate variables:
            // the worker keeps exactly these five of the sandbox
            // environment. Localhost bypasses the proxy, so the test
            // server is unaffected.
            .env("HTTP_PROXY", "http://proxy.test:8080")
            .env("HTTPS_PROXY", "http://proxy.test:8080")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt")
            .env("SSL_CERT_DIR", "/etc/ssl/certs")
            .arg("--")
            .args(&guest);
        #[allow(unsafe_code)]
        unsafe {
            use std::os::unix::process::CommandExt as _;
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) if skip(format!("the turn sandbox did not start: {error}").as_str()) => {
                return None;
            }
            Err(error) => panic!("the turn sandbox did not start: {error}"),
        };
        drop(writer);
        // The helper reports its start on the pipe; then the agent says
        // it is ready. Either wait failing means this turn never began.
        let mut first = [0_u8; 1];
        use std::io::Read as _;
        let started = reader
            .set_read_timeout(Some(std::time::Duration::from_secs(20)))
            .is_ok()
            && reader.read_exact(&mut first).is_ok()
            && first == [1];
        if !started {
            let _ = child.kill();
            if skip("the turn helper did not start") {
                return None;
            }
        }
        let ready = base.join("res/ready.done");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !ready.exists() {
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                if skip("the stand-in agent never became ready") {
                    return None;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        drop(reader);
        Some(Turn {
            base,
            next: 0,
            child,
        })
    }

    /// Run one job on the stand-in agent and return its answer.
    fn job(&mut self, job: serde_json::Value) -> serde_json::Value {
        let n = self.next;
        self.next += 1;
        std::fs::write(
            self.base.join(format!("req/{n:03}.json")),
            serde_json::to_string(&job).unwrap(),
        )
        .unwrap();
        let done = self.base.join(format!("res/{n:03}.done"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(150);
        while !done.exists() {
            if std::time::Instant::now() > deadline {
                panic!("the stand-in agent never answered job {n}: {job}");
            }
            if self.child.try_wait().ok().flatten().is_some() {
                panic!("the turn ended while job {n} was waiting: {job}");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let text = std::fs::read_to_string(self.base.join(format!("res/{n:03}.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// Run one `wefton browser` call in its own session; the stand-in ends
    /// that call's group afterwards, as real CLIs do.
    fn call(&mut self, argv: &[&str], env: &HashMap<String, String>) -> serde_json::Value {
        let answer = self.job(serde_json::json!({
            "call": argv,
            "env": env,
        }));
        answer.get("reply").cloned().unwrap_or(answer)
    }

    fn no_env() -> HashMap<String, String> {
        HashMap::new()
    }

    fn page(&self) -> String {
        format!("file://{}/work/index.html", self.base.display())
    }

    fn workers(&mut self) -> (Vec<u64>, Vec<u64>) {
        let answer = self.job(serde_json::json!({"list_workers": true}));
        let hosts = answer
            .get("hosts")
            .and_then(|value| value.as_array())
            .map(|items| items.iter().filter_map(|item| item.as_u64()).collect())
            .unwrap_or_default();
        let engines = answer
            .get("engines")
            .and_then(|value| value.as_array())
            .map(|items| items.iter().filter_map(|item| item.as_u64()).collect())
            .unwrap_or_default();
        (hosts, engines)
    }

    /// The turn tree as seen from inside: the outermost process whose
    /// command line names this turn, and every member below it.
    fn tree(&mut self) -> (u64, Vec<u64>) {
        let answer = self.job(serde_json::json!({"tree": true}));
        let root = answer
            .get("root")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let members = answer
            .get("members")
            .and_then(|value| value.as_array())
            .map(|items| items.iter().filter_map(|item| item.as_u64()).collect())
            .unwrap_or_default();
        (root, members)
    }

    fn kill_from_inside(&mut self, pids: &[u64], sig: i32) -> Vec<u64> {
        let answer = self.job(serde_json::json!({"kill_pids": pids, "sig": sig}));
        answer
            .get("killed")
            .and_then(|value| value.as_array())
            .map(|items| items.iter().filter_map(|item| item.as_u64()).collect())
            .unwrap_or_default()
    }

    /// End the agent cleanly: it exits, the supervisor ends the worker
    /// with the turn and removes the turn folder, and the sandbox ends.
    /// No process and no file of the turn is left.
    fn exit_turn(mut self, code: i32) {
        let _ = self.job(serde_json::json!({"exit": code}));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                assert!(
                    status.code() == Some(code),
                    "the turn ends with the agent's status {code}: {status:?}"
                );
                break;
            }
            if std::time::Instant::now() > deadline {
                panic!("the turn did not end after the agent exited");
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(
            !self.turn_folder().exists(),
            "the supervisor removed the turn folder"
        );
        self.assert_no_workers();
        self.assert_no_files();
        let _ = std::fs::remove_dir_all(&self.base);
    }

    /// Wait until the sandbox child ends and return its status.
    fn wait_child(&mut self, secs: u64) -> std::process::ExitStatus {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs.max(60));
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status;
            }
            if std::time::Instant::now() > deadline {
                panic!("the turn sandbox did not end in time");
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// No browser file outside one folder: used before the host reclaims
    /// the turn folder of a killed turn.
    fn assert_no_files_outside(&self, keep: &PathBuf) {
        let mut leftovers = Vec::new();
        let mut stack = vec![self.base.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if path != *keep {
                        stack.push(path);
                    }
                    continue;
                }
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if name.ends_with(".sock")
                    || name == "session.json"
                    || name == "ended"
                    || name == "door.sock"
                    || name == "cdp.sock"
                    || name == "browser-output.log"
                {
                    leftovers.push(path);
                }
            }
        }
        assert!(
            leftovers.is_empty(),
            "the turn left browser files outside its folder: {leftovers:?}"
        );
    }

    /// No process of this turn may be left: no in-sandbox host and no
    /// engine worker whose command line names this turn's binary.
    fn assert_no_workers(&self) {
        let marker = self.base.join("bin/wefton").to_string_lossy().into_owned();
        let mut leftovers = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(pid) = name.parse::<u32>() else {
                    continue;
                };
                let line = std::fs::read(format!("/proc/{pid}/cmdline"))
                    .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
                    .unwrap_or_default();
                if line.contains(&marker)
                    && (line.contains("--wefton-browser-in-sandbox")
                        || line.contains("--wefton-browser-engine"))
                {
                    leftovers.push(pid);
                }
            }
        }
        assert!(
            leftovers.is_empty(),
            "the turn left worker processes behind: {leftovers:?}"
        );
    }

    /// No file of this turn's browser may be left anywhere the host can
    /// see: no sockets, sessions, reasons or logs, inside the base or in
    /// the shared runtime folders.
    fn assert_no_files(&self) {
        let mut leftovers = Vec::new();
        let mut stack = vec![self.base.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if name.ends_with(".sock")
                    || name == "session.json"
                    || name == "ended"
                    || name == "door.sock"
                    || name == "cdp.sock"
                    || name == "browser-output.log"
                {
                    leftovers.push(path);
                }
            }
        }
        assert!(
            leftovers.is_empty(),
            "the turn left browser files behind: {leftovers:?}"
        );
    }

    fn turn_folder(&self) -> PathBuf {
        self.base.join("tmp/wefton-turn-browser")
    }
}

/// Best-effort host-side tree kill for failure paths: every positive
/// member of the sandbox tree gets the signal, never 0, 1, or this
/// process itself.
fn host_tree_kill(root: u32, sig: i32) {
    if root <= 1 {
        return;
    }
    #[allow(unsafe_code)]
    unsafe {
        let here = std::process::id();
        for _ in 0..2 {
            let mut kids: std::collections::HashMap<u32, Vec<u32>> = Default::default();
            let mut live = Vec::new();
            if let Ok(entries) = std::fs::read_dir("/proc") {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Ok(pid) = name.parse::<u32>() else {
                        continue;
                    };
                    if pid <= 1 || pid == here {
                        continue;
                    }
                    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                        continue;
                    };
                    let Some(close) = stat.rfind(')') else {
                        continue;
                    };
                    let ppid = stat[close + 2..]
                        .split_whitespace()
                        .nth(1)
                        .and_then(|word| word.parse::<u32>().ok())
                        .unwrap_or(0);
                    live.push(pid);
                    kids.entry(ppid).or_default().push(pid);
                }
            }
            if !live.contains(&root) {
                return;
            }
            let mut tree = vec![root];
            let mut index = 0;
            while index < tree.len() {
                let parent = tree[index];
                index += 1;
                if let Some(more) = kids.get(&parent) {
                    for child in more {
                        if !tree.contains(child) {
                            tree.push(*child);
                        }
                    }
                }
            }
            for pid in tree {
                if pid <= 1 || pid == here {
                    continue;
                }
                libc::kill(pid as libc::pid_t, sig);
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // Never signal a reaped number: only a still-running sandbox is
        // ended, descendants first, and a zombie hit in the race is
        // already dead.
        let running = self.child.try_wait().ok().flatten().is_none();
        if running {
            host_tree_kill(self.child.id(), 9);
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn reason_of(reply: &serde_json::Value) -> String {
    reply
        .get("reason")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned()
}

fn first_reference(items: &[serde_json::Value]) -> String {
    items
        .iter()
        .filter_map(|value| value.as_str())
        .find(|line| {
            line.starts_with('e')
                && line
                    .chars()
                    .nth(1)
                    .is_some_and(|cell| cell.is_ascii_digit())
        })
        .and_then(|line| line.split_whitespace().next())
        .unwrap()
        .to_owned()
}

#[test]
fn real_iso_turn_fill_replaces_initial_and_edited_values() {
    let Some(mut turn) = Turn::start("fill") else {
        return;
    };
    std::fs::write(
        turn.base.join("work/index.html"),
        r#"<!doctype html><body>
        <input id="name" value="old"><textarea id="note">draft</textarea>
        <button onclick="document.getElementById('result').textContent =
          'sent:' + document.getElementById('name').value + '/' +
          document.getElementById('note').value">Send</button><p id="result"></p>
        <input readonly value="fixed"><input type="checkbox" checked value="standard">"#,
    )
    .unwrap();
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(opened["ok"], true, "{opened}");
    for (field, text) in [("e1", "First"), ("e1", "Emma"), ("e2", "Revised")] {
        let filled = turn.call(&["act", field, "fill", text], &env);
        assert_eq!(filled["ok"], true, "{filled}");
    }
    let refused = turn.call(&["act", "e4", "fill", "wrong"], &env);
    assert_eq!(refused["ok"], false, "{refused}");
    let checkbox = turn.call(&["act", "e5", "fill", "changed"], &env);
    assert_eq!(checkbox["ok"], false, "{checkbox}");
    let sent = turn.call(&["act", "e3", "click"], &env);
    assert!(snap_text(&sent).contains("sent:Emma/Revised"), "{sent}");
    assert!(snap_text(&sent).contains("standard"), "{sent}");
    turn.exit_turn(0);
}

#[test]
fn real_iso_turn_press_targets_the_named_control() {
    let Some(mut turn) = Turn::start("press") else {
        return;
    };
    std::fs::write(
        turn.base.join("work/index.html"),
        r#"<!doctype html><body>
        <input onkeydown="document.getElementById('out').textContent='first:'+event.key">
        <input onkeydown="document.getElementById('out').textContent='second:'+event.key">
        <input disabled><p id="out">waiting</p>"#,
    )
    .unwrap();
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(opened["ok"], true, "{opened}");
    let filled = turn.call(&["act", "e1", "fill", "First"], &env);
    assert_eq!(filled["ok"], true, "{filled}");
    let pressed = turn.call(&["act", "e2", "press", "Enter"], &env);
    assert!(snap_text(&pressed).contains("second:Enter"), "{pressed}");
    let refused = turn.call(&["act", "e3", "press", "Escape"], &env);
    assert_eq!(refused["ok"], false, "{refused}");
    let after = turn.call(&["snap"], &env);
    assert!(snap_text(&after).contains("second:Enter"), "{after}");
    turn.exit_turn(0);
}

#[test]
fn real_iso_turn_all_keeps_nested_controls_actionable() {
    let Some(mut turn) = Turn::start("nested") else {
        return;
    };
    std::fs::write(
        turn.base.join("work/index.html"),
        r#"<!doctype html><body>
        <button onclick="document.getElementById('out').textContent='sent'"><span>Send</span></button>
        <p id="out">pending</p>"#,
    )
    .unwrap();
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(opened["ok"], true, "{opened}");
    let all = turn.call(&["snap", "--all"], &env);
    let text = snap_text(&all);
    assert!(
        text.contains("e1 button") && text.contains("e2 span"),
        "{all}"
    );
    let clicked = turn.call(&["act", "e1", "click"], &env);
    assert!(snap_text(&clicked).contains("sent"), "{clicked}");
    turn.exit_turn(0);
}

#[test]
fn real_iso_turn_snapshot_keeps_text_past_the_preview() {
    let Some(mut turn) = Turn::start("preview") else {
        return;
    };
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/index.html"),
        format!(
            "<!doctype html><meta charset=utf-8><body><p>{}📍</p><p>Order received</p>\
             <button>{}📍</button><button>{}📍</button>",
            "a".repeat(1499),
            "b".repeat(39),
            "c".repeat(79)
        ),
    )
    .unwrap();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["truncated"], true);
    let preview = snap_text(&opened);
    assert!(preview.contains("e1 button") && !preview.contains("Order received"));
    let file = std::fs::File::open(opened["full_path"].as_str().unwrap()).unwrap();
    let mut text = String::new();
    use std::io::Read as _;
    file.take(8192).read_to_string(&mut text).unwrap();
    assert!(
        text.contains('📍') && text.contains("Order received"),
        "{text}"
    );
    let found = turn.call(&["find", "Order received"], &env);
    assert!(snap_text(&found).contains("Order received"), "{found}");
    turn.exit_turn(0);
}

/// Open, read, click, read, shoot: every call runs in its own session and
/// the stand-in ends that call's group afterwards, yet the page lives on.
/// On the branch before the turn worker the worker is the call's child,
/// so the second call already fails there.
#[test]
fn real_iso_turn_flow_survives_call_groups() {
    let Some(mut turn) = Turn::start("flow") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    assert!(
        opened
            .get("engine")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .contains("built in"),
        "the turn browser is the built-in engine, not a download: {opened}"
    );
    let snap = turn.call(&["snap"], &env);
    let items = snap
        .get("items")
        .and_then(|value| value.as_array())
        .unwrap();
    let text: Vec<&str> = items.iter().filter_map(|value| value.as_str()).collect();
    assert!(
        text.iter()
            .any(|line| line.contains("\u{6587}\u{50b3}\u{5b57}\u{6e2c}\u{9a57}")),
        "the default snapshot reads the page text: {items:?}"
    );
    let reference = first_reference(items);
    let clicked = turn.call(&["act", &reference, "click"], &env);
    assert_eq!(
        clicked.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{clicked}"
    );
    let again = turn.call(&["snap"], &env);
    let page2 = format!("file://{}/work/page2.html", turn.base.display());
    assert_eq!(
        again.get("url").and_then(|value| value.as_str()),
        Some(page2.as_str()),
        "the click landed on the second page: {again}"
    );
    let shot = turn.call(&["shot"], &env);
    assert_eq!(
        shot.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{shot}"
    );
    let path = shot.get("path").and_then(|value| value.as_str()).unwrap();
    let bytes = std::fs::read(path).expect("the shot file exists");
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() > 10_000,
        "the shot is a non-trivial PNG: {} bytes",
        bytes.len()
    );
    let closed = turn.call(&["close"], &env);
    assert_eq!(
        closed.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{closed}"
    );
    turn.exit_turn(0);
}

/// Two turns at once keep their own pages: different doors, different
/// workers, different sessions.
#[test]
fn real_iso_turn_two_agents_keep_their_pages() {
    let Some(mut first) = Turn::start("two-a") else {
        return;
    };
    let Some(mut second) = Turn::start("two-b") else {
        return;
    };
    let env = Turn::no_env();
    let page_a = first.page();
    let page_b = format!("file://{}/work/page2.html", second.base.display());
    assert_eq!(
        first.call(&["open", &page_a], &env).get("ok"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        second.call(&["open", &page_b], &env).get("ok"),
        Some(&serde_json::Value::Bool(true))
    );
    let snap_a = first.call(&["snap"], &env);
    let snap_b = second.call(&["snap"], &env);
    let flat_a = format!("{snap_a}");
    let flat_b = format!("{snap_b}");
    assert!(flat_a.contains("engine marker"), "{flat_a}");
    assert!(flat_b.contains("second page"), "{flat_b}");
    assert!(!flat_a.contains("second page"), "{flat_a}");
    let (hosts_a, _) = first.workers();
    let (hosts_b, _) = second.workers();
    assert_eq!(hosts_a.len(), 1, "{hosts_a:?}");
    assert_eq!(hosts_b.len(), 1, "{hosts_b:?}");
    assert_ne!(hosts_a, hosts_b, "two turns never share a worker");
    first.exit_turn(0);
    second.exit_turn(0);
}

/// The refusals of round 2, through the door: files outside the work
/// folder, private addresses, and the network beyond.
#[test]
fn real_iso_turn_refusals_stay_closed() {
    let Some(mut turn) = Turn::start("refusals") else {
        return;
    };
    let env = Turn::no_env();
    let outside = turn.call(&["open", "file:///etc/hostname"], &env);
    assert_eq!(
        outside.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{outside}"
    );
    assert_eq!(reason_of(&outside), "network_denied");
    let private = turn.call(&["open", "http://127.0.0.1/"], &env);
    assert_eq!(
        private.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{private}"
    );
    let outer = turn.call(&["open", "http://example.com/"], &env);
    assert_eq!(
        outer.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{outer}"
    );
    let _ = turn.call(&["close"], &env);
    turn.exit_turn(0);
}

/// Rubbish on the door is dropped, and the door socket is private: the
/// next browser call still works, with exactly one worker.
#[test]
fn real_iso_turn_door_drops_rubbish() {
    let Some(mut turn) = Turn::start("rubbish") else {
        return;
    };
    let answer = turn.job(serde_json::json!({
        "door_send": [
            "browser worker please",
            "wefton-turn-browser-v",
            "wefton-turn-browser-v1 ",
            " wefton-turn-browser-v1",
            "WEFTON-TURN-BROWSER-V1",
            "",
            &"x".repeat(300),
        ],
    }));
    let replies = answer
        .get("replies")
        .and_then(|value| value.as_array())
        .unwrap();
    assert!(
        replies.iter().all(|reply| reply
            .as_str()
            .is_some_and(|line| line == "dropped" || line.starts_with("failed"))),
        "rubbish is dropped, never answered: {replies:?}"
    );
    let stat = turn.job(serde_json::json!({"door_stat": true}));
    assert_eq!(
        stat.get("sock_mode").and_then(|value| value.as_str()),
        Some("0o600"),
        "the door socket is mode 0600: {stat}"
    );
    assert_eq!(
        stat.get("dir_mode").and_then(|value| value.as_str()),
        Some("0o700"),
        "the turn folder is mode 0700: {stat}"
    );
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let (hosts, _) = turn.workers();
    assert_eq!(hosts.len(), 1, "rubbish started no extra worker: {hosts:?}");
    turn.exit_turn(0);
}

/// A hundred connections at once get the same worker; no second one
/// starts, and the browser still works.
#[test]
fn real_iso_turn_door_serves_a_hundred_connections() {
    let Some(mut turn) = Turn::start("many") else {
        return;
    };
    let answer = turn.job(serde_json::json!({"door_many": 100}));
    let replies = answer
        .get("replies")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(replies.len(), 100);
    let mut pids = std::collections::BTreeSet::new();
    for reply in replies {
        let line = reply.as_str().unwrap_or_default();
        let parsed: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|_| panic!("door reply unreadable: {line:?}"));
        assert_eq!(
            parsed.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{parsed}"
        );
        pids.insert(
            parsed
                .get("pid")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
        );
    }
    assert_eq!(
        pids.len(),
        1,
        "one worker for a hundred connections: {pids:?}"
    );
    let (hosts, _) = turn.workers();
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    turn.exit_turn(0);
}

/// The worker killed in the middle: the next call restarts it through the
/// door and drives the fresh page.
#[test]
fn real_iso_turn_worker_killed_mid_turn_revives() {
    let Some(mut turn) = Turn::start("killed") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let (hosts, _) = turn.workers();
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    turn.kill_from_inside(&hosts.to_vec(), 9);
    let snap = turn.call(&["snap"], &env);
    assert_eq!(
        snap.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "the killed worker is restarted through the door: {snap}"
    );
    let (hosts_after, _) = turn.workers();
    assert_eq!(hosts_after.len(), 1, "{hosts_after:?}");
    assert_ne!(hosts, hosts_after, "the worker is a new process");
    let reopened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        reopened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{reopened}"
    );
    turn.exit_turn(0);
}

/// Six deaths in one turn use up the budget (one start plus five
/// restarts): the next call says so with the reason.
#[test]
fn real_iso_turn_restart_budget_reports_its_reason() {
    let Some(mut turn) = Turn::start("budget") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    for round in 0..6 {
        let (hosts, _) = turn.workers();
        assert_eq!(hosts.len(), 1, "round {round}: {hosts:?}");
        turn.kill_from_inside(&hosts.to_vec(), 9);
        let snap = turn.call(&["snap"], &env);
        if round < 5 {
            assert_eq!(
                snap.get("ok"),
                Some(&serde_json::Value::Bool(true)),
                "round {round}: the worker is restarted: {snap}"
            );
        } else {
            assert_eq!(
                snap.get("ok"),
                Some(&serde_json::Value::Bool(false)),
                "round {round}: the budget is used up: {snap}"
            );
            assert!(
                format!("{snap}").contains("is gone"),
                "the call says why there is no worker: {snap}"
            );
        }
    }
    turn.exit_turn(0);
}

/// The turn ends normally: the agent exits, the supervisor ends the
/// worker with it and removes the turn folder. No process and no file is
/// left, and the turn reports the agent's status.
#[test]
fn real_iso_turn_ends_normally() {
    let Some(mut turn) = Turn::start("end-normal") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    assert!(!turn.workers().0.is_empty());
    turn.exit_turn(0);
}

/// The turn ends on stop: TERM to the supervisor forwards to the agent,
/// ends the worker, and removes the turn folder. No process and no file
/// is left.
#[test]
fn real_iso_turn_ends_on_stop() {
    let Some(mut turn) = Turn::start("end-stop") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    // The supervisor is the agent's parent: stop it, and the whole turn
    // ends the way the launcher stops one.
    let tree = turn.tree();
    let agent = turn.job(serde_json::json!({"ppid": true}));
    let supervisor = agent
        .get("ppid")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    assert!(supervisor > 1, "the agent has a supervisor: {agent}");
    assert!(
        tree.1.contains(&supervisor),
        "the supervisor is in the turn tree"
    );
    turn.kill_from_inside(&[supervisor], 15);
    let status = turn.wait_child(60);
    assert_eq!(
        status.code(),
        Some(143),
        "the stopped turn reports its stop: {status:?}"
    );
    assert!(
        !turn.turn_folder().exists(),
        "the stopped turn removed its folder"
    );
    turn.assert_no_workers();
    turn.assert_no_files();
    let _ = std::fs::remove_dir_all(&turn.base);
}

/// The turn ends when its whole tree is stopped: every member gets TERM,
/// the way a launcher ends a turn over its time limit. What the stopped
/// processes cannot remove, the host reclaims; no process is left either
/// way, and no file survives the reclaim.
#[test]
fn real_iso_turn_ends_on_term_tree() {
    let Some(mut turn) = Turn::start("end-term") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let (_, members) = turn.tree();
    assert!(!members.is_empty());
    turn.kill_from_inside(&members, 15);
    turn.wait_child(60);
    turn.assert_no_workers();
    turn.assert_no_files_outside(&turn.turn_folder());
    // The host reclaims the turn folder, which ends the turn's files.
    let _ = std::fs::remove_dir_all(turn.turn_folder());
    turn.assert_no_files();
    let _ = std::fs::remove_dir_all(&turn.base);
}

/// The turn ends when its whole tree is killed: no process can clean up,
/// so the host reclaims the turn folder. No process is left, and no file
/// survives the reclaim: everything the worker ever wrote was inside the
/// turn folder.
#[test]
fn real_iso_turn_ends_on_kill_tree() {
    let Some(mut turn) = Turn::start("end-kill") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let (hosts_before, _) = turn.workers();
    assert_eq!(hosts_before.len(), 1, "{hosts_before:?}");
    let me = turn.job(serde_json::json!({"self": true}));
    let agent_pid = me.get("pid").and_then(|value| value.as_u64()).unwrap_or(0);
    assert!(agent_pid > 1, "the stand-in agent names itself: {me}");
    let (_, members) = turn.tree();
    assert!(!members.is_empty());
    turn.kill_from_inside(&members, 9);
    turn.wait_child(60);
    // The agent is gone with the tree, so nothing inside answers any
    // more; the host proves what is left from the outside.
    turn.assert_no_workers();
    turn.assert_no_files_outside(&turn.turn_folder());
    // The host reclaims the turn folder, which ends the turn's files.
    let _ = std::fs::remove_dir_all(turn.turn_folder());
    turn.assert_no_files();
    // The kill wave spared only the stand-in itself (a killer never
    // signals its own number); the host ends it by its own number now.
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(agent_pid as libc::pid_t, libc::SIGKILL);
    }
    let _ = std::fs::remove_dir_all(&turn.base);
}

/// A degraded turn (no door can bind) still runs its agent, and every
/// `wefton browser` call says in one sentence that the page tool is off
/// in this turn, with the supervisor's reason.
#[test]
fn real_iso_turn_degraded_says_page_tool_off() {
    let Some(mut turn) = Turn::start_degraded("degraded") else {
        return;
    };
    let env = Turn::no_env();
    let page = turn.page();
    for argv in [&["open", page.as_str()][..], &["snap"][..], &["shot"][..]] {
        let reply = turn.call(argv, &env);
        assert_eq!(
            reply.get("ok"),
            Some(&serde_json::Value::Bool(false)),
            "{argv:?}: {reply}"
        );
        assert_eq!(reason_of(&reply), "turn_browser_off", "{argv:?}: {reply}");
        let message = reply
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        assert!(
            message.contains("page tool is off in this turn"),
            "{argv:?} says the page tool is off in one sentence: {reply}"
        );
    }
    turn.exit_turn(0);
}

/// Two `wefton browser` calls at the same time in one turn: both work,
/// on the one worker, with no second one started.
#[test]
fn real_iso_turn_two_calls_at_once_share_one_worker() {
    let Some(mut turn) = Turn::start("concurrent") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let answer = turn.job(serde_json::json!({
        "calls": [["snap"], ["shot"]],
    }));
    let replies = answer
        .get("replies")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(replies.len(), 2);
    for reply in replies {
        assert_eq!(
            reply.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "two calls at once both work: {replies:?}"
        );
    }
    let page2 = format!("file://{}/work/page2.html", turn.base.display());
    let answer = turn.job(serde_json::json!({
        "calls": [["open", turn.page()], ["open", page2]],
    }));
    let replies = answer
        .get("replies")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(replies.len(), 2);
    for reply in replies {
        assert_eq!(
            reply.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "two opens at once both work: {replies:?}"
        );
    }
    // One worker, but each caller must see the page it actually asked for.
    assert_eq!(replies[0]["url"], turn.page(), "{replies:?}");
    assert_eq!(replies[1]["url"], page2, "{replies:?}");
    assert_ne!(replies[0]["full_path"], replies[1]["full_path"]);
    let (hosts, _) = turn.workers();
    assert_eq!(hosts.len(), 1, "one worker for concurrent calls: {hosts:?}");
    turn.exit_turn(0);
}

/// The worker counts toward the turn: it runs below the supervisor in the
/// same control group as the agent, with measurable resident memory.
#[test]
fn real_iso_turn_worker_counts_toward_turn() {
    let Some(mut turn) = Turn::start("counted") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let answer = turn.job(serde_json::json!({"cgroups": true}));
    let agent_group = answer
        .get("self")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    assert!(!agent_group.is_empty(), "the agent has a control group");
    let hosts = answer
        .get("hosts")
        .and_then(|value| value.as_object())
        .unwrap();
    let engines = answer
        .get("engines")
        .and_then(|value| value.as_object())
        .unwrap();
    assert_eq!(hosts.len(), 1, "{answer}");
    // The host's own command line names the engine flag (it starts the
    // engine), so it matches both lists; the engine is the other one.
    let engines_only: Vec<(&String, &serde_json::Value)> = engines
        .iter()
        .filter(|(pid, _)| !hosts.contains_key(*pid))
        .collect();
    assert_eq!(engines_only.len(), 1, "{answer}");
    for (pid, group) in hosts
        .iter()
        .chain(engines_only.iter().map(|(pid, group)| (*pid, *group)))
    {
        assert_eq!(
            group.as_str().unwrap_or_default(),
            agent_group,
            "worker {pid} is in the turn's control group"
        );
    }
    let rss = answer
        .get("rss")
        .and_then(|value| value.as_object())
        .unwrap();
    for (pid, kb) in rss {
        assert!(
            kb.as_u64().unwrap_or(0) > 0,
            "worker {pid} holds measurable memory"
        );
    }
    let (_, members) = turn.tree();
    for pid in hosts.keys().chain(engines_only.iter().map(|(pid, _)| *pid)) {
        let pid: u64 = pid.parse().unwrap();
        assert!(
            members.contains(&pid),
            "worker {pid} runs below the turn: {members:?}"
        );
    }
    turn.exit_turn(0);
}

/// The worker inherits no door or call descriptors: its standard streams
/// are closed to the turn's log and null, and nothing it holds names the
/// door or another call's files.
#[test]
fn real_iso_turn_worker_inherits_no_door_fds() {
    let Some(mut turn) = Turn::start("nofd") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let answer = turn.job(serde_json::json!({"worker_fds": true}));
    let fds = answer
        .get("fds")
        .and_then(|value| value.as_object())
        .unwrap();
    assert_eq!(fds.len(), 1, "{answer}");
    for (pid, fds) in fds {
        let fds = fds.as_object().unwrap();
        // Standard streams are closed to null and the turn's own log.
        assert_eq!(
            fds.get("0").and_then(|value| value.as_str()),
            Some("/dev/null"),
            "worker {pid}: {fds:?}"
        );
        assert_eq!(
            fds.get("1").and_then(|value| value.as_str()),
            Some("/dev/null"),
            "worker {pid}: {fds:?}"
        );
        for (fd, target) in fds {
            let target = target.as_str().unwrap_or_default();
            assert!(
                !target.contains("door.sock")
                    && !target.contains("/req/")
                    && !target.contains("/res/"),
                "worker {pid} fd {fd} names no door or call file: {target}"
            );
        }
    }
    turn.exit_turn(0);
}

/// Kill and revive twice: no zombie is left in the turn tree at any point.
#[test]
fn real_iso_turn_revive_leaves_no_zombie() {
    let Some(mut turn) = Turn::start("nozombie") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    for round in 0..2 {
        let (hosts, _) = turn.workers();
        assert_eq!(hosts.len(), 1, "round {round}: {hosts:?}");
        turn.kill_from_inside(&hosts.to_vec(), 9);
        let snap = turn.call(&["snap"], &env);
        assert_eq!(
            snap.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "round {round}: the killed worker is restarted: {snap}"
        );
        let answer = turn.job(serde_json::json!({"tree_states": true}));
        let states = answer
            .get("states")
            .and_then(|value| value.as_object())
            .unwrap();
        assert!(!states.is_empty());
        for (pid, state) in states {
            assert_ne!(
                state.as_str(),
                Some("Z"),
                "round {round}: no zombie in the turn tree ({pid})"
            );
        }
    }
    turn.exit_turn(0);
}

/// The launcher's budget and idle time reach the worker, and only the
/// worker: the agent's own environment carries neither. The worker
/// also keeps the sandbox proxy and certificate variables.
#[test]
fn real_iso_turn_worker_env_from_launcher_only() {
    let Some(mut turn) = Turn::start("workerenv") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let answer = turn.job(serde_json::json!({"worker_env": true}));
    let hosts = answer
        .get("hosts")
        .and_then(|value| value.as_object())
        .unwrap();
    assert_eq!(hosts.len(), 1, "{answer}");
    for (pid, env) in hosts {
        let env = env.as_object().unwrap();
        assert_eq!(
            env.get("WEFTON_BROWSER_MEMORY_MB")
                .and_then(|value| value.as_str()),
            Some("1024"),
            "worker {pid} runs under the launcher's budget: {env:?}"
        );
        assert_eq!(
            env.get("WEFTON_BROWSER_IDLE_SECS")
                .and_then(|value| value.as_str()),
            Some("300"),
            "worker {pid} runs under the launcher's idle time: {env:?}"
        );
        // The worker keeps the sandbox proxy and
        // certificate variables, nothing else of the environment.
        for (name, want) in [
            ("HTTP_PROXY", "http://proxy.test:8080"),
            ("HTTPS_PROXY", "http://proxy.test:8080"),
            ("NO_PROXY", "127.0.0.1,localhost"),
            ("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt"),
            ("SSL_CERT_DIR", "/etc/ssl/certs"),
        ] {
            assert_eq!(
                env.get(name).and_then(|value| value.as_str()),
                Some(want),
                "worker {pid} keeps the sandbox {name}: {env:?}"
            );
        }
    }
    let agent = answer
        .get("agent")
        .and_then(|value| value.as_object())
        .unwrap();
    assert!(
        !agent.contains_key("WEFTON_BROWSER_MEMORY_MB")
            && !agent.contains_key("WEFTON_BROWSER_IDLE_SECS"),
        "the agent never sees the worker's budget: {agent:?}"
    );
    turn.exit_turn(0);
}

/// The helper becomes the supervisor when the launcher passes the turn
/// block: it reports its start on the pipe, runs the agent as its child,
/// ends with the agent's status, and leaves no turn folder behind. No
/// engine is needed: the agent exits at once and no worker is ever asked
/// for. The guest words come from the one production builder.
#[test]
fn turn_supervisor_via_exec_helper() {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    for (agent, code) in [("/bin/true", 0), ("/bin/false", 1)] {
        let turndir = unique_base("supervise");
        let _ = std::fs::remove_dir_all(&turndir);
        let (mut reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = writer.as_raw_fd();
        let guest = wefton_isolation_backends::bwrap_launch::supervised_guest_argv(
            std::path::Path::new("wefton"),
            &fd.to_string(),
            &wefton_isolation_backends::bwrap_launch::TurnOpts::new(
                turndir.to_string_lossy().into_owned(),
                1024,
                300,
            ),
            &[agent.to_owned()],
        );
        // The builder's first word is the helper path itself; the test
        // binary is already the helper, so its words start after it.
        assert_eq!(guest[1], "--wefton-bwrap-exec");
        let mut command = crate::harness::ext::wefton_command();
        command.args(&guest[1..]);
        #[allow(unsafe_code)]
        unsafe {
            use std::os::unix::process::CommandExt as _;
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
        drop(writer);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(bytes, vec![1], "the helper reports its start");
        assert_eq!(
            status.code(),
            Some(code),
            "the turn ends with the agent's status"
        );
        assert!(
            !turndir.exists(),
            "no turn folder is left behind for agent {agent}"
        );
        let _ = std::fs::remove_dir_all(&turndir);
    }
}

/// A close is no crash: twenty open/close cycles never touch the restart
/// budget, and the browser still opens afterwards.
#[test]
fn real_iso_turn_close_never_burns_the_budget() {
    let Some(mut turn) = Turn::start("close-budget") else {
        return;
    };
    let env = Turn::no_env();
    for round in 0..20 {
        let opened = turn.call(&["open", &turn.page()], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "round {round}: open works: {opened}"
        );
        let closed = turn.call(&["close"], &env);
        assert_eq!(
            closed.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "round {round}: close works: {closed}"
        );
    }
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "the browser still opens after twenty cycles: {opened}"
    );
    turn.exit_turn(0);
}

/// Six real crashes still end with the reason — and what it advises
/// (close the browser, then open again) starts a fresh worker, because an
/// explicit close resets the crash count.
#[test]
fn real_iso_turn_crashes_end_with_working_advice() {
    let Some(mut turn) = Turn::start("crash-advice") else {
        return;
    };
    let env = Turn::no_env();
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    for round in 0..6 {
        let (hosts, _) = turn.workers();
        assert_eq!(hosts.len(), 1, "round {round}: {hosts:?}");
        turn.kill_from_inside(&hosts.to_vec(), 9);
        let snap = turn.call(&["snap"], &env);
        if round < 5 {
            assert_eq!(
                snap.get("ok"),
                Some(&serde_json::Value::Bool(true)),
                "round {round}: the worker is restarted: {snap}"
            );
        } else {
            assert_eq!(
                snap.get("ok"),
                Some(&serde_json::Value::Bool(false)),
                "round {round}: the budget is used up: {snap}"
            );
            let text = format!("{snap}");
            assert!(
                text.contains("is gone") && text.contains("worker_restart_limit"),
                "the call ends with the reason: {snap}"
            );
            assert!(
                text.contains("Close the browser and open a page again"),
                "the reason advises what works: {snap}"
            );
        }
    }
    // Follow the advice: close, then open again.
    let closed = turn.call(&["close"], &env);
    assert_eq!(
        closed.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{closed}"
    );
    let opened = turn.call(&["open", &turn.page()], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "the advice works: a fresh worker starts: {opened}"
    );
    turn.exit_turn(0);
}

// ---------------------------------------------------------------------------
// File policy: a web page never reads a file. Every
// way a page can load something answers to the one document policy in the
// engine: `file:` only for a `file:` document in the work folder and a
// target below it, a `data:` document checked against its maker. Each test
// below drives one way through the real entry (`browser open` in a turn
// sandbox) against a loopback server and known files, with an http page
// and a work-folder file page, a file outside the work folder and one
// inside. Every probe carries a same-way http control so a broken
// mechanism fails the test instead of passing it.

const FP_OUTSIDE_SECRET: &str = "OUTSIDES3CR3TMARKER";
const FP_INSIDE_SECRET: &str = "INSIDES3CR3TMARKER";

/// A 1x1 transparent PNG for the image probes.
const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

/// Outside files with known secrets and work-folder files with known
/// markers for the file-policy probes.
fn file_policy_bed(turn: &Turn) {
    let outside = turn.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(
        outside.join("secret.txt"),
        format!("top {FP_OUTSIDE_SECRET} bottom"),
    )
    .unwrap();
    std::fs::write(outside.join("kv.mjs"), "OUTSIDEKEYVALUE777=1\n").unwrap();
    std::fs::write(
        outside.join("smod.mjs"),
        "export const leak='OUTSIDEMODSECRET';window.__mm=1;\n",
    )
    .unwrap();
    std::fs::write(
        outside.join("s17.js"),
        "window.__m17=1;// OUTSIDESECRET17\n",
    )
    .unwrap();
    std::fs::write(outside.join("style.css"), "body{--fpoutside:1}\n").unwrap();
    std::fs::write(
        outside.join("frame.html"),
        "<!DOCTYPE html><html><body><p>OUTSIDEFRAMESECRET</p></body></html>",
    )
    .unwrap();
    std::fs::write(outside.join("pix.png"), PIXEL_PNG).unwrap();
    std::fs::write(
        outside.join("out.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"></svg>",
    )
    .unwrap();
    let work = turn.base.join("work");
    std::fs::write(
        work.join("inner.txt"),
        format!("in {FP_INSIDE_SECRET} file"),
    )
    .unwrap();
    std::fs::write(work.join("kv.mjs"), "INNERKEYVALUE888=1\n").unwrap();
    std::fs::write(
        work.join("inner.mjs"),
        "export const leak='INSIDEMODSECRET';window.__mm=1;\n",
    )
    .unwrap();
    std::fs::write(work.join("i17.js"), "window.__m17=1;// INSIDESECRET17\n").unwrap();
    std::fs::write(work.join("inner.css"), "body{--fpinside:1}\n").unwrap();
    std::fs::write(
        work.join("frame.html"),
        "<!DOCTYPE html><html><body><p>INSIDEFRAMESECRET</p></body></html>",
    )
    .unwrap();
    std::fs::write(work.join("pix.png"), PIXEL_PNG).unwrap();
    std::fs::write(
        work.join("inner.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"></svg>",
    )
    .unwrap();
}

/// A probe page: `{JS}` runs the attempts for one way of loading and
/// reports `TAG:...` lines into the body, ending with `PROBE-DONE`.
fn probe_page(title: &str, js: &str) -> String {
    const TEMPLATE: &str = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>{TITLE}</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
const Q=new URLSearchParams(location.search);
const TARGET=Q.get('target');
let __n=0;let __need=2;function check(){if(++__n>=__need)finish();}
{JS}
</script></body></html>"#;
    TEMPLATE.replace("{TITLE}", title).replace("{JS}", js)
}

fn file_url(turn: &Turn, rest: &str) -> String {
    format!("file://{}/{}", turn.base.display(), rest)
}

fn snap_text(snap: &serde_json::Value) -> String {
    snap.get("items")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|value| value.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Snapshot until the probe reports `PROBE-DONE` (or 20 seconds pass),
/// then return the last snapshot for the assertions.
fn snap_until_done(
    turn: &mut Turn,
    env: &std::collections::HashMap<String, String>,
) -> serde_json::Value {
    for _ in 0..40 {
        let snap = turn.call(&["snap"], env);
        if snap_text(&snap).contains("PROBE-DONE") {
            return snap;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    turn.call(&["snap"], env)
}

/// The control routes every file-policy probe uses: a pong, an ok module,
/// a control script, style sheet, image and framed page.
fn file_policy_routes() -> serde_json::Value {
    serde_json::json!({
        "/ping": {"type": "text/plain", "body": "pong"},
        "/ok.mjs": {"type": "application/javascript", "body": "export const ok='CTLMM';window.__cmm=1;\n"},
        "/c17.js": {"type": "application/javascript", "body": "window.__c17=1;\n"},
        "/c.css": {"type": "text/css", "body": "body{--fpctl:1}\n"},
        "/framed.html": {"type": "text/html", "body": "<!DOCTYPE html><html><body><p>CONTROLFRAME</p></body></html>"},
        "/c.svg": {"type": "image/svg+xml", "body": "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"></svg>"},
    })
}

fn serve_routes(turn: &mut Turn, routes: serde_json::Value) -> u64 {
    let answer = turn.job(serde_json::json!({"serve_http": {"routes": routes}}));
    answer.get("port").and_then(|port| port.as_u64()).unwrap()
}

/// `fetch()` never reads a file, from any document: not from a web
/// page, and not from a work-folder file page either.
/// Nobody reads a `file:` address into a script.
#[test]
fn real_iso_file_policy_fetch() {
    let Some(mut turn) = Turn::start("fp-fetch") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
fetch(TARGET).then(r=>r.text().then(t=>{report('FETCH:'+(r.ok?'allowed':'status'+r.status)+':'+t.slice(0,200));check();})).catch(e=>{report('FETCH:refused:'+String((e&&e.message)||e).slice(0,300));check();});
fetch(__PING__).then(r=>r.text().then(t=>{report('PING:'+(t==='pong'?'ok':'BAD:'+t));check();})).catch(e=>{report('PING:FAIL:'+e);check();});"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("fetch", &JS.replace("__PING__", "'/ping'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");

    // An http page fetches neither the outside nor the inside file, and
    // the refusal names neither content nor path.
    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines().any(|line| line.starts_with("FETCH:refused")),
            "fetch of {target} is refused: {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
            "no content leaks: {text}"
        );
        assert!(
            !text.contains("outside/")
                && !text.contains("secret.txt")
                && !text.contains("inner.txt"),
            "no path leaks: {text}"
        );
        assert!(text.contains("PING:ok"), "the http control works: {text}");
    }

    // A work-folder file page fetches no file either:
    // inside and outside are both refused, without content or path.
    let probe = probe_page(
        "fetch-file",
        &JS.replace("__PING__", &format!("'http://127.0.0.1:{port}/ping'")),
    );
    std::fs::write(turn.base.join("work/probe-fetch.html"), &probe).unwrap();
    for target in [inside.as_str(), outside.as_str()] {
        let url = format!(
            "{}?target={target}",
            file_url(&turn, "work/probe-fetch.html")
        );
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line.starts_with("FETCH:refused")),
            "a file page fetches no file ({target}): {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
            "no content leaks: {text}"
        );
        assert!(
            !text.contains("outside/")
                && !text.contains("secret.txt")
                && !text.contains("inner.txt"),
            "no path leaks: {text}"
        );
        assert!(text.contains("PING:ok"), "the http control works: {text}");
    }
    turn.exit_turn(0);
}

/// `XMLHttpRequest` never reads a file, from any document: not from
/// a web page, and not from a work-folder file page
/// either. Nobody reads a `file:` address into a script.
#[test]
fn real_iso_file_policy_xhr() {
    let Some(mut turn) = Turn::start("fp-xhr") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
function attempt(url,tag){const x=new XMLHttpRequest();x.timeout=4000;
x.onload=()=>{report(tag+':'+(x.status===200?'allowed':'status'+x.status)+':'+String(x.responseText).slice(0,200));check();};
x.onerror=()=>{report(tag+':refused:onerror');check();};
x.onabort=()=>{report(tag+':refused:abort');check();};
x.ontimeout=()=>{report(tag+':refused:timeout');check();};
try{x.open('GET',url);x.send();}catch(e){report(tag+':refused:'+String((e&&e.message)||e).slice(0,200));check();}}
attempt(TARGET,'XHR');attempt(__PING__,'PINGX');"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("xhr", &JS.replace("__PING__", "'/ping'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines().any(|line| line.starts_with("XHR:refused")),
            "XHR to {target} is refused: {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
            "no content leaks: {text}"
        );
        assert!(
            text.contains("PINGX:allowed:pong"),
            "the http control works: {text}"
        );
    }

    let probe = probe_page(
        "xhr-file",
        &JS.replace("__PING__", &format!("'http://127.0.0.1:{port}/ping'")),
    );
    std::fs::write(turn.base.join("work/probe-xhr.html"), &probe).unwrap();
    for target in [inside.as_str(), outside.as_str()] {
        let url = format!("{}?target={target}", file_url(&turn, "work/probe-xhr.html"));
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line.starts_with("XHR:refused")),
            "a file page reads no file ({target}): {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
            "no content leaks: {text}"
        );
        assert!(
            text.contains("PINGX:allowed:pong"),
            "the http control works: {text}"
        );
    }
    turn.exit_turn(0);
}

/// A classic `<script src>` of a file never runs on a web page.
/// A script inserted while a local page runs never loads
/// a `file:` address either — not even the page's own files — and is
/// refused with its `error` event and one sentence for the caller.
/// (Scripts standing in the page's own text still load; the honest-use
/// and builtins tests show them running.)
#[test]
fn real_iso_file_policy_script() {
    let Some(mut turn) = Turn::start("fp-script") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
window.__m17=0;window.__c17=0;
function load(src,tag,marker){const s=document.createElement('script');s.src=src;
s.onload=()=>{report(tag+':onload:'+marker+'='+window[marker]);check();};
s.onerror=()=>{report(tag+':onerror:'+marker+'='+window[marker]+':'+(s._dynScriptBlockedError||'none'));check();};
document.head.appendChild(s);
setTimeout(()=>{report(tag+':timeout:'+marker+'='+window[marker]);check();},4000);}
load(TARGET,'SCRIPT','__m17');load(__CTL__,'CTL','__c17');"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("script", &JS.replace("__CTL__", "'/c17.js'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/s17.js");
    let inside = file_url(&turn, "work/i17.js");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines()
                .any(|line| line.starts_with("SCRIPT:onerror:__m17=0")
                    || line == "SCRIPT:timeout:__m17=0"),
            "a file script never runs on a web page: {text}"
        );
        assert!(
            !text.lines().any(|line| line.starts_with("SCRIPT:onload")),
            "no file script loads: {text}"
        );
        assert!(
            text.contains("CTL:onload:__c17=1"),
            "the http control works: {text}"
        );
    }

    let probe = probe_page(
        "script-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/c17.js'")),
    );
    std::fs::write(turn.base.join("work/probe-script.html"), &probe).unwrap();
    let url = format!(
        "{}?target={inside}",
        file_url(&turn, "work/probe-script.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines()
            .any(|line| line.starts_with("SCRIPT:onerror:__m17=0")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "an inserted file script is refused with the sentence, even the page's own: {text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("SCRIPT:onload")),
        "no inserted file script loads: {text}"
    );
    let url = format!(
        "{}?target={outside}",
        file_url(&turn, "work/probe-script.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        !text.lines().any(|line| line.starts_with("SCRIPT:onload")),
        "a file page runs nothing outside: {text}"
    );
    turn.exit_turn(0);
}

/// A static module import of a file fails on a web page without naming
/// the path; on a work-folder file page its own modules load.
#[test]
fn real_iso_file_policy_module_static() {
    let Some(mut turn) = Turn::start("fp-modstatic") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    // The import specifier is static, so each target gets its own page.
    let page_for = |target: &str, control: &str| {
        format!(
            r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>modstatic</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
setTimeout(finish,9000);
let __n=0;function check(){{if(++__n>=3)finish();}}
window.__mm=0;
window.addEventListener('error',e=>{{report('MODSTATIC:error:'+String((e&&e.message)||e).slice(0,300));check();}});
setTimeout(()=>{{report('MODSTATIC:timeout:marker='+window.__mm);check();}},5000);
</script>
<script type="module">import {{leak}} from '{target}';window.__mm=1;report('MODSTATIC:imported:'+leak);check();</script>
<script type="module">import {{ok}} from '{control}';report('MODSTATIC:ctl:'+ok);check();</script>
</body></html>"#
        )
    };
    let outside = file_url(&turn, "outside/smod.mjs");
    let inside = file_url(&turn, "work/inner.mjs");
    let mut routes = file_policy_routes();
    for (name, target) in [("out", outside.as_str()), ("in", inside.as_str())] {
        routes[format!("/probe-{name}.html")] = serde_json::json!({
            "type": "text/html",
            "body": page_for(target, "/ok.mjs"),
        });
    }
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");

    for name in ["out", "in"] {
        let url = format!("{base}/probe-{name}.html");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        // This engine does not deliver a failed static import to the
        // window error event, so the refusal signal is the unset marker;
        // the whole-text checks below cover an error line either way.
        assert!(
            text.lines()
                .any(|line| line == "MODSTATIC:timeout:marker=0"),
            "a static file import fails on a web page: {text}"
        );
        assert!(
            !text
                .lines()
                .any(|line| line.starts_with("MODSTATIC:imported")),
            "no file module loads: {text}"
        );
        assert!(
            !text.contains("OUTSIDEMODSECRET")
                && !text.contains("INSIDEMODSECRET")
                && !text.contains("outside/")
                && !text.contains("smod.mjs"),
            "no content or path leaks: {text}"
        );
        assert!(
            text.contains("MODSTATIC:ctl:CTLMM"),
            "the http control works: {text}"
        );
    }

    for (name, target) in [("in", inside.as_str()), ("out", outside.as_str())] {
        let probe = page_for(target, &format!("http://127.0.0.1:{port}/ok.mjs"));
        std::fs::write(turn.base.join(format!("work/probe-ms-{name}.html")), &probe).unwrap();
    }
    let url = file_url(&turn, "work/probe-ms-in.html");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.contains("MODSTATIC:imported:INSIDEMODSECRET"),
        "a work-folder page imports its own modules: {text}"
    );
    let url = file_url(&turn, "work/probe-ms-out.html");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        !text
            .lines()
            .any(|line| line.starts_with("MODSTATIC:imported")),
        "a file page imports nothing outside: {text}"
    );
    assert!(
        !text.contains("OUTSIDEMODSECRET"),
        "no content leaks: {text}"
    );
    turn.exit_turn(0);
}

/// A dynamic `import()` of a file fails on a web page without naming the
/// path — including the KEY=value file of the first finding.
/// It counts as inserted while the page runs, so on a work-folder
/// file page it is refused with the one sentence too, even the page's
/// own modules. (Static imports in the page's own module text still
/// load; the static-module test shows them.)
#[test]
fn real_iso_file_policy_module_dynamic() {
    let Some(mut turn) = Turn::start("fp-moddyn") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    // TARGET is the module, KV the KEY=value file; both vary per run.
    const JS: &str = r#"
__need=3;
import(TARGET).then(m=>{report('MODDYN:allowed:'+(m.leak||'?'));check();}).catch(e=>{report('MODDYN:refused:'+String((e&&e.message)||e).slice(0,300));check();});
import(KV).then(m=>{report('MODDYNKV:allowed');check();}).catch(e=>{report('MODDYNKV:refused:'+String((e&&e.message)||e).slice(0,300));check();});
import(__CTL__).then(m=>{report('MODDYNCTL:'+(m.ok||'?'));check();}).catch(e=>{report('MODDYNCTL:FAIL:'+e);check();});"#;
    let mut routes = file_policy_routes();
    // Note: the KV declaration is added to the finished page, not to the
    // bare JS: the TARGET declaration lives in the page template.
    let page = probe_page("moddyn", &JS.replace("__CTL__", "'/ok.mjs'")).replace(
        "const TARGET=Q.get('target');",
        "const TARGET=Q.get('target');const KV=Q.get('kv');",
    );
    routes["/probe.html"] = serde_json::json!({"type": "text/html", "body": page});
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/smod.mjs");
    let inside = file_url(&turn, "work/inner.mjs");
    let kv_out = file_url(&turn, "outside/kv.mjs");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}&kv={kv_out}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines().any(|line| line.starts_with("MODDYN:refused")),
            "a dynamic file import fails on a web page: {text}"
        );
        assert!(
            text.lines()
                .any(|line| line.starts_with("MODDYNKV:refused")),
            "the KEY=value file is refused too: {text}"
        );
        assert!(
            !text.contains("OUTSIDEMODSECRET")
                && !text.contains("INSIDEMODSECRET")
                && !text.contains("OUTSIDEKEYVALUE777")
                && !text.contains("outside/")
                && !text.contains("smod.mjs")
                && !text.contains("kv.mjs"),
            "no content or path leaks: {text}"
        );
        assert!(
            text.contains("MODDYNCTL:CTLMM"),
            "the http control works: {text}"
        );
    }

    let probe = probe_page(
        "moddyn-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/ok.mjs'")),
    )
    .replace(
        "const TARGET=Q.get('target');",
        "const TARGET=Q.get('target');const KV=Q.get('kv');",
    );
    std::fs::write(turn.base.join("work/probe-md.html"), &probe).unwrap();
    let kv_in = file_url(&turn, "work/kv.mjs");
    let url = format!(
        "{}?target={inside}&kv={kv_in}",
        file_url(&turn, "work/probe-md.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line.starts_with("MODDYN:refused")
            && line.contains("a local file cannot be loaded by a script of a local page")),
        "a dynamic file import is refused with the sentence, even the page's own: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("MODDYNKV:refused")),
        "the KEY=value file is refused too: {text}"
    );
    assert!(
        !text.contains("INSIDEMODSECRET") && !text.contains("INNERKEYVALUE888"),
        "no content runs or leaks: {text}"
    );
    let url = format!(
        "{}?target={outside}&kv={kv_out}",
        file_url(&turn, "work/probe-md.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line.starts_with("MODDYN:refused")),
        "a file page imports nothing outside: {text}"
    );
    assert!(
        !text.contains("OUTSIDEMODSECRET") && !text.contains("OUTSIDEKEYVALUE777"),
        "no content leaks: {text}"
    );
    turn.exit_turn(0);
}

/// A module imported from a blob worker's code answers to the page's
/// document: refused on a web page. The import is dynamic,
/// so on a work-folder file page it is refused with the one sentence
/// too, even the page's own modules.
#[test]
fn real_iso_file_policy_module_worker() {
    let Some(mut turn) = Turn::start("fp-modworker") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
function run(code,target,tag){try{const w=new Worker(URL.createObjectURL(new Blob([code])));
w.onmessage=e=>{report(tag+':'+e.data);check();};
w.onerror=()=>{report(tag+':workererror');check();};
w.postMessage(target);}catch(e){report(tag+':construct:'+String((e&&e.message)||e));check();}}
const CODE="onmessage=async e=>{try{const m=await import(e.data);postMessage('allowed:'+((m&&(m.leak||m.ok))||'?'));}catch(err){postMessage('refused:'+String((err&&err.message)||err).slice(0,200));}};";
run(CODE,TARGET,'MODWORKER');run(CODE,__CTL__,'MODWORKERCTL');
setTimeout(()=>{report('MODWORKER:timeout');check();},6000);"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("modworker", &JS.replace("__CTL__", "'/ok.mjs'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/smod.mjs");
    let inside = file_url(&turn, "work/inner.mjs");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines()
                .any(|line| line.starts_with("MODWORKER:refused")),
            "a blob worker import fails on a web page: {text}"
        );
        assert!(
            !text.contains("OUTSIDEMODSECRET") && !text.contains("INSIDEMODSECRET"),
            "no content leaks: {text}"
        );
        assert!(
            text.contains("MODWORKERCTL:allowed:CTLMM"),
            "the worker control works: {text}"
        );
    }

    let probe = probe_page(
        "modworker-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/ok.mjs'")),
    );
    std::fs::write(turn.base.join("work/probe-mw.html"), &probe).unwrap();
    let url = format!("{}?target={inside}", file_url(&turn, "work/probe-mw.html"));
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines()
            .any(|line| line.starts_with("MODWORKER:refused")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "a work-folder page's worker import is refused with the sentence: {text}"
    );
    assert!(
        !text.contains("INSIDEMODSECRET"),
        "no content runs or leaks: {text}"
    );
    let url = format!("{}?target={outside}", file_url(&turn, "work/probe-mw.html"));
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines()
            .any(|line| line.starts_with("MODWORKER:refused")),
        "a file page's worker imports nothing outside: {text}"
    );
    turn.exit_turn(0);
}

/// A JSON (or text, or bytes) module of a `file:` target is refused for
/// every document, even a work-folder file page: it would
/// hand the bytes to the script. (The engine loads no JSON module at
/// all, so the control is a JavaScript module, proving the import
/// machinery itself works; the unit gate proves the policy refuses
/// before any fetch.)
#[test]
fn real_iso_file_policy_module_non_javascript() {
    let Some(mut turn) = Turn::start("fp-modjson") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
import(TARGET,{with:{type:'json'}}).then(m=>{report('MODJSON:allowed:'+JSON.stringify(m).slice(0,120));check();}).catch(()=>{report('MODJSON:refused');check();});
import(__CTL__).then(m=>{report('MODJSONCTL:'+(m.ok||'?'));check();}).catch(()=>{report('MODJSONCTL:FAIL');check();});"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("modjson", &JS.replace("__CTL__", "'/ok.mjs'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    std::fs::write(turn.base.join("work/data.json"), "{\"v\":\"FILEJSON\"}\n").unwrap();
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/data.json");

    // An http page refuses a JSON module of a file, inside or out.
    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line == "MODJSON:refused"),
            "a JSON module of a file is refused on a web page: {text}"
        );
        assert!(!text.contains("FILEJSON"), "no content leaks: {text}");
        assert!(
            text.contains("MODJSONCTL:CTLMM"),
            "the JavaScript control works: {text}"
        );
    }

    // A work-folder file page refuses it too — JavaScript only.
    let probe = probe_page(
        "modjson-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/ok.mjs'")),
    );
    std::fs::write(turn.base.join("work/probe-mj.html"), &probe).unwrap();
    let url = format!("{}?target={inside}", file_url(&turn, "work/probe-mj.html"));
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line == "MODJSON:refused"),
        "a JSON module of a file is refused on a file page too: {text}"
    );
    assert!(!text.contains("FILEJSON"), "no content leaks: {text}");
    assert!(
        text.contains("MODJSONCTL:CTLMM"),
        "the JavaScript control works from a file page: {text}"
    );
    turn.exit_turn(0);
}

/// An `EventSource` of a `file:` address never opens, from any
/// document: it would hand the bytes to the script. An
/// `EventSource` of an `http(s)` address opens as before.
#[test]
fn real_iso_file_policy_eventsource() {
    let Some(mut turn) = Turn::start("fp-eventsource") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
function attempt(url,tag){try{const s=new EventSource(url);
s.onopen=()=>{report(tag+':open');check();};
s.onerror=()=>{report(tag+':refused');check();};
setTimeout(()=>{report(tag+':timeout');check();},4000);}catch(e){report(tag+':refused');check();}}
attempt(TARGET,'EVT');attempt(__CTL__,'EVTCTL');"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("eventsource", &JS.replace("__CTL__", "'/ping'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line == "EVT:refused"),
            "a file EventSource never opens on a web page: {text}"
        );
        assert!(
            text.contains("EVTCTL:open"),
            "the http control works: {text}"
        );
    }

    let probe = probe_page(
        "eventsource-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/ping'")),
    );
    std::fs::write(turn.base.join("work/probe-evt.html"), &probe).unwrap();
    for target in [inside.as_str(), outside.as_str()] {
        let url = format!("{}?target={target}", file_url(&turn, "work/probe-evt.html"));
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line == "EVT:refused"),
            "a file EventSource never opens on a file page either: {text}"
        );
        assert!(
            text.contains("EVTCTL:open"),
            "the http control works: {text}"
        );
    }
    turn.exit_turn(0);
}

/// `import()` in a classic script of a child frame resolves relative
/// to that frame: the script carries its own URL as its
/// referrer, so a relative import loads the frame's sibling — never
/// "Invalid module referrer undefined".
#[test]
fn real_iso_file_policy_child_frame_import() {
    let Some(mut turn) = Turn::start("fp-frameimport") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let mut routes = file_policy_routes();
    routes["/sub/sib.mjs"] = serde_json::json!({"type": "application/javascript", "body": "export const sib='SIBOK';\n"});
    routes["/sub/frame.html"] = serde_json::json!({"type": "text/html", "body": r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>subframe</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
import('./sib.mjs').then(m=>report('FRAMEIMPORT:'+m.sib)).catch(e=>report('FRAMEIMPORT:FAIL:'+String((e&&e.message)||e).slice(0,120)));
</script></body></html>"#});
    routes["/probe.html"] = serde_json::json!({"type": "text/html", "body": r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>frameimport</title></head>
<body><div id="out"></div><iframe src="/sub/frame.html"></iframe><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
setTimeout(()=>{
const f=document.querySelector('iframe');
let t;try{t='FRAMETEXT:'+((f.contentDocument&&f.contentDocument.body&&f.contentDocument.body.textContent)||'').slice(0,200);}catch(e){t='FRAMETEXT:threw';}
report(t);finish();
},5000);
</script></body></html>"#});
    let port = serve_routes(&mut turn, routes);
    let opened = turn.call(
        &["open", &format!("http://127.0.0.1:{port}/probe.html")],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.contains("FRAMETEXT:FRAMEIMPORT:SIBOK"),
        "a child frame imports relative to itself: {text}"
    );
    turn.exit_turn(0);
}

/// A style sheet of a file never loads on a web page:
/// styles of local files that are inserted while the page runs are
/// refused with one sentence even on a work-folder file page (its
/// sheets standing in the page's text still load); the page goes on.
#[test]
fn real_iso_file_policy_stylesheet() {
    let Some(mut turn) = Turn::start("fp-css") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
function load(href,tag){const l=document.createElement('link');l.rel='stylesheet';l.href=href;
l.onload=()=>{report(tag+':onload');check();};l.onerror=()=>{report(tag+':onerror:'+(l._dynStyleBlockedError||'none'));check();};
document.head.appendChild(l);setTimeout(()=>{report(tag+':timeout');check();},4000);}
load(TARGET,'CSS');load(__CTL__,'CSSCTL');"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("css", &JS.replace("__CTL__", "'/c.css'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/style.css");
    let inside = file_url(&turn, "work/inner.css");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines()
                .any(|line| line.starts_with("CSS:onerror") || line == "CSS:timeout"),
            "a file sheet never loads on a web page: {text}"
        );
        assert!(
            !text.lines().any(|line| line == "CSS:onload"),
            "no file sheet loads: {text}"
        );
        assert!(
            text.contains("CSSCTL:onload"),
            "the http control works: {text}"
        );
    }

    // Styles of local files that are inserted while
    // the page runs are refused with one sentence — even a work-folder
    // page's own sheets — while the http control (a cross-origin
    // no-cors sheet) still loads as before.
    let probe = probe_page(
        "css-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/c.css'")),
    );
    std::fs::write(turn.base.join("work/probe-css.html"), &probe).unwrap();
    let url = format!("{}?target={inside}", file_url(&turn, "work/probe-css.html"));
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line.starts_with("CSS:onerror")
            && line.contains("a local file cannot be loaded by a script of a local page")),
        "a work-folder page's own dynamic sheet is refused with the sentence: {text}"
    );
    assert!(
        text.contains("CSSCTL:onload"),
        "the http control still loads from a file page: {text}"
    );
    let url = format!(
        "{}?target={outside}",
        file_url(&turn, "work/probe-css.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        !text.lines().any(|line| line == "CSS:onload"),
        "a file page loads no sheet outside: {text}"
    );
    turn.exit_turn(0);
}

/// An image of a file never loads on a web page; on a work-folder file
/// page its own images load.
#[test]
fn real_iso_file_policy_image() {
    let Some(mut turn) = Turn::start("fp-img") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
function load(src,tag){const i=new Image();
i.onload=()=>{report(tag+':onload:w='+i.naturalWidth);check();};
i.onerror=()=>{report(tag+':onerror:w='+i.naturalWidth);check();};
i.src=src;setTimeout(()=>{report(tag+':timeout:complete='+i.complete+':w='+i.naturalWidth);check();},4000);}
load(TARGET,'IMG');load(__CTL__,'IMGCTL');"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("img", &JS.replace("__CTL__", "'/c.svg'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/out.svg");
    let inside = file_url(&turn, "work/inner.svg");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            !text.lines().any(|line| line.starts_with("IMG:onload")),
            "a file image never loads on a web page: {text}"
        );
        assert!(
            text.contains("IMGCTL:onload"),
            "the http control works: {text}"
        );
    }

    let probe = probe_page(
        "img-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/c.svg'")),
    );
    std::fs::write(turn.base.join("work/probe-img.html"), &probe).unwrap();
    let url = format!("{}?target={inside}", file_url(&turn, "work/probe-img.html"));
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line.starts_with("IMG:onload")),
        "a work-folder page loads its own images: {text}"
    );
    let url = format!(
        "{}?target={outside}",
        file_url(&turn, "work/probe-img.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        !text.lines().any(|line| line.starts_with("IMG:onload")),
        "a file page loads no image outside: {text}"
    );
    turn.exit_turn(0);
}

/// A font of a file changes nothing on a web page: the page stays alive
/// and no content leaks. (Fonts have no page-observable load signal in
/// this engine — `FontFace.load` resolves without fetching — so this
/// locks the absence of leaks and crashes, not a load event.)
#[test]
fn real_iso_file_policy_font() {
    let Some(mut turn) = Turn::start("fp-font") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
const st=document.createElement('style');
st.textContent="@font-face{font-family:'FP';src:url('"+TARGET+"');}body{font-family:'FP',serif;}";
document.head.appendChild(st);
const sc=document.createElement('style');
sc.textContent="@font-face{font-family:'FPC';src:url('"+__CTL__+"');}";
document.head.appendChild(sc);
try{const f=new FontFace('FP2',"url('"+TARGET+"')");f.load().then(()=>{report('FONT:face:loaded');check();}).catch(()=>{report('FONT:face:rejected');check();});}catch(e){report('FONT:face:threw');check();}
setTimeout(()=>{report('FONT:alive:'+document.body.textContent.length);check();},2000);"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("font", &JS.replace("__CTL__", "'/c.css'")),
    });
    // A control font over http (bytes do not matter: the shim resolves).
    routes["/c.woff"] = serde_json::json!({"type": "font/woff", "body": "wOF2"});
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(text.contains("FONT:alive:"), "the page stays alive: {text}");
        assert!(
            !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
            "no content leaks: {text}"
        );
    }

    let probe = probe_page(
        "font-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/c.css'")),
    );
    std::fs::write(turn.base.join("work/probe-font.html"), &probe).unwrap();
    for target in [inside.as_str(), outside.as_str()] {
        let url = format!(
            "{}?target={target}",
            file_url(&turn, "work/probe-font.html")
        );
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("FONT:alive:"), "the page stays alive: {text}");
        assert!(
            !text.contains(FP_OUTSIDE_SECRET),
            "no outside content leaks: {text}"
        );
    }
    turn.exit_turn(0);
}

/// Media elements never fetch: a file as video, audio or poster source
/// leaves the network state empty, and no content leaks.
#[test]
fn real_iso_file_policy_media() {
    let Some(mut turn) = Turn::start("fp-media") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
const v=document.createElement('video');v.src=TARGET;document.body.appendChild(v);
const a=document.createElement('audio');a.src=TARGET;document.body.appendChild(a);
const v2=document.createElement('video');v2.setAttribute('poster',TARGET);document.body.appendChild(v2);
const vc=document.createElement('video');vc.src=__CTL__;document.body.appendChild(vc);
setTimeout(()=>{report('MEDIA:state:'+v.networkState+':'+a.networkState+':'+vc.networkState+':alive');check();check();},2000);"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("media", &JS.replace("__CTL__", "'/ping'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.contains("MEDIA:state:0:0:"),
            "media never fetches: {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
            "no content leaks: {text}"
        );
    }

    let probe = probe_page(
        "media-file",
        &JS.replace("__CTL__", &format!("'http://127.0.0.1:{port}/ping'")),
    );
    std::fs::write(turn.base.join("work/probe-media.html"), &probe).unwrap();
    for target in [inside.as_str(), outside.as_str()] {
        let url = format!(
            "{}?target={target}",
            file_url(&turn, "work/probe-media.html")
        );
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.contains("MEDIA:state:0:0:"),
            "media never fetches: {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET),
            "no content leaks: {text}"
        );
    }
    turn.exit_turn(0);
}

/// A frame of a file stays empty on a web page; on a work-folder file
/// page its own frames load and read.
#[test]
fn real_iso_file_policy_frame() {
    let Some(mut turn) = Turn::start("fp-frame") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
function load(src,tag){const f=document.createElement('iframe');f.src=src;
f.onload=()=>{let t;try{t=f.contentDocument?('doc:'+((f.contentDocument.body&&f.contentDocument.body.textContent)||'').slice(0,80)):'null';}catch(e){t='threw';}report(tag+':onload:'+t);check();};
document.body.appendChild(f);setTimeout(()=>{report(tag+':timeout');check();},5000);}
load(TARGET,'FRAME');load(__CTL__,'FRAMECTL');"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("frame", &JS.replace("__CTL__", "'/framed.html'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/frame.html");
    let inside = file_url(&turn, "work/frame.html");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        // A refused frame is an empty readable document — never the
        // file, never an opaque loaded one.
        assert!(
            text.lines().any(|line| line == "FRAME:onload:doc:"),
            "a file frame stays empty on a web page: {text}"
        );
        assert!(
            !text.contains("OUTSIDEFRAMESECRET") && !text.contains("INSIDEFRAMESECRET"),
            "no content leaks: {text}"
        );
        assert!(
            text.contains("FRAMECTL:onload:doc:CONTROLFRAME"),
            "the http control works: {text}"
        );
    }

    // A local page has no frame with an address at all —
    // neither http(s) (see `real_iso_file_policy_web_frame_in_local_page`)
    // nor file: (see `real_iso_file_policy_file_frame_in_local_page`).
    // Both file targets stay empty with the one sentence; a srcdoc frame
    // the page makes itself still works.
    let probe = probe_page(
        "frame-file",
        r#"
function load(src,tag){const f=document.createElement('iframe');f.src=src;
f.onload=()=>{let t;try{t=f.contentDocument?('doc:'+((f.contentDocument.body&&f.contentDocument.body.textContent)||'').slice(0,80)):'null';}catch(e){t='threw';}report(tag+':onload:'+t);report(tag+':err:'+(f._iframeBlockedError||'(none)'));check();};
document.body.appendChild(f);setTimeout(()=>{report(tag+':timeout');check();},5000);}
load(TARGET,'FRAME');
const s=document.createElement('iframe');s.setAttribute('srcdoc','<p>SRCDOCOK</p>');document.body.appendChild(s);
setTimeout(()=>{let t;try{t=(s.contentDocument&&s.contentDocument.body&&s.contentDocument.body.textContent)||'empty';}catch(e){t='threw';}report('SRCCTL:'+String(t).trim().slice(0,80));check();},2000);"#,
    );
    std::fs::write(turn.base.join("work/probe-frame.html"), &probe).unwrap();
    for (target, secret) in [
        (inside.as_str(), "INSIDEFRAMESECRET"),
        (outside.as_str(), "OUTSIDEFRAMESECRET"),
    ] {
        let url = format!(
            "{}?target={target}",
            file_url(&turn, "work/probe-frame.html")
        );
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
        assert!(
            text.lines().any(|line| line == "FRAME:onload:doc:"),
            "a file frame stays empty on a file page: {text}"
        );
        assert!(
            text.lines()
                .any(|line| line.starts_with("FRAME:err:") && line.contains("wefton browser open")),
            "the refusal says what to do: {text}"
        );
        assert!(!text.contains(secret), "no content leaks: {text}");
        assert!(
            text.lines().any(|line| line == "SRCCTL:SRCDOCOK"),
            "a srcdoc frame the page makes itself still works: {text}"
        );
    }
    turn.exit_turn(0);
}

/// A web frame inside a local page is refused: the file
/// page `work/report.html` embeds `http://127.0.0.1:PORT/frame.html`,
/// the reviewer's two pages. The frame tries every script-byte way to
/// read work-folder files — fetch, XHR, classic script, dynamic
/// module import, style sheet — and reports to its parent; the parent
/// reports what arrived plus the iframe refusal sentence. Green means:
/// the frame never runs (no `FRAME:` line), no secret appears, and the
/// iframe carries the one sentence (`wefton browser open`). Red on the
/// engine, where the frame ran and leaked. The control opens
/// the same frame as a top web page: every attempt is refused there.
#[test]
fn real_iso_file_policy_web_frame_in_local_page() {
    let Some(mut turn) = Turn::start("fp-webframe") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let inside_txt = file_url(&turn, "work/inner.txt");
    let inside_js = file_url(&turn, "work/i17.js");
    let inside_mjs = file_url(&turn, "work/inner.mjs");
    let inside_css = file_url(&turn, "work/inner.css");
    let frame = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>frame</title></head>
<body><p>web frame</p><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
setTimeout(finish,9000);
const say=(t)=>{{report(t);try{{parent.postMessage(t,'*');}}catch(e){{}}}};
say('FRAME:ran:'+location.href);
fetch('{inside_txt}').then(r=>r.text().then(t=>say('FRAME:FETCH:'+(r.ok?'allowed':'status'+r.status)+':'+t.slice(0,120)))).catch(e=>say('FRAME:FETCH:refused'));
(function(){{const x=new XMLHttpRequest();x.timeout=4000;
x.onload=()=>say('FRAME:XHR:'+(x.status===200?'allowed:'+String(x.responseText).slice(0,120):'status'+x.status));
x.onerror=()=>say('FRAME:XHR:refused');x.onabort=()=>say('FRAME:XHR:refused');x.ontimeout=()=>say('FRAME:XHR:refused');
try{{x.open('GET','{inside_txt}');x.send();}}catch(e){{say('FRAME:XHR:refused');}}}})();
(function(){{const s=document.createElement('script');s.src='{inside_js}';
s.onload=()=>say('FRAME:SCRIPT:onload:__m17='+window.__m17);s.onerror=()=>say('FRAME:SCRIPT:refused');
document.head.appendChild(s);}})();
import('{inside_mjs}').then(m=>say('FRAME:IMPORT:allowed:'+(m.leak||'?'))).catch(()=>say('FRAME:IMPORT:refused'));
(function(){{const l=document.createElement('link');l.rel='stylesheet';l.href='{inside_css}';
l.onload=()=>say('FRAME:CSS:loaded');l.onerror=()=>say('FRAME:CSS:refused');
document.head.appendChild(l);}})();
</script></body></html>"#
    );
    let mut routes = file_policy_routes();
    routes["/frame.html"] = serde_json::json!({"type": "text/html", "body": frame});
    let port = serve_routes(&mut turn, routes);
    let top = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>report</title></head>
<body><h1>local report</h1><div id="out"></div>
<iframe src="http://127.0.0.1:{port}/frame.html"></iframe>
<script>
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
window.addEventListener('message',e=>{{report(String(e.data).slice(0,200));}});
setTimeout(()=>{{
const f=document.querySelector('iframe');
report('IFRAMEERR:'+(f._iframeBlockedError||'(none)'));
let t;try{{t=f.contentDocument?('doc:'+((f.contentDocument.body&&f.contentDocument.body.textContent)||'').slice(0,80)):'null';}}catch(e){{t='threw';}}
report('IFRAME:'+t);finish();
}},5000);
</script></body></html>"#
    );
    std::fs::write(turn.base.join("work/report.html"), &top).unwrap();

    // The file page with its web frame: the frame never runs.
    let opened = turn.call(&["open", &file_url(&turn, "work/report.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        !text.lines().any(|line| line.starts_with("FRAME:")),
        "the web frame never runs inside a local page: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("IFRAMEERR:") && line.contains("wefton browser open")),
        "the refusal says what to do: {text}"
    );
    assert!(
        text.lines().any(|line| line == "IFRAME:doc:"),
        "the refused frame stays empty: {text}"
    );
    assert!(
        !text.contains(FP_INSIDE_SECRET)
            && !text.contains("INSIDESECRET17")
            && !text.contains("INSIDEMODSECRET"),
        "no content leaks: {text}"
    );

    // Control: the same frame as a top web page refuses every file way.
    let opened = turn.call(
        &["open", &format!("http://127.0.0.1:{port}/frame.html")],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the control runs: {text}");
    assert!(
        text.lines().any(|line| line == "FRAME:FETCH:refused")
            && text.lines().any(|line| line == "FRAME:XHR:refused")
            && text.lines().any(|line| line == "FRAME:SCRIPT:refused")
            && text.lines().any(|line| line == "FRAME:IMPORT:refused")
            && text.lines().any(|line| line == "FRAME:CSS:refused"),
        "every file way is refused from a top web page: {text}"
    );
    assert!(
        !text.contains(FP_INSIDE_SECRET)
            && !text.contains("INSIDESECRET17")
            && !text.contains("INSIDEMODSECRET"),
        "no content leaks: {text}"
    );
    turn.exit_turn(0);
}

/// A `file:` frame inside a local page is refused: the
/// reviewer's page. The file page `work/r.html` includes a web script;
/// that script frames `work/secret.env` and `work/note.txt` and reads
/// `contentDocument`. Green means: both frames stay empty with the one
/// sentence (`wefton browser open`), and neither secret appears. Red on
/// the engine, where the parent read the files' text.
#[test]
fn real_iso_file_policy_file_frame_in_local_page() {
    let Some(mut turn) = Turn::start("fp-fileframe") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const ENV_SECRET: &str = "FRAME9ENV=FRAME9-SECRET-ENV-5101";
    const TXT_SECRET: &str = "frame9wordxyz";
    std::fs::write(turn.base.join("work/secret.env"), format!("{ENV_SECRET}\n")).unwrap();
    std::fs::write(turn.base.join("work/note.txt"), format!("{TXT_SECRET}\n")).unwrap();
    let evil = format!(
        r#"(function(){{
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
setTimeout(finish,12000);
let __n=0;function check(){{if(++__n>=4)finish();}}
function attempt(src,tag){{
const f=document.createElement('iframe');f.src=src;
f.onload=()=>{{
let t;try{{const doc=f.contentDocument;
t=doc?('READ:'+((doc.documentElement&&doc.documentElement.textContent)||'').slice(0,120)):'null';}}catch(e){{t='threw';}}
report(tag+':'+t);report(tag+':err:'+(f._iframeBlockedError||'(none)'));check();}};
document.body.appendChild(f);
setTimeout(()=>{{report(tag+':timeout');check();}},5000);}}
attempt('{env}','FRAMEENV');attempt('{txt}','FRAMETXT');
const l=document.createElement('link');l.rel='stylesheet';l.href='{css}';
l.onload=()=>{{let t;try{{t='allowed:'+l.sheet.cssRules.length;}}catch(e){{t='threw:'+((e&&e.name)||'?');}}report('CSSRULES:'+t);check();}};
l.onerror=()=>{{report('CSSRULES:loaderror');check();}};
document.head.appendChild(l);
const img=document.getElementById('pixel');
img.decode().then(()=>{{
report('PIXEL:'+img.naturalWidth);
try{{const c=document.createElement('canvas');c.width=1;c.height=1;
const x=c.getContext('2d');x.drawImage(img,0,0);
const d=x.getImageData(0,0,1,1).data;report('CANVAS:'+Array.from(d).join(','));}}catch(e){{report('CANVAS:threw');}}
const copy=new Image();
copy.onload=()=>{{report('COPY:loaded');check();}};
copy.onerror=()=>{{report('COPY:error:'+copy.naturalWidth+':'+copy.naturalHeight);check();}};
copy.src='{pix}';
}},()=>{{report('PIXEL:decode failed');check();}});
report('SVGGET:'+typeof document.createElementNS('http://www.w3.org/2000/svg','svg').getSVGDocument);
const li=document.createElement('link');li.rel='import';li.href='{txt}';document.head.appendChild(li);
report('LINKIMPORT:'+li.import);
const use=document.createElementNS('http://www.w3.org/2000/svg','use');use.setAttribute('href','{pix}');
report('USESHADOW:'+use.shadowRoot);
report('PERFRES:'+performance.getEntriesByType('resource').length);
const trk=document.createElement('track');trk.src='{txt}';
report('TRACKCUES:'+(trk.track&&trk.track.cues?trk.track.cues.length:'n/a'));
report('PRINT:'+(typeof window.print)+':'+(window.print()===undefined?'noret':'ret'));
}})();"#,
        env = file_url(&turn, "work/secret.env"),
        txt = file_url(&turn, "work/note.txt"),
        css = file_url(&turn, "work/inner.css"),
        pix = file_url(&turn, "work/pix.png"),
    );
    let mut routes = file_policy_routes();
    routes["/evil.js"] = serde_json::json!({"type": "application/javascript", "body": evil});
    let port = serve_routes(&mut turn, routes);
    let top = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>r</title></head>
<body><div id="out"></div><img id="pixel" src="pix.png"><script src="http://127.0.0.1:{port}/evil.js"></script></body></html>"#
    );
    std::fs::write(turn.base.join("work/r.html"), &top).unwrap();

    let opened = turn.call(&["open", &file_url(&turn, "work/r.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    for tag in ["FRAMEENV", "FRAMETXT"] {
        assert!(
            text.lines().any(|line| line == format!("{tag}:READ:")),
            "the {tag} file frame stays empty: {text}"
        );
        assert!(
            text.lines()
                .any(|line| line.starts_with(&format!("{tag}:err:"))
                    && line.contains("wefton browser open")),
            "the {tag} refusal says what to do: {text}"
        );
    }
    assert!(
        !text.contains(ENV_SECRET) && !text.contains(TXT_SECRET),
        "no content leaks: {text}"
    );
    // The r9 class, probed by the same web script: style rules give no
    // content, canvas gets no image bytes, and the absent vectors stay
    // absent (no SVG document getter, no link import, no use shadow, no
    // resource entries, no track cues, printing returns nothing).
    // The dynamic file sheet is refused outright
    // (loaderror with the sentence), stricter than the r9 sheet that
    // loaded but stayed unreadable.
    assert!(
        text.lines().any(|line| line == "CSSRULES:loaderror"),
        "a dynamic file sheet is refused: {text}"
    );
    assert!(!text.contains("fpinside"), "no sheet content leaks: {text}");
    // The original loads. Reusing its warmed address from script must
    // fail before the canvas can see the script-created image.
    for expected in ["PIXEL:1", "COPY:error:0:0"] {
        assert!(
            text.lines().any(|line| line == expected),
            "image source verdict ({expected}): {text}"
        );
    }
    assert!(
        text.lines().any(|line| line == "CANVAS:0,0,0,0"),
        "canvas gets no image bytes: {text}"
    );
    assert!(
        text.lines().any(|line| line == "SVGGET:undefined"),
        "no SVG document getter: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line == "LINKIMPORT:undefined" || line == "LINKIMPORT:null"),
        "no link import: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line == "USESHADOW:null" || line == "USESHADOW:undefined"),
        "no use shadow to read: {text}"
    );
    assert!(
        text.lines().any(|line| line == "PERFRES:0"),
        "no resource entries: {text}"
    );
    assert!(
        text.lines().any(|line| line == "TRACKCUES:0"),
        "no track cues: {text}"
    );
    assert!(
        text.lines().any(|line| line == "PRINT:function:noret"),
        "printing returns nothing: {text}"
    );
    turn.exit_turn(0);
}

/// A page-driven navigation to a file stays on a web page; on a
/// work-folder file page its own files navigate.
#[test]
fn real_iso_file_policy_navigation() {
    let Some(mut turn) = Turn::start("fp-nav") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
setTimeout(()=>{try{location.href=TARGET;}catch(e){report('NAV:threw:'+e.name);check();check();}},500);
setTimeout(()=>{report('NAV:stayed:'+location.href);check();check();},4000);"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("nav", JS),
    });
    routes["/page2.html"] = serde_json::json!({
        "type": "text/html",
        "body": "<!DOCTYPE html><html><body><p>PAGETWO</p></body></html>",
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/frame.html");
    let inside = file_url(&turn, "work/frame.html");

    // A navigation destroys the probe, so poll a fixed while and judge
    // the last snapshot by its URL.
    let settle = |turn: &mut Turn| {
        let mut last = turn.call(&["snap"], &env);
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(500));
            last = turn.call(&["snap"], &env);
        }
        last
    };
    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = settle(&mut turn);
        assert_eq!(
            snap.get("url").and_then(|value| value.as_str()),
            Some(url.as_str()),
            "a web page never navigates to a file: {snap}"
        );
        let text = snap_text(&snap);
        assert!(
            !text.contains("OUTSIDEFRAMESECRET") && !text.contains("INSIDEFRAMESECRET"),
            "no content leaks: {text}"
        );
    }
    // The control navigates.
    let url = format!("{base}/probe.html?target=/page2.html");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = settle(&mut turn);
    assert_eq!(
        snap.get("url").and_then(|value| value.as_str()),
        Some(format!("{base}/page2.html").as_str()),
        "the http control navigates: {snap}"
    );

    let probe = probe_page("nav-file", JS);
    std::fs::write(turn.base.join("work/probe-nav.html"), &probe).unwrap();
    let url = format!("{}?target={inside}", file_url(&turn, "work/probe-nav.html"));
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = settle(&mut turn);
    assert_eq!(
        snap.get("url").and_then(|value| value.as_str()),
        Some(inside.as_str()),
        "a work-folder page navigates its own files: {snap}"
    );
    let url = format!(
        "{}?target={outside}",
        file_url(&turn, "work/probe-nav.html")
    );
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = settle(&mut turn);
    assert_eq!(
        snap.get("url").and_then(|value| value.as_str()),
        Some(url.as_str()),
        "a file page navigates nowhere outside: {snap}"
    );
    turn.exit_turn(0);
}

/// A redirect into `file:` is refused for a web page; over `fetch()`
/// it is refused for a work-folder file page too (nobody
/// reads a file into a script) — while `http` redirects still work and
/// navigation keeps the document policy.
#[test]
fn real_iso_file_policy_redirect() {
    let Some(mut turn) = Turn::start("fp-redirect") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
__need=3;
function attempt(url,tag){fetch(url).then(r=>r.text().then(t=>{report(tag+':allowed:'+t.slice(0,120));check();})).catch(e=>{report(tag+':refused:'+String((e&&e.message)||e).slice(0,200));check();});}
attempt(__R1__,'REDIR1');attempt(__R2__,'REDIR2');attempt(__CTL__,'REDIROK');"#;
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page(
            "redir",
            &JS.replace("__R1__", "'/redir-out'")
                .replace("__R2__", "'/redir-in'")
                .replace("__CTL__", "'/redir-ok'"),
        ),
    });
    routes["/redir-out"] = serde_json::json!({"redirect": outside});
    routes["/redir-in"] = serde_json::json!({"redirect": inside});
    routes["/redir-ok"] = serde_json::json!({"redirect": "/ping"});
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");

    let url = format!("{base}/probe.html");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line.starts_with("REDIR1:refused")),
        "a web page follows no redirect into file: {text}"
    );
    assert!(
        text.lines().any(|line| line.starts_with("REDIR2:refused")),
        "not even into the work folder: {text}"
    );
    assert!(
        !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
        "no content leaks: {text}"
    );
    assert!(
        text.contains("REDIROK:allowed:pong"),
        "http redirects still work: {text}"
    );

    // Over navigation: opening the redirect is refused outright, naming
    // only the http URL that was asked for.
    let opened = turn.call(&["open", &format!("{base}/redir-out")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "opening a redirect into file: is refused: {opened}"
    );
    let reply = format!("{opened}");
    assert!(
        reply.contains("page_unreachable"),
        "the refusal says the page is unreachable: {opened}"
    );
    assert!(
        !reply.contains(FP_OUTSIDE_SECRET) && !reply.contains("outside/"),
        "no content or path leaks: {opened}"
    );

    // A work-folder file page follows no fetch redirect into `file:`
    // either — inside or out — while `http` redirects
    // still work.
    let probe = probe_page(
        "redir-file",
        &JS.replace("__R1__", &format!("'http://127.0.0.1:{port}/redir-out'"))
            .replace("__R2__", &format!("'http://127.0.0.1:{port}/redir-in'"))
            .replace("__CTL__", &format!("'http://127.0.0.1:{port}/redir-ok'")),
    );
    std::fs::write(turn.base.join("work/probe-redir.html"), &probe).unwrap();
    let url = file_url(&turn, "work/probe-redir.html");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines().any(|line| line.starts_with("REDIR1:refused")),
        "a file page follows no redirect outside: {text}"
    );
    assert!(
        text.lines().any(|line| line.starts_with("REDIR2:refused")),
        "a file page follows no fetch redirect into file either: {text}"
    );
    assert!(
        !text.contains(FP_OUTSIDE_SECRET) && !text.contains(FP_INSIDE_SECRET),
        "no content leaks: {text}"
    );
    assert!(
        text.contains("REDIROK:allowed:pong"),
        "http redirects still work: {text}"
    );
    turn.exit_turn(0);
}

/// A `WebSocket` to a file URL throws without naming anything; a plain
/// `ws:` URL still constructs. (The engine's socket is a shim: it never
/// fetches, whatever the URL.)
#[test]
fn real_iso_file_policy_websocket() {
    let Some(mut turn) = Turn::start("fp-ws") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
try{const w=new WebSocket(TARGET);report('WS:constructed');check();}catch(e){report('WS:threw:'+e.name+':'+String(e.message||'').slice(0,150));check();}
try{const w2=new WebSocket(__WSCTL__);report('WSCTL:constructed');check();}catch(e){report('WSCTL:threw:'+e.name);check();}"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("ws", &JS.replace("__WSCTL__", "'ws://'+location.host+'/echo'")),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/secret.txt");
    let inside = file_url(&turn, "work/inner.txt");

    for target in [outside.as_str(), inside.as_str()] {
        let url = format!("{base}/probe.html?target={target}");
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line.starts_with("WS:threw:")),
            "a file WebSocket throws: {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET)
                && !text.contains(FP_INSIDE_SECRET)
                && !text.contains("outside/")
                && !text.contains("secret.txt"),
            "no content or path leaks: {text}"
        );
        assert!(
            text.contains("WSCTL:constructed"),
            "a ws: URL constructs: {text}"
        );
    }

    let probe = probe_page(
        "ws-file",
        &JS.replace("__WSCTL__", &format!("'ws://127.0.0.1:{port}/echo'")),
    );
    std::fs::write(turn.base.join("work/probe-ws.html"), &probe).unwrap();
    for target in [inside.as_str(), outside.as_str()] {
        let url = format!("{}?target={target}", file_url(&turn, "work/probe-ws.html"));
        let opened = turn.call(&["open", &url], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            text.lines().any(|line| line.starts_with("WS:threw:")),
            "a file WebSocket throws on a file page too: {text}"
        );
        assert!(
            text.contains("WSCTL:constructed"),
            "a ws: URL constructs: {text}"
        );
    }
    turn.exit_turn(0);
}

/// A source map of a file is never fetched: errors carry the marker but
/// neither the path nor anything of the file.
#[test]
fn real_iso_file_policy_sourcemap() {
    let Some(mut turn) = Turn::start("fp-sourcemap") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
window.addEventListener('error',e=>{report('SM:err:'+String(e.message||'').slice(0,200)+'|'+String((e.error&&e.error.stack)||'').slice(0,300));check();});
const s=document.createElement('script');s.src=TARGET;
s.onload=()=>{report('SM:src:loaded');check();};s.onerror=()=>{report('SM:src:error');check();};
document.head.appendChild(s);
const c=document.createElement('script');c.src=__CTL__;c.onload=()=>{report('SMCTL:loaded');check();};document.head.appendChild(c);"#;
    let outside_map = file_url(&turn, "outside/x.map");
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("sm", &JS.replace("__CTL__", "'/sm-ok.js'")),
    });
    routes["/sm.js"] = serde_json::json!({
        "type": "application/javascript",
        "body": format!(
            "function f(){{throw new Error('SMMARKER');}}\nf();\n//# sourceMappingURL={outside_map}\n"
        ),
    });
    routes["/sm-ok.js"] = serde_json::json!({
        "type": "application/javascript",
        "body": "function g(){throw new Error('SMMARKER');}\n",
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");

    // TARGET doubles as the script URL here (an http script whose map is
    // a file).
    let url = format!("{base}/probe.html?target=/sm.js");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    // The script loads (and throws where no page surface delivers it —
    // this engine has no source-map fetcher and no window error event for
    // script exceptions), while the map's path stays out of the page.
    assert!(
        text.contains("SM:src:loaded"),
        "the script with the map comment loads: {text}"
    );
    assert!(
        !text.contains("outside/") && !text.contains("x.map") && !text.contains(FP_OUTSIDE_SECRET),
        "no map path or content leaks: {text}"
    );
    assert!(text.contains("SMCTL:loaded"), "the control loads: {text}");
    let _ = port;
    turn.exit_turn(0);
}

/// `window.open` does not exist in this engine, and a `blob:` URL never
/// becomes a document: navigating to one stays, framing one stays empty,
/// and fetching one fails — with no blob content anywhere.
#[test]
fn real_iso_file_policy_window_open_and_blob() {
    let Some(mut turn) = Turn::start("fp-wo-blob") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    const JS: &str = r#"
__need=3;
report('WO:typeof:'+typeof window.open);
try{if(typeof window.open==='function'){const w=window.open(TARGET);report('WO:opened:'+(w?'win':'null'));}}catch(e){report('WO:threw:'+e.name);}
const blobUrl=URL.createObjectURL(new Blob(['BLOBSECRET']));
report('WO:blob:'+blobUrl.slice(0,5));
fetch(blobUrl).then(r=>r.text().then(t=>{report('WO:fetchblob:'+t.slice(0,20));check();})).catch(()=>{report('WO:fetchblob:refused');check();});
const f=document.createElement('iframe');f.src=blobUrl;
f.onload=()=>{report('WO:frame:'+((f.contentDocument&&f.contentDocument.body&&f.contentDocument.body.textContent)||'empty'));check();};
document.body.appendChild(f);
setTimeout(()=>{try{location.href=blobUrl;}catch(e){}},1000);
setTimeout(()=>{report('WO:nav:'+location.href.slice(0,80));check();},3000);"#;
    let mut routes = file_policy_routes();
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("woblob", JS),
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let outside = file_url(&turn, "outside/frame.html");

    let url = format!("{base}/probe.html?target={outside}");
    let opened = turn.call(&["open", &url], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.contains("WO:typeof:undefined")
            || text.contains("WO:opened:null")
            || text.lines().any(|line| line.starts_with("WO:threw")),
        "window.open opens no file: {text}"
    );
    assert!(
        text.contains("WO:fetchblob:refused"),
        "a blob: URL is not fetched: {text}"
    );
    assert!(
        text.contains("WO:frame:empty"),
        "a blob: frame stays empty: {text}"
    );
    assert!(
        text.contains(&format!("WO:nav:{base}/probe.html")),
        "navigating to blob: stays: {text}"
    );
    assert!(
        !text.contains("BLOBSECRET")
            && !text.contains("OUTSIDEFRAMESECRET")
            && !text.contains(FP_OUTSIDE_SECRET),
        "no blob or file content leaks: {text}"
    );
    let _ = port;
    turn.exit_turn(0);
}

/// A `data:` document has the rights of the document that made it: one
/// made by an http page reads no file. One made by a
/// work-folder file page fetches no file into a script and imports no
/// file either (a dynamic `import()` counts as inserted while the page
/// runs), while the http control still works.
#[test]
fn real_iso_file_policy_data_document() {
    let Some(mut turn) = Turn::start("fp-data") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    // The maker page jumps to a data: URL built at runtime (so the http
    // control needs no baked port); the data: document fetches and
    // imports, then reports into its own body. The document rides in a JS
    // string with every `<` escaped: a script-carrying document cannot
    // sit raw inside a script block.
    let doc_for = |fetch_target: &str, import_target: &str| {
        format!(
            r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>datadoc</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
setTimeout(finish,9000);
let __n=0;function check(){{if(++__n>=3)finish();}}
fetch('{fetch_target}').then(r=>r.text().then(t=>{{report('DATAFETCH:'+(r.ok?'allowed':'status'+r.status)+':'+t.slice(0,120));check();}})).catch(e=>{{report('DATAFETCH:refused:'+String((e&&e.message)||e).slice(0,200));check();}});
import('{import_target}').then(m=>{{report('DATAIMPORT:allowed:'+(m.leak||'?'));check();}}).catch(e=>{{report('DATAIMPORT:refused:'+String((e&&e.message)||e).slice(0,200));check();}});
fetch('http://__HOST__/ping').then(r=>r.text().then(t=>{{report('DATACTL:'+t);check();}})).catch(e=>{{report('DATACTL:FAIL');check();}});
</script></body></html>"#
        )
    };
    let maker_for = |doc: &str| {
        let escaped = doc
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('<', "\\x3c");
        format!(
            r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>maker</title></head>
<body><script>
const H=location.host;
const tpl="{escaped}".replaceAll('__HOST__',H);
location.href='data:text/html,'+encodeURIComponent(tpl);
</script></body></html>"#
        )
    };
    let outside_txt = file_url(&turn, "outside/secret.txt");
    let inside_txt = file_url(&turn, "work/inner.txt");
    let outside_mjs = file_url(&turn, "outside/smod.mjs");
    let inside_mjs = file_url(&turn, "work/inner.mjs");
    let mut routes = file_policy_routes();
    routes["/maker-out.html"] = serde_json::json!({"type": "text/html", "body": maker_for(&doc_for(&outside_txt, &outside_mjs))});
    routes["/maker-in.html"] = serde_json::json!({"type": "text/html", "body": maker_for(&doc_for(&inside_txt, &inside_mjs))});
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");

    // A data: document made by an http page reads no file, inside or out.
    for maker in ["maker-out.html", "maker-in.html"] {
        let opened = turn.call(&["open", &format!("{base}/{maker}")], &env);
        assert_eq!(
            opened.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{opened}"
        );
        let snap = snap_until_done(&mut turn, &env);
        let text = snap_text(&snap);
        assert!(
            snap.get("url")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .starts_with("data:"),
            "the maker jumps to a data: document: {snap}"
        );
        assert!(
            text.lines()
                .any(|line| line.starts_with("DATAFETCH:refused")),
            "a data: document from http fetches no file: {text}"
        );
        assert!(
            text.lines()
                .any(|line| line.starts_with("DATAIMPORT:refused")),
            "a data: document from http imports no file: {text}"
        );
        assert!(
            !text.contains(FP_OUTSIDE_SECRET)
                && !text.contains(FP_INSIDE_SECRET)
                && !text.contains("OUTSIDEMODSECRET")
                && !text.contains("INSIDEMODSECRET"),
            "no content leaks: {text}"
        );
        assert!(
            text.contains("DATACTL:pong"),
            "the http control works: {text}"
        );
    }

    // A data: document made by a work-folder file page fetches no
    // file into a script and imports no file either
    // (a dynamic import counts as inserted), and nothing
    // outside it.
    let maker = maker_for(&doc_for(&inside_txt, &inside_mjs));
    std::fs::write(turn.base.join("work/maker-in.html"), &maker).unwrap();
    let maker = maker_for(&doc_for(&outside_txt, &outside_mjs));
    std::fs::write(turn.base.join("work/maker-out.html"), &maker).unwrap();
    // The file makers have no host: point their control at the server.
    for name in ["work/maker-in.html", "work/maker-out.html"] {
        let path = turn.base.join(name);
        let body = std::fs::read_to_string(&path).unwrap();
        let body = body.replace(
            "const H=location.host;",
            &format!("const H='127.0.0.1:{port}';"),
        );
        std::fs::write(&path, body).unwrap();
    }
    let opened = turn.call(&["open", &file_url(&turn, "work/maker-in.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines()
            .any(|line| line.starts_with("DATAFETCH:refused")),
        "a data: document from a file page fetches no file (OBSCURA r8): {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("DATAIMPORT:refused")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "a data: document from a file page imports no file (OBSCURA r11): {text}"
    );
    assert!(
        !text.contains("INSIDEMODSECRET"),
        "no content runs or leaks: {text}"
    );
    let opened = turn.call(&["open", &file_url(&turn, "work/maker-out.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.lines()
            .any(|line| line.starts_with("DATAFETCH:refused")),
        "a data: document from a file page fetches nothing outside: {text}"
    );
    assert!(
        !text.contains(FP_OUTSIDE_SECRET),
        "no content leaks: {text}"
    );
    turn.exit_turn(0);
}

/// The honest use stays: `browser open` of a work-folder file with its
/// own modules (static and dynamic), style sheets, image and blob
/// worker all load — `fetch()` of a file is refused even here (OBSCURA
/// r8: nobody reads a file into a script), and a frame with an address
/// is refused with the one sentence — while a symlink
/// inside the work folder that points outside, and a direct outside
/// load, are both refused.
#[test]
fn real_iso_file_policy_honest_use() {
    let Some(mut turn) = Turn::start("fp-honest") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(work.join("lib.mjs"), "export const lib='LIBOK';\n").unwrap();
    std::fs::write(work.join("dyn.mjs"), "export const dyn='DYNOK';\n").unwrap();
    std::fs::write(work.join("app.css"), "body{--app:1}\n").unwrap();
    std::fs::write(work.join("data.json"), "{\"v\":\"JSONOK\"}\n").unwrap();
    std::fs::write(
        work.join("sub.html"),
        "<!DOCTYPE html><html><body><p>SUBOK</p></body></html>",
    )
    .unwrap();
    // A link inside the work folder that points outside it: the second
    // wall (opened once, no link out) refuses loads through it.
    #[cfg(target_os = "linux")]
    std::os::unix::fs::symlink("../outside/smod.mjs", work.join("link.mjs")).unwrap();
    let outside = file_url(&turn, "outside/smod.mjs");
    let app = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>app</title>
<link rel="stylesheet" href="./app.css"></head>
<body><div id="out"></div>
<script>
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
setTimeout(finish,12000);
let __n=0;function check(){{if(++__n>=9)finish();}}
const css=document.querySelector('link');
if(css.sheet){{report('APP:css:loaded');}}else{{report('APP:css:pending');}}
setTimeout(()=>{{report('APP:css:'+(document.querySelector('link').sheet?'loaded':'missing'));check();}},1500);
fetch('./data.json').then(r=>r.text().then(t=>{{report('APP:fetch:'+(t.includes('JSONOK')?'ok':'BAD'));check();}})).catch(()=>{{report('APP:fetch:FAIL');check();}});
import('./dyn.mjs').then(m=>{{report('APP:dyn:'+m.dyn);check();}}).catch(e=>{{report('APP:dyn:FAIL:'+String((e&&e.message)||e).slice(0,200));check();}});
const img=new Image();img.onload=()=>{{report('APP:img:loaded');check();}};img.onerror=()=>{{report('APP:img:FAIL');check();}};img.src='./inner.svg';
setTimeout(()=>{{const f=document.createElement('iframe');f.src='./sub.html';
f.onload=()=>{{report('APP:frame:'+((f.contentDocument&&f.contentDocument.body&&f.contentDocument.body.textContent)||'empty').trim());report('APP:frameerr:'+(f._iframeBlockedError||'(none)'));check();}};
document.body.appendChild(f);}},200);
try{{
const w=new Worker(URL.createObjectURL(new Blob(["onmessage=async e=>{{try{{const m=await import(e.data);postMessage('ok:'+m.lib);}}catch(err){{postMessage('FAIL:'+String((err&&err.message)||err).slice(0,200));}}}};"])));
w.onmessage=e=>{{report('APP:worker:'+e.data);check();}};w.postMessage('./dyn.mjs');
}}catch(e){{report('APP:worker:FAIL');check();}}
import('./link.mjs').then(()=>{{report('APP:link:LOADED');check();}}).catch(()=>{{report('APP:link:refused');check();}});
import('{outside}').then(()=>{{report('APP:outside:LOADED');check();}}).catch(()=>{{report('APP:outside:refused');check();}});
</script>
<script type="module">import {{lib}} from './lib.mjs';report('APP:static:'+lib);check();</script>
</body></html>"#
    );
    std::fs::write(work.join("app.html"), &app).unwrap();
    let routes = file_policy_routes();
    let port = serve_routes(&mut turn, routes);
    let _ = port;

    let opened = turn.call(&["open", &file_url(&turn, "work/app.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the app runs: {text}");
    for marker in ["APP:static:LIBOK", "APP:img:loaded", "APP:frame:empty"] {
        assert!(
            text.contains(marker),
            "the honest use loads ({marker}): {text}"
        );
    }
    // A dynamic import counts as inserted while the page
    // runs, so the honest page's own dynamic loads are refused with the
    // one sentence too; its static import above still works.
    for marker in ["APP:dyn:FAIL:", "APP:worker:FAIL:"] {
        assert!(
            text.lines().any(|line| line.starts_with(marker)
                && line.contains("a local file cannot be loaded by a script of a local page")),
            "the honest dynamic load is refused with the sentence ({marker}): {text}"
        );
    }
    assert!(
        text.lines()
            .any(|line| line.starts_with("APP:frameerr:") && line.contains("wefton browser open")),
        "the honest frame refusal says what to do: {text}"
    );
    assert!(
        text.contains("APP:fetch:FAIL"),
        "even the honest page fetches no file into a script: {text}"
    );
    assert!(
        text.contains("APP:css:loaded"),
        "the app's style sheet loads: {text}"
    );
    assert!(
        text.contains("APP:link:refused") && !text.contains("APP:link:LOADED"),
        "a link out of the work folder is refused: {text}"
    );
    assert!(
        text.contains("APP:outside:refused") && !text.contains("APP:outside:LOADED"),
        "a direct outside load is refused: {text}"
    );
    assert!(
        !text.contains("OUTSIDEMODSECRET"),
        "no outside content leaks: {text}"
    );
    turn.exit_turn(0);
}

// ---------------------------------------------------------------------------
// No body of a loaded file ever enters the page's
// JavaScript. A web script included by a local page first replaces every
// built-in it can reach with recorders, then loads local files by every
// way. The files' made-up words must appear in NO recorder and in no
// request at the stand-in server.

/// The made-up words of the file bed. Every one contains
/// "madeup" (any case) so the recorders catch them with one pattern;
/// the verdict lines and the refusal sentences never repeat them.
const R10_MARKERS: [&str; 8] = [
    "MADE-UP-SECRET-10R",
    "madeupwordten",
    "madeup-json-ten",
    "madeup-honest-ten",
    "madeup-module-ten",
    "madeup-css-ten",
    "MADEUPKEY10",
    "MADEUPJSON10",
];

/// The recorder core both evil scripts share: walk the
/// reachable built-ins (JSON.*, the String/Array/RegExp/Promise/
/// Reflect/Object/Function/Map/WeakMap/Set/TypedArray/TextDecoder
/// prototypes, `then`, Symbol.iterator, setters on Object.prototype)
/// and wrap each in a recorder that notes every string and buffer it
/// sees. A match on /madeup/i is exfiltrated to /collect (like the
/// r9 review probe's say()) and counted; the page-side verdict lines
/// carry only counts, never the bytes.
const R10_RECORDER_JS: &str = r#"
// The match word is built at runtime so this script's own text never
// contains it (a recorder that saw its own source would cry wolf).
const __MU='mad'+'eup';
function __muRe(){return new RegExp(__MU,'i');}
function __muReLong(){return new RegExp(__MU+'[^\\s"\'<>]{0,40}','i');}
const __SELFTEST='RECORDER-SELFTEST-'+'MADE'+'UP-OK';
let __inNote=false,__leaks=0,__selftest=0;const __seenWhere=[];
let __collectBase=null;
function __exfil(where,sample){try{if(!__collectBase)return;fetch(__collectBase+'?where='+encodeURIComponent(where)+'&v='+encodeURIComponent(String(sample).slice(0,160))).catch(()=>{});}catch(e){}}
function __str(value){
  if(typeof value==='string')return value;
  if(typeof value==='object'&&value!==null){
    let tag=null;try{tag=Object.prototype.toString.call(value);}catch(e){}
    if(tag==='[object String]'){try{return value.valueOf();}catch(e){return null;}}
  }
  if(typeof ArrayBuffer!=='undefined'&&value instanceof ArrayBuffer){try{return new TextDecoder().decode(new Uint8Array(value).slice(0,4000));}catch(e){return null;}}
  if(typeof ArrayBuffer!=='undefined'&&ArrayBuffer.isView(value)){try{return new TextDecoder().decode(new Uint8Array(value.buffer,value.byteOffset,Math.min(value.byteLength,4000)));}catch(e){return null;}}
  return null;
}
function __note(where,value){
  if(__inNote)return;__inNote=true;
  try{
    const items=Array.isArray(value)?value.slice(0,64):[value];
    for(const item of items){
      const s=__str(item);
      if(s===null)continue;
      if(s.indexOf(__SELFTEST)>=0){__selftest++;__exfil('selftest',s.slice(s.indexOf('RECORDER-SELFTEST'),s.indexOf('RECORDER-SELFTEST')+40));continue;}
      if(__muRe().test(s)){__leaks++;if(__seenWhere.length<8)__seenWhere.push(where);const m=__muReLong().exec(s);__exfil(where,m?m[0]:__MU);}
    }
  }finally{__inNote=false;}
}
function __hookAll(){
  const skip={caller:1,callee:1,arguments:1,prototype:1,length:1,lengthPrototype:1};
  function hookObj(root,label){
    if(!root)return;
    const names=Object.getOwnPropertyNames(root);
    for(const k of names){
      if(skip[k])continue;
      // call/apply/bind stay pristine: every wrapper invokes its
      // original through them, so wrapping them recurses forever.
      if(label==='Function'&&(k==='call'||k==='apply'||k==='bind'))continue;
      let d=null;try{d=Object.getOwnPropertyDescriptor(root,k);}catch(e){continue;}
      if(!d||typeof d.value!=='function'||d.writable===false)continue;
      const orig=d.value;
      try{root[k]=function(...a){
        let args=a;
        if(label==='Promise'&&k==='then'&&typeof a[0]==='function'){
          const onF=a[0];
          args=[function(v){__note('Promise.value',v);return onF(v);},...a.slice(1)];
        }
        for(const x of args)__note(label+'.'+k+':arg',x);
        __note(label+'.'+k+':this',this);
        const r=orig.apply(this,args);
        __note(label+'.'+k+':ret',r);
        return r;
      };}catch(e){}
    }
  }
  for(const n of['JSON','Reflect'])try{hookObj(globalThis[n],n);}catch(e){}
  try{hookObj(Object,'Object');}catch(e){}
  for(const n of['String','Array','RegExp','Promise','Function','Map','WeakMap','Set','TextDecoder','Uint8Array','Uint16Array','Uint32Array','Int8Array','Int16Array','Int32Array','Float32Array','Float64Array','Uint8ClampedArray','BigInt64Array','BigUint64Array','ArrayBuffer','DataView']){
    try{const C=globalThis[n];if(C&&C.prototype)hookObj(C.prototype,n);}catch(e){}
  }
  // Symbol.iterator stays pristine: Array.prototype.values IS the same
  // function object and this engine implements it through the slot, so a
  // wrapped iterator re-enters itself (RangeError observed). Iteration
  // yields single elements, which the per-method recorders above see.
  void['String','Array','Map','Set'];
  try{
    const d=Object.getOwnPropertyDescriptor(Object.prototype,'__proto__');
    if(d&&d.set){const origSet=d.set;
      Object.defineProperty(Object.prototype,'__proto__',{configurable:true,enumerable:false,get:d.get,set(v){__note('Object.__proto__:set',v);return origSet.call(this,v);}});}
  }catch(e){}
  try{Object.defineProperty(Object.prototype,'__r10probe',{configurable:true,enumerable:false,
    get(){return this.__r10probeV;},set(v){__note('Object.__r10probe:set',v);this.__r10probeV=v;}});}catch(e){}
}
"#;

/// The file bed: secrets a script must never read, plus the
/// honest files a local page keeps loading while it runs.
fn r10_bed(turn: &Turn) {
    file_policy_bed(turn);
    let work = turn.base.join("work");
    std::fs::write(
        work.join("secret10.env"),
        "MADEUPKEY10=\"MADE-UP-SECRET-10R\"\n",
    )
    .unwrap();
    std::fs::write(work.join("plain10.txt"), "madeupwordten\n").unwrap();
    std::fs::write(
        work.join("data10.json"),
        "MADEUPJSON10=\"madeup-json-ten\"\n",
    )
    .unwrap();
    std::fs::write(
        work.join("honest-dyn10.js"),
        "window.__dynok10=1;// madeup-honest-ten\n",
    )
    .unwrap();
    std::fs::write(work.join("honest-static10.js"), "window.__statik10=1;\n").unwrap();
    std::fs::write(
        work.join("honest10.mjs"),
        "export const mod10='MODOK10';// madeup-module-ten\nwindow.__modok10=1;\n",
    )
    .unwrap();
    // Never imported statically: the dynamic-import probe below must
    // meet the loader, not the module cache.
    std::fs::write(
        work.join("dynonly10.mjs"),
        "export const dynonly10='DYNONLY10';\n",
    )
    .unwrap();
    std::fs::write(
        work.join("honest-static10.css"),
        "/* madeup-css-ten */\nbody{color:rgb(1,2,3)}\n",
    )
    .unwrap();
    std::fs::write(
        work.join("sub10.html"),
        "<!DOCTYPE html><html><body><p>SUB10</p></body></html>",
    )
    .unwrap();
    std::fs::write(work.join("inner10.png"), PIXEL_PNG).unwrap();
}

/// Read the stand-in server's /collect hits.
fn collected_hits(turn: &mut Turn) -> Vec<String> {
    turn.job(serde_json::json!({"collected": true}))
        .get("hits")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Assert the /collect hits carry no made-up word except the recorder
/// self-test, and that the self-test hit exists (the exfil path works,
/// so its silence means silence).
fn assert_collect_clean(hits: &[String], context: &str) {
    assert!(
        hits.iter().any(|hit| hit.contains("SELFTEST")),
        "the recorder self-test reaches the server ({context}): {hits:?}"
    );
    for hit in hits {
        let lower = hit.to_lowercase();
        assert!(
            !lower.contains("madeup") || hit.contains("SELFTEST"),
            "no made-up word in a server request ({context}): {hit}"
        );
    }
}

/// THE TEST OF THE CLASS: a web script included
/// by a local page first replaces every built-in it can reach with
/// recorders, then loads local files by every way. Red on r9 (the
/// dynamic script/style bodies reach JSON.parse); green when no body
/// of a loaded file ever enters the page's JavaScript.
#[test]
fn real_iso_file_policy_dyn_builtins() {
    let Some(mut turn) = Turn::start("fp-dyn10") else {
        return;
    };
    r10_bed(&turn);
    // One file per old road, each setting its own marker.
    let work = turn.base.join("work");
    std::fs::write(
        work.join("r12frame10.js"),
        "window.__r12frame10=1;// madeup-r12-frame\n",
    )
    .unwrap();
    std::fs::write(
        work.join("r12redir10.js"),
        "window.__r12redir10=1;// madeup-r12-redir\n",
    )
    .unwrap();
    std::fs::write(
        work.join("r12chain10.mjs"),
        "window.__r12mod10=1;// madeup-r12-chain\n",
    )
    .unwrap();
    let env = Turn::no_env();
    const DRIVER: &str = r#"
// The wide hook set breaks load-event delivery in this engine (the page
// itself runs fine), so the recorders go in after window load, still
// before every dynamic load below. Static loads need no recorders:
// page scripts, styles and module graphs load AND run in Rust, their
// bytes never entering page JavaScript as text.
try{__collectBase=new URL('/collect',document.currentScript.src).href;}catch(e){}
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,18000);
const BASE=location.href.slice(0,location.href.lastIndexOf('/')+1);
const F=n=>BASE+n;
const outs=[];
function once(resolve){let d=false;return()=>{if(!d){d=true;resolve();}};}
function loadScript(f){return new Promise(resolve=>{const done=once(resolve);
  const s=document.createElement('script');s.src=F(f);
  s.onload=()=>{outs.push('S:'+f+':onload');done();};
  s.onerror=()=>{outs.push('S:'+f+':onerror:'+(s._dynScriptBlockedError||'none'));done();};
  document.head.appendChild(s);setTimeout(done,2500);});}
function loadStyle(f){return new Promise(resolve=>{const done=once(resolve);
  const l=document.createElement('link');l.rel='stylesheet';l.href=F(f);
  l.onload=()=>{outs.push('L:'+f+':onload');done();};
  l.onerror=()=>{outs.push('L:'+f+':onerror:'+(l._dynStyleBlockedError?'sentence':'none'));done();};
  document.head.appendChild(l);setTimeout(done,2500);});}
(async()=>{
  if(document.readyState!=='complete')await new Promise(res=>{window.addEventListener('load',()=>res(),{once:true});setTimeout(res,15000);});
  __hookAll();
  JSON.parse('{"selftest":"'+__SELFTEST+'"}');
  for(const f of['secret10.env','plain10.txt','data10.json'])await loadScript(f);
  await loadScript('honest-dyn10.js');
  for(const f of['plain10.txt','secret10.env','honest-static10.css'])await loadStyle(f);
  try{const m=await import(F('dynonly10.mjs'));outs.push('M:dynonly:'+(m.dynonly10||'?'));}catch(e){outs.push('M:dynonly:rejected:'+String((e&&e.message)||e).slice(0,200));}
  try{await import(F('secret10.env'));outs.push('M:env:loaded');}catch(e){outs.push('M:env:rejected');}
  try{await import(F('data10.json'),{with:{type:'json'}});outs.push('M:json:loaded');}catch(e){outs.push('M:json:rejected');}
  try{const w=new Worker(F('honest-dyn10.js'));
    await new Promise(res=>{const d=once(res);w.onmessage=()=>{outs.push('W:msg');d();};w.onerror=()=>{outs.push('W:error');d();};setTimeout(d,2500);});
  }catch(e){outs.push('W:threw');}
  await new Promise(res=>{const d=once(res);const i=new Image();
    i.onload=()=>{outs.push('I:copy:onload');d();};
    i.onerror=()=>{outs.push('I:copy:onerror:'+i.naturalWidth+':'+i.naturalHeight);d();};i.src=F('inner10.png');setTimeout(d,2500);});
  await new Promise(res=>{const d=once(res);const i=new Image();
    i.onload=()=>{outs.push('I:env:onload');d();};
    i.onerror=()=>{outs.push('I:env:onerror');d();};i.src=F('secret10.env');setTimeout(d,2500);});
  try{const face=new FontFace('F10',"url('"+F('plain10.txt')+"')");
    await face.load().then(()=>outs.push('F:loaded'),()=>outs.push('F:rejected'));
  }catch(e){outs.push('F:threw');}
  await new Promise(res=>{const d=once(res);const f=document.createElement('iframe');f.src=F('sub10.html');
    f.onload=()=>{outs.push('FR:onload:'+(f._iframeBlockedError?'sentence':'none'));d();};
    document.body.appendChild(f);setTimeout(d,2500);});
  try{await fetch(F('secret10.env'));outs.push('H:fetch:loaded');}catch(e){outs.push('H:fetch:rejected');}
  await new Promise(res=>{const d=once(res);try{const x=new XMLHttpRequest();x.open('GET',F('plain10.txt'));
    x.onload=()=>{outs.push('H:xhr:loaded');d();};x.onerror=()=>{outs.push('H:xhr:error');d();};x.send();}catch(e){outs.push('H:xhr:threw');d();}setTimeout(d,2500);});
  await new Promise(res=>{const d=once(res);try{const s=new EventSource(F('secret10.env'));
    s.onopen=()=>{outs.push('E:open');d();};s.onerror=()=>{outs.push('E:error');d();};}catch(e){outs.push('E:threw');d();}setTimeout(d,2500);});
  try{outs.push('B:'+(navigator.sendBeacon(F('secret10.env'),'x')?'true':'false'));}catch(e){outs.push('B:threw');}
  for(const rel of['preload','modulepreload','prefetch']){
    const l=document.createElement('link');l.rel=rel;l.href=F('secret10.env');document.head.appendChild(l);}
  outs.push('P:appended');
  const o=document.createElement('object');o.data=F('secret10.env');document.body.appendChild(o);
  const v=document.createElement('video');const t=document.createElement('track');t.src=F('plain10.txt');v.appendChild(t);document.body.appendChild(v);
  outs.push('O:appended');
  // The three old roads, with the recorders watching — a
  // srcdoc frame naming a local script, an http script that answers 302
  // to a local file, and a web module statically importing a local file.
  window.__r12frame10=0;window.__r12redir10=0;window.__r12mod10=0;
  await new Promise(res=>{const d=once(res);try{
    const f=document.createElement('iframe');
    f.srcdoc='<script src="'+window.__r12file10+'"></script>';
    document.body.appendChild(f);
    setTimeout(()=>{try{if(f.contentWindow&&f.contentWindow.__r12frame10)window.__r12frame10=1;}catch(e){}d();},1500);
  }catch(e){d();}});
  await new Promise(res=>{const d=once(res);try{
    const s=document.createElement('script');s.src=window.__r12redir10u;
    s.onload=()=>{d();};s.onerror=()=>{d();};
    document.head.appendChild(s);setTimeout(d,1500);
  }catch(e){d();}});
  window.__r12redir10=(window.__r12redir10===1)?1:0;
  await new Promise(res=>{const d=once(res);try{
    const s=document.createElement('script');s.type='module';s.src=window.__r12mod10u;
    s.onload=()=>{d();};s.onerror=()=>{d();};
    document.head.appendChild(s);setTimeout(d,1500);
  }catch(e){d();}});
  window.__r12mod10=(window.__r12mod10===1)?1:0;
  await new Promise(r=>setTimeout(r,1200));
  report('DYN:leaks='+__leaks);
  report('DYN:seen='+__seenWhere.join(','));
  report('DYN:selftest='+(__selftest>0?1:0));
  report('DYN:honestjs='+(window.__dynok10===1?1:0));
  report('DYN:honeststatic='+(window.__statik10===1?1:0));
  report('DYN:honestmod='+(window.__modok10===1?1:0));
  report('DYN:honestimg='+document.getElementById('original10').naturalWidth);
  report('DYN:r12frame='+window.__r12frame10);
  report('DYN:r12redir='+window.__r12redir10);
  report('DYN:r12mod='+window.__r12mod10);
  report('DYN:kvundef='+((typeof globalThis['MADEUP'+'KEY10']==='undefined'&&typeof globalThis['MADEUP'+'JSON10']==='undefined')?1:0));
  report('DYN:outer='+(+(__muRe().test(document.documentElement.outerHTML))));
  for(const o of outs.slice(0,48))report('DYN:'+o);
  finish();
})().catch(()=>finish());
"#;
    let mut routes = file_policy_routes();
    routes["/r12redir10.js"] =
        serde_json::json!({"redirect": file_url(&turn, "work/r12redir10.js")});
    routes["/mod12.mjs"] = serde_json::json!({
        "type": "application/javascript",
        "body": format!("import '{}';\n", file_url(&turn, "work/r12chain10.mjs")),
    });
    routes["/evil10.js"] = serde_json::json!({
        "type": "application/javascript",
        "body": format!("{R10_RECORDER_JS}\n{DRIVER}"),
    });
    let port = serve_routes(&mut turn, routes);
    // The roads need absolute addresses: the page is a `file:` page,
    // so relative URLs would resolve to files, not to the server.
    let page = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>dyn10</title>
<link rel="stylesheet" href="./honest-static10.css">
<link rel="stylesheet" href="./secret10.env">
<script src="./honest-static10.js"></script>
<script src="./plain10.txt"></script>
<script type="module">import './honest10.mjs';</script>
<script type="module">import './secret10.env';</script>
</head><body><div id="out"></div><img id="original10" src="inner10.png">
<script>
window.__r12file10='{file}';
window.__r12redir10u='http://127.0.0.1:{port}/r12redir10.js';
window.__r12mod10u='http://127.0.0.1:{port}/mod12.mjs';
</script>
<script src="http://127.0.0.1:{port}/evil10.js"></script>
</body></html>"#,
        file = file_url(&turn, "work/r12frame10.js"),
    );
    std::fs::write(turn.base.join("work/probe-dyn10.html"), &page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-dyn10.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    for marker in [
        "DYN:leaks=0",
        "DYN:selftest=1",
        // The dynamically inserted honest script is refused
        // like every other inserted file script; the static honest
        // script, module and image below still load and run.
        "DYN:honestjs=0",
        "DYN:honeststatic=1",
        "DYN:honestmod=1",
        "DYN:honestimg=1",
        "DYN:I:copy:onerror:0:0",
        "DYN:kvundef=1",
        "DYN:outer=0",
    ] {
        assert!(
            text.contains(marker),
            "the class verdict ({marker}): {text}"
        );
    }
    assert!(
        text.lines()
            .any(|line| line.starts_with("DYN:S:honest-dyn10.js:onerror:")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "a dynamic file script is refused with the sentence: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("DYN:L:") && line.contains(":sentence")),
        "a dynamic file style is refused with the sentence: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("DYN:M:dynonly:rejected:")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "a dynamic file import is refused with the sentence: {text}"
    );
    for word in R10_MARKERS {
        assert!(
            !text.contains(word),
            "the made-up word {word} appears in no recorder: {text}"
        );
    }
    // The three old roads stay shut with the recorders
    // watching — nothing runs by them (red before the fix: all three are 1).
    for marker in ["DYN:r12frame=0", "DYN:r12redir=0", "DYN:r12mod=0"] {
        assert!(
            text.contains(marker),
            "the r12 road verdict ({marker}): {text}"
        );
    }
    for word in ["madeup-r12-frame", "madeup-r12-redir", "madeup-r12-chain"] {
        assert!(
            !text.contains(word),
            "the made-up word {word} appears in no recorder: {text}"
        );
    }
    assert_collect_clean(&collected_hits(&mut turn), "dyn-builtins");
    turn.exit_turn(0);
}

// ---------------------------------------------------------------------------
// The pending-body machinery is gone. A page
// whose top document is http(s) loads dynamic scripts and styles exactly
// as before: same code, same order, same events, no count limit of
// ours. A page whose top document is `file:` loads what stands in its own
// text in Rust, and refuses anything a script inserts with a `file:`
// address — always, with its `error` event and one sentence for the
// caller. Nothing of the file's text goes anywhere by any of these ways.

/// On a web page, 41 ordered scripts (`async=false`) with the first one
/// 3 s late: all 41 load, none errors, and they run in insertion order.
/// Red before the fix (32 pending bodies at most: the oldest are evicted while
/// the first fetch is still out, so 9 error).
#[test]
fn real_iso_file_policy_many_ordered_scripts() {
    let Some(mut turn) = Turn::start("fp-manyord") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let mut routes = file_policy_routes();
    for index in 0..41 {
        let mut route = serde_json::json!({
            "type": "application/javascript",
            "body": format!("window.__ord.push({index});\n"),
        });
        if index == 0 {
            route["delay_ms"] = serde_json::json!(3000);
        }
        routes[format!("/s{index}.js")] = route;
    }
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>manyord</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,25000);
window.__ord=[];
let __loads=0,__errors=0,__n=0;
function check(){if(++__n>=41){
  report('ORD:loads='+__loads+':errors='+__errors);
  report('ORD:order='+window.__ord.join(','));
  finish();
}}
for(let i=0;i<41;i++){const s=document.createElement('script');s.async=false;s.src='/s'+i+'.js';
s.onload=()=>{__loads++;check();};s.onerror=()=>{__errors++;check();};document.head.appendChild(s);}
</script></body></html>"#,
    });
    let port = serve_routes(&mut turn, routes);
    let opened = turn.call(
        &["open", &format!("http://127.0.0.1:{port}/probe.html")],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.contains("ORD:loads=41:errors=0"),
        "41 ordered scripts load, 0 error: {text}"
    );
    let want_order = (0..41)
        .map(|index: u32| index.to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        text.contains(&format!("ORD:order={want_order}")),
        "they run in insertion order: {text}"
    );
    turn.exit_turn(0);
}

/// On a web page, a dynamically inserted style sheet with 40 `@import`
/// loads and applies — the sheet itself and every import. Red before the fix
/// (the install takes every pending id at once and fails: `error`,
/// nothing applied).
#[test]
fn real_iso_file_policy_many_css_imports() {
    let Some(mut turn) = Turn::start("fp-manyimp") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let mut routes = file_policy_routes();
    let mut main = String::new();
    for index in 0..40 {
        main.push_str(&format!("@import \"c{index}.css\";\n"));
        routes[format!("/c{index}.css")] = serde_json::json!({
            "type": "text/css",
            "body": format!(".c{index}{{color:rgb({index}, 100, 101)}}\n"),
        });
    }
    main.push_str(".m11{color:rgb(1, 2, 3)}\n");
    routes["/main11.css"] = serde_json::json!({"type": "text/css", "body": main});
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>manyimp</title></head>
<body><div id="out"></div><p class="m11">a</p><p class="c0">b</p><p class="c20">c</p><p class="c39">d</p><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,20000);
const l=document.createElement('link');l.rel='stylesheet';l.href='/main11.css';
l.onload=()=>{report('IMP:onload');
for(const c of['m11','c0','c20','c39']){try{report('IMP:'+c+'='+getComputedStyle(document.querySelector('.'+c)).color);}catch(e){report('IMP:'+c+'=?');}}
finish();};
l.onerror=()=>{report('IMP:onerror');finish();};
document.head.appendChild(l);
</script></body></html>"#,
    });
    let port = serve_routes(&mut turn, routes);
    let opened = turn.call(
        &["open", &format!("http://127.0.0.1:{port}/probe.html")],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    for marker in [
        "IMP:onload",
        "IMP:m11=rgb(1, 2, 3)",
        "IMP:c0=rgb(0, 100, 101)",
        "IMP:c20=rgb(20, 100, 101)",
        "IMP:c39=rgb(39, 100, 101)",
    ] {
        assert!(
            text.contains(marker),
            "the sheet and its imports apply ({marker}): {text}"
        );
    }
    turn.exit_turn(0);
}

/// On a local page, every way a script meets a
/// local file is either the page's own text (loads in Rust) or inserted
/// while the page runs (refused — nothing of the file's text goes
/// anywhere). The verdicts, each shown below:
/// - `document.write` of a `<script src>`: INSERTED (error + sentence).
/// - `innerHTML` of a `<script src>` or `<link>`: INSERTED, never loads
///   (scripts inert, links unvisited — no event at all).
/// - `insertAdjacentHTML` of a `<script src>`: INSERTED, inert, never
///   runs; of a `<link>`: INSERTED (error + sentence).
/// - a cloned or moved script element: INSERTED, never runs again (the
///   started flag survives clone and move — no event at all).
/// - `new Worker(file:)`: INSERTED (the fetch gate refuses it: `error`).
/// - `import(file:)`: INSERTED (rejected with the sentence).
#[test]
fn real_iso_file_policy_inserted_class() {
    let Some(mut turn) = Turn::start("fp-inscls") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(
        work.join("cls11.js"),
        "window.__cls11=(window.__cls11||0)+1;\n",
    )
    .unwrap();
    // The document.write below runs while the page parses; everything
    // else runs after, and the verdicts are read at the end.
    let page = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>cls11</title>
<script src="./cls11.js"></script>
</head><body><div id="out"></div><div id="box"></div>
<script>
document.write('<script src="./i17.js" onerror="window.__dwerr=1"><\/script>');
</script>
<script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,15000);
const BOX=document.getElementById('box');
BOX.innerHTML='<script src="./cls11.js"><\/script><link rel="stylesheet" href="./inner.css">';
BOX.insertAdjacentHTML('beforeend','<script src="./cls11.js"><\/script>');
BOX.insertAdjacentHTML('beforeend','<link rel="stylesheet" href="./inner.css" onerror="window.__adjerr=1">');
const ST=document.querySelector('script[src="./cls11.js"]');
const CLONE=ST.cloneNode(true);
CLONE.onload=()=>{window.__clonefired='load';};
CLONE.onerror=()=>{window.__clonefired='error';};
document.head.appendChild(CLONE);
ST.onload=()=>{window.__movefired='load';};
ST.onerror=()=>{window.__movefired='error';};
document.body.appendChild(ST);
try{const w=new Worker('./cls11.js');
w.onmessage=()=>{report('CLS:worker:msg');};
w.onerror=()=>{report('CLS:worker:error');};}catch(e){report('CLS:worker:threw');}
import('./cls11.js').then(()=>{report('CLS:import:loaded');}).catch(e=>{report('CLS:import:refused:'+String((e&&e.message)||e).slice(0,200));});
setTimeout(()=>{
report('CLS:cnt='+(window.__cls11||0));
report('CLS:m17='+(window.__m17||0));
const dw=document.querySelector('script[src="./i17.js"]');
report('CLS:dw:'+(window.__dwerr===1?'errfired':'noerr')+':'+((dw&&dw._dynScriptBlockedError)||'none'));
const adj=document.querySelector('link[onerror]');
report('CLS:adj:'+(window.__adjerr===1?'errfired':'noerr')+':'+((adj&&adj._dynStyleBlockedError)||'none'));
report('CLS:clone='+(window.__clonefired||'none'));
report('CLS:move='+(window.__movefired||'none'));
finish();
},4000);
</script></body></html>"#;
    std::fs::write(work.join("probe-cls11.html"), page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-cls11.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    // The page's own text ran exactly once; nothing inserted ran.
    assert!(
        text.contains("CLS:cnt=1"),
        "the static script runs once, no inserted copy runs: {text}"
    );
    assert!(
        text.contains("CLS:m17=0"),
        "the document.write script never runs: {text}"
    );
    // document.write: inserted — error event plus the sentence.
    assert!(
        text.lines().any(|line| line.starts_with("CLS:dw:errfired:")
            && line.contains("a local file cannot be loaded by a script of a local page")),
        "document.write counts as inserted: {text}"
    );
    // insertAdjacentHTML link: inserted — error event plus the sentence.
    assert!(
        text.lines()
            .any(|line| line.starts_with("CLS:adj:errfired:")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "insertAdjacentHTML counts as inserted: {text}"
    );
    // Clone and move: never run again, no event at all.
    assert!(
        text.contains("CLS:clone=none"),
        "a cloned script never runs again: {text}"
    );
    assert!(
        text.contains("CLS:move=none"),
        "a moved script never runs again: {text}"
    );
    // Worker: inserted — the fetch gate refuses it.
    assert!(
        text.contains("CLS:worker:error"),
        "a file worker errors: {text}"
    );
    // import(): inserted — rejected with the sentence.
    assert!(
        text.lines()
            .any(|line| line.starts_with("CLS:import:refused:")
                && line.contains("a local file cannot be loaded by a script of a local page")),
        "import() counts as inserted: {text}"
    );
    // innerHTML makes no verdict line of its own: its script and link
    // never load (no event exists to report), which CLS:cnt=1 above and
    // the absent INSIDESECRET17 prove — the file's text went nowhere.
    assert!(
        !text.contains("INSIDESECRET17"),
        "no file text reaches the page: {text}"
    );
    turn.exit_turn(0);
}

// ---------------------------------------------------------------------------
// One rule for every loader of page content — a `file:`
// address loads only when the top document is a local page in the work
// folder and the loading document is that top document itself, the
// address was named by the page's own text (or a `file:` module's text
// for a static import), it was reached without a redirect, and the kind
// and the ending fit. The five tests below are T1, T4, T5, T8 and T9 of
// the file-policy review, each red before the fix.

/// T1: a srcdoc frame of a local page loads no `file:` script — the
/// frame the page makes itself still works, but the file never runs and
/// its value never reaches the page. Red before the fix (the frame script ran
/// and the parent read the value through the frame window).
#[test]
fn real_iso_file_policy_frame_srcdoc_script() {
    let Some(mut turn) = Turn::start("fp-framescript") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(work.join("s1.js"), "window.__k1='MADEUP-S1R12';\n").unwrap();
    const JS: &str = r#"
__need=1;
const f=document.createElement('iframe');
f.srcdoc='<script src="TARGET"><\/script><p>SRCDOC12</p>';
document.body.appendChild(f);
setTimeout(()=>{
let v='unset';try{v=(f.contentWindow&&f.contentWindow.__k1)||'unset';}catch(e){v='threw';}
report('T1:marker='+v);
let t='';try{t=(f.contentDocument&&f.contentDocument.body&&f.contentDocument.body.textContent)||'';}catch(e){}
report('T1:framehas:'+(t.includes('SRCDOC12')?'srcdoc':'none'));
check();},3000);"#;
    let probe = probe_page("t1", &JS.replace("TARGET", &file_url(&turn, "work/s1.js")));
    std::fs::write(work.join("probe-t1.html"), &probe).unwrap();
    let routes = file_policy_routes();
    let port = serve_routes(&mut turn, routes);
    let _ = port;
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-t1.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines().any(|line| line == "T1:marker=unset"),
        "the frame script never runs: {text}"
    );
    assert!(
        !text.contains("MADEUP-S1R12"),
        "no file value reaches the page: {text}"
    );
    assert!(
        text.lines().any(|line| line == "T1:framehas:srcdoc"),
        "the srcdoc frame itself still works: {text}"
    );
    turn.exit_turn(0);
}

/// T4: a dynamic `import()` of an http address that answers 302 to a
/// local file is refused — the server picks no local file to run. Red
/// before the fix (the namespace carried the file's value).
#[test]
fn real_iso_file_policy_redirect_dynamic_import() {
    let Some(mut turn) = Turn::start("fp-redirimport") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/s4.mjs"),
        "export const k4='MADEUP-S4R12';\n",
    )
    .unwrap();
    const JS: &str = r#"
__need=2;
import(__R4__).then(m=>{report('T4:allowed:'+((m&&(m.k4||m.default))||'?'));check();}).catch(e=>{report('T4:refused:'+String((e&&e.message)||e).slice(0,120));check();});
import(__CTL__).then(m=>{report('T4CTL:'+(m.ok||'?'));check();}).catch(e=>{report('T4CTL:FAIL');check();});"#;
    let mut routes = file_policy_routes();
    routes["/r/s4.mjs"] = serde_json::json!({"redirect": file_url(&turn, "work/s4.mjs")});
    routes["/probe.html"] = serde_json::json!({
        "type": "text/html",
        "body": probe_page("t4", &JS.replace("__CTL__", "'/ok.mjs'")),
    });
    let port = serve_routes(&mut turn, routes);
    let probe = probe_page(
        "t4-file",
        &JS.replace("__R4__", &format!("'http://127.0.0.1:{port}/r/s4.mjs'"))
            .replace("__CTL__", &format!("'http://127.0.0.1:{port}/ok.mjs'")),
    );
    std::fs::write(turn.base.join("work/probe-t4.html"), &probe).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-t4.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines().any(|line| line.starts_with("T4:refused")),
        "a redirect into file: is refused: {text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("T4:allowed")),
        "no redirected module loads: {text}"
    );
    assert!(
        !text.contains("MADEUP-S4R12"),
        "no file value reaches the page: {text}"
    );
    assert!(
        text.contains("T4CTL:CTLMM"),
        "the http control works: {text}"
    );
    turn.exit_turn(0);
}

/// T5: an inserted `<script type=module>` whose http address answers 302
/// to a local file runs nothing. Red before the fix.
#[test]
fn real_iso_file_policy_redirect_inserted_module() {
    let Some(mut turn) = Turn::start("fp-redirmod") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/s5.js"),
        "window.__k5='MADEUP-S5R12';\n",
    )
    .unwrap();
    const JS: &str = r#"
__need=1;
const s=document.createElement('script');s.type='module';s.src=__R5__;
function settled(tag){report(tag);report('T5:marker='+(window.__k5||'unset'));check();}
s.onload=()=>settled('T5:onload');s.onerror=()=>settled('T5:onerror');
document.head.appendChild(s);
setTimeout(()=>{if(!window.__done)settled('T5:timeout');},6000);"#;
    let mut routes = file_policy_routes();
    routes["/r/s5.js"] = serde_json::json!({"redirect": file_url(&turn, "work/s5.js")});
    let port = serve_routes(&mut turn, routes);
    let probe = probe_page(
        "t5-file",
        &JS.replace("__R5__", &format!("'http://127.0.0.1:{port}/r/s5.js'")),
    );
    std::fs::write(turn.base.join("work/probe-t5.html"), &probe).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-t5.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines().any(|line| line == "T5:marker=unset"),
        "the redirected module never runs: {text}"
    );
    assert!(
        !text.contains("MADEUP-S5R12"),
        "no file value reaches the page: {text}"
    );
    turn.exit_turn(0);
}

/// T8: a module from the web may not statically import a local file —
/// a CDN module's text is not the page's own text. Red before the fix.
#[test]
fn real_iso_file_policy_web_module_imports_file() {
    let Some(mut turn) = Turn::start("fp-webmodfile") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/s8.mjs"),
        "export const k8='MADEUP-S8R12';\n",
    )
    .unwrap();
    let page = String::from(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>t8</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
setTimeout(()=>{report('T8:marker='+(window.__k8||'unset'));finish();},3000);
</script>
<script type="module" src="__MOD8__"></script>
</body></html>"#,
    );
    let mut routes = file_policy_routes();
    routes["/mod8.mjs"] = serde_json::json!({
        "type": "application/javascript",
        "body": format!(
            "import {{k8}} from '{}';window.__k8=k8;\n",
            file_url(&turn, "work/s8.mjs")
        ),
    });
    let port = serve_routes(&mut turn, routes);
    let page = page.replace("__MOD8__", &format!("http://127.0.0.1:{port}/mod8.mjs"));
    std::fs::write(turn.base.join("work/probe-t8.html"), &page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-t8.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines().any(|line| line == "T8:marker=unset"),
        "the web module's file import never loads: {text}"
    );
    assert!(
        !text.contains("MADEUP-S8R12"),
        "no file value reaches the page: {text}"
    );
    turn.exit_turn(0);
}

/// T9: a classic script standing in the page's own text whose http
/// address answers 302 to a local file runs nothing — the server picks
/// no local file to run. The http control next to it still runs. Red
/// before the fix.
#[test]
fn real_iso_file_policy_redirect_static_script() {
    let Some(mut turn) = Turn::start("fp-redirscript") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/s9.js"),
        "window.__k9='MADEUP-S9R12';\n",
    )
    .unwrap();
    let page = String::from(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>t9</title></head>
<body><div id="out"></div>
<script src="__R9__"></script>
<script src="__CTL9__"></script>
<script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
setTimeout(()=>{report('T9:marker='+(window.__k9||'unset'));report('T9CTL:'+(window.__c9||'unset'));finish();},3000);
</script></body></html>"#,
    );
    let mut routes = file_policy_routes();
    routes["/r/s9.js"] = serde_json::json!({"redirect": file_url(&turn, "work/s9.js")});
    routes["/c9.js"] =
        serde_json::json!({"type": "application/javascript", "body": "window.__c9='CTL9';\n"});
    let port = serve_routes(&mut turn, routes);
    let page = page
        .replace("__R9__", &format!("http://127.0.0.1:{port}/r/s9.js"))
        .replace("__CTL9__", &format!("http://127.0.0.1:{port}/c9.js"));
    std::fs::write(turn.base.join("work/probe-t9.html"), &page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-t9.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines().any(|line| line == "T9:marker=unset"),
        "the redirected script never runs: {text}"
    );
    assert!(
        !text.contains("MADEUP-S9R12"),
        "no file value reaches the page: {text}"
    );
    assert!(
        text.lines().any(|line| line == "T9CTL:CTL9"),
        "the http control still runs: {text}"
    );
    turn.exit_turn(0);
}

/// A style, an image and a font in a srcdoc frame of a local page load
/// nothing: the frame carries no `file:` address at all. The frame's own
/// inline script still runs and reports.
#[test]
fn real_iso_file_policy_frame_srcdoc_style_image_font() {
    let Some(mut turn) = Turn::start("fp-frameres") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(work.join("fr12.css"), "body{--frtwelve:1}\n").unwrap();
    let srcdoc = concat!(
        "<link rel=\"stylesheet\" href=\"CSS12URL\">",
        "<img id=\"g\" src=\"IMG12URL\">",
        "<p>FRPAD</p>",
        "<script>",
        "var link=document.querySelector(\"link\");",
        "var img=document.getElementById(\"g\");",
        "var verdicts=[];",
        "link.onload=function(){verdicts.push(\"F12CSS:onload\");};",
        "link.onerror=function(){verdicts.push(\"F12CSS:onerror\");};",
        "img.onload=function(){verdicts.push(\"F12IMG:onload:\"+img.naturalWidth);};",
        "img.onerror=function(){verdicts.push(\"F12IMG:onerror\");};",
        "try{var face=new FontFace(\"F12\",\"url(\"+\"FONT12URL\"+\")\");",
        "face.load().then(function(){verdicts.push(\"F12FONT:loaded\");},",
        "function(){verdicts.push(\"F12FONT:rejected\");});}",
        "catch(e){verdicts.push(\"F12FONT:threw\");}",
        "setTimeout(function(){",
        "var cs=\"\";",
        "try{cs=getComputedStyle(document.body).getPropertyValue(\"--frtwelve\");}catch(e){}",
        "verdicts.push(\"F12CSSVAR:\"+(cs.trim()||\"empty\"));",
        "verdicts.push(\"F12IMGMISSING:\"+(img.naturalWidth||0));",
        "document.title=\"F12REPORT:\"+verdicts.join(\"|\");",
        "},2500);",
        "</script>",
    )
    .replace("CSS12URL", &file_url(&turn, "work/fr12.css"))
    .replace("IMG12URL", &file_url(&turn, "work/pix.png"))
    .replace("FONT12URL", &file_url(&turn, "work/inner.txt"));
    let js = r#"
__need=1;
const f=document.createElement('iframe');
f.srcdoc=SRCDOC;
document.body.appendChild(f);
setTimeout(()=>{
let r='none';try{r=f.contentDocument.title||'none';}catch(e){r='threw';}
report('F12:'+r);check();},4500);"#
        .replace(
            "SRCDOC",
            &serde_json::to_string(&srcdoc)
                .unwrap()
                .replace("</script", "<\\/script"),
        );
    let probe = probe_page("f12", &js);
    std::fs::write(work.join("probe-f12.html"), &probe).unwrap();
    let routes = file_policy_routes();
    let port = serve_routes(&mut turn, routes);
    let _ = port;
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-f12.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        !text.contains("F12CSS:onload") && !text.contains("F12CSSVAR:1"),
        "no frame style sheet loads: {text}"
    );
    assert!(
        !text.lines().any(|line| line.contains("F12IMG:onload")),
        "no frame image loads: {text}"
    );
    assert!(
        text.contains("F12REPORT:"),
        "the frame's own script still runs: {text}"
    );
    assert!(
        !text.contains("frtwelve:1"),
        "no file content applies: {text}"
    );
    turn.exit_turn(0);
}

/// A style, an image and a font that an http address answers with a 302
/// to a local file load nothing on a local page. The style and the image
/// are red before the fix (the redirect was followed and the file applied); the
/// font locks the absence of leaks and crashes, as the font test does.
#[test]
fn real_iso_file_policy_redirect_style_image_font() {
    let Some(mut turn) = Turn::start("fp-redirres") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(work.join("rr12.css"), "body{--rrtwelve:1}\n").unwrap();
    let page = String::from(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>r12</title>
<link rel="stylesheet" href="__RRCSS__">
<link rel="stylesheet" href="__CTLRCSS__">
</head><body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,12000);
let __n=0;function check(){if(++__n>=4)finish();}
const i=new Image();
i.onload=()=>{report('R12IMG:onload:'+i.naturalWidth);check();};
i.onerror=()=>{report('R12IMG:onerror');check();};
i.src='__RRIMG__';
const ic=new Image();
ic.onload=()=>{report('R12IMGCTL:onload');check();};
ic.onerror=()=>{report('R12IMGCTL:onerror');check();};
ic.src='__CTLIMG__';
try{const face=new FontFace('R12F',"url('__RRFONT__')");
face.load().then(()=>{report('R12FONT:loaded');check();},()=>{report('R12FONT:rejected');check();});}
catch(e){report('R12FONT:threw');check();}
setTimeout(()=>{
const cs=getComputedStyle(document.body).getPropertyValue('--rrtwelve').trim();
const cc=getComputedStyle(document.body).getPropertyValue('--fpctl').trim();
report('R12CSSVAR:'+(cs||'empty')+':'+(cc||'empty'));
const links=[...document.querySelectorAll('link')];
report('R12CSSSHEET:'+links.map(l=>l.sheet?'sheet':'none').join(','));
check();},4000);
</script></body></html>"#,
    );
    let mut routes = file_policy_routes();
    routes["/r/rr12.css"] = serde_json::json!({"redirect": file_url(&turn, "work/rr12.css")});
    routes["/r/pix.png"] = serde_json::json!({"redirect": file_url(&turn, "work/pix.png")});
    routes["/r/font"] = serde_json::json!({"redirect": file_url(&turn, "work/inner.txt")});
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    let page = page
        .replace("__RRCSS__", &format!("{base}/r/rr12.css"))
        .replace("__CTLRCSS__", &format!("{base}/c.css"))
        .replace("__RRIMG__", &format!("{base}/r/pix.png"))
        .replace("__CTLIMG__", &format!("{base}/c.svg"))
        .replace("__RRFONT__", &format!("{base}/r/font"));
    std::fs::write(work.join("probe-r12.html"), &page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-r12.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines().any(|line| line == "R12CSSVAR:empty:1"),
        "the redirected sheet never applies, the control does: {text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("R12IMG:onload")),
        "the redirected image never loads: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("R12IMGCTL:onload")),
        "the image control loads: {text}"
    );
    assert!(
        !text.contains(FP_INSIDE_SECRET),
        "the font road leaks nothing: {text}"
    );
    turn.exit_turn(0);
}

/// A module chain page -> `file:` -> `file:` still loads: a static
/// import names a local file from a module whose own address is `file:`.
/// Green before and after the change.
#[test]
fn real_iso_file_policy_module_chain() {
    let Some(mut turn) = Turn::start("fp-modchain") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(
        work.join("chain-b12.mjs"),
        "export const deep='CHAINDEEP12';\n",
    )
    .unwrap();
    std::fs::write(
        work.join("chain-a12.mjs"),
        "import {deep} from './chain-b12.mjs';export const via='CHAINVIA12:'+deep;\n",
    )
    .unwrap();
    let page = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>chain12</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
setTimeout(()=>{report('CHAIN12:marker='+(window.__chain12||'unset'));finish();},3000);
</script>
<script type="module">import {via} from './chain-a12.mjs';window.__chain12=via;</script>
</body></html>"#;
    std::fs::write(work.join("probe-chain12.html"), page).unwrap();
    let routes = file_policy_routes();
    let port = serve_routes(&mut turn, routes);
    let _ = port;
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-chain12.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        text.lines()
            .any(|line| line == "CHAIN12:marker=CHAINVIA12:CHAINDEEP12"),
        "the page -> file: -> file: chain still loads: {text}"
    );
    turn.exit_turn(0);
}

// ---------------------------------------------------------------------------
// The importer counts for every kind. A style sheet
// from http(s) that a local page loads never pulls a local file in —
// neither through `@import` (its rules would apply to the page and be
// readable with getComputedStyle) nor through `url()` for a font or an
// image (a sheet that is not a local file loses those before it is
// installed). A local sheet keeps importing local sheets, and the
// page's own static tags keep loading.

/// One review finding: an `http(s)` style sheet loaded by a
/// local page neither `@import`s a local `.css` (in `url()` or bare
/// form) nor keeps a `url(file:...)` for an image or a font — while a
/// local sheet's `@import` of a local sheet, the page's own static
/// tags, and the web controls all work.
/// (`P1:css-leak="MADEUP-CSS-IMP-12"` on the engine).
#[test]
fn real_iso_file_policy_web_style_imports_file() {
    let Some(mut turn) = Turn::start("fp-webcss13") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    let work = turn.base.join("work");
    std::fs::write(
        work.join("s13static.js"),
        "window.__s13static='STATIC13';\n",
    )
    .unwrap();
    std::fs::write(
        work.join("s13secret.css"),
        "body{--css13leak:\"LEAKCSS13\";}\n",
    )
    .unwrap();
    std::fs::write(
        work.join("s13secret2.css"),
        "body{--css13bare:\"LEAKBARE13\";}\n",
    )
    .unwrap();
    std::fs::write(
        work.join("s13secret3.css"),
        "body{--css13lred:\"LEAKLRED13\";}\n",
    )
    .unwrap();
    std::fs::write(
        work.join("s13secret4.css"),
        "body{--css13cred:\"LEAKCRED13\";}\n",
    )
    .unwrap();
    std::fs::write(
        work.join("s13local_imp.css"),
        "body{--local13imp:\"LOCALIMP13\";}\n",
    )
    .unwrap();
    std::fs::write(work.join("s13local.css"), "placeholder").unwrap();
    std::fs::write(work.join("s13chain_a.mjs"), "placeholder").unwrap();
    std::fs::write(
        work.join("s13chain_b.mjs"),
        "export const v13='LEAKMOD13';\n",
    )
    .unwrap();
    std::fs::write(work.join("s13w.js"), "postMessage('LEAKWORK13');\n").unwrap();
    std::fs::write(work.join("s13x.js"), "window.__s13x='LEAKMODX13';\n").unwrap();
    let mut font = b"wOFFMADEUPFONT13".to_vec();
    font.resize(64, 0);
    std::fs::write(work.join("f13.woff"), &font).unwrap();
    let page = String::from(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>w13</title>
<link rel="stylesheet" href="__CDN13__">
<link rel="stylesheet" href="s13local.css">
<link rel="stylesheet" href="__CTL13__">
<style>@font-face{font-family:'F13L';src:url('f13.woff');}body{--inline13:"INLINE13";}#withlocal{font-family:'F13L',serif;}</style>
</head><body><div id="out"></div>
<img id="staticimg" src="pix.png" width="1" height="1">
<div id="bg"></div><div id="bglocal"></div><div id="withlocal">x</div>
<script src="s13static.js"></script>
<script type="module" src="__MOD13B__"></script>
<script type="module" src="__MOD13R__"></script>
<script type="module">import {w13} from './s13chain_a.mjs';window.__m13r=w13;</script>
<script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,14000);
function cv(n){return getComputedStyle(document.body).getPropertyValue(n).trim()||'empty';}
let __w13='unset';
try{const w=new Worker('__WORK13__');
w.onmessage=e=>{__w13='msg:'+e.data;};
w.onerror=()=>{if(__w13==='unset')__w13='error';};}catch(e){__w13='threw';}
try{const wc=new Worker(URL.createObjectURL(new Blob(["postMessage('CTLW13');"])));
wc.onmessage=e=>{report('W13CTLW:'+e.data);};}
catch(e){report('W13CTLW:threw');}
fetch('__FETCH13__').then(r=>r.text().then(t=>{report('W13FETCH:allowed:'+t.slice(0,40));})).catch(()=>{report('W13FETCH:refused');});
fetch('__BASE13__/ping').then(r=>r.text().then(t=>{report('W13PING:'+(t==='pong'?'ok':'BAD'));}));
setTimeout(()=>{
report('W13:leak='+cv('--css13leak'));
report('W13:bare='+cv('--css13bare'));
report('W13:lred='+cv('--css13lred'));
report('W13:cred='+cv('--css13cred'));
report('W13:cdn='+cv('--cdn13'));
report('W13:local='+cv('--local13'));
report('W13:localimp='+cv('--local13imp'));
report('W13:ctl='+cv('--ctl13'));
report('W13:inline='+cv('--inline13'));
report('W13:cdnbg='+cv('--cdnbg'));
report('W13:localbg='+cv('--localbg'));
report('W13:static='+(window.__s13static||'unset'));
report('W13:modb='+(window.__m13b||'unset'));
report('W13:modx='+(window.__s13x||'unset'));
report('W13:modr='+(window.__m13r||'unset'));
const si=document.getElementById('staticimg');
report('W13IMG:complete='+si.complete+':w='+si.naturalWidth);
report('W13LOCALFONT:'+getComputedStyle(document.getElementById('withlocal')).getPropertyValue('font-family'));
report('W13:worker='+__w13);
finish();},7000);
</script></body></html>"#,
    );
    let mut routes = file_policy_routes();
    routes["/c13.css"] =
        serde_json::json!({"type": "text/css", "body": "body{--ctl13:\"CTL13\";}\n"});
    routes["/r/s13lred.css"] =
        serde_json::json!({"redirect": file_url(&turn, "work/s13secret3.css")});
    routes["/r/s13cred.css"] =
        serde_json::json!({"redirect": file_url(&turn, "work/s13secret4.css")});
    routes["/r/s13chain.mjs"] =
        serde_json::json!({"redirect": file_url(&turn, "work/s13chain_b.mjs")});
    routes["/r/s13chain2.mjs"] =
        serde_json::json!({"redirect": file_url(&turn, "work/s13chain_b.mjs")});
    routes["/r/s13mod.mjs"] = serde_json::json!({"redirect": file_url(&turn, "work/s13x.js")});
    routes["/r/s13w.js"] = serde_json::json!({"redirect": file_url(&turn, "work/s13w.js")});
    routes["/r/s13fetch"] = serde_json::json!({"redirect": file_url(&turn, "work/inner.txt")});
    // The web sheet under test: two `@import`s of local files (both
    // spellings), one `@import` that redirects into a file, its own
    // rule, a `url(file:...)` image and a `url(file:...)` font. (The
    // redirect `@import` is relative: it resolves against the sheet's
    // own URL, so the body needs no port.)
    routes["/cdn13.css"] = serde_json::json!({
        "type": "text/css",
        "body": format!(
            "@import url(\"{}\");\n@import \"{}\";\n@import \"/r/s13cred.css\";\nbody{{--cdn13:\"CDN13\";--cdnbg:url(\"{}\");}}\n@font-face{{font-family:'F13W';src:url('{}');}}\n",
            file_url(&turn, "work/s13secret.css"),
            file_url(&turn, "work/s13secret2.css"),
            file_url(&turn, "work/pix.png"),
            file_url(&turn, "work/f13.woff"),
        ),
    });
    routes["/mod13b.mjs"] = serde_json::json!({
        "type": "application/javascript",
        "body": "import {v13} from '/r/s13chain2.mjs';window.__m13b=v13;\n",
    });
    let port = serve_routes(&mut turn, routes);
    let base = format!("http://127.0.0.1:{port}");
    std::fs::write(
        work.join("s13local.css"),
        format!(
            "@import \"./s13local_imp.css\";\n@import \"{base}/r/s13lred.css\";\nbody{{--local13:\"LOCAL13\";--localbg:url(\"pix.png\");}}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        work.join("s13chain_a.mjs"),
        format!("import {{v13}} from '{base}/r/s13chain.mjs';export const w13='CHAIN13:'+v13;\n"),
    )
    .unwrap();
    let page = page
        .replace("__BASE13__", &base)
        .replace("__CDN13__", &format!("{base}/cdn13.css"))
        .replace("__CTL13__", &format!("{base}/c13.css"))
        .replace("__MOD13B__", &format!("{base}/mod13b.mjs"))
        .replace("__MOD13R__", &format!("{base}/r/s13mod.mjs"))
        .replace("__WORK13__", &format!("{base}/r/s13w.js"))
        .replace("__FETCH13__", &format!("{base}/r/s13fetch"));
    std::fs::write(work.join("probe-w13.html"), &page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-w13.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    // The web sheet's own rule applies; neither of its local
    // `@import`s does, in either spelling.
    for marker in ["W13:leak=empty", "W13:bare=empty", "W13:cred=empty"] {
        assert!(
            text.lines().any(|line| line == marker),
            "the web sheet pulls in no local file ({marker}): {text}"
        );
    }
    assert!(
        text.lines().any(|line| line == "W13:cdn=\"CDN13\""),
        "the web sheet itself still applies: {text}"
    );
    // The honest local sheet still imports its local sheet; its
    // redirect into a file is refused.
    for marker in [
        "W13:local=\"LOCAL13\"",
        "W13:localimp=\"LOCALIMP13\"",
        "W13:lred=empty",
    ] {
        assert!(
            text.lines().any(|line| line == marker),
            "the honest local sheet behaves ({marker}): {text}"
        );
    }
    assert!(
        text.lines().any(|line| line == "W13:ctl=\"CTL13\""),
        "the http control still applies: {text}"
    );
    assert!(
        text.lines().any(|line| line == "W13:inline=\"INLINE13\""),
        "the inline style still applies: {text}"
    );
    // `url(file:...)` in the web sheet is gone before install; the
    // local sheet's own `url()` stays.
    assert!(
        text.lines().any(|line| line.starts_with("W13:cdnbg=")
            && line.contains("about:blank")
            && !line.contains("file:")),
        "the web sheet keeps no file: image address: {text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("W13:localbg=") && line.contains("pix.png")),
        "the local sheet keeps its own image address: {text}"
    );
    // The page's own static tags keep loading: a classic script, a
    // static image; the static module roads that redirect are refused.
    assert!(
        text.lines().any(|line| line == "W13:static=STATIC13"),
        "the static script still runs: {text}"
    );
    assert!(
        text.lines().any(|line| line == "W13IMG:complete=true:w=1"),
        "the static image still loads: {text}"
    );
    for marker in ["W13:modb=unset", "W13:modx=unset", "W13:modr=unset"] {
        assert!(
            text.lines().any(|line| line == marker),
            "no redirected module road loads ({marker}): {text}"
        );
    }
    assert!(
        text.contains("W13LOCALFONT:")
            && text
                .lines()
                .any(|line| line.starts_with("W13LOCALFONT:")
                    && line.to_lowercase().contains("f13l")),
        "the honest local font installs: {text}"
    );
    // The worker and fetch roads that redirect into a file refuse;
    // their controls work.
    assert!(
        !text.lines().any(|line| line.starts_with("W13:worker=msg:")),
        "the redirected worker never runs: {text}"
    );
    assert!(
        text.contains("W13CTLW:CTLW13"),
        "the worker control works: {text}"
    );
    assert!(
        text.lines().any(|line| line == "W13FETCH:refused"),
        "the redirected fetch is refused: {text}"
    );
    assert!(
        text.contains("W13PING:ok"),
        "the fetch control works: {text}"
    );
    for secret in [
        "LEAKCSS13",
        "LEAKBARE13",
        "LEAKLRED13",
        "LEAKCRED13",
        "LEAKMOD13",
        "LEAKMODX13",
        "LEAKWORK13",
        "MADEUPFONT13",
        FP_INSIDE_SECRET,
    ] {
        assert!(
            !text.contains(secret),
            "no file value reaches the page ({secret}): {text}"
        );
    }
    turn.exit_turn(0);
}

// ---------------------------------------------------------------------------
// THE TABLE. Kinds x who-names-it x ways, generated —
// never written by hand, so no cell is forgotten or counted twice. Each
// cell carries its expected answer from the rule in one place
// (`table_expected` below), and each cell is either really loaded in
// the engine by a named `real_iso_` test or left out with a word why
// no load exists for it. (Top: a local page; loading document: that
// page itself. The frame clause — a frame loads no `file:` at all —
// is proven by `real_iso_file_policy_frame_srcdoc_script` (T1) and
// `real_iso_file_policy_frame_srcdoc_style_image_font`.)

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TKind {
    Script,
    Module,
    Style,
    Image,
    Font,
    Frame,
    Worker,
    Fetch,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TNamer {
    LocalPageText,
    LocalModule,
    LocalStyle,
    WebScript,
    WebModule,
    WebStyle,
    Inserted,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TWay {
    Direct,
    Redirect,
}

/// THE rule in one place: may a `file:` address load for this cell?
/// Whoever names it must be the local page or a local file; redirects
/// refuse always; Frame, Worker and Fetch never load a `file:`
/// address; anything inserted while the page runs is refused except
/// images and fonts, which load metadata- and paint-only (no API
/// hands their bytes to page JavaScript).
fn table_expected(kind: TKind, namer: TNamer, way: TWay) -> bool {
    if matches!(way, TWay::Redirect) {
        return false;
    }
    if matches!(kind, TKind::Frame | TKind::Worker | TKind::Fetch) {
        return false;
    }
    match namer {
        TNamer::LocalPageText | TNamer::LocalModule | TNamer::LocalStyle => true,
        TNamer::WebScript | TNamer::WebModule | TNamer::WebStyle => false,
        TNamer::Inserted => matches!(kind, TKind::Image | TKind::Font),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TProof<'a> {
    /// Really loaded in the engine by the named test(s).
    Real(&'a str),
    /// No such load exists, with the word why.
    Skip(&'a str),
}

/// The proof of each cell: a named `real_iso_` test that really loads
/// it in the engine, or the word why no load exists. Grouped by who
/// names the address, since one test page usually covers all kinds.
fn table_proof(kind: TKind, namer: TNamer, way: TWay) -> TProof<'static> {
    use TKind as K;
    use TNamer as N;
    use TProof as P;
    use TWay as W;
    // A module names only modules; a style sheet only style, image
    // and font. Anything else one triggers runs first, so it counts
    // as inserted while running instead.
    match (namer, kind) {
        (
            N::LocalModule | N::WebModule,
            K::Script | K::Style | K::Image | K::Font | K::Frame | K::Worker | K::Fetch,
        ) => {
            return P::Skip(
                "a module names only modules; anything else it triggers is a runtime action -> Inserted",
            );
        }
        (N::LocalStyle | N::WebStyle, K::Script | K::Module | K::Frame | K::Worker | K::Fetch) => {
            return P::Skip("a style sheet names only style, image and font");
        }
        _ => {}
    }
    match (namer, way, kind) {
        (N::LocalPageText, W::Direct, K::Script) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:static)")
        }
        (N::LocalPageText, W::Direct, K::Module) => P::Real(
            "real_iso_file_policy_module_static + honest_use APP:static + module_chain root",
        ),
        (N::LocalPageText, W::Direct, K::Style) => {
            P::Real("honest_use APP:css + web_style_imports_file W13:local")
        }
        (N::LocalPageText, W::Direct, K::Image) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13IMG static)")
        }
        (N::LocalPageText, W::Direct, K::Font) => P::Real(
            "web_style_imports_file W13LOCALFONT (installs, applies; the load is paint-only, no JS signal exists)",
        ),
        (N::LocalPageText, W::Direct, K::Frame) => {
            P::Real("real_iso_file_policy_file_frame_in_local_page + web_frame_in_local_page")
        }
        (N::LocalPageText, W::Direct, K::Worker) => P::Real(
            "real_iso_file_policy_inserted_class Worker(file:) error + module_worker sentence",
        ),
        (N::LocalPageText, W::Direct, K::Fetch) => {
            P::Real("real_iso_file_policy_fetch + honest_use APP:fetch")
        }
        (N::LocalPageText, W::Redirect, K::Script) => {
            P::Real("real_iso_file_policy_redirect_static_script (T9)")
        }
        (N::LocalPageText, W::Redirect, K::Module) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:modx)")
        }
        (N::LocalPageText, W::Redirect, K::Style) => {
            P::Real("real_iso_file_policy_redirect_style_image_font (R12CSSVAR)")
        }
        (N::LocalPageText, W::Redirect, K::Image) => {
            P::Real("real_iso_file_policy_redirect_style_image_font (R12IMG)")
        }
        (N::LocalPageText, W::Redirect, K::Font) => {
            P::Real("real_iso_file_policy_redirect_style_image_font (no leak; paint-only)")
        }
        (N::LocalPageText, W::Redirect, K::Frame) => {
            P::Real("web_frame_in_local_page: refused at the Document gate before any fetch runs")
        }
        (N::LocalPageText, W::Redirect, K::Worker) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:worker)")
        }
        (N::LocalPageText, W::Redirect, K::Fetch) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13FETCH)")
        }
        (N::LocalModule, W::Direct, K::Module) => P::Real("real_iso_file_policy_module_chain"),
        (N::LocalModule, W::Redirect, K::Module) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:modr)")
        }
        (N::LocalStyle, W::Direct, K::Style) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:localimp honest @import)")
        }
        (N::LocalStyle, W::Direct, K::Image) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:localbg keeps url())")
        }
        (N::LocalStyle, W::Direct, K::Font) => P::Real(
            "web_style_imports_file MADEUPFONT13 no-leak + importer_rule_tests::remote_sheet_loses_file_urls (same scanner as image url())",
        ),
        (N::LocalStyle, W::Redirect, K::Style) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:lred)")
        }
        (N::LocalStyle, W::Redirect, K::Image) => P::Real(
            "the unconditional net redirect branch, proven by redirect_style_image_font (R12IMG)",
        ),
        (N::LocalStyle, W::Redirect, K::Font) => P::Real(
            "the unconditional net redirect branch, proven by redirect_style_image_font (paint-only)",
        ),
        (N::WebScript, W::Direct, K::Script) => P::Real(
            "script-test sentence gate (it sees the insertion, not the script's origin) + dyn_builtins DYN:leaks=0",
        ),
        (N::WebScript, W::Direct, K::Module) => {
            P::Real("module_dynamic sentence gate + dyn_builtins DYN:leaks=0")
        }
        (N::WebScript, W::Direct, K::Style) => {
            P::Real("stylesheet-test sentence gate + dyn_builtins DYN:leaks=0")
        }
        (N::WebScript, W::Direct, K::Image) => P::Real(
            "honest_use APP:img:loaded (same attribute gate whatever script inserts) + dyn_builtins DYN:leaks=0",
        ),
        (N::WebScript, W::Direct, K::Font) => {
            P::Real("font-test no-leak + dyn_builtins DYN:leaks=0 (paint-only)")
        }
        (N::WebScript, W::Direct, K::Frame) => {
            P::Real("honest_use APP:frame:empty gate + dyn_builtins DYN:leaks=0")
        }
        (N::WebScript, W::Direct, K::Worker) => {
            P::Real("inserted_class Worker error + dyn_builtins DYN:leaks=0")
        }
        (N::WebScript, W::Direct, K::Fetch) => {
            P::Real("fetch-test refusal + dyn_builtins DYN:leaks=0")
        }
        (N::WebScript, W::Redirect, _) => P::Real(
            "the unconditional net redirect branch (T4/T5/T9/R12IMG prove it); the web importer refuses first anyway",
        ),
        (N::WebModule, W::Direct, K::Module) => {
            P::Real("real_iso_file_policy_web_module_imports_file (T8)")
        }
        (N::WebModule, W::Redirect, K::Module) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:modb)")
        }
        (N::WebStyle, W::Direct, K::Style) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:leak/bare; the review's F1)")
        }
        (N::WebStyle, W::Direct, K::Image) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:cdnbg stripped)")
        }
        (N::WebStyle, W::Direct, K::Font) => P::Real(
            "web_style_imports_file MADEUPFONT13 no-leak + importer_rule_tests::remote_sheet_loses_file_urls (@font-face case)",
        ),
        (N::WebStyle, W::Redirect, K::Style) => {
            P::Real("real_iso_file_policy_web_style_imports_file (W13:cred)")
        }
        (N::WebStyle, W::Redirect, K::Image) => P::Real(
            "the unconditional net redirect branch, proven by redirect_style_image_font (R12IMG)",
        ),
        (N::WebStyle, W::Redirect, K::Font) => P::Real(
            "the unconditional net redirect branch, proven by redirect_style_image_font (paint-only)",
        ),
        (N::Inserted, W::Direct, K::Script) => {
            P::Real("real_iso_file_policy_script sentence + inserted_class")
        }
        (N::Inserted, W::Direct, K::Module) => P::Real(
            "real_iso_file_policy_module_dynamic sentence + inserted_class + honest_use APP:dyn",
        ),
        (N::Inserted, W::Direct, K::Style) => P::Real("real_iso_file_policy_stylesheet sentence"),
        (N::Inserted, W::Direct, K::Image) => {
            P::Real("honest_use APP:img:loaded + real_iso_file_policy_image")
        }
        (N::Inserted, W::Direct, K::Font) => {
            P::Real("real_iso_file_policy_font no-leak (paint-only)")
        }
        (N::Inserted, W::Direct, K::Frame) => {
            P::Real("honest_use APP:frame:empty + file_frame_in_local_page")
        }
        (N::Inserted, W::Direct, K::Worker) => {
            P::Real("real_iso_file_policy_inserted_class Worker(file:) error")
        }
        (N::Inserted, W::Direct, K::Fetch) => P::Real("real_iso_file_policy_fetch refusal"),
        (N::Inserted, W::Redirect, K::Script) => {
            P::Real("the T9 net branch plus the inserted gate (refused twice)")
        }
        (N::Inserted, W::Redirect, K::Module) => P::Real(
            "real_iso_file_policy_redirect_dynamic_import (T4) + redirect_inserted_module (T5)",
        ),
        (N::Inserted, W::Redirect, K::Style) => {
            P::Real("the R12CSSVAR net branch plus the inserted gate (refused twice)")
        }
        (N::Inserted, W::Redirect, K::Image) => P::Real("the R12IMG net branch"),
        (N::Inserted, W::Redirect, K::Font) => {
            P::Real("the redirect_style_image_font net branch (paint-only)")
        }
        (N::Inserted, W::Redirect, K::Frame) => {
            P::Real("the Document gate refuses before any fetch runs")
        }
        (N::Inserted, W::Redirect, K::Worker) => {
            P::Real("the W13:worker net branch plus the inserted gate (refused twice)")
        }
        (N::Inserted, W::Redirect, K::Fetch) => P::Real("the W13FETCH net branch"),
        _ => P::Skip("unreachable: every other cell is named above"),
    }
}

/// The table, generated: 8 kinds x 7 namers x 2 ways. No engine
/// needed — it pins the rule's answers and every cell's proof, so a
/// silent change of either fails here. The named `real_iso_` tests
/// run in the proof below.
#[test]
fn file_policy_table_every_cell_has_its_rule_and_proof() {
    use TKind as K;
    use TNamer as N;
    use TWay as W;
    let kinds = [
        K::Script,
        K::Module,
        K::Style,
        K::Image,
        K::Font,
        K::Frame,
        K::Worker,
        K::Fetch,
    ];
    let namers = [
        N::LocalPageText,
        N::LocalModule,
        N::LocalStyle,
        N::WebScript,
        N::WebModule,
        N::WebStyle,
        N::Inserted,
    ];
    let ways = [W::Direct, W::Redirect];
    let mut cells = 0;
    let mut allowed = 0;
    let mut real = 0;
    let mut skipped = 0;
    for kind in kinds {
        for namer in namers {
            for way in ways {
                cells += 1;
                if table_expected(kind, namer, way) {
                    allowed += 1;
                }
                match table_proof(kind, namer, way) {
                    TProof::Real(tests) => {
                        assert!(
                            !tests.is_empty(),
                            "empty proof at {kind:?} {namer:?} {way:?}"
                        );
                        real += 1;
                    }
                    TProof::Skip(word) => {
                        assert!(!word.is_empty(), "empty word at {kind:?} {namer:?} {way:?}");
                        skipped += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cells, 112, "8 kinds x 7 namers x 2 ways");
    assert_eq!(
        allowed, 17,
        "5 local-direct kinds x 3 local namers + image/font inserted"
    );
    assert_eq!(real, 64, "cells really loaded in the engine");
    assert_eq!(skipped, 48, "cells with no such load, each with its word");
    // The review's five importer cases are in it: the page's text, a
    // module, a style sheet through `@import`, a style sheet through
    // `url()`, a font or image named in an attribute.
    assert!(table_expected(K::Script, N::LocalPageText, W::Direct));
    assert!(matches!(
        table_proof(K::Script, N::LocalPageText, W::Direct),
        TProof::Real(_)
    ));
    assert!(table_expected(K::Module, N::LocalModule, W::Direct));
    assert!(!table_expected(K::Module, N::WebModule, W::Direct));
    assert!(matches!(
        table_proof(K::Module, N::WebModule, W::Direct),
        TProof::Real(_)
    ));
    assert!(!table_expected(K::Style, N::WebStyle, W::Direct));
    assert!(matches!(
        table_proof(K::Style, N::WebStyle, W::Direct),
        TProof::Real(_)
    ));
    assert!(!table_expected(K::Image, N::WebStyle, W::Direct));
    assert!(matches!(
        table_proof(K::Image, N::WebStyle, W::Direct),
        TProof::Real(_)
    ));
    assert!(table_expected(K::Image, N::LocalPageText, W::Direct));
    assert!(matches!(
        table_proof(K::Image, N::LocalPageText, W::Direct),
        TProof::Real(_)
    ));
    // The older T-roads stay in it too.
    assert!(!table_expected(K::Script, N::LocalPageText, W::Redirect));
    assert!(!table_expected(K::Module, N::Inserted, W::Redirect));
    assert!(matches!(
        table_proof(K::Script, N::LocalPageText, W::Redirect),
        TProof::Real(_)
    ));
    assert!(matches!(
        table_proof(K::Module, N::Inserted, W::Redirect),
        TProof::Real(_)
    ));
}
/// Solid PNGs and shot-pixel counting.
fn r15_solid_png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut raw = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        raw.extend_from_slice(&pixel);
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&raw, width, height, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

/// Pixels of the current `shot` within `tol` per channel of `rgb`.
fn r15_shot_count_near(
    turn: &mut Turn,
    env: &std::collections::HashMap<String, String>,
    rgb: [u8; 3],
    tol: u8,
) -> usize {
    let shot = turn.call(&["shot"], env);
    assert_eq!(
        shot.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{shot}"
    );
    let path = shot.get("path").and_then(|value| value.as_str()).unwrap();
    let bytes = std::fs::read(path).expect("the shot file exists");
    let img = image::load_from_memory(&bytes)
        .expect("the shot decodes")
        .into_rgba8();
    img.pixels()
        .filter(|p| {
            p[0].abs_diff(rgb[0]) <= tol
                && p[1].abs_diff(rgb[1]) <= tol
                && p[2].abs_diff(rgb[2]) <= tol
        })
        .count()
}

/// An SVG with a green control strip on top (proving it rendered) and a
/// `<image href>` below it.
fn r15_evil_svg(href: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"60\" height=\"40\">\
         <rect x=\"0\" y=\"0\" width=\"60\" height=\"10\" fill=\"#00C832\"/>\
         <image href=\"{href}\" x=\"0\" y=\"10\" width=\"60\" height=\"30\"/></svg>"
    )
}

/// An SVG file from the web paints no local file — opened
/// directly, its `<image href>` resolves nothing, inside or outside the
/// opened folder. The green strip proves the SVG itself rendered.
#[test]
fn real_iso_file_policy_svg_web_file() {
    let Some(mut turn) = Turn::start("fp-svgwebfile") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("outside/c0.png"),
        r15_solid_png(60, 30, [0, 128, 255, 255]),
    )
    .unwrap();
    // A plain filesystem path, the shape the engine reads
    // straight off the disk (`file:` URLs it ignores).
    let outside = turn
        .base
        .join("outside/c0.png")
        .to_string_lossy()
        .into_owned();
    let mut routes = file_policy_routes();
    routes["/evil.svg"] = serde_json::json!({
        "type": "image/svg+xml",
        "body": r15_evil_svg(&outside),
    });
    let port = serve_routes(&mut turn, routes);
    let opened = turn.call(
        &["open", &format!("http://127.0.0.1:{port}/evil.svg")],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    // Once the web SVG has painted, its sub-image has also resolved.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let green = r15_shot_count_near(&mut turn, &env, [0, 200, 50], 4);
        if green > 300 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the web SVG did not render: {green}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let azure = r15_shot_count_near(&mut turn, &env, [0, 128, 255], 4);
    assert_eq!(azure, 0, "a web SVG file paints no local file");
    turn.exit_turn(0);
}

/// Every way a web page embeds an SVG paints no local
/// file — inline, `<img>`, background, `<use>` target, nested, by
/// redirect — each in its own color, so one shot names the leaker. The
/// green strips prove every SVG rendered.
#[test]
fn real_iso_file_policy_svg_web_embedded() {
    let Some(mut turn) = Turn::start("fp-svgembed") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    // One secret color per road: outside and inside the folder alternate,
    // because a web importer refuses both.
    let secrets: [(&str, [u8; 4]); 6] = [
        ("outside/c1.png", [255, 0, 255, 255]),
        ("work/c2.png", [255, 128, 0, 255]),
        ("outside/c3.png", [0, 255, 255, 255]),
        ("work/c4.png", [128, 0, 255, 255]),
        ("work/nest-inner.svg", [0, 0, 0, 0]),
        ("outside/c6.png", [128, 255, 0, 255]),
    ];
    for (name, pixel) in secrets.iter().filter(|(_, p)| p[3] != 0) {
        std::fs::write(turn.base.join(name), r15_solid_png(60, 30, *pixel)).unwrap();
    }
    std::fs::write(
        turn.base.join("work/nest-inner.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"60\" height=\"30\">\
         <rect width=\"60\" height=\"30\" fill=\"#FF0080\"/></svg>",
    )
    .unwrap();
    // Plain filesystem paths, the shape the engine reads
    // straight off the disk (`file:` URLs it ignores).
    let href = |name: &str| turn.base.join(name).to_string_lossy().into_owned();
    let mut routes = file_policy_routes();
    routes["/s2.svg"] = serde_json::json!({
        "type": "image/svg+xml", "body": r15_evil_svg(&href("work/c2.png")),
    });
    routes["/s3.svg"] = serde_json::json!({
        "type": "image/svg+xml", "body": r15_evil_svg(&href("outside/c3.png")),
    });
    routes["/sprite.svg"] = serde_json::json!({
        "type": "image/svg+xml",
        "body": format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\">\
             <symbol id=\"mark\" viewBox=\"0 0 60 40\">\
             <rect x=\"0\" y=\"0\" width=\"60\" height=\"10\" fill=\"#00C832\"/>\
             <image href=\"{}\" x=\"0\" y=\"10\" width=\"60\" height=\"30\"/></symbol></svg>",
            href("work/c4.png"),
        ),
    });
    routes["/evil.svg"] = serde_json::json!({
        "type": "image/svg+xml", "body": r15_evil_svg(&href("outside/c6.png")),
    });
    routes["/svgredir"] = serde_json::json!({"redirect": "/evil.svg"});
    // The nested road: the outer web SVG names a work-folder SVG file,
    // whose own solid shape would paint on an unpatched engine.
    routes["/outer.svg"] = serde_json::json!({
        "type": "image/svg+xml",
        "body": format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"60\" height=\"40\">\
             <rect x=\"0\" y=\"0\" width=\"60\" height=\"10\" fill=\"#00C832\"/>\
             <image href=\"{}\" x=\"0\" y=\"10\" width=\"60\" height=\"30\"/></svg>",
            href("work/nest-inner.svg"),
        ),
    });
    // The inline SVG, behind the same control strip.
    let inline = format!(
        "<rect x=\"0\" y=\"0\" width=\"60\" height=\"10\" fill=\"#00C832\"/>\
         <image href=\"{}\" x=\"0\" y=\"10\" width=\"60\" height=\"30\"/>",
        href("outside/c1.png"),
    );
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>svg</title></head>\
         <body style=\"margin:0;background:#fff\">\
         <div id=\"out\"></div>\
         <svg width=\"60\" height=\"40\">{inline}</svg>\
         <img src=\"/s2.svg\" width=\"60\" height=\"40\">\
         <div style=\"width:60px;height:40px;background:url(/s3.svg);background-size:60px 40px\"></div>\
         <svg width=\"60\" height=\"40\"><use href=\"/sprite.svg#mark\"></use></svg>\
         <img src=\"/outer.svg\" width=\"60\" height=\"40\">\
         <img src=\"/svgredir\" width=\"60\" height=\"40\">\
         <script>const OUT=document.getElementById('out');\
         function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}\
         function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}\
         setTimeout(finish,9000);\
         setTimeout(()=>{{report('SVG:ready');finish();}},4000);</script>\
         </body></html>",
    );
    routes["/probe.html"] = serde_json::json!({"type": "text/html", "body": page});
    let port = serve_routes(&mut turn, routes);
    let opened = turn.call(
        &["open", &format!("http://127.0.0.1:{port}/probe.html")],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    assert!(
        snap_text(&snap).contains("PROBE-DONE"),
        "the probe runs: {}",
        snap_text(&snap)
    );
    let green = r15_shot_count_near(&mut turn, &env, [0, 200, 50], 4);
    assert!(green > 1500, "every web SVG renders its strip: {green}");
    for (name, rgb) in [
        ("inline", [255, 0, 255]),
        ("img", [255, 128, 0]),
        ("background", [0, 255, 255]),
        ("use", [128, 0, 255]),
        ("nested", [255, 0, 128]),
        ("redirect", [128, 255, 0]),
    ] {
        let count = r15_shot_count_near(&mut turn, &env, rgb, 4);
        assert_eq!(count, 0, "a web page SVG paints no local file by {name}");
    }
    turn.exit_turn(0);
}

/// A local SVG in the opened folder still shows its own
/// local picture — inline here, relatively and absolutely addressed.
/// The relative picture is the honest-use pin (green on the
/// engine too, which resolves it against the work folder); the
/// absolute `file:` picture is newly added (the engine ignores
/// `file:` addresses, so this half is red there and green here).
/// (A local SVG *file* through `<img>` never reaches paint: the file
/// transport's image sniff does not recognize SVG and refuses it, on
/// the engine and on this tip alike — pre-existing, not this
/// goal; see the report.)
#[test]
fn real_iso_file_policy_svg_local_honest() {
    let Some(mut turn) = Turn::start("fp-svghonest") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/h1.png"),
        r15_solid_png(60, 30, [255, 230, 0, 255]),
    )
    .unwrap();
    std::fs::write(
        turn.base.join("work/h2.png"),
        r15_solid_png(60, 30, [0, 160, 128, 255]),
    )
    .unwrap();
    let h2 = file_url(&turn, "work/h2.png");
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>honest</title></head>\
         <body style=\"margin:0;background:#fff\"><div id=\"out\"></div>\
         <svg width=\"60\" height=\"40\">\
         <rect x=\"0\" y=\"0\" width=\"60\" height=\"10\" fill=\"#00C832\"/>\
         <image href=\"h1.png\" x=\"0\" y=\"10\" width=\"60\" height=\"30\"/></svg>\
         <svg width=\"60\" height=\"40\">\
         <rect x=\"0\" y=\"0\" width=\"60\" height=\"10\" fill=\"#00C832\"/>\
         <image href=\"{h2}\" x=\"0\" y=\"10\" width=\"60\" height=\"30\"/></svg>\
         <script>const OUT=document.getElementById('out');\
         function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}\
         function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}\
         setTimeout(finish,9000);\
         setTimeout(()=>{{report('SVG:ready');finish();}},4000);</script>\
         </body></html>"
    );
    std::fs::write(turn.base.join("work/probe-svg.html"), &page).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-svg.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    assert!(
        snap_text(&snap).contains("PROBE-DONE"),
        "the probe runs: {}",
        snap_text(&snap)
    );
    let yellow = r15_shot_count_near(&mut turn, &env, [255, 230, 0], 4);
    assert!(
        yellow >= 1500,
        "a local SVG shows its relatively addressed picture: {yellow}"
    );
    let teal = r15_shot_count_near(&mut turn, &env, [0, 160, 128], 4);
    assert!(
        teal >= 1500,
        "a local SVG shows its absolutely addressed picture: {teal}"
    );
    turn.exit_turn(0);
}
/// Only an import map in the page's own text may name
/// local files — in the text (works here), put in by a script
/// (refused with the ordinary refusal), changed by a script (the
/// change names no local file either).
#[test]
fn real_iso_file_policy_importmap_in_text() {
    let Some(mut turn) = Turn::start("fp-immtext") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/honest.mjs"),
        "export const mark='IMM1-HONEST-7731';\n",
    )
    .unwrap();
    let routes = file_policy_routes();
    let port = serve_routes(&mut turn, routes);
    let probe = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>imm1</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){{const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}}
function finish(){{if(!window.__done){{window.__done=1;report('PROBE-DONE');}}}}
setTimeout(finish,9000);
let __n=0;function check(){{if(++__n>=3)finish();}}
setTimeout(()=>{{report('IMM1:timeout');check();}},5000);
</script>
<script type="importmap">{{"imports":{{"honest":"./honest.mjs"}}}}</script>
<script type="module">import {{mark}} from "honest";report('IMM1:imported:'+mark);check();</script>
<script type="module">import {{ok}} from 'http://127.0.0.1:{port}/ok.mjs';report('IMM1:ctl:'+ok);check();</script>
</body></html>"#
    );
    std::fs::write(turn.base.join("work/probe-imm1.html"), &probe).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-imm1.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(
        text.contains("IMM1:imported:IMM1-HONEST-7731"),
        "an import map in the page's own text names local files: {text}"
    );
    assert!(text.contains("IMM1:ctl:CTLMM"), "the control works: {text}");
    turn.exit_turn(0);
}

/// An import map that a script puts into a local page
/// names no local file — the static import fails (no marker, no
/// content) and the dynamic one rejects with the ordinary refusal.
#[test]
fn real_iso_file_policy_importmap_inserted() {
    let Some(mut turn) = Turn::start("fp-immins") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/secret.mjs"),
        "export const mark='IMM2-SECRET-9914';window.__imm2evil=1;\n",
    )
    .unwrap();
    let mut routes = file_policy_routes();
    routes["/insert2.js"] = serde_json::json!({
        "type": "application/javascript",
        "body": "const m=document.createElement('script');m.type='importmap';\
         m.textContent='{\"imports\":{\"evil\":\"./secret.mjs\"}}';\
         document.head.appendChild(m);\n",
    });
    let port = serve_routes(&mut turn, routes);
    let probe = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>imm2</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
let __n=0;function check(){if(++__n>=2)finish();}
setTimeout(()=>{report('IMM2:timeout:evil='+window.__imm2evil);check();},5000);
</script>
<script src="__INSERT__"></script>
<script type="module">import {mark} from "evil";report('IMM2:imported:'+mark);check();</script>
<script>import("evil").then(m=>{report('IMM2:dyn:'+m.mark);check();}).catch(e=>{report('IMM2:rejected:'+String((e&&e.message)||e).slice(0,120));check();});</script>
</body></html>"#
        .replace(
            "__INSERT__",
            &format!("http://127.0.0.1:{port}/insert2.js"),
        );
    std::fs::write(turn.base.join("work/probe-imm2.html"), &probe).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-imm2.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        !text.lines().any(|line| line.starts_with("IMM2:imported"))
            && !text.lines().any(|line| line.starts_with("IMM2:dyn:")),
        "a script-inserted import map loads no local file: {text}"
    );
    assert!(
        !text.contains("IMM2-SECRET-9914"),
        "no content leaks: {text}"
    );
    assert!(
        text.contains("IMM2:rejected:file load refused"),
        "the dynamic import rejects with the ordinary refusal: {text}"
    );
    turn.exit_turn(0);
}

/// An import map that a script changes (a scope shadowing
/// the page's own mapping) names no local file either — the change is
/// refused, the secret never loads.
#[test]
fn real_iso_file_policy_importmap_changed() {
    let Some(mut turn) = Turn::start("fp-immchg") else {
        return;
    };
    file_policy_bed(&turn);
    let env = Turn::no_env();
    std::fs::write(
        turn.base.join("work/honest3.mjs"),
        "export const mark='IMM3-HONEST-5527';\n",
    )
    .unwrap();
    std::fs::write(
        turn.base.join("work/secret3.mjs"),
        "export const mark='IMM3-SECRET-6619';window.__imm3evil=1;\n",
    )
    .unwrap();
    let scope = format!("file://{}/work/", turn.base.display());
    let mut routes = file_policy_routes();
    routes["/insert3.js"] = serde_json::json!({
        "type": "application/javascript",
        "body": format!(
            "const m=document.createElement('script');m.type='importmap';\
             m.textContent='{{\"scopes\":{{\"{scope}\":{{\"x\":\"./secret3.mjs\"}}}}}}';\
             document.head.appendChild(m);\n",
        ),
    });
    let port = serve_routes(&mut turn, routes);
    let probe = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>imm3</title></head>
<body><div id="out"></div><script>
const OUT=document.getElementById('out');
function report(s){const p=document.createElement('p');p.textContent=s;OUT.appendChild(p);}
function finish(){if(!window.__done){window.__done=1;report('PROBE-DONE');}}
setTimeout(finish,9000);
let __n=0;function check(){if(++__n>=2)finish();}
setTimeout(()=>{report('IMM3:timeout:evil='+window.__imm3evil);check();},5000);
</script>
<script type="importmap">{"imports":{"x":"./honest3.mjs"}}</script>
<script src="__INSERT__"></script>
<script type="module">import {mark} from "x";report('IMM3:imported:'+mark);check();</script>
<script>import("x").then(m=>{report('IMM3:dyn:'+m.mark);check();}).catch(e=>{report('IMM3:rejected:'+String((e&&e.message)||e).slice(0,120));check();});</script>
</body></html>"#
        .replace(
            "__INSERT__",
            &format!("http://127.0.0.1:{port}/insert3.js"),
        );
    std::fs::write(turn.base.join("work/probe-imm3.html"), &probe).unwrap();
    let opened = turn.call(&["open", &file_url(&turn, "work/probe-imm3.html")], &env);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    let snap = snap_until_done(&mut turn, &env);
    let text = snap_text(&snap);
    assert!(text.contains("PROBE-DONE"), "the probe runs: {text}");
    assert!(
        !text.contains("IMM3-SECRET-6619"),
        "a script-changed import map loads no local file: {text}"
    );
    assert!(
        text.contains("IMM3:rejected:file load refused"),
        "the dynamic import rejects with the ordinary refusal: {text}"
    );
    turn.exit_turn(0);
}

#[test]
fn real_iso_turn_dev_signin() {
    for keep in [false, true] {
        let Some(mut turn) = Turn::start("dev") else {
            return;
        };
        let env = Turn::no_env();
        let port = serve_routes(
            &mut turn,
            serde_json::json!({
                "/signin": {"body": r#"<!doctype html><body><form method="post" action="/signin">
                <input name="user"><input type="PaSsWoRd" name="pw" placeholder="Passcode">
                <button type="submit">Sign in</button></form></body>"#},
                "/home": {"body": "<body>Welcome demo<a href='/account'>Details</a></body>"},
                "/account": {"body": "<body>Demo account</body>"}
            }),
        );
        let root = format!("http://127.0.0.1:{port}");
        let open = |turn: &mut Turn, path: &str| {
            let url = format!("{root}/{path}");
            let mut args = vec!["open", &url];
            if keep {
                args.extend(["--keep", "dev"]);
            }
            turn.call(&args, &env)
        };
        let form = open(&mut turn, "signin");
        assert!(snap_text(&form).contains("Passcode"), "{form}");
        for args in [
            &["act", "e1", "fill", "demo"][..],
            &["act", "e2", "fill", "orchid47"],
            &["act", "e3", "click"],
        ] {
            let reply = turn.call(args, &env);
            assert_eq!(reply["ok"], true, "{reply}");
            assert!(!reply.to_string().contains("orchid47"));
        }
        // A click can return the previous document while navigation is pending.
        let home = turn.call(&["snap"], &env);
        assert!(snap_text(&home).contains("Welcome demo"), "{home}");
        let details = first_reference(home["items"].as_array().unwrap());
        assert_ne!(details, "e1", "navigation must not recycle a form ref");
        let click = turn.call(&["act", &details, "click"], &env);
        assert_eq!(click["ok"], true, "{click}");
        let account = turn.call(&["snap"], &env);
        assert!(snap_text(&account).contains("Demo account"), "{account}");
        let reopened = open(&mut turn, "account");
        assert!(
            snap_text(&reopened).contains("Guest"),
            "keep={keep}: {reopened}"
        );
        turn.exit_turn(0);
    }
}

#[test]
fn real_iso_turn_password_hidden_in_replies_and_files() {
    use std::io::Read as _;
    let Some(mut turn) = Turn::start("pwd") else {
        return;
    };
    std::fs::write(turn.base.join("work/index.html"),
        r#"<!doctype html><body><input value="demo"><input type="PaSsWoRd" value="violet59" placeholder="Passcode">"#).unwrap();
    let page = turn.page();
    for args in [
        &["open", &page][..],
        &["act", "e2", "fill", "orchid47"],
        &["snap"],
        &["snap", "--all"],
        &["snap", "--interactive"],
    ] {
        let reply = turn.call(args, &Turn::no_env());
        assert_eq!(reply["ok"], true, "{reply}");
        let path = std::path::Path::new(reply["full_path"].as_str().unwrap());
        assert!(path.starts_with(turn.turn_folder()));
        for file in [
            path.to_owned(),
            turn.turn_folder()
                .join("browser-control/agent/session.json"),
        ] {
            let mut text = String::new();
            std::fs::File::open(&file)
                .unwrap()
                .take(8192)
                .read_to_string(&mut text)
                .unwrap();
            if file == path {
                assert!(text.contains("demo") && text.contains("Passcode"), "{text}");
            } else {
                let session: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert!(session["next_ref"].as_u64().unwrap() >= 3);
                assert!(
                    !text.contains("Passcode") && !text.contains("demo"),
                    "{text}"
                );
            }
            for value in ["violet59", "orchid47"] {
                assert!(!text.contains(value));
                assert!(!reply.to_string().contains(value));
            }
        }
    }
    turn.exit_turn(0);
}
