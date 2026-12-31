//! A project far larger than any capture buffer still gets its review copy; what stops
//! one is room, and nothing half made stays behind.

#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::*;
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitReader, GitRunOutput, GitRunPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[cfg(target_os = "linux")]
use wefton_review::review_copy::ReviewCopy;
use wefton_review::review_copy::archive_copy::review_copies_with_git;
use wefton_review::review_copy::create_review_copy;
#[cfg(target_os = "linux")]
use wefton_state_ports::store::{StatePorts, StorePort};

#[cfg(target_os = "linux")]
/// The fake store with the real file system: memory is only meaningful on real files.
struct RealFiles {
    fake: Arc<FakeState>,
    files: wefton_host_state::fs_boundary::HostFilesystemAdapter,
}

#[cfg(target_os = "linux")]
impl StatePorts for RealFiles {
    fn store(&self) -> &dyn StorePort {
        self.fake.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.fake.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.files
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.fake.credentials()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.fake.project_store(project)
    }
}

#[cfg(target_os = "linux")]
/// Bytes that do not compress to nothing, the same for the same seed.
fn fill(file: &Path, seed: u64, length: usize) {
    let mut out = std::fs::File::create(file).expect("fixture file");
    let mut state = seed | 1;
    let mut block = vec![0_u8; 64 * 1024];
    let mut left = length;
    while left > 0 {
        for chunk in block.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
        }
        let count = left.min(block.len());
        out.write_all(&block[..count]).expect("fixture bytes");
        left -= count;
    }
}

#[cfg(target_os = "linux")]
fn digest(file: &Path) -> (u64, u64) {
    use std::hash::Hasher;
    let mut input = std::fs::File::open(file).expect("copied file");
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let mut block = vec![0_u8; 64 * 1024];
    let mut length = 0;
    loop {
        let count = input.read(&mut block).expect("read copied file");
        if count == 0 {
            return (length, hash.finish());
        }
        length += count as u64;
        hash.write(&block[..count]);
    }
}

#[cfg(target_os = "linux")]
fn status_kb(name: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .expect("own status")
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .and_then(|rest| rest.split_ascii_whitespace().next())
        .and_then(|kb| kb.parse().ok())
        .expect("memory line")
}

#[cfg(target_os = "linux")]
/// Run one test alone in a process of its own, so that its memory is its own.
fn alone(name: &str) -> bool {
    if std::env::var_os("RVC_BIG_ALONE").is_some() {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env("RVC_BIG_ALONE", "1")
        .status()
        .expect("run the test alone");
    assert!(status.success(), "{name} failed");
    false
}

#[cfg(target_os = "linux")]
/// Copy the commit of `files` with real git and real files; the peak memory this process
/// added stays under a bound far below the content, and every file is the committed one.
fn copied_within_memory(files: &[(String, usize)]) {
    let (_base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&work).expect("work dir");
    for (index, (name, length)) in files.iter().enumerate() {
        fill(&work.join(name), index as u64 + 7, *length);
    }
    ensure_git_repo(&work);
    git(&work, &["config", "core.compression", "0"]);
    let request = mkreq(&data, &work, "task_big", "agent_r", 1, u64::MAX >> 12);
    let ports: Arc<dyn StatePorts> = Arc::new(RealFiles {
        fake: make_state(),
        files: wefton_host_state::fs_boundary::host_filesystem_adapter(&data).expect("files"),
    });
    let copies = review_copies_with_git(
        ports,
        "test-project".into(),
        Arc::new(FakeClock),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    // Start the peak over at what is in use now.
    std::fs::write("/proc/self/clear_refs", "5").expect("reset peak memory");
    let before = status_kb("VmRSS:");
    let copy = copy_or_need_1gb(
        create_review_copy(&copies, &request),
        "copy of a large commit",
    );
    let added = status_kb("VmHWM:").saturating_sub(before);
    assert!(added < 48 * 1024, "peak memory grew by {added} KB");
    let total: usize = files.iter().map(|(_, length)| *length).sum();
    assert_eq!(copy.copied_bytes, total as u64);
    for (name, _) in files {
        assert_eq!(
            digest(&copy.dir.join(name)),
            digest(&work.join(name)),
            "{name}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_commit_of_100_mb_in_many_files_is_copied_without_holding_it() {
    if alone("rvc_big::a_commit_of_100_mb_in_many_files_is_copied_without_holding_it") {
        let files: Vec<_> = (0..100).map(|n| (format!("f{n}"), 1024 * 1024)).collect();
        copied_within_memory(&files);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_single_file_of_80_mb_is_copied_without_holding_it() {
    if alone("rvc_big::a_single_file_of_80_mb_is_copied_without_holding_it") {
        copied_within_memory(&[("big.bin".to_string(), 80 * 1024 * 1024)]);
    }
}

#[cfg(target_os = "linux")]
/// Takes over 10 s: 5,000 files are committed, copied and compared one by one.
#[test]
fn a_commit_of_5000_small_files_is_copied() {
    many_files_are_copied(5_000);
}

/// 150,000 files were more than the old limit of 100,000 entries.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "writes 150,000 files, over a minute: run it before a release"]
fn slow_a_commit_of_150000_small_files_is_copied() {
    many_files_are_copied(150_000);
}

/// 500 files in each folder, two bytes in each file.
#[cfg(target_os = "linux")]
fn many_files_are_copied(count: u64) {
    let (_base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&work).expect("work dir");
    ensure_git_repo(&work);
    // The commit is made directly, without the files in the worker's folder.
    let mut import = std::process::Command::new("git")
        .current_dir(&work)
        .args(["fast-import", "--quiet"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("git fast-import");
    let mut input = std::io::BufWriter::new(import.stdin.take().expect("stdin"));
    write!(
        input,
        "commit refs/heads/main\ncommitter t <t@example.invalid> 0 +0000\ndata 1\nm\n"
    )
    .expect("commit header");
    for n in 0..count {
        write!(input, "M 100644 inline d{}/f{n}\ndata 2\nx\n\n", n / 500).expect("file row");
    }
    drop(input);
    assert!(import.wait().expect("fast-import").success());
    let ports: Arc<dyn StatePorts> = Arc::new(RealFiles {
        fake: make_state(),
        files: wefton_host_state::fs_boundary::host_filesystem_adapter(&data).expect("files"),
    });
    let copies = review_copies_with_git(
        ports,
        "test-project".into(),
        Arc::new(FakeClock),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let request = mkreq_bare(&data, &work, "task_many", "agent_r", 1, u64::MAX >> 12);
    let copy = copy_or_need_1gb(create_review_copy(&copies, &request), "copy of many files");
    assert_eq!(copy.copied_bytes, count * 2);
    assert_eq!(
        std::fs::read(
            copy.dir
                .join(format!("d{}/f{}", (count - 1) / 500, count - 1))
        )
        .expect("last file"),
        b"x\n"
    );
}

fn left_behind(data: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(data.join("review-copies"))
        .map(|rows| {
            rows.filter_map(|row| row.ok().map(|row| row.path()))
                .collect()
        })
        .unwrap_or_default()
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
/// These tests copy on the real disk, which must hold the copy plus the 1 GB
/// the product keeps free: when the machine lacks it, say so in plain words
/// instead of an unwrap.
fn copy_or_need_1gb(result: Result<ReviewCopy, WeftonError>, what: &str) -> ReviewCopy {
    match result {
        Ok(copy) => copy,
        Err(error) if reason(&error) == Some("review_copy_no_space") => {
            panic!(
                "{what} needs about 1 GB free on the temp disk and this machine lacks it: {}",
                error.message
            )
        }
        Err(error) => panic!("{what}: {error:?}"),
    }
}

#[test]
fn without_room_on_the_disk_the_size_and_the_free_space_are_said() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("a.txt", "content\n")]);
    let request = mkreq(&data, &work, "task_full", "agent_r", 1, 1024 * 1024);
    set_free_space(Some(1024 * 1024));
    let refused = create_review_copy(&copies_of(&state), &request);
    set_free_space(None);
    let error = refused.expect_err("no room");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason(&error), Some("review_copy_no_space"), "{error:?}");
    assert!(error.message.contains("has 1.0 MB free"), "{error:?}");
    assert!(error.message.contains("磁碟"), "{error:?}");
    assert_eq!(left_behind(&data), Vec::<PathBuf>::new());
}

/// A git that gives half of the content and then ends with a failure.
struct Cut;

impl GitRunPort for Cut {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        wefton_process::worktree_git::GitRunAdapter.run_git(cwd, args, env, input, repo)
    }

    fn read_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
        read: &mut GitReader<'_>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        let mut given = Vec::new();
        if let Some(input) = input {
            input.read_to_end(&mut given).expect("git input");
        }
        let given = (!given.is_empty()).then_some(given.as_slice());
        let mut output = self.run_git(cwd, args, env, given, repo)?;
        let mut stdout = std::mem::take(&mut output.stdout);
        if args.iter().any(|arg| arg == "cat-file") {
            // Between two blobs: what was given is whole, the rest is missing.
            stdout.truncate(stdout.len() / 2);
            output.exit_code = 128;
        }
        read(&mut stdout.as_slice())?;
        Ok(output)
    }
}

#[test]
fn a_git_that_stops_in_the_middle_leaves_no_half_copy() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
    let request = mkreq(&data, &work, "task_cut", "agent_r", 1, 1024 * 1024);
    let copies = review_copies_with_git(
        state.clone(),
        "test-project".into(),
        Arc::new(FakeClock),
        Arc::new(Cut),
    );
    let error = create_review_copy(&copies, &request).expect_err("half an archive is not a copy");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        reason(&error),
        Some("review_copy_not_the_commit"),
        "{error:?}"
    );
    assert!(error.message.contains("b.txt"), "{error:?}");
    assert_eq!(left_behind(&data), Vec::<PathBuf>::new());
}

struct LongRecordGit {
    command: &'static str,
    consumed: std::sync::atomic::AtomicUsize,
}

struct LongRecord<'a>(&'a std::sync::atomic::AtomicUsize, usize);

impl std::io::Read for LongRecord<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = buffer.len().min(self.1);
        buffer[..count].fill(b'x');
        self.1 -= count;
        self.0
            .fetch_add(count, std::sync::atomic::Ordering::Relaxed);
        Ok(count)
    }
}

impl GitRunPort for LongRecordGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        wefton_process::worktree_git::GitRunAdapter.run_git(cwd, args, env, input, repo)
    }

    fn read_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
        read: &mut GitReader<'_>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        let target = args.iter().any(|arg| arg == self.command)
            && args.iter().any(|arg| {
                arg == if self.command == "ls-tree" {
                    "-l"
                } else {
                    "--buffer"
                }
            });
        if target {
            read(&mut LongRecord(&self.consumed, 1024 * 1024))?;
            return Ok(GitRunOutput {
                exit_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        }
        let mut given = Vec::new();
        if let Some(input) = input {
            input.read_to_end(&mut given).expect("git input");
        }
        let mut output = self.run_git(
            cwd,
            args,
            env,
            (!given.is_empty()).then_some(given.as_slice()),
            repo,
        )?;
        let stdout = std::mem::take(&mut output.stdout);
        read(&mut stdout.as_slice())?;
        Ok(output)
    }
}

#[test]
fn copy_refuses_undelimited_git_records_before_consuming_them() {
    for command in ["ls-tree", "cat-file"] {
        let state = make_state();
        let (_base, data, work) = setup_tree(&[("a.txt", "one\n")]);
        let request = mkreq(&data, &work, "task_long_record", "agent_r", 1, 1024 * 1024);
        let git = Arc::new(LongRecordGit {
            command,
            consumed: std::sync::atomic::AtomicUsize::new(0),
        });
        let copies = review_copies_with_git(
            state,
            "test-project".into(),
            Arc::new(FakeClock),
            git.clone(),
        );
        create_review_copy(&copies, &request).expect_err("unterminated git record");
        let consumed = git.consumed.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            consumed > 0 && consumed <= 72 * 1024,
            "{command}: read {consumed} bytes"
        );
        assert!(left_behind(&data).is_empty());
    }
}
