use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wefton_process::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict, TreeRegistry};

const ORPHAN_COUNT: usize = 20;

const SCRIPT: &str = r#"
import os, pathlib, random, sys, threading, time

output = pathlib.Path(sys.argv[1])
gate = threading.Event()
for _ in range(300):
    threading.Thread(target=gate.wait, args=(24,), daemon=True).start()

def churn():
    until = time.monotonic() + 12
    while time.monotonic() < until:
        threading.Thread(target=time.sleep, args=(random.random() * 0.004,), daemon=True).start()
        time.sleep(0.00005)

for _ in range(2):
    threading.Thread(target=churn, daemon=True).start()
time.sleep(0.5)

for _ in range(20):
    parent = os.fork()
    if parent == 0:
        orphan = os.fork()
        if orphan == 0:
            time.sleep(25)
            os._exit(0)
        with output.with_suffix('.pids').open('a') as pids:
            pids.write(f'{orphan}\n')
        time.sleep(0.3)
        os._exit(0)
    os.waitpid(parent, 0)
    time.sleep(0.05)
output.with_suffix('.pids').rename(output)
time.sleep(17)
"#;

fn read_bounded(path: &Path, limit: u64) -> std::io::Result<String> {
    let mut text = String::new();
    let bytes = std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut text)?;
    assert!(bytes as u64 <= limit, "fixture read exceeded its limit");
    Ok(text)
}

fn identity(pid: u32) -> Option<(u64, bool)> {
    assert!(pid > 1);
    let stat = match read_bounded(Path::new(&format!("/proc/{pid}/stat")), 4096) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => panic!("cannot read fixture PID {pid}: {error}"),
    };
    let mut fields = stat.rsplit_once(')').unwrap().1.split_ascii_whitespace();
    let live = !matches!(fields.next().unwrap(), "Z" | "X");
    Some((fields.nth(18).unwrap().parse().unwrap(), live))
}

#[test]
fn spinhost_ends_twenty_orphans_under_thread_churn() {
    let temp = tempfile::tempdir().unwrap();
    let ready = temp.path().join("orphans");
    let mut root = Command::new("/usr/bin/python3")
        .args(["-W", "ignore", "-c", SCRIPT])
        .arg(&ready)
        .stdin(Stdio::null())
        .spawn()
        .map(wefton_process::reap::Waited::of_new)
        .unwrap();
    assert!(root.id_for_words() > 1);
    let registry = TreeRegistry::watch(root.id_for_words());
    let deadline = Instant::now() + Duration::from_secs(60);
    let orphans: Vec<_> = loop {
        match read_bounded(&ready, (ORPHAN_COUNT * 11) as u64) {
            Ok(text) => {
                break text
                    .lines()
                    .map(|line| {
                        let pid = line.parse().unwrap();
                        let (start, live) = identity(pid).expect("fixture orphan is missing");
                        assert!(live, "fixture orphan {pid} already exited");
                        (pid, start)
                    })
                    .collect();
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("cannot read fixture: {error}"),
        }
        assert!(Instant::now() < deadline, "orphan fixture did not finish");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(orphans.len(), ORPHAN_COUNT);
    let prior = registry.snapshot();
    let missed = orphans
        .iter()
        .filter(|(pid, start)| prior.get(pid) != Some(start))
        .count();
    let verdict = registry.end(
        &mut root,
        &TreeEndOptions {
            prior: &prior,
            cgroup: None,
            mode: TreeEndMode::Kill,
            reap_root: true,
            deadline: Instant::now() + Duration::from_secs(60),
            proc_root: None,
        },
    );
    let left = orphans
        .iter()
        .filter(|&&(pid, start)| identity(pid) == Some((start, true)))
        .count();
    println!(
        "orphans={} missed={missed} left={left} verdict={verdict:?}",
        orphans.len()
    );
    // Any fixture process missed by shutdown exits on its own.
    assert_eq!(left, 0, "tree shutdown left fixture orphans alive");
    assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
    assert!(registry.snapshot().is_empty());
}
