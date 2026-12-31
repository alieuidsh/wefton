use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::bounded::{self, BoundedCleanup, BoundedSpec, BoundedStdin};
use wefton_review::review_copy::archive_copy::{WindowsCandidateRepo, WindowsReviewCandidate};
use wefton_state_ports::{
    filesystem::{EntryIdentity, EntryKind, FilesystemPort, PinnedEntry},
    store::StatePorts,
};

const MAX_MANIFEST: u64 = 16 * 1024;
const MAX_IMAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CAPTURE: usize = 64 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP_RESERVE: Duration = Duration::from_secs(1);

fn unconfirmed() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "Windows candidate repository could not be verified / 無法驗證 Windows 候選儲存庫"
            .into(),
        details: [(
            "reason".into(),
            JsonValue::String("windows_review_candidate_source_unconfirmed".into()),
        )]
        .into_iter()
        .collect(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    images: Vec<ManifestImage>,
    search: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestImage {
    path: PathBuf,
    sha256: String,
}

struct Pin {
    path: PathBuf,
    identity: EntryIdentity,
    handle: Box<dyn PinnedEntry>,
}

impl Pin {
    fn open(fs: &dyn FilesystemPort, path: &Path, kind: EntryKind) -> Result<Self, WeftonError> {
        let handle = fs.checked_path(path, false)?;
        handle.check()?;
        handle.check_parents()?;
        let identity = handle
            .identity()
            .filter(|id| id.kind == kind)
            .ok_or_else(unconfirmed)?;
        Ok(Self {
            path: fs.real_path(path)?,
            identity,
            handle,
        })
    }

    fn check(&self) -> Result<(), WeftonError> {
        self.handle.check()?;
        self.handle.check_parents()
    }
}

fn child(root: &Path, leaf: &Path) -> Result<PathBuf, WeftonError> {
    if leaf.as_os_str().is_empty()
        || !leaf
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(unconfirmed());
    }
    Ok(root.join(leaf))
}

fn image_digest(path: &Path, end: Instant) -> Result<String, WeftonError> {
    let mut file = std::fs::File::open(path).map_err(|_| unconfirmed())?;
    let mut bytes = 0;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        if Instant::now() >= end {
            return Err(unconfirmed());
        }
        let count = file.read(&mut buffer).map_err(|_| unconfirmed())?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > MAX_IMAGE_BYTES {
            return Err(unconfirmed());
        }
        digest.update(&buffer[..count]);
    }
    Ok(digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub(crate) use wefton_projects::worktree_alloc::win_allocation::directory_key as repo_identity;

struct Repo {
    work: Pin,
    git_dir: Pin,
    git: GitInstallation,
    reference: String,
    base: String,
    tip: String,
    prior_tip: Option<String>,
    deadline: Instant,
}

pub(crate) fn open(
    state: &dyn StatePorts,
    candidate: &WindowsReviewCandidate<'_>,
) -> Result<Box<dyn WindowsCandidateRepo>, WeftonError> {
    open_until(state, candidate, Instant::now() + TIMEOUT)
}

pub(super) fn open_until(
    state: &dyn StatePorts,
    candidate: &WindowsReviewCandidate<'_>,
    deadline: Instant,
) -> Result<Box<dyn WindowsCandidateRepo>, WeftonError> {
    Ok(Box::new(open_bound(state, candidate, deadline)?))
}

fn open_bound(
    state: &dyn StatePorts,
    candidate: &WindowsReviewCandidate<'_>,
    deadline: Instant,
) -> Result<Repo, WeftonError> {
    if Instant::now() >= deadline {
        return Err(unconfirmed());
    }
    let evidence = |value: &JsonValue| match value {
        JsonValue::String(value) if !value.is_empty() => Ok(value.clone()),
        _ => Err(unconfirmed()),
    };
    crate::windows_writer::verify_witness(
        state,
        &wefton_messages::task_lifecycle::CandidateWitness {
            scope: wefton_messages::task_lifecycle::CandidateScope {
                project_id: candidate.project.into(),
                agent_id: candidate.agent.into(),
                task_id: candidate.task.into(),
                report_revision: candidate.revision,
            },
            base: candidate.base.into(),
            tip: candidate.tip.into(),
            reference: candidate.reference.into(),
            repo_identity: evidence(candidate.repo_identity)?,
            owner_epoch: evidence(candidate.owner_epoch)?,
        },
    )?;
    let fs = state.filesystem();
    let project = state
        .store()
        .get("projects", candidate.project)?
        .ok_or_else(unconfirmed)?;
    let Some(JsonValue::String(repo)) = project.fields.get("repo") else {
        return Err(unconfirmed());
    };
    let work = Pin::open(fs, Path::new(repo), EntryKind::Directory)?;
    let git_dir = Pin::open(fs, &work.path.join(".git"), EntryKind::Directory)?;
    if git_dir.path.parent() != Some(work.path.as_path())
        || candidate.repo_identity != &JsonValue::String(repo_identity(&git_dir.identity)?)
    {
        return Err(unconfirmed());
    }
    let git = installation(fs, deadline)?;
    Ok(Repo {
        work,
        git_dir,
        git,
        reference: candidate.reference.into(),
        base: candidate.base.into(),
        tip: candidate.tip.into(),
        prior_tip: candidate.prior_tip.map(str::to_owned),
        deadline,
    })
}

pub(super) fn move_ref(
    state: &dyn StatePorts,
    candidate: &WindowsReviewCandidate<'_>,
    destination: &str,
    end: Instant,
) -> Result<(), WeftonError> {
    use crate::app_entry::win_candidate::{direct_ref_probe, matches_direct_ref};
    let repo = open_bound(state, candidate, end)?;
    let source = candidate.reference;
    let tip = candidate.tip;
    let source_ref = repo.run(&direct_ref_probe(source), 4096)?;
    if !matches_direct_ref(&source_ref, source, tip) {
        return Err(unconfirmed());
    }
    let (exit, _) = repo.capture(&["show-ref", "--exists", destination], 4096, None)?;
    let set_destination = match exit {
        2 => format!("create {destination} {tip}"),
        0 if matches_direct_ref(
            &repo.run(&direct_ref_probe(destination), 4096)?,
            destination,
            tip,
        ) =>
        {
            format!("verify {destination} {tip}")
        }
        _ => return Err(unconfirmed()),
    };
    let transaction = format!(
        "start\noption no-deref\n{set_destination}\noption no-deref\ndelete {source} {tip}\nprepare\ncommit\n"
    );
    repo.run_with_input(
        &["update-ref", "--stdin"],
        4096,
        Some(transaction.as_bytes()),
    )?;
    Ok(())
}

pub(super) struct GitInstallation {
    root: Pin,
    images: Vec<(Pin, String)>,
    search: Vec<Pin>,
}

impl GitInstallation {
    pub(super) fn root(&self) -> &Path {
        &self.root.path
    }

    pub(super) fn closure(
        &self,
    ) -> Result<
        (
            Vec<crate::app_entry::win_candidate::NativeGitImage<'_>>,
            Vec<PathBuf>,
        ),
        WeftonError,
    > {
        use crate::app_entry::win_candidate::NativeGitImage;
        self.root.check()?;
        let images = self
            .images
            .iter()
            .map(|(pin, digest)| {
                pin.check()?;
                let mut sha256 = [0u8; 32];
                for (i, byte) in sha256.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&digest[2 * i..2 * i + 2], 16)
                        .map_err(|_| unconfirmed())?;
                }
                Ok(NativeGitImage {
                    path: &pin.path,
                    pin: pin.handle.as_ref(),
                    sha256,
                })
            })
            .collect::<Result<_, WeftonError>>()?;
        let search = self
            .search
            .iter()
            .map(|pin| {
                pin.check()?;
                Ok(pin.path.clone())
            })
            .collect::<Result<_, WeftonError>>()?;
        Ok((images, search))
    }
}

pub(super) fn installation(
    fs: &dyn FilesystemPort,
    deadline: Instant,
) -> Result<GitInstallation, WeftonError> {
    let root = Pin::open(
        fs,
        &fs.bound_data_root()?.join("windows-candidate"),
        EntryKind::Directory,
    )?;
    wefton_isolation_backends::win_mxc_os::verify_host_only_directory_under(
        &fs.bound_data_root()?,
        &root.path,
    )?;
    let manifest = Pin::open(fs, &root.path.join("git-closure.json"), EntryKind::File)?;
    if manifest.path.parent() != Some(root.path.as_path()) {
        return Err(unconfirmed());
    }
    let mut manifest_file = std::fs::File::open(&manifest.path)
        .map_err(|_| unconfirmed())?
        .take(MAX_MANIFEST + 1);
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        if Instant::now() >= deadline {
            return Err(unconfirmed());
        }
        let n = manifest_file.read(&mut chunk).map_err(|_| unconfirmed())?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    manifest.check()?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(unconfirmed());
    }
    let selected: Manifest = serde_json::from_slice(&bytes).map_err(|_| unconfirmed())?;
    if selected.images.is_empty() || selected.images.len() > 32 || selected.search.len() > 16 {
        return Err(unconfirmed());
    }
    let images = selected
        .images
        .into_iter()
        .map(|image| {
            if image.sha256.len() != 64
                || !image
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(unconfirmed());
            }
            let pin = Pin::open(fs, &child(&root.path, &image.path)?, EntryKind::File)?;
            if !pin.path.starts_with(&root.path) {
                return Err(unconfirmed());
            }
            Ok((pin, image.sha256))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let search = selected
        .search
        .iter()
        .map(|dir| {
            let pin = Pin::open(fs, &child(&root.path, dir)?, EntryKind::Directory)?;
            if !pin.path.starts_with(&root.path) {
                return Err(unconfirmed());
            }
            Ok(pin)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !images[0]
        .0
        .path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("git.exe"))
    {
        return Err(unconfirmed());
    }
    Ok(GitInstallation {
        root,
        images,
        search,
    })
}

impl Repo {
    fn run(&self, args: &[&str], cap: usize) -> Result<Vec<u8>, WeftonError> {
        self.run_with_input(args, cap, None)
    }

    fn run_with_input(
        &self,
        args: &[&str],
        cap: usize,
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, WeftonError> {
        let (exit, stdout) = self.capture(args, cap, input)?;
        if exit != 0 {
            return Err(unconfirmed());
        }
        Ok(stdout)
    }

    fn capture(
        &self,
        args: &[&str],
        cap: usize,
        input: Option<&[u8]>,
    ) -> Result<(i32, Vec<u8>), WeftonError> {
        let end = self.deadline;
        if cap == 0 || cap > MAX_CAPTURE {
            return Err(unconfirmed());
        }
        for (pin, digest) in &self.git.images {
            pin.check()?;
            if image_digest(&pin.path, end)? != *digest {
                return Err(unconfirmed());
            }
            pin.check()?;
        }
        let root = wefton_process::win_process::windows_system_root().ok_or_else(unconfirmed)?;
        let system = Path::new(&root).join("System32");
        let dos = crate::app_entry::win_candidate::checked_git_dos_path;
        let dirs = self
            .git
            .search
            .iter()
            .map(|pin| {
                pin.check()?;
                dos(&pin.path)
            })
            .chain(std::iter::once(dos(&system)))
            .collect::<Result<Vec<_>, _>>()?;
        let path = std::env::join_paths(dirs).map_err(|_| unconfirmed())?;
        self.work.check()?;
        self.git_dir.check()?;
        self.git.root.check()?;
        let env = [
            ("SystemRoot", root),
            ("PATH", path.into_string().map_err(|_| unconfirmed())?),
            ("GIT_CONFIG_GLOBAL", "NUL".into()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_ATTR_NOSYSTEM", "1".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
            ("GIT_OPTIONAL_LOCKS", "0".into()),
            ("GIT_NO_LAZY_FETCH", "1".into()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        let git_dir = dos(&self.git_dir.path)?;
        let mut git_args = vec![format!(
            "--git-dir={}",
            git_dir.to_str().ok_or_else(unconfirmed)?
        )];
        git_args.extend(wefton_execution_ports::process::review_git_argv_extra(
            &["protocol.allow=never", "core.hooksPath=NUL"],
            args,
        ));
        let program = dos(&self.git.images[0].0.path)?
            .into_os_string()
            .into_string()
            .map_err(|_| unconfirmed())?;
        let cwd = dos(&self.git.root.path)?;
        let timeout = end
            .saturating_duration_since(Instant::now())
            .checked_sub(CLEANUP_RESERVE)
            .filter(|budget| !budget.is_zero())
            .ok_or_else(unconfirmed)?;
        let outcome = bounded::run_bounded(BoundedSpec {
            program,
            cwd,
            args: git_args,
            env,
            stdin: input.map_or(BoundedStdin::Null, |bytes| {
                BoundedStdin::Bytes(bytes.to_vec())
            }),
            timeout,
            cleanup: CLEANUP_RESERVE,
            max_output: cap.saturating_add(4096),
            stdout_cap: cap,
            stderr_cap: 4096,
            appcontainer_sid: None,
        });
        self.work.check()?;
        self.git_dir.check()?;
        if outcome.output_overflow
            && outcome.cleanup == BoundedCleanup::VerifiedDead
            && matches!(args, ["-c", "core.quotepath=false", "diff", ..])
        {
            let mut error = unconfirmed();
            error.code = ErrorCode::LimitExceeded;
            return Err(error);
        }
        if outcome.cleanup != BoundedCleanup::VerifiedDead
            || outcome.spawn_error.is_some()
            || outcome.output_overflow
            || outcome.timed_out
            || Instant::now() >= end
        {
            return Err(unconfirmed());
        }
        let exit = outcome.exit_code().ok_or_else(unconfirmed)?;
        Ok((exit, outcome.stdout))
    }

    fn check_tip(&self) -> Result<(), WeftonError> {
        let reference = format!("{}^{{commit}}", self.reference);
        let data = self.run(
            &["rev-parse", "--verify", "--end-of-options", &reference],
            80,
        )?;
        let text = std::str::from_utf8(&data).map_err(|_| unconfirmed())?;
        if text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            != Some(&self.tip)
        {
            return Err(unconfirmed());
        }
        Ok(())
    }
}

// Match the two forms produced by pathspec_chunks. An empty list would
// request the entire patch. An exclusion is only for the same file's children.
fn literal_paths(paths: &[&str]) -> bool {
    if let [include, exclude] = paths
        && let Some(name) = include.strip_prefix(":(literal)")
        && !name.is_empty()
        && exclude
            .strip_prefix(":(exclude,literal)")
            .and_then(|path| path.strip_suffix('/'))
            == Some(name)
    {
        return true;
    }
    !paths.is_empty()
        && paths.iter().all(|path| {
            path.strip_prefix(":(literal)")
                .is_some_and(|name| !name.is_empty())
        })
}

impl WindowsCandidateRepo for Repo {
    fn source(&self) -> (&Path, &EntryIdentity) {
        (&self.work.path, &self.work.identity)
    }

    fn resolve_ref(&self) -> Result<String, WeftonError> {
        self.check_tip()?;
        Ok(self.tip.clone())
    }

    fn instruction_git(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, WeftonError> {
        let cap = match args {
            ["ls-tree", "-r", "-z", "--full-tree", commit]
                if input.is_none() && (*commit == self.base || *commit == self.tip) =>
            {
                16 * 1024 * 1024
            }
            ["ls-tree", "-r", "-z", commit, "--"] if input.is_none() && *commit == self.tip => {
                16 * 1024 * 1024
            }
            ["cat-file", "blob", oid]
                if input.is_none()
                    && oid.len() == 40
                    && oid
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
            {
                4096
            }
            ["ls-tree", "-r", "-z", "-l", "--full-tree", commit]
                if input.is_none() && *commit == self.tip =>
            {
                MAX_CAPTURE
            }
            ["cat-file", "--batch", "--buffer"]
                if input.is_some_and(|bytes| {
                    bytes.len().is_multiple_of(41)
                        && bytes.iter().all(|byte| {
                            *byte == b'\n' || byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
                        })
                }) =>
            {
                MAX_CAPTURE
            }
            ["cat-file", "--batch"]
                if input.is_some_and(|bytes| {
                    let (oids, remaining) = bytes.as_chunks::<41>();
                    !oids.is_empty()
                        && bytes.len() <= 16 * 1024 * 1024
                        && remaining.is_empty()
                        && oids.iter().all(|oid| {
                            oid[40] == b'\n'
                                && oid[..40].iter().all(|byte| {
                                    byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
                                })
                        })
                }) =>
            {
                8 * 1024 * 1024
            }
            [
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--raw",
                "--no-abbrev",
                "-z",
                base,
                tip,
                "--",
            ] if input.is_none() && *base == self.base && *tip == self.tip => MAX_CAPTURE,
            ["diff", "--name-status", "-z", "-M", base, tip, "--"]
                if input.is_none()
                    && *tip == self.tip
                    && (*base == self.base || Some(*base) == self.prior_tip.as_deref()) =>
            {
                MAX_CAPTURE
            }
            [
                "diff",
                "--no-renames",
                "--text",
                "--binary",
                base,
                tip,
                "--",
                paths @ ..,
            ] if input.is_none()
                && *base == self.base
                && *tip == self.tip
                && literal_paths(paths) =>
            {
                MAX_CAPTURE
            }
            [
                "-c",
                "core.quotepath=false",
                "diff",
                "--no-renames",
                "-U0" | "-U3",
                "--text",
                base,
                tip,
                "--",
                paths @ ..,
            ] if input.is_none()
                && *tip == self.tip
                && (*base == self.base || Some(*base) == self.prior_tip.as_deref())
                && literal_paths(paths) =>
            {
                MAX_CAPTURE
            }
            _ => return Err(unconfirmed()),
        };
        self.run_with_input(args, cap, input)
    }

    fn diff_exact(&self, base: &str, tip: &str, names_only: bool) -> Result<Vec<u8>, WeftonError> {
        if base != self.base || tip != self.tip {
            return Err(unconfirmed());
        }
        self.check_tip()?;
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--text",
            "--no-renames",
        ];
        if names_only {
            args.extend(["--name-only", "-z"]);
        }
        args.extend([base, tip, "--"]);
        let result = self.run(&args, MAX_CAPTURE)?;
        self.check_tip()?;
        Ok(result)
    }
}
