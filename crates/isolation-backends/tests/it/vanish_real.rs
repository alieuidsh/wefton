//! Programs on the host come and go while sandboxes start. Nothing outside what a
//! sandbox shows is listed, so none of that can refuse a start.
#![cfg(target_os = "linux")]

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;

use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts};

#[test]
fn real_iso_fifty_launches_while_sockets_come_and_go() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("churn-{}", std::process::id()));
    let work = base.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::thread::scope(|scope| {
        let (stop, stopped) = mpsc::channel::<()>();
        let base = &base;
        scope.spawn(move || {
            for number in 0u32.. {
                if stopped.try_recv() != Err(mpsc::TryRecvError::Empty) {
                    break;
                }
                let dir = base.join(format!("services/s{}", number % 8));
                let _ = std::fs::create_dir_all(&dir);
                let listener = UnixListener::bind(dir.join("s.sock"));
                std::thread::sleep(std::time::Duration::from_millis(7));
                drop(listener);
                let _ = std::fs::remove_dir_all(&dir);
            }
        });
        let failed: Vec<String> = (0..50)
            .filter_map(|_| {
                let mounts = scoped_mounts(
                    &work,
                    Some(HostView::new(&[], None, &data)),
                    &std::env::current_exe().unwrap(),
                    false,
                    &[],
                    &work,
                )
                .unwrap();
                let out = Command::new("bwrap")
                    .args(mounts)
                    .args(["/bin/sh", "-c", "test -z \"$(ls -A /host)\""])
                    .output()
                    .unwrap();
                (!out.status.success()).then(|| String::from_utf8_lossy(&out.stderr).into_owned())
            })
            .collect();
        drop(stop);
        assert!(failed.is_empty(), "{failed:?}");
    });
    let _ = std::fs::remove_dir_all(&base);
}
