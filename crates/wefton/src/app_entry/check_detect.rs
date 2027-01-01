use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{FilesystemPort, ListedEntry, ListedKind};
#[path = "check_detect/catalog.rs"]
mod catalog;
#[path = "check_detect/scan.rs"]
mod scan;
#[cfg(all(test, target_os = "linux"))]
#[path = "check_detect/tests.rs"]
mod tests;

use super::n01_project::{add_required_checks, pin_directory};

const MAX_PACKAGE_JSON_BYTES: usize = 1024 * 1024;
fn package_refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: wefton_cli::ui_text::pick(
            "package.json refused: expected a readable regular file of at most 1 MiB",
            "拒絕 package.json：必須是可讀取且不超過 1 MiB 的一般檔案",
        )
        .into(),
        details: [(
            "reason".into(),
            JsonValue::String("check_package_json_refused".into()),
        )]
        .into(),
    }
}

/// An explicit main can differ from the checkout. Follow tree IDs from
/// that commit and read only regular marker blobs, by the ID we sized.
/// A single deadline bounds all Git calls on the synchronous open path.
struct CommitMarkers<'a> {
    repo: &'a Path,
    whose: wefton_foundation::git_repo::GitRepo,
    env: &'a ChildEnvironment,
    deadline: std::time::Instant,
    objects: BTreeMap<PathBuf, (String, Option<usize>)>,
}

// gitrepo-reviewed: commit_markers
// The canonical repository named by the person opening the project.
fn commit_markers<'a>(repo: &'a Path, oid: &str, env: &'a ChildEnvironment) -> CommitMarkers<'a> {
    CommitMarkers {
        repo,
        whose: wefton_foundation::git_repo::GitRepo::person_argument(repo),
        env,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        objects: BTreeMap::from([(PathBuf::new(), (oid.to_owned(), None))]),
    }
}

fn invalid_marker() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Cannot read the project's check markers / 無法讀取專案的檢查標記".into(),
        details: Default::default(),
    }
}

impl CommitMarkers<'_> {
    fn git(&self, args: &[&str]) -> Result<Vec<u8>, WeftonError> {
        let remaining = self
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(invalid_marker());
        }
        let args = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        wefton_process::worktree_git::run_git_with_timeout(
            self.repo,
            &args,
            self.env,
            None,
            remaining,
            &self.whose,
        )
    }
}

impl scan::Source for CommitMarkers<'_> {
    fn entries(
        &mut self,
        path: &Path,
        limit: usize,
        mut names: usize,
    ) -> Result<Option<Vec<ListedEntry>>, WeftonError> {
        if std::time::Instant::now() >= self.deadline {
            return Ok(None);
        }
        let (oid, _) = self.objects.remove(path).ok_or_else(invalid_marker)?;
        let tree = self.git(&["ls-tree", "-z", "-l", "--full-tree", &oid, "--"])?;
        let mut entries = Vec::new();
        let mut objects = Vec::new();
        for (index, row) in tree
            .split(|b| *b == 0)
            .filter(|row| !row.is_empty())
            .enumerate()
        {
            if index >= limit {
                return Ok(None);
            }
            let tab = row
                .iter()
                .position(|b| *b == b'\t')
                .ok_or_else(invalid_marker)?;
            let raw = &row[tab + 1..];
            let Some(left) = names.checked_sub(raw.len()) else {
                return Ok(None);
            };
            names = left;
            let name = std::str::from_utf8(raw).unwrap_or_default();
            if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name)
                || name.contains('\\')
            {
                // Count even names that cannot be used as paths against the scan limit.
                entries.push(ListedEntry {
                    name: PathBuf::new(),
                    kind: ListedKind::Other,
                });
                continue;
            }
            let mut fields = std::str::from_utf8(&row[..tab])
                .map_err(|_| invalid_marker())?
                .split_ascii_whitespace();
            let kind = match (fields.next(), fields.next()) {
                (Some("100644" | "100755"), Some("blob")) => ListedKind::File,
                (Some("040000"), Some("tree")) => ListedKind::Directory,
                _ => ListedKind::Other,
            };
            let id = fields
                .next()
                .filter(|id| wefton_feature_ports::main_ref::is_commit_oid(id))
                .ok_or_else(invalid_marker)?;
            let size = fields.next().and_then(|n| n.parse().ok());
            objects.push((path.join(name), (id.to_owned(), size)));
            entries.push(ListedEntry {
                name: name.into(),
                kind,
            });
        }
        self.objects.extend(objects);
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(entries))
    }

    fn contents(&self, path: &Path, limit: usize) -> Result<Vec<u8>, WeftonError> {
        let (id, size) = self.objects.get(path).ok_or_else(invalid_marker)?;
        if size.is_none_or(|n| n >= limit) {
            return Err(invalid_marker());
        }
        let bytes = self.git(&["cat-file", "blob", id])?;
        if Some(bytes.len()) != *size {
            return Err(invalid_marker());
        }
        Ok(bytes)
    }
}

/// Whether a check can start `tool`: the check image carries the shell,
/// and the host lends the rest read-only. Only the Linux x86_64 build ships
/// a check image; elsewhere no detected check can run, so detection only
/// reports the hint.
fn image_provides(tool: &str) -> bool {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        super::n01_check_image::provides(tool)
            || wefton_review::verify_checks::host_check_tool_available(tool)
    }
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        let _ = tool;
        false
    }
}

fn rust_toolchain_installed() -> bool {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed().is_some()
    }
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        false
    }
}

/// One rule for detection and `checks set`: whether a check may name `tool`.
/// `cargo` runs with the installed Rust toolchain projected read-only — the
/// same projection an accepted shell check of a Rust project already gets —
/// so detection proposes it and `checks set` accepts it under one predicate,
/// and detection never proposes what `checks set` refuses.
pub(crate) fn check_tool_available(tool: &str) -> bool {
    match tool {
        "cargo" => rust_toolchain_installed(),
        _ => image_provides(tool),
    }
}

/// The executables `checks set` accepts, from the one rule above: the shell
/// and the host tools the sandbox binds, plus `cargo` with a toolchain.
pub(crate) fn check_allowed_executables() -> Vec<String> {
    let mut allowed = wefton_review::verify_checks::sandbox_check_executables();
    if rust_toolchain_installed() && !allowed.iter().any(|tool| tool == "cargo") {
        allowed.push("cargo".into());
    }
    if image_provides("cargo-nextest") && !allowed.iter().any(|tool| tool == "cargo-nextest") {
        allowed.push("cargo-nextest".into());
    }
    // `cargo clippy` and `cargo fmt` need their components beside cargo.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let toolchain = wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed();
        let has_clippy = toolchain.as_ref().is_some_and(|tc| tc.has_clippy());
        let has_fmt = toolchain.as_ref().is_some_and(|tc| tc.has_fmt());
        for (token, present) in [("cargo-clippy", has_clippy), ("cargo-fmt", has_fmt)] {
            if present && !allowed.iter().any(|tool| tool == token) {
                allowed.push(token.into());
            }
        }
    }
    allowed
}

pub(crate) struct ChecksHint {
    pub reason: &'static str,
    pub message: String,
}

pub(crate) fn resolve(
    filesystem: &dyn FilesystemPort,
    repo: &Path,
    selected_commit: Option<&str>,
    env: &ChildEnvironment,
    explicit: Option<&Path>,
    policy: &mut JsonValue,
) -> Result<(&'static str, Option<ChecksHint>), WeftonError> {
    if let Some(path) = explicit {
        add_required_checks(policy, path)?;
        return Ok(("file", None));
    }
    let repo = repo.canonicalize().map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message: "repository unavailable".into(),
        details: Default::default(),
    })?;
    let available = |tool: &str| check_tool_available(tool);
    let scan = if let Some(oid) = selected_commit {
        scan::find(commit_markers(&repo, oid, env), available)?
    } else {
        let boundary = pin_directory(filesystem, &repo)?;
        let scan = scan::find(boundary.as_ref(), available);
        boundary.close()?;
        scan?
    };
    let mut reason = "checks_none_configured";
    let mut message = String::new();
    let detected = !scan.definitions.is_empty();
    if detected {
        wefton_review::verify_checks::apply_detected_checks(
            policy,
            &JsonValue::Object(scan.definitions),
            &check_allowed_executables(),
        )?;
    } else {
        message.push_str(&no_checks_configured());
    }
    if !scan.missing.is_empty() {
        let (markers, tools): (Vec<_>, Vec<_>) = scan.missing.into_iter().unzip();
        if !message.is_empty() {
            message.push(' ');
        }
        if tools == ["cargo"] {
            reason = "rust_toolchain_missing";
            message.push_str(wefton_cli::ui_text::pick(
                "Found Cargo.toml. The host has no Rust toolchain for sandbox checks.",
                "找到 Cargo.toml。主機沒有可供沙箱檢查使用的 Rust 工具鏈。",
            ));
        } else {
            reason = "check_executables_unavailable";
            message.push_str(&wefton_cli::ui_text::unavailable_checks(
                &markers.join(", "),
                &tools.join(", "),
            ));
        }
    }
    if scan.incomplete {
        reason = "checks_scan_incomplete";
        message.push_str(wefton_cli::ui_text::pick(
            " Discovery stopped at a scan or check limit or could not read a folder or file.",
            " 掃描或檢查數目已達上限，或無法讀取部分資料夾或檔案。",
        ));
    }
    Ok((
        if detected { "detected" } else { "none" },
        (!message.is_empty()).then_some(ChecksHint { reason, message }),
    ))
}

pub(crate) fn no_checks_configured() -> String {
    let markers = catalog::RULES
        .iter()
        .map(|r| r.marker)
        .collect::<Vec<_>>()
        .join(", ");
    let intro = wefton_cli::ui_text::pick(
        "no project checks configured: only a reviewer looks at the work, unless a task says what to run. Looked for",
        "未設定專案檢查：除非任務指定要執行的指令，否則只有審查者會檢視成果。已搜尋",
    );
    format!("{intro} {markers}.")
}
