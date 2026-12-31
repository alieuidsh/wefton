//! A real scope holding a real deleted file open: the size of the space
//! counts the walked total plus the allocated blocks the scope's own
//! processes hold without a name.

#[cfg(target_os = "linux")]
#[test]
fn real_iso_scope_held_open_deleted_file_counts() {
    use std::io::Read as _;
    use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits};

    let temp = wefton_testkit::TempDir::new("wefton-held-open");
    let roots = [wefton_process::space_disk::DiskRoot {
        kind: wefton_process::space_disk::KIND_WORK.to_string(),
        path: temp.join("space"),
    }];
    std::fs::create_dir(&roots[0].path).unwrap();
    let scope = Scope::detect(ScopeLimits::probe(), std::time::Duration::from_secs(30))
        .expect("a user scope exists where real-scope tests run");
    // The holder runs inside the scope: it writes 8 MiB under the space's
    // roots, deletes the name, and keeps the blocks open. Small on purpose
    // and in the test's own folder.
    let mut holder = scope
        .wrap_command({
            let mut command = std::process::Command::new("/bin/sh");
            command.args([
                "-c",
                "f=\"$1/hold.bin\"; head -c 8388608 /dev/urandom > \"$f\" && exec 3<\"$f\" && rm \"$f\" && touch \"$1/ready\" && sleep 120",
                "sh",
            ]);
            command.arg(&roots[0].path);
            command
        })
        .spawn()
        .expect("the holder starts in the scope");
    let holder_pid = holder.id();
    // The kernel moves the child into the scope's cgroup; wait for it.
    let cgroup = std::path::Path::new("/sys/fs/cgroup").join({
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let mut listing = String::new();
            std::fs::File::open(format!("/proc/{holder_pid}/cgroup"))
                .and_then(|mut file| file.read_to_string(&mut listing))
                .ok();
            if let Some(rel) = listing
                .lines()
                .find_map(|line| line.strip_prefix("0::"))
                .filter(|rel| rel.contains(scope.unit()))
                .map(|rel| rel.trim_start_matches('/').to_string())
            {
                break rel;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the holder never reached scope {}",
                scope.unit()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    assert!(cgroup.is_dir(), "{}", cgroup.display());
    // The holder signals once the name is deleted and the blocks are held.
    let ready = roots[0].path.join("ready");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ready.is_file() {
        assert!(
            holder.try_wait().expect("holder status").is_none(),
            "the holder died before holding the file"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "the holder never held the file"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let dev = wefton_process::space_disk::data_device(temp.as_ref()).expect("a data device");
    // The walk cannot see the deleted name; the held-open sum must.
    let walk = wefton_process::space_disk::DiskWalker::new().look_capped(
        &roots,
        std::time::Instant::now() + std::time::Duration::from_secs(60),
        wefton_process::space_disk::ENTRY_CAP,
    );
    let held = wefton_process::space_disk::held_open_bytes(
        &cgroup,
        dev,
        &roots,
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    );
    assert!(walk.total_allocated < 1024 * 1024, "{walk:?}");
    assert!(
        held >= 8 * 1024 * 1024,
        "the scope's deleted 8 MiB counts: {held} bytes, {walk:?}"
    );
    holder.kill().ok();
    let _ = holder.wait();
}
