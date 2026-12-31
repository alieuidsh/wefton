//! Test-runtime fault injection owned by the daemon process.
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use wefton_agents::runner_svc::RunnerService;

enum Leak {
    Fds,
    Procs,
    Dir,
}

struct Resources {
    kind: Leak,
    files: Vec<File>,
    children: Vec<Child>,
    folders: Vec<PathBuf>,
    root: PathBuf,
}

impl Resources {
    fn turn(&mut self) {
        match self.kind {
            Leak::Fds => self
                .files
                .push(File::open("/dev/null").expect("soak descriptor")),
            Leak::Procs => {
                let child = Command::new("/bin/sleep")
                    .arg("600")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("soak child");
                self.children.push(child);
            }
            Leak::Dir => {
                let folder = self.root.join(format!("turn-{}", self.folders.len()));
                std::fs::create_dir(&folder).expect("soak temp folder");
                self.folders.push(folder.clone());
                File::create_new(folder.join("payload"))
                    .expect("soak temp payload")
                    .set_len(2 * 1024 * 1024)
                    .expect("soak payload size");
            }
        }
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        for child in &mut self.children {
            assert!(child.id() > 1);
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        for folder in &self.folders {
            if let Ok(entries) = std::fs::read_dir(folder) {
                for entry in entries.flatten() {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            let _ = std::fs::remove_dir(folder);
        }
        if matches!(self.kind, Leak::Dir) {
            let _ = std::fs::remove_dir(&self.root);
        }
    }
}

pub(super) struct Busy {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn arm(service: RunnerService, data: &Path) -> (RunnerService, Option<Busy>) {
    if std::env::var_os("LC_WEFTON_SOAK_RUN").as_deref() != Some(data.as_os_str()) {
        return (service, None);
    }
    let setting = std::env::var("WEFTON_TEST_SOAK_LEAK");
    let kind = match setting.as_deref() {
        Ok("fds") => Leak::Fds,
        Ok("procs") => Leak::Procs,
        Ok("dir") => Leak::Dir,
        Ok("idle cpu") => {
            let stop = Arc::new(AtomicBool::new(false));
            let done = stop.clone();
            let thread = std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
            return (
                service,
                Some(Busy {
                    stop,
                    thread: Some(thread),
                }),
            );
        }
        _ => return (service, None),
    };
    let root = data
        .join("tmp")
        .join(format!("soak-leak-{}", std::process::id()));
    if matches!(kind, Leak::Dir) {
        std::fs::create_dir_all(&root).expect("soak temp parent");
    }
    let resources = Mutex::new(Resources {
        kind,
        files: Vec::new(),
        children: Vec::new(),
        folders: Vec::new(),
        root,
    });
    (
        service.with_test_turn_started(move || resources.lock().unwrap().turn()),
        None,
    )
}
