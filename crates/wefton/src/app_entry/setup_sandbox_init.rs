use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_foundation::git_remedy::alternate_store_remedy;
use wefton_isolation::iso_init::git_identity;

fn create_owner_only_dir_all(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

struct NativePort;
impl wefton_isolation::iso_init::SandboxInitPort for NativePort {
    fn probe(&self) -> Option<(String, std::path::PathBuf)> {
        wefton_isolation_backends::init_native::probe()
    }
    fn exists(&self, path: &std::path::Path) -> bool {
        wefton_isolation_backends::init_native::exists(path)
    }
    fn write(
        &self,
        data_dir: &std::path::Path,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), WeftonError> {
        if path != data_dir.join("sandbox.json") {
            return wefton_isolation_backends::init_native::write(data_dir, path, bytes);
        }
        create_owner_only_dir_all(data_dir).map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: e.to_string(),
            details: Default::default(),
        })?;
        let boundary = crate::context_command::boundary_for(data_dir)?;
        let mut destination =
            boundary.new_child_destination(std::path::Path::new("sandbox.json"))?;
        wefton_state_ports::filesystem::publish_setup(
            boundary.as_ref(),
            std::path::Path::new(""),
            bytes,
            destination.as_mut(),
        )
        .map(drop)
    }
}
pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    stdout: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let valid = argv.get(1).is_some_and(|s| s == "init");
    let mut args = argv.iter().skip(2);
    let mut actor = context.actor.clone();
    while let Some(arg) = args.next() {
        if arg == "--data-dir" {
            if !args
                .next()
                .is_some_and(|value| !value.is_empty() && !value.starts_with("--"))
            {
                return Ok(ExitCode::UsageError);
            }
        } else if arg == "--actor" {
            match args.next() {
                Some(value) if !value.is_empty() && !value.starts_with("--") => {
                    actor = Some(value.clone());
                }
                _ => return Ok(ExitCode::UsageError),
            }
        } else if let Some(value) = arg.strip_prefix("--actor=") {
            if value.is_empty() {
                return Ok(ExitCode::UsageError);
            }
            actor = Some(value.to_string());
        } else if !arg.starts_with("--data-dir=") {
            return Ok(ExitCode::UsageError);
        }
    }
    if !valid || context.data_dir.as_os_str().is_empty() {
        return Ok(ExitCode::UsageError);
    }
    initialize(context, actor.as_deref(), stdout)
}

pub(crate) fn initialize(
    context: &GlobalContext,
    actor: Option<&str>,
    stdout: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if actor.is_some_and(|name| {
        crate::red_list_command::authorize_leader(
            &context.data_dir,
            Some(name.to_string()),
            None,
            context.data_source == "worker-cli",
        )
        .is_err()
    }) {
        // First-time global act: no project exists to name a leader from, so
        // the message states the eligible parties instead of how to ask one.
        let mut details = std::collections::BTreeMap::new();
        details.insert(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("leader_required".to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message:
                "sandbox init --actor must be human:<name> or the controlling leader agent:<id>"
                    .into(),
            details,
        });
    }
    let ioerr = |e: std::io::Error| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    };
    create_owner_only_dir_all(&context.data_dir).map_err(ioerr)?;
    let cwd = std::env::current_dir()
        .and_then(|p| p.canonicalize())
        .map_err(ioerr)?;
    let mut read_only_roots = Vec::new();
    for name in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"] {
        let path = std::path::Path::new(name);
        match std::fs::symlink_metadata(path) {
            Ok(_) => {
                let canonical = path.canonicalize().map_err(ioerr)?;
                validate_read_only_root(&canonical)?;
                if !read_only_roots.contains(&canonical) {
                    read_only_roots.push(canonical);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(ioerr(e)),
        }
    }
    read_only_roots.sort();
    let request = wefton_isolation::iso_init::SandboxInitRequest {
        out: None,
        image: None,
        logins_dir: None,
        plugins: vec![],
        variant: wefton_isolation::iso_init::SandboxVariant::Plain,
        strict_variant: false,
        data_dir: context.data_dir.clone(),
        write_roots: vec![context.data_dir.canonicalize().map_err(ioerr)?, cwd],
        read_only_roots,
        home: None,
        platform: context.platform.clone(),
        manifest_image: None,
        login_folders: vec![],
    };
    let path = wefton_isolation::iso_init::sandbox_init(&NativePort, &request, &mut |_| {})?;
    if sandbox_network_is_none(&path) {
        wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::text_table::localize(
                "",
                wefton_contracts::platform_policy_records::NetworkMode::NONE_MEANS_OFFLINE
            )
        );
    }
    write_evidence(context)?;
    match actor {
        Some(name) => {
            let backend = planned_backend(&path);
            wefton_service::orch_service::activate_effect_authorization(
                &open_service(context)?,
                name,
                backend.as_deref(),
            )?;
        }
        None => wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::text_table::localize(
                "",
                "effect authorization not activated; rerun with --actor human:<name> to activate it"
            )
        ),
    }
    writeln!(stdout, "{}", path.display()).map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    Ok(ExitCode::Success)
}

/// Activates the effect authorization for an already written sandbox.
pub(crate) fn activate(context: &GlobalContext, actor: &str) -> Result<(), WeftonError> {
    let backend = planned_backend(&context.data_dir.join("sandbox.json"));
    wefton_service::orch_service::activate_effect_authorization(
        &open_service(context)?,
        actor,
        backend.as_deref(),
    )?;
    Ok(())
}

pub(crate) fn effect_operation(
    context: &GlobalContext,
    flags: &crate::n01_commands::shared::Flags,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use crate::n01_commands::shared::{io_failure, usage};
    use wefton_service::orch_service::{resume_effect_authorization, suspend_effect_authorization};
    // Suspending or resuming agent effects is a person's act: the one
    // person question decides, so a made-up `human:<name>` over MCP,
    // a channel, a binding, or a sandbox changes nothing. Without a
    // claimed actor the host user answers, as for every setup route.
    let actor = {
        let claim = flags
            .value("actor")
            .map(str::to_owned)
            .or_else(|| context.actor.clone())
            .or_else(|| {
                wefton_cli::cli_context::outside_sandbox()
                    .then(crate::app_entry::setup_flow::human_actor)
            });
        match wefton_cli::person::admit_person(
            claim.as_deref(),
            context.data_source == "worker-cli",
        ) {
            Ok(person) => person.actor().to_owned(),
            Err(_) => {
                return Err(usage(
                    "Run this setup operation as a person at a terminal outside the sandbox. / 請本人從沙盒外的終端機執行此設定作業。",
                ));
            }
        }
    };
    let allowed: Vec<_> = wefton_feature_ports::commands::flags::SETUP
        .iter()
        .copied()
        .filter(|flag| matches!(flag.name, "operation" | "actor"))
        .collect();
    flags.refuse_unlisted(&allowed)?;
    if !flags.words.is_empty() || flags.all("operation").len() != 1 || flags.all("actor").len() > 1
    {
        return Err(usage(
            "unexpected setup operation argument / 設定作業含有多餘的引數",
        ));
    }
    if !context.data_dir.is_dir() {
        return Ok(ExitCode::Success);
    }
    #[cfg(target_os = "linux")]
    let _held = crate::app_entry::setup_files::hold(&context.data_dir)?;
    let service = open_service(context)?;
    let report = match flags.value("operation") {
        Some("suspend-effects") => {
            let Some(report) = suspend_effect_authorization(&service, &actor)? else {
                writeln!(out, "Agent effects are not enabled.").map_err(io_failure)?;
                return Ok(ExitCode::Success);
            };
            let (running, waiting, counts) = match report.counts {
                Ok((running, waiting)) => (
                    Some(running),
                    Some(waiting),
                    format!(
                        "{} {}. {} {}.",
                        running,
                        if running == 1 {
                            "turn continues"
                        } else {
                            "turns continue"
                        },
                        waiting,
                        if waiting == 1 {
                            "request waits"
                        } else {
                            "requests wait"
                        }
                    ),
                ),
                Err(_) => (None, None, "Turn counts unavailable.".to_owned()),
            };
            serde_json::json!({
                "suspended": true, "since": report.notice.since, "by": report.notice.actor,
                "running": running, "waiting": waiting, "resume": report.notice.resume,
                "message": format!("{counts} {}", report.notice.message()),
            })
        }
        Some("resume-effects") => {
            resume_effect_authorization(&service, &actor)?;
            serde_json::json!({"suspended":false, "message":"Agent effects resumed. Runners can start waiting turns."})
        }
        _ => return Err(usage("unknown effect operation")),
    };
    if context.json_output || flags.has_json() {
        writeln!(out, "{report}").map_err(io_failure)?;
    } else {
        writeln!(out, "{}", report["message"].as_str().unwrap_or_default()).map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

/// Records the host sandbox backend for version probes when this data dir
/// has no record yet. Only the sandbox.json file is written (no evidence,
/// no authorization changes); the setup flow enriches the rest when it runs,
/// and an existing record is kept as is. Returns true when a record now
/// exists. Only Linux records anything: other platforms probe without it.
pub(crate) fn record_if_missing(data_dir: &std::path::Path) -> bool {
    if data_dir.join("sandbox.json").is_file() {
        return true;
    }
    if !cfg!(target_os = "linux") {
        return false;
    }
    let request = wefton_isolation::iso_init::SandboxInitRequest {
        out: None,
        image: None,
        logins_dir: None,
        plugins: vec![],
        variant: wefton_isolation::iso_init::SandboxVariant::Plain,
        strict_variant: false,
        data_dir: data_dir.to_owned(),
        write_roots: vec![],
        read_only_roots: vec![],
        home: None,
        platform: std::env::consts::OS.to_owned(),
        manifest_image: None,
        login_folders: vec![],
    };
    wefton_isolation::iso_init::sandbox_init(&NativePort, &request, &mut |_| {}).is_ok()
}

/// True when the sandbox configuration sets the network to `none` (fully offline).
fn sandbox_network_is_none(config: &std::path::Path) -> bool {
    sandbox_config(config)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|value| value["network"] == "none")
}

fn sandbox_config(config: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
    let parent = config.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = config.file_name().unwrap_or_default();
    crate::context_command::boundary_for(parent)?
        .read_bounded(std::path::Path::new(name), 1024 * 1024)
}

fn planned_backend(config: &std::path::Path) -> Option<String> {
    use wefton_isolation::iso_init::SandboxInitPort;
    match sandbox_config(config) {
        Ok(bytes) => {
            let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            (value["kind"] == "container")
                .then(|| value["runtime"].as_str().map(str::to_string))
                .flatten()
        }
        Err(e) if e.code == ErrorCode::NotFound => NativePort.probe().map(|(backend, _)| backend),
        Err(_) => None,
    }
}

fn open_service(
    context: &GlobalContext,
) -> Result<wefton_service::orch_service::WeftonService, WeftonError> {
    use std::sync::Arc;
    use std::time::Duration;
    use wefton_service::orch_service::{
        ServiceOptions, default_lock_heartbeat_ms, default_lock_stale_ms, default_lock_timeout_ms,
        new_service,
    };
    use wefton_state_ports::filesystem::LocalFolderGuard;
    let root = &context.data_dir;
    let ioerr = |e: std::io::Error| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    };
    let guard = Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    guard.assert_local_folder(root)?;
    create_owner_only_dir_all(&root.join("locks")).map_err(ioerr)?;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root)?;
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![])?;
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    ));
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    new_service(
        state,
        guard,
        ServiceOptions {
            data_dir: root.clone(),
            verify_root: None,
            verify_sandbox: None,
            lock_stale_ms: default_lock_stale_ms(),
            lock_timeout_ms: default_lock_timeout_ms(),
            lock_heartbeat_ms: default_lock_heartbeat_ms(),
        },
        process,
        Arc::new(wefton_process::clock::NativeClock),
    )
}

// gitrepo-reviewed: write_evidence
fn write_evidence(context: &GlobalContext) -> Result<(), WeftonError> {
    use std::process::Command;
    let err = |e: String| WeftonError {
        code: ErrorCode::IoError,
        message: e,
        details: Default::default(),
    };
    let ioerr = |e: std::io::Error| err(e.to_string());
    use std::path::Path;
    use wefton_state_ports::filesystem::publish_setup;
    const MAX_BYTES: usize = 1024 * 1024;
    let root = crate::context_command::boundary_for(&context.data_dir)?;
    let config: serde_json::Value =
        serde_json::from_slice(&root.read_bounded(Path::new("sandbox.json"), MAX_BYTES)?)
            .map_err(|e| err(e.to_string()))?;
    let backend = config["runtime"]
        .as_str()
        .ok_or_else(|| err("sandbox runtime missing".into()))?;
    let binary = std::path::PathBuf::from(
        config["executable"]
            .as_str()
            .ok_or_else(|| err("sandbox executable missing".into()))?,
    );
    let output = wefton_foundation::spawn_gate::exclusive(|| {
        Command::new(&binary)
            .arg("--version")
            // Match the former output helper: close stdin and capture stdout and stderr, overriding configured stdio.
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
    })
    .map_err(ioerr)?;
    if !output.status.success() {
        return Err(err("backend version failed".into()));
    }
    let principal = wefton_foundation::spawn_gate::exclusive(|| {
        Command::new("id")
            .arg("-u")
            // Match the former output helper: close stdin and capture stdout and stderr, overriding configured stdio.
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
    })
    .map_err(ioerr)?;
    if !principal.status.success() {
        return Err(err("principal lookup failed".into()));
    }
    let workspace = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(ioerr)?;
    // The person's own setup folder, before any project record exists.
    let whose = wefton_foundation::git_repo::GitRepo::person_argument(&workspace);
    let git = |args: &[&str]| {
        wefton_foundation::spawn_gate::exclusive(|| {
            wefton_process::worktree_git::git_output_with_env(
                &workspace,
                ["-c", "maintenance.auto=false", "-c", "gc.auto=0"]
                    .into_iter()
                    .chain(args.iter().copied()),
                &[("LC_ALL", "C")],
                &whose,
            )
        })
    };
    // A git that cannot be read never stops the setup: the setup goes on without the
    // project's git facts, says so in one sentence, and `wefton doctor` finds the sentence again
    // in the evidence below.
    let unreadable = |cause: String| {
        let sentence = git_unreadable_sentence(&workspace, &cause);
        wefton_foundation::eprintln_clean!("{sentence}");
        serde_json::json!({"git": false, "git_unreadable": sentence})
    };
    let metadata = match git(&["rev-parse", "--is-inside-work-tree"]) {
        // A repository without any commit has no metadata to record yet: set up as
        // outside a repository; `project open` asks for the first commit.
        Ok(o)
            if o.status.success()
                && o.stdout.starts_with(b"true")
                && git(&["rev-parse", "--verify", "--quiet", "HEAD"])
                    .is_ok_and(|head| head.status.success()) =>
        {
            let get = |args: &[&str]| -> Result<String, String> {
                let o = git(args).map_err(|error| error.to_string())?;
                if !o.status.success() {
                    let mut cause = format!("git {}{}", args.join(" "), git_stderr_hint(&o.stderr));
                    if let Some(remedy) = alternate_store_remedy(&o.stderr, &workspace) {
                        cause.push_str("; ");
                        cause.push_str(&remedy);
                    }
                    return Err(cause);
                }
                Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
            };
            let facts: Result<(String, String, String, String, bool), String> = (|| {
                let top = std::path::PathBuf::from(get(&["rev-parse", "--show-toplevel"])?);
                let common = std::path::PathBuf::from(get(&[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-common-dir",
                ])?);
                let top = top.canonicalize().map_err(|error| error.to_string())?;
                let common = common.canonicalize().map_err(|error| error.to_string())?;
                let top = top
                    .to_str()
                    .ok_or_else(|| "non-UTF-8 repository path".to_string())?
                    .to_owned();
                let common = common
                    .to_str()
                    .ok_or_else(|| "non-UTF-8 git common directory".to_string())?
                    .to_owned();
                let head = get(&["rev-parse", "HEAD"])?;
                let branch = get(&["rev-parse", "--abbrev-ref", "HEAD"])?;
                let clean = get(&["status", "--porcelain"])?.is_empty();
                Ok((top, common, head, branch, clean))
            })();
            match facts {
                Ok((top, common, head, branch, clean)) => {
                    let identity = git_identity(&top, &common, &head, &branch);
                    serde_json::json!({"git": true, "head": head, "branch": branch,
                        "clean": clean,
                        "toplevel": top, "common_dir": common, "identity_sha256": identity})
                }
                Err(cause) => unreadable(cause),
            }
        }
        // Inside a repository that has no commit yet.
        Ok(o) if o.status.success() && o.stdout.starts_with(b"true") => {
            serde_json::json!({"git": false})
        }
        Ok(o)
            if o.status.code() == Some(128)
                && o.stderr.starts_with(b"fatal: not a git repository") =>
        {
            let ceilings: Vec<_> = std::env::var_os("GIT_CEILING_DIRECTORIES")
                .into_iter()
                .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
                .filter(|path| path.is_absolute())
                .filter_map(|path| path.canonicalize().ok())
                .collect();
            let mut mismatch = false;
            for ancestor in workspace.ancestors() {
                if ancestor != workspace && ceilings.iter().any(|ceiling| ceiling == ancestor) {
                    break;
                }
                match std::fs::symlink_metadata(ancestor.join(".git")) {
                    Ok(_) => {
                        mismatch = true;
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(ioerr(e)),
                }
            }
            if mismatch {
                unreadable(
                    "git says this is not a repository but a .git stands above it".to_string(),
                )
            } else {
                serde_json::json!({"git": false})
            }
        }
        Ok(output) => {
            let mut cause = format!(
                "git rev-parse --is-inside-work-tree answered exit {}{}",
                output.status.code().unwrap_or(-1),
                git_stderr_hint(&output.stderr)
            );
            if let Some(remedy) = alternate_store_remedy(&output.stderr, &workspace) {
                cause.push_str("; ");
                cause.push_str(&remedy);
            }
            unreadable(cause)
        }
        Err(error) => unreadable(error.to_string()),
    };
    if !config["write"].is_array() || !config["read_only"].is_array() {
        return Err(err("sandbox roots missing".into()));
    }
    let values = [
        (
            "authority.json",
            serde_json::json!({"backend": if backend == "bubblewrap" { "bwrap" } else { backend }, "binary": binary, "version": String::from_utf8_lossy(&output.stdout).trim(), "principal": String::from_utf8_lossy(&principal.stdout).trim()}),
        ),
        (
            "approved-roots.json",
            serde_json::json!({"write": config.get("write"), "read_only": config.get("read_only")}),
        ),
        ("git-metadata.json", metadata),
    ];
    let dir = context.data_dir.join("sandbox");
    create_owner_only_dir_all(&dir).map_err(ioerr)?;
    let boundary = crate::context_command::boundary_for(&dir)?;
    for (name, value) in values {
        let bytes = serde_json::to_vec_pretty(&value).map_err(|e| err(e.to_string()))?;
        let relative = Path::new(name);
        let Some(identity) = boundary.stat(relative)? else {
            let mut dest = boundary.new_child_destination(relative)?;
            publish_setup(boundary.as_ref(), Path::new(""), &bytes, dest.as_mut())?;
            continue;
        };
        let target = dir.join(name);
        if identity.kind != wefton_state_ports::filesystem::EntryKind::File {
            return Err(err(format!("invalid evidence: {}", target.display())));
        }
        let mut dest = boundary.acquire_owned(relative, &identity, "setup-evidence")?;
        #[cfg(unix)]
        let previous = {
            use std::io::Read;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&target)
                .map_err(ioerr)?;
            let (actual, links) = wefton_host_state::fs_identity::identity_of(&file)?;
            if links != 1
                || actual != identity
                || file.metadata().map_err(ioerr)?.permissions().mode() & 0o777 != 0o600
            {
                return Err(err(format!(
                    "insecure evidence permissions: {}",
                    target.display()
                )));
            }
            let mut previous = Vec::new();
            file.take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut previous)
                .map_err(ioerr)?;
            previous
        };
        #[cfg(not(unix))]
        let previous = dest.read_bounded(MAX_BYTES)?;
        if previous == bytes {
            continue;
        }
        // Only mutable records of the kind setup writes can be refreshed.
        let known = serde_json::from_slice::<serde_json::Value>(&previous)
            .ok()
            .is_some_and(|old| match name {
                "git-metadata.json" => old.get("git").is_some_and(serde_json::Value::is_boolean),
                "approved-roots.json" => old["write"].is_array() && old["read_only"].is_array(),
                _ => false,
            });
        if !known || previous.len() > MAX_BYTES {
            return Err(err(format!(
                "existing evidence differs: {}",
                target.display()
            )));
        }
        publish_setup(boundary.as_ref(), Path::new(""), &bytes, dest.as_mut())?;
    }
    Ok(())
}

/// The first line of git's stderr, flattened and shortened, for the unreadable sentence.
fn git_stderr_hint(stderr: &[u8]) -> String {
    let line: String = String::from_utf8_lossy(stderr)
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if line.is_empty() {
        String::new()
    } else {
        format!(": {line}")
    }
}

/// One sentence saying the setup goes on without the project's git facts: the path and what
/// helps. One line, so it survives the evidence JSON and the doctor report as written.
fn git_unreadable_sentence(workspace: &std::path::Path, cause: &str) -> String {
    let cause: String = cause
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(600)
        .collect();
    format!(
        "setup continues without the project git facts for {}: {}; restore or move the named folder and rerun setup (wefton doctor shows this again) / {} 的專案 git 資料無法讀取，設定繼續但不含這些資料：{}；請還原或移動所指的資料夾後重新執行 setup（wefton doctor 會再次顯示）",
        workspace.display(),
        cause,
        workspace.display(),
        cause
    )
}

#[cfg(unix)]
fn validate_read_only_root(path: &std::path::Path) -> Result<(), WeftonError> {
    use std::os::unix::fs::MetadataExt;
    let err = |message: String| WeftonError {
        code: ErrorCode::IoError,
        message,
        details: Default::default(),
    };
    let metadata = std::fs::metadata(path).map_err(|e| err(e.to_string()))?;
    if !metadata.is_dir() || metadata.uid() != 0 {
        return Err(untrusted_root_error(path, metadata.uid(), metadata.mode()));
    }
    if read_only_mode_is_safe(metadata.mode()) {
        Ok(())
    } else {
        Err(err(format!("writable read-only root: {}", path.display())))
    }
}

#[cfg(any(unix, test))]
fn untrusted_root_error(path: &std::path::Path, uid: u32, mode: u32) -> WeftonError {
    use wefton_cli::cli_output::Language;
    use wefton_cli::ui_text::pick_lang;
    let en = "untrusted read-only root";
    let zh = "不信任的唯讀根目錄";
    let mut message = format!(
        "{}: {} (uid={}, mode={:o}) / {}: {} (uid={}, mode={:o})",
        pick_lang(Language::En, en, zh),
        path.display(),
        uid,
        mode & 0o7777,
        pick_lang(Language::ZhTw, en, zh),
        path.display(),
        uid,
        mode & 0o7777
    );
    if uid == 65534 {
        let en = "this looks like a user-namespace container where host files appear as nobody; run wefton on the host, or in a container where /usr is owned by root";
        let zh = "這看起來是使用者命名空間容器，主機檔案顯示為 nobody；請在主機上執行 wefton，或在 /usr 由 root 擁有的容器中執行";
        message.push_str(&format!(
            "; {} / {}",
            pick_lang(Language::En, en, zh),
            pick_lang(Language::ZhTw, en, zh)
        ));
    }
    WeftonError {
        code: ErrorCode::IoError,
        message,
        details: Default::default(),
    }
}

#[cfg(unix)]
fn read_only_mode_is_safe(mode: u32) -> bool {
    mode & 0o022 == 0
}

#[cfg(not(unix))]
fn validate_read_only_root(_path: &std::path::Path) -> Result<(), WeftonError> {
    Err(WeftonError {
        code: ErrorCode::IoError,
        message: "read-only roots require Unix".into(),
        details: Default::default(),
    })
}

#[cfg(test)]
mod message_tests {
    #[test]
    fn data_dir_does_not_consume_the_next_option() {
        let dir = tempfile::tempdir().unwrap();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: dir.path().join("data"),
            data_source: "flag".into(),
            actor: Some("agent:test".into()),
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let argv = ["sandbox", "init", "--data-dir", "--actor"].map(str::to_owned);
        let result = super::run(&argv, &context, &mut Vec::new()).unwrap();
        assert_eq!(result, wefton_cli::cli_output::ExitCode::UsageError);
        assert!(!context.data_dir.exists());
    }

    #[test]
    fn offline_notice_only_for_a_none_network_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("sandbox.json");
        std::fs::write(&config, r#"{"kind":"container","network":"none"}"#).unwrap();
        assert!(super::sandbox_network_is_none(&config));
        std::fs::write(&config, r#"{"kind":"container","network":"full"}"#).unwrap();
        assert!(!super::sandbox_network_is_none(&config));
        assert!(!super::sandbox_network_is_none(
            &dir.path().join("missing.json")
        ));
        let notice = wefton_contracts::platform_policy_records::NetworkMode::NONE_MEANS_OFFLINE;
        assert!(notice.contains("fully offline") && notice.contains("完全離線"));
        assert!(!notice.contains('\n'));
    }

    #[test]
    fn untrusted_root_message_explains_namespace_and_generic_owners() {
        let path = std::path::Path::new("/usr");
        let error = super::untrusted_root_error(path, 65534, 0o40755);
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::IoError
        );
        assert!(!error.details.contains_key("reason"));
        let message = error.message;
        for text in [
            "/usr (uid=65534, mode=755)",
            "user-namespace container",
            "nobody",
            "run wefton on the host",
            "container where /usr is owned by root",
            "使用者命名空間容器",
            "主機上執行 wefton",
            "由 root 擁有",
        ] {
            assert!(message.contains(text), "missing {text}: {message}");
        }
        let generic = super::untrusted_root_error(path, 1234, 0o40755).message;
        assert!(generic.contains("/usr (uid=1234, mode=755)"));
        assert!(generic.contains("不信任的唯讀根目錄"));
        assert!(!generic.contains("user-namespace"));
        assert!(!generic.contains("使用者命名空間"));
    }
}

#[cfg(all(test, unix))]
mod evidence_tests {
    #[test]
    fn mode_check_does_not_depend_on_effective_uid() {
        assert!(super::read_only_mode_is_safe(0o755));
        assert!(super::read_only_mode_is_safe(0o700));
        assert!(!super::read_only_mode_is_safe(0o775));
        assert!(!super::read_only_mode_is_safe(0o757));
    }

    #[test]
    fn git_identity_binds_each_field_and_field_boundaries() {
        let original =
            wefton_isolation::iso_init::git_identity("/repo", "/repo/.git", "123", "main");
        assert_eq!(original.len(), 64);
        assert_ne!(
            original,
            wefton_isolation::iso_init::git_identity("/other", "/repo/.git", "123", "main")
        );
        assert_ne!(
            original,
            wefton_isolation::iso_init::git_identity("/repo", "/other", "123", "main")
        );
        assert_ne!(
            original,
            wefton_isolation::iso_init::git_identity("/repo", "/repo/.git", "456", "main")
        );
        assert_ne!(
            original,
            wefton_isolation::iso_init::git_identity("/repo", "/repo/.git", "123", "other")
        );
        assert_ne!(
            wefton_isolation::iso_init::git_identity("ab", "c", "d", "e"),
            wefton_isolation::iso_init::git_identity("a", "bc", "d", "e")
        );
    }

    #[test]
    fn rejects_writable_root() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(super::validate_read_only_root(dir.path()).is_err());
    }

    #[test]
    fn record_if_missing_writes_once_and_never_clobbers() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::record_if_missing(dir.path()));
        let recorded = std::fs::read(dir.path().join("sandbox.json")).unwrap();
        assert!(super::record_if_missing(dir.path()));
        assert_eq!(
            std::fs::read(dir.path().join("sandbox.json")).unwrap(),
            recorded
        );
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("sandbox.json"), b"sentinel").unwrap();
        assert!(super::record_if_missing(other.path()));
        assert_eq!(
            std::fs::read(other.path().join("sandbox.json")).unwrap(),
            b"sentinel"
        );
    }

    #[test]
    fn initialize_as_the_model_asks_the_person_with_the_command() {
        let root = tempfile::tempdir().unwrap();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: root.path().to_path_buf(),
            data_source: String::new(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".to_string(),
        };
        let mut sink = Vec::new();
        let error = super::initialize(&context, Some("model:atlas"), &mut sink).unwrap_err();
        assert!(
            error.message.contains("must be human:<name>"),
            "{}",
            error.message
        );
    }
}
