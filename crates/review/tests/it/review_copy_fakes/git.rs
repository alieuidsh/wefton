use super::*;

pub(crate) fn ensure_git_repo(work: &Path) {
    if !work.join(".git").exists() {
        git(work, &["init", "-b", "main"]);
    }
}

#[cfg(windows)]
thread_local! {
    static ARCHIVE_LINKS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn plant_archive_link(target: &Path, link: &Path, directory: bool) {
    #[cfg(unix)]
    plant_link(target, link, directory).expect("archive link fixture");
    #[cfg(windows)]
    {
        let _ = directory;
        std::fs::write(link, target.as_os_str().as_encoded_bytes()).expect("archive link blob");
        ARCHIVE_LINKS.with(|links| links.borrow_mut().push(link.to_path_buf()));
    }
}

#[cfg(windows)]
fn stage_archive_links(work: &Path) {
    ARCHIVE_LINKS.with(|links| {
        for link in links.borrow().iter() {
            let Ok(relative) = link.strip_prefix(work) else {
                continue;
            };
            let relative = relative
                .to_str()
                .expect("archive fixture name")
                .replace('\\', "/");
            let (exit, stdout, stderr) = run_git_timeout(
                work,
                &[
                    "-c".into(),
                    "core.autocrlf=false".into(),
                    "hash-object".into(),
                    "-w".into(),
                    relative.clone(),
                ],
            );
            assert_eq!(
                exit,
                0,
                "git hash-object: {}",
                String::from_utf8_lossy(&stderr)
            );
            let blob = std::str::from_utf8(&stdout).expect("object hex").trim();
            git(
                work,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("120000,{blob},{relative}"),
                ],
            );
        }
    });
}

pub(crate) fn commit_worktree(work: &Path) {
    git(work, &["add", "-A"]);
    #[cfg(windows)]
    stage_archive_links(work);
    git(
        work,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
}

fn run_git_timeout(cwd: &Path, args: &[String]) -> (i32, Vec<u8>, Vec<u8>) {
    use std::io::Read;
    struct Guard(std::process::Child);
    impl std::ops::Deref for Guard {
        type Target = std::process::Child;
        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }
    impl std::ops::DerefMut for Guard {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.0
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Guard(
        std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("git spawn"),
    );
    let mut out_handle = child.stdout.take();
    let mut err_handle = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(handle) = out_handle.as_mut() {
            let _ = handle.read_to_end(&mut bytes);
        }
        bytes
    });
    let err_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(handle) = err_handle.as_mut() {
            let _ = handle.read_to_end(&mut bytes);
        }
        bytes
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let code = loop {
        match child.try_wait().expect("git wait") {
            Some(status) => break status.code().unwrap_or(-1),
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("git timeout");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    (code, stdout, stderr)
}

pub(crate) fn git(work: &Path, args: &[&str]) {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let (code, _, stderr) = run_git_timeout(work, &owned);
    assert_eq!(
        code,
        0,
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&stderr)
    );
}

pub(crate) fn stage_git_symlink(work: &Path, name: &str, target: &str) {
    let fixture = ".git/wefton-symlink-target";
    std::fs::write(work.join(fixture), target).expect("write Git link target");
    let args = ["hash-object", "-w", "--no-filters", fixture].map(str::to_string);
    let (code, stdout, stderr) = run_git_timeout(work, &args);
    assert_eq!(
        code,
        0,
        "git hash-object: {}",
        String::from_utf8_lossy(&stderr)
    );
    let oid = std::str::from_utf8(&stdout).expect("Git blob ID");
    git(
        work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{},{}", oid.trim(), name),
        ],
    );
}

pub(crate) fn git_commit(work: &Path, message: &str, files: &[(&str, &str)]) {
    for (name, content) in files {
        let path = work.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent dir");
        }
        std::fs::write(&path, content).expect("fixture file");
    }
    git(work, &["add", "-A"]);
    git(
        work,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

pub(crate) fn commit_all(work: &Path, message: &str) {
    git(work, &["add", "-A"]);
    commit_index(work, message);
}

pub(crate) fn commit_index(work: &Path, message: &str) {
    git(
        work,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

pub(crate) fn setup_git_tree(files: &[(&str, &str)]) -> (super::FreshDir, PathBuf, PathBuf) {
    let (base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&work).expect("fixture work dir");
    git(&work, &["init", "-b", "main"]);
    git_commit(&work, "base", files);
    (base, data, work)
}

pub(crate) fn git_head(work: &Path) -> String {
    let (_, stdout, _) = run_git_timeout(work, &["rev-parse".to_string(), "HEAD".to_string()]);
    String::from_utf8(stdout)
        .expect("head utf8")
        .trim()
        .to_string()
}

/// Real git with its input given.
pub(crate) struct FakeGit;

impl wefton_execution_ports::process::GitRunPort for FakeGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        let mut command = usize::from(
            args.first()
                .is_some_and(|arg| arg == "--no-replace-objects"),
        );
        while args.get(command).is_some_and(|arg| arg == "-c") {
            command += 2;
        }
        if args.get(command).is_some_and(|arg| arg == "--no-pager") {
            command += 1;
        }
        // The door's verbs, run for real: reads anywhere, writes only land
        // in our own repository (the door always runs there).
        match args.get(command).map(String::as_str) {
            Some(
                "rev-parse" | "ls-tree" | "cat-file" | "diff" | "diff-tree" | "hash-object"
                | "update-index" | "read-tree" | "write-tree" | "commit-tree",
            ) => {}
            Some(other) => {
                return Err(fake_error(
                    ErrorCode::InvalidInput,
                    &format!("unexpected fake git {other}"),
                ));
            }
            None => {
                return Err(fake_error(ErrorCode::InvalidInput, "empty fake git argv"));
            }
        }
        let (exit_code, stdout, stderr) =
            run_git_timeout_input(cwd, args, input.unwrap_or_default());
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code,
            stdout,
            stderr,
        })
    }
}

fn run_git_timeout_input(cwd: &Path, args: &[String], input: &[u8]) -> (i32, Vec<u8>, Vec<u8>) {
    use std::io::{Read, Write};
    struct Guard(std::process::Child);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Guard(
        std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("git spawn"),
    );
    let mut stdin = child.0.stdin.take().expect("git stdin");
    let given = input.to_vec();
    let feed = std::thread::spawn(move || {
        let _ = stdin.write_all(&given);
    });
    let mut out_handle = child.0.stdout.take();
    let mut err_handle = child.0.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(handle) = out_handle.as_mut() {
            let _ = handle.read_to_end(&mut bytes);
        }
        bytes
    });
    let err_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(handle) = err_handle.as_mut() {
            let _ = handle.read_to_end(&mut bytes);
        }
        bytes
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let code = loop {
        match child.0.try_wait().expect("git wait") {
            Some(status) => break status.code().unwrap_or(-1),
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.0.kill();
                    let _ = child.0.wait();
                    panic!("git timeout");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    feed.join().expect("feed git");
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    (code, stdout, stderr)
}

pub(crate) fn copies_with_git(state: &Arc<FakeState>) -> ReviewCopies {
    let ports: Arc<dyn StatePorts> = state.clone();
    wefton_review::review_copy::archive_copy::review_copies_with_git(
        ports,
        "test-project".to_string(),
        Arc::new(FakeClock),
        Arc::new(FakeGit),
    )
}
