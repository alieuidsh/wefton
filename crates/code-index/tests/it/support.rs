use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::time::Duration;
use std::time::Instant;
use wefton_code_index::query::{
    FindRequest, FindResponse, execute_find_with_manual_clock,
    execute_find_with_manual_clock_and_backend,
};
use wefton_code_index::structure::{ExtractionOutcome, StructureExtractor};
use wefton_code_index::text_layer::TextIndexBackend;
use wefton_foundation::core_error::WeftonError;

#[path = "scratch.rs"]
mod scratch;
pub use scratch::ScratchDir;

#[cfg(windows)]
#[test]
fn scratch_removes_read_only_review_files() {
    let root = ScratchDir::new("cleanup");
    let path = root.path.clone();
    write_file(&path, "review/files/base.rs", b"read only");
    let file = path.join("review/files/base.rs");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(file, permissions).unwrap();
    drop(root);
    assert!(!path.try_exists().unwrap());
}

// This checks Unix directory modes and symlink traversal without Windows link privileges.
#[cfg(unix)]
#[test]
fn scratch_removes_read_only_review_copies_without_following_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let outside = ScratchDir::new("outside");
    fs::set_permissions(&outside.path, fs::Permissions::from_mode(0o500)).unwrap();
    let root = ScratchDir::new("cleanup");
    let path = root.path.clone();
    let files = path.join("review/files");
    fs::create_dir_all(&files).unwrap();
    symlink(&outside.path, files.join("link")).unwrap();
    let file = files.join("base.rs");
    fs::write(&file, []).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o400)).unwrap();
    for dir in [&files, &path.join("review"), &path] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
    }
    drop(root);
    assert!(!path.try_exists().unwrap());
    assert_eq!(
        fs::metadata(&outside.path).unwrap().permissions().mode() & 0o777,
        0o500
    );
}

pub fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn init_git_repo(repo: &Path) {
    fs::create_dir_all(repo).expect("create repo dir");
    git(repo, &["init", "-b", "main"]);
    git(repo, &["config", "user.name", "CodeIndexTest"]);
    git(repo, &["config", "user.email", "codeindex@localhost"]);
}

pub fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(&full, bytes).expect("write fixture file");
}

pub fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

// For tests of content, cursor and byte/file limits, host scheduling must
// never turn an expected complete result into a deadline-truncated page.
pub fn find(request: &FindRequest) -> Result<FindResponse, WeftonError> {
    execute_find_with_manual_clock(
        request,
        &Cell::new(Instant::now()),
        &mut |_, _| {},
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
}

pub fn find_with(
    request: &FindRequest,
    backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
) -> Result<FindResponse, WeftonError> {
    execute_find_with_manual_clock_and_backend(
        request,
        backend,
        extractor,
        &Cell::new(Instant::now()),
        &mut |_, _| {},
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
}

#[derive(Default)]
pub struct MeteredExtractor(pub AtomicU64);

impl StructureExtractor for MeteredExtractor {
    fn grammar_version(&self) -> &str {
        "metered:1"
    }
    fn extract(&self, _: &str, _: &[u8]) -> ExtractionOutcome {
        self.0.fetch_add(11, Ordering::Relaxed);
        ExtractionOutcome::UnsupportedLanguage
    }
}

/// A non-reading parser with a real sandbox and pipes. The first poll
/// after spawn consumes exactly the supplied file or shared query budget.
#[cfg(target_os = "linux")]
pub struct BlockedParser {
    pub start: Instant,
    pub budget: Duration,
    pub file_timeout: Duration,
}

#[cfg(target_os = "linux")]
impl StructureExtractor for BlockedParser {
    fn grammar_version(&self) -> &str {
        "blocked:1"
    }
    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        self.extract_with_deadline(path, content, None)
    }
    fn extract_with_deadline(
        &self,
        path: &str,
        content: &[u8],
        deadline: Option<Instant>,
    ) -> ExtractionOutcome {
        if self.budget < self.file_timeout {
            assert_eq!(deadline, Some(self.start + self.budget));
        }
        let runner = wefton_code_index::bounds::ChildParserRunner {
            child_exe: "python3".into(),
            child_args: vec![
                "-c".into(),
                "import threading; threading.Event().wait()".into(),
            ],
            isolate_network: cfg!(target_os = "linux"),
            per_file_timeout: self.file_timeout,
            child_mem_bytes: 256 * 1024 * 1024,
            max_nesting: 512,
            grammar_version: self.grammar_version().into(),
        };
        let mut reads = 0;
        let result = runner.parse_with_clock(
            path,
            content,
            (Path::new("/usr/bin/bwrap"), Path::new("/usr/bin/prlimit")),
            deadline,
            || {
                let now = self.start + self.budget * reads;
                reads += 1;
                now
            },
        );
        if reads != 0 {
            // nesting failures are rejected before spawn
            assert_eq!(reads, 2, "must stop at first poll after spawn");
            assert!(
                matches!(&result, ExtractionOutcome::ParserFailed { reason } if reason == "parser_timeout"),
                "{result:?}"
            );
        }
        result
    }
}

// Hold the child at its announced stage until SIGKILL. If the parent
// itself exits, EOF releases the child instead of leaving it resident.
pub fn wait_for_parent() {
    std::io::stdin().read_line(&mut String::new()).unwrap();
}
