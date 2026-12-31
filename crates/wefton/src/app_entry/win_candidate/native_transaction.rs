use super::super::{
    CandidateRequest, CollectorPaths, CollectorPlan, CollectorStep, GitCollectorJob,
    MAX_IMPORT_TREE_BYTES, ObjectInventory, QuarantinedBundle, StrictImportPlan, VerifiedImport,
    WeftonError, candidate_pack_for_import, capture_candidate_step, checked_git_dos_path,
    prepare_candidate_admin,
};
use super::{CandidateTransaction, ClosedWriterClone, CollectionBinding, refused, sealed};
use std::{
    ffi::{OsStr, OsString},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_host_state::fs_identity::checked_path;
use wefton_process::bounded::{self, BoundedCleanup, BoundedSpec, BoundedStdin};
use wefton_state_ports::{
    filesystem::{EntryIdentity, FilesystemBoundary, PinnedEntry},
    store::{AdvisoryLock, StorePort, default_lock_options},
};

const STAGED_REF: &str = "refs/wefton/staged-candidate";
const BASE_REF: &str = "refs/wefton/staged-base";

pub struct NativeCandidateScope<'a> {
    pub closed: &'a ClosedWriterClone<'a>,
    pub runtime: &'a NativeGitClosure<'a>,
    pub worker: &'a dyn FilesystemBoundary,
    pub collector: CollectorPaths<'a>,
    pub admin: &'a dyn FilesystemBoundary,
    pub data_root: &'a Path,
    pub integration_git_dir: &'a Path,
    pub quarantine: Arc<dyn FilesystemBoundary>,
    pub quarantine_root: &'a Path,
    pub import_repo: &'a Path,
    pub import_pin: &'a dyn PinnedEntry,
    pub cleanup: NativeCandidateCleanup<'a>,
    pub host_empty_hooks: &'a Path,
    pub host_empty_config: &'a Path,
    pub host_temp: &'a Path,
    pub inventory: &'a dyn ObjectInventory,
    pub project_store: &'a dyn StorePort,
}

pub struct NativeCandidateCleanup<'a> {
    pub parent: &'a dyn FilesystemBoundary,
    pub scratch_leaf: &'a str,
    pub quarantine_leaf: &'a str,
}

pub struct NativeGitImage<'a> {
    pub path: &'a Path,
    pub pin: &'a dyn PinnedEntry,
    pub sha256: [u8; 32],
}

pub struct NativeGitClosure<'a> {
    pub images: &'a [NativeGitImage<'a>],
    pub search: &'a [PathBuf],
}

impl NativeGitClosure<'_> {
    fn check(&self, git: &Path, search: &[PathBuf], deadline: Instant) -> Result<(), WeftonError> {
        if self.search != search || self.images.first().map(|image| image.path) != Some(git) {
            return Err(invalid());
        }
        for image in self.images {
            image.pin.check()?;
            if image.pin.identity() != checked_path(image.path, false)?.identity() {
                return Err(invalid());
            }
            let mut file = std::fs::File::open(image.path).map_err(|_| invalid())?;
            let mut sha = <sha2::Sha256 as sha2::Digest>::new();
            let mut buffer = [0_u8; 16384];
            let mut total = 0_u64;
            loop {
                if Instant::now() >= deadline {
                    return Err(invalid());
                }
                let n = file.read(&mut buffer).map_err(|_| invalid())?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > 512 * 1024 * 1024 {
                    return Err(invalid());
                }
                sha2::Digest::update(&mut sha, &buffer[..n]);
            }
            let digest: [u8; 32] = sha2::Digest::finalize(sha).into();
            image.pin.check()?;
            if digest != image.sha256 {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

pub(super) struct NativeTransaction<'a> {
    scope: NativeCandidateScope<'a>,
    _lease: Box<dyn AdvisoryLock>,
    request: CandidateRequest<'a>,
    collector: Option<GitCollectorJob>,
    imported: bool,
    scratch_id: EntryIdentity,
    teardown_failed: bool,
    deadline: Instant,
}
impl sealed::Sealed for NativeTransaction<'_> {}

fn invalid() -> WeftonError {
    refused("win_candidate_native_binding_invalid")
}

fn identity(path: &Path) -> Result<EntryIdentity, WeftonError> {
    checked_path(path, false)?.identity().ok_or_else(invalid)
}

fn text(value: &OsStr) -> Result<String, WeftonError> {
    value
        .to_str()
        .filter(|value| !value.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(invalid)
}

fn path_arg(prefix: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(prefix);
    arg.push(path);
    arg
}

impl<'a> NativeTransaction<'a> {
    pub(super) fn begin(
        request: CandidateRequest<'a>,
        scope: NativeCandidateScope<'a>,
        deadline: Instant,
    ) -> Result<Self, WeftonError> {
        request.validate()?;
        let mut opts = default_lock_options();
        opts.timeout = opts
            .timeout
            .min(deadline.saturating_duration_since(Instant::now()));
        if opts.timeout.is_zero() {
            return Err(invalid());
        }
        let lease = scope.project_store.acquire_file_lock(
            &PathBuf::from(format!(
                "locks/windows-collector-{}.lock",
                request.project_id
            )),
            &opts,
        )?;
        let scratch_id = identity(scope.collector.scratch)?;
        let mut this = Self {
            scope,
            _lease: lease,
            request,
            collector: None,
            imported: false,
            scratch_id,
            teardown_failed: false,
            deadline,
        };
        this.recheck(&request)?;
        let mut entries = std::fs::read_dir(this.scope.import_repo).map_err(|_| invalid())?;
        if entries.next().is_some() {
            return Err(invalid());
        }
        this.scope.import_pin.check()?;
        Ok(this)
    }

    fn host_env(&self) -> Result<ChildEnvironment, WeftonError> {
        let scope = &self.scope;
        let scratch = checked_git_dos_path(scope.quarantine_root)?;
        let windows = checked_git_dos_path(scope.collector.system_root)?;
        let command = checked_git_dos_path(scope.collector.com_spec)?;
        let empty = checked_git_dos_path(scope.host_empty_config)?;
        let temp = checked_git_dos_path(scope.host_temp)?;
        let mut result = ChildEnvironment::new();
        for (key, path) in [
            ("SystemRoot", &windows),
            ("windir", &windows),
            ("ComSpec", &command),
            ("HOME", &scratch),
            ("USERPROFILE", &scratch),
            ("APPDATA", &scratch),
            ("LOCALAPPDATA", &scratch),
            ("TEMP", &temp),
            ("TMP", &temp),
            ("GIT_CONFIG_SYSTEM", &empty),
            ("GIT_CONFIG_GLOBAL", &empty),
        ] {
            result.insert(key.into(), text(path.as_os_str())?);
        }
        for (key, value) in [
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_OPTIONAL_LOCKS", "0"),
        ] {
            result.insert(key.into(), value.into());
        }
        let search: Vec<_> = scope
            .runtime
            .search
            .iter()
            .map(|path| checked_git_dos_path(path))
            .collect::<Result<_, _>>()?;
        result.insert(
            "PATH".into(),
            text(&std::env::join_paths(search).map_err(|_| invalid())?)?,
        );
        wefton_contracts::child_env::git_message_locale(&mut result);
        Ok(result)
    }

    fn git(
        &self,
        args: Vec<OsString>,
        input: BoundedStdin,
        cap: usize,
        deadline: Instant,
    ) -> Result<(i32, Vec<u8>), WeftonError> {
        let paths = &self.scope.collector;
        self.scope
            .runtime
            .check(paths.git, paths.closure_path, deadline)?;
        self.scope.import_pin.check()?;
        if identity(self.scope.import_repo)?
            != self.scope.import_pin.identity().ok_or_else(invalid)?
        {
            return Err(invalid());
        }
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .checked_sub(Duration::from_secs(2))
            .filter(|left| !left.is_zero())
            .ok_or_else(invalid)?;
        let outcome = bounded::run_bounded(BoundedSpec {
            program: text(checked_git_dos_path(paths.git)?.as_os_str())?,
            cwd: checked_git_dos_path(self.scope.quarantine_root)?,
            args: args.iter().map(|arg| text(arg)).collect::<Result<_, _>>()?,
            env: self.host_env()?,
            stdin: input,
            timeout,
            cleanup: Duration::from_secs(2),
            max_output: cap.checked_add(1).ok_or_else(invalid)?,
            stdout_cap: cap,
            stderr_cap: cap,
            appcontainer_sid: None,
        });
        if outcome.timed_out
            || outcome.output_overflow
            || outcome.spawn_error.is_some()
            || outcome.cleanup != BoundedCleanup::VerifiedDead
            || outcome.stdout.len() > cap
            || outcome.stderr.len() > cap
            || Instant::now() >= deadline
        {
            return Err(invalid());
        }
        Ok((outcome.exit_code().ok_or_else(invalid)?, outcome.stdout))
    }

    fn success(
        &self,
        args: Vec<OsString>,
        input: BoundedStdin,
        cap: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>, WeftonError> {
        let (code, output) = self.git(args, input, cap, deadline)?;
        if code != 0 {
            return Err(refused("win_candidate_host_git_refused"));
        }
        Ok(output)
    }

    fn prefix(&self, dir: &Path) -> Result<Vec<OsString>, WeftonError> {
        Ok(vec![
            "--no-pager".into(),
            "--no-optional-locks".into(),
            "--no-replace-objects".into(),
            path_arg("--git-dir=", &checked_git_dos_path(dir)?),
            "-c".into(),
            path_arg(
                "core.hooksPath=",
                &checked_git_dos_path(self.scope.host_empty_hooks)?,
            ),
            "-c".into(),
            "protocol.allow=never".into(),
            "-c".into(),
            "submodule.recurse=false".into(),
            "-c".into(),
            "gc.auto=0".into(),
        ])
    }

    fn fetch(
        &self,
        dst: &Path,
        source: &Path,
        source_ref: &str,
        deadline: Instant,
    ) -> Result<(), WeftonError> {
        let mut args = self.prefix(dst)?;
        let mut helpers = self.scope.runtime.images.iter().filter(|image| {
            image
                .path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("git-upload-pack.exe"))
        });
        let helper = helpers
            .next()
            .filter(|_| helpers.next().is_none())
            .ok_or_else(invalid)?;
        let helper = checked_git_dos_path(helper.path)?;
        let helper = text(helper.as_os_str())?;
        if helper.chars().any(char::is_control) {
            return Err(invalid());
        }
        let helper = helper.replace('\\', "/").replace('\'', "'\\''");
        args.extend(
            [
                "-c",
                "protocol.file.allow=always",
                "-c",
                "fetch.fsckObjects=true",
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--no-write-fetch-head",
                "--refmap=",
            ]
            .map(OsString::from),
        );
        args.push(format!("--upload-pack='{helper}'").into());
        args.push("--".into());
        args.push(checked_git_dos_path(source)?.into_os_string());
        args.push(source_ref.into());
        self.success(args, BoundedStdin::Null, 65536, deadline)?;
        Ok(())
    }
}

impl CandidateTransaction for NativeTransaction<'_> {
    fn recheck(
        &mut self,
        request: &CandidateRequest<'_>,
    ) -> Result<CollectionBinding, WeftonError> {
        let scope = &self.scope;
        let paths = &scope.collector;
        let closed = scope.closed;
        let epoch = closed.authorize_candidate(request)?;
        let repo = closed.integration_identity();
        let worker = closed.worker_identity();
        scope.worker.validate_for_launch()?;
        scope.admin.validate_for_launch()?;
        scope.quarantine.validate_for_launch()?;
        scope.import_pin.check()?;
        if scope.worker.identity() != *worker
            || identity(paths.work_tree)? != *worker
            || identity(scope.integration_git_dir)? != *repo
            || scope.admin.identity() != identity(paths.git_dir)?
            || scope.quarantine.identity() != identity(scope.quarantine_root)?
            || identity(scope.import_repo)? != scope.import_pin.identity().ok_or_else(invalid)?
            || identity(paths.scratch)? != self.scratch_id
            || !super::super::valid_component(scope.cleanup.scratch_leaf)
            || !super::super::valid_component(scope.cleanup.quarantine_leaf)
            || scope.cleanup.scratch_leaf == scope.cleanup.quarantine_leaf
            || scope
                .cleanup
                .parent
                .stat(Path::new(scope.cleanup.scratch_leaf))?
                != Some(self.scratch_id.clone())
            || scope
                .cleanup
                .parent
                .stat(Path::new(scope.cleanup.quarantine_leaf))?
                != Some(scope.quarantine.identity())
            || [
                scope.import_repo,
                scope.host_empty_hooks,
                scope.host_empty_config,
                scope.host_temp,
            ]
            .iter()
            .any(|path| !path.starts_with(scope.quarantine_root) || *path == scope.quarantine_root)
        {
            return Err(invalid());
        }
        wefton_isolation_backends::win_mxc_os::verify_host_only_directory(scope.quarantine_root)?;
        let path_set = [
            paths.work_tree,
            paths.scratch,
            scope.integration_git_dir,
            scope.quarantine_root,
        ];
        let normalized: Vec<_> = path_set
            .iter()
            .map(|p| {
                Ok(PathBuf::from(
                    checked_git_dos_path(p)?
                        .to_str()
                        .ok_or_else(invalid)?
                        .to_lowercase(),
                ))
            })
            .collect::<Result<_, WeftonError>>()?;
        for (i, a) in normalized.iter().enumerate() {
            if normalized
                .iter()
                .skip(i + 1)
                .any(|b| a.starts_with(b) || b.starts_with(a))
            {
                return Err(invalid());
            }
        }
        scope
            .runtime
            .check(paths.git, paths.closure_path, self.deadline)?;
        Ok(CollectionBinding {
            worker_root: worker.clone(),
            integration_repo: repo.clone(),
            issue_epoch: epoch,
        })
    }

    fn prepare(
        &mut self,
        request: &CandidateRequest<'_>,
        deadline: Instant,
    ) -> Result<CollectorPlan, WeftonError> {
        let paths = &self.scope.collector;
        prepare_candidate_admin(
            request,
            self.scope.worker,
            self.scope.admin,
            self.scope.inventory,
            |bytes| {
                ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, bytes)
                    .as_ref()
                    .try_into()
                    .expect("SHA-1 output length")
            },
            deadline,
        )?;
        let images: Vec<PathBuf> = self
            .scope
            .runtime
            .images
            .iter()
            .map(|image| image.path.to_path_buf())
            .collect();
        self.teardown_failed = true;
        self.collector = Some(GitCollectorJob::acquire(
            self.scope.data_root,
            paths.work_tree,
            paths.scratch,
            &images,
            deadline,
        )?);
        self.teardown_failed = false;
        CollectorPlan::build(request, paths)
    }

    fn capture(
        &mut self,
        plan: &CollectorPlan,
        args: &[OsString],
        limit: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>, WeftonError> {
        let index = plan
            .commands
            .iter()
            .position(|command| command == args)
            .ok_or_else(invalid)?;
        let step = [
            CollectorStep::Branch,
            CollectorStep::Tip,
            CollectorStep::Clean,
            CollectorStep::Parent,
            CollectorStep::Bundle,
        ][index];
        self.scope.runtime.check(
            self.scope.collector.git,
            self.scope.collector.closure_path,
            deadline,
        )?;
        let capture_end = deadline
            .checked_sub(Duration::from_secs(2))
            .ok_or_else(invalid)?;
        let result = capture_candidate_step(
            &self.request,
            &self.scope.collector,
            self.collector.as_mut().ok_or_else(invalid)?,
            step,
            capture_end,
        )?;
        if result.len() > limit {
            return Err(invalid());
        }
        Ok(result)
    }

    fn quarantine_directory(
        &mut self,
    ) -> Result<(Arc<dyn FilesystemBoundary>, EntryIdentity), WeftonError> {
        if let Some(collector) = self.collector.take()
            && let Err(error) =
                collector.close(self.deadline.min(Instant::now() + Duration::from_secs(5)))
        {
            self.teardown_failed = true;
            return Err(error);
        }
        Ok((
            self.scope.quarantine.clone(),
            self.scope.quarantine.identity(),
        ))
    }

    fn strict_import(
        &mut self,
        bundle: &QuarantinedBundle,
        deadline: Instant,
    ) -> Result<VerifiedImport, WeftonError> {
        let bare = self.scope.import_repo;
        let mut init = self.prefix(bare)?;
        init.extend(["init", "--bare", "--template=", "--object-format=sha1"].map(OsString::from));
        self.success(init, BoundedStdin::Null, 65536, deadline)?;
        self.fetch(
            bare,
            self.scope.integration_git_dir,
            &format!("{}:{BASE_REF}", self.request.expected_base),
            deadline,
        )?;
        let bytes = bundle.read_verified(deadline)?;
        let (pack, _) = candidate_pack_for_import(&self.request, &bytes, deadline)?;
        let import = StrictImportPlan::build(
            &self.request,
            &checked_git_dos_path(bare)?,
            &checked_git_dos_path(self.scope.host_empty_hooks)?,
        )?;
        self.success(
            import.import_argv(),
            BoundedStdin::Bytes(pack.to_vec()),
            65536,
            deadline,
        )?;
        let parent = self.success(import.parents_argv(), BoundedStdin::Null, 128, deadline)?;
        let tree = self.success(
            import.tree_argv(),
            BoundedStdin::Null,
            MAX_IMPORT_TREE_BYTES,
            deadline,
        )?;
        let verified = import.verify_outputs(&parent, &tree)?;
        let mut stage = self.prefix(bare)?;
        stage.extend(
            [
                "update-ref",
                "--no-deref",
                STAGED_REF,
                &verified.tip,
                "0000000000000000000000000000000000000000",
            ]
            .map(OsString::from),
        );
        self.success(stage, BoundedStdin::Null, 65536, deadline)?;
        self.imported = true;
        Ok(verified)
    }

    fn probe_candidate_ref(
        &mut self,
        argv: &[&str; 3],
        binding: &CollectionBinding,
        deadline: Instant,
    ) -> Result<(i32, Vec<u8>), WeftonError> {
        let request = self.request;
        if self.recheck(&request)? != *binding || !self.imported {
            return Err(invalid());
        }
        let mut args = self.prefix(self.scope.integration_git_dir)?;
        args.extend(argv.map(OsString::from));
        let (exit, _) = self.git(args, BoundedStdin::Null, 4096, deadline)?;
        let direct_ref = if exit == 0 {
            let mut args = self.prefix(self.scope.integration_git_dir)?;
            args.extend(super::super::direct_ref_probe(argv[2]).map(OsString::from));
            self.success(args, BoundedStdin::Null, 4096, deadline)?
        } else {
            Vec::new()
        };
        Ok((exit, direct_ref))
    }

    fn prepare_seal(
        &mut self,
        binding: &CollectionBinding,
        deadline: Instant,
    ) -> Result<(), WeftonError> {
        let request = self.request;
        if self.recheck(&request)? != *binding || !self.imported {
            return Err(invalid());
        }
        self.fetch(
            self.scope.integration_git_dir,
            self.scope.import_repo,
            STAGED_REF,
            deadline,
        )
    }

    fn seal_candidate_ref(
        &mut self,
        argv: &[&str; 5],
        binding: &CollectionBinding,
        deadline: Instant,
    ) -> Result<(), WeftonError> {
        let scope = &self.scope;
        if scope.closed.authorize_candidate(&self.request)? != binding.issue_epoch
            || identity(scope.integration_git_dir)? != binding.integration_repo
            || !self.imported
        {
            return Err(invalid());
        }
        let paths = &scope.collector;
        scope
            .runtime
            .check(paths.git, paths.closure_path, self.deadline)?;
        let cwd = checked_git_dos_path(paths.system_root)?;
        let system = text(cwd.as_os_str())?;
        let mut env = ChildEnvironment::new();
        for (key, value) in [
            ("SystemRoot", system.clone()),
            ("windir", system),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_SYSTEM", "NUL".into()),
            ("GIT_CONFIG_GLOBAL", "NUL".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
        ] {
            env.insert(key.into(), value);
        }
        let search = scope
            .runtime
            .search
            .iter()
            .map(|p| checked_git_dos_path(p))
            .collect::<Result<Vec<_>, _>>()?;
        env.insert(
            "PATH".into(),
            text(&std::env::join_paths(search).map_err(|_| invalid())?)?,
        );
        wefton_contracts::child_env::git_message_locale(&mut env);
        let mut args = vec![
            "--no-pager".into(),
            "--no-optional-locks".into(),
            "--no-replace-objects".into(),
            path_arg(
                "--git-dir=",
                &checked_git_dos_path(scope.integration_git_dir)?,
            ),
            "-c".into(),
            "core.hooksPath=NUL".into(),
            "-c".into(),
            "protocol.allow=never".into(),
        ];
        args.extend(argv.map(OsString::from));
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .checked_sub(Duration::from_secs(2))
            .filter(|left| !left.is_zero())
            .ok_or_else(invalid)?;
        let outcome = bounded::run_bounded(BoundedSpec {
            program: text(checked_git_dos_path(paths.git)?.as_os_str())?,
            args: args.iter().map(|arg| text(arg)).collect::<Result<_, _>>()?,
            env,
            cwd,
            stdin: BoundedStdin::Null,
            timeout,
            cleanup: Duration::from_secs(2),
            max_output: 4096,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        });
        if outcome.exit_code() == Some(0)
            && !outcome.timed_out
            && !outcome.output_overflow
            && outcome.cleanup == BoundedCleanup::VerifiedDead
        {
            Ok(())
        } else {
            Err(refused("win_candidate_host_git_refused"))
        }
    }

    fn close_attempt(&mut self) -> Result<(), WeftonError> {
        if let Some(collector) = self.collector.take()
            && let Err(error) =
                collector.close(self.deadline.min(Instant::now() + Duration::from_secs(5)))
        {
            self.teardown_failed = true;
            return Err(error);
        }
        if self.teardown_failed {
            return Err(refused("win_candidate_native_cleanup_unconfirmed"));
        }
        let cleanup = &self.scope.cleanup;
        cleanup.parent.validate_for_launch()?;
        for (leaf, expected) in [
            (cleanup.scratch_leaf, self.scratch_id.clone()),
            (cleanup.quarantine_leaf, self.scope.quarantine.identity()),
        ] {
            if !cleanup
                .parent
                .remove_tree_expect(Path::new(leaf), &expected)?
            {
                return Err(refused("win_candidate_native_cleanup_unconfirmed"));
            }
        }
        Ok(())
    }
}
