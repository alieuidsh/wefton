//! The scratch folder of a sandbox lies on the disk: apart from other
//! agents', kept while a sandbox has it mounted, gone afterwards.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use wefton_isolation_backends::linux_rust_toolchain::{RustToolchain, SCRATCH};

/// The mounts of one agent's scratch folder over a private /tmp.
fn sandbox(toolchain: &RustToolchain, script: &str) -> Command {
    let mut args: Vec<String> = ["--die-with-parent", "--unshare-pid", "--unshare-net"]
        .map(str::to_owned)
        .to_vec();
    for path in ["/usr", "/bin", "/lib", "/lib64", "/etc/alternatives"] {
        if Path::new(path).exists() {
            args.extend(["--ro-bind", path, path].map(str::to_owned));
        }
    }
    args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(str::to_owned));
    toolchain.append_mounts(&mut args).unwrap();
    args.extend(["--", "/bin/sh", "-c", script].map(str::to_owned));
    let mut command = Command::new("bwrap");
    command.args(args).env_clear();
    command
}

fn data_folder(name: &str) -> (PathBuf, PathBuf) {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("scratch-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (data, work) = (base.join("data"), base.join("work"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    (data, work)
}

fn agent(data: &Path, work: &Path, name: &str) -> RustToolchain {
    RustToolchain::installed()
        .expect("this host has a Rust toolchain")
        .project(work, Some(data), std::iter::empty())
        .expect("the Rust tools are admitted")
        .with_scratch(data, "project", name)
        .unwrap()
}

#[test]
fn real_iso_scratch_of_two_agents_is_apart() {
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "real_iso_scratch::real_iso_scratch_of_two_agents_is_apart",
    ) {
        return;
    }
    let (data, work) = data_folder("apart");
    let one = agent(&data, &work, "one");
    let two = agent(&data, &work, "two");
    let write = format!("echo mine > {SCRATCH}/note");
    assert!(sandbox(&one, &write).status().unwrap().success());
    let look = format!(
        "test ! -e {SCRATCH}/note && test ! -e {} && echo ok > {SCRATCH}/other",
        data.display()
    );
    assert!(sandbox(&two, &look).status().unwrap().success());
    let first = one.scratch_source().unwrap().to_path_buf();
    assert_eq!(
        std::fs::read_to_string(first.join("note")).unwrap(),
        "mine\n"
    );
    assert!(!first.join("other").exists());
    drop((one, two));
    assert!(!first.exists());
    std::fs::remove_dir_all(data.parent().unwrap()).unwrap();
}

#[test]
fn real_iso_scratch_outlives_its_host_only_while_the_sandbox_runs() {
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "real_iso_scratch::real_iso_scratch_outlives_its_host_only_while_the_sandbox_runs",
    ) {
        return;
    }
    let (data, work) = data_folder("outlives");
    // What a killed host leaves: a folder that nothing locks, here with a
    // sandbox that still has it mounted.
    let toolchain = agent(&data, &work, "one");
    let folder = toolchain.scratch_source().unwrap().to_path_buf();
    let script = format!(
        "mkdir {SCRATCH}/closed && echo x > {SCRATCH}/closed/file && \
         chmod 500 {SCRATCH}/closed && echo up && read line"
    );
    let mut running = sandbox(&toolchain, &script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut up = String::new();
    BufReader::new(running.stdout.take().unwrap())
        .read_line(&mut up)
        .unwrap();
    assert_eq!(up, "up\n");
    drop(toolchain);
    assert!(folder.join("closed/file").exists(), "mounted: it stays");
    assert_eq!(wefton_host_state::scratch::sweep(&data).removed, 0);
    running.stdin.take().unwrap().write_all(b"end\n").unwrap();
    assert!(running.wait().unwrap().success());
    assert_eq!(wefton_host_state::scratch::sweep(&data).removed, 1);
    assert!(!folder.exists());
    std::fs::remove_dir_all(data.parent().unwrap()).unwrap();
}
