//! Sign-in uses the admitted executable and companions in the same isolated
//! environment as discovery. An explicit import never executes the runtime.
use super::{effective_list, failure, refusal, sha256_hex};
use crate::app_entry::{
    community_login, runtime_isolated::BubblewrapRuntimeLaunch, runtime_launch,
};
use std::{
    fs,
    io::{self},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use wefton_contracts::runtime_list::community::{COMMUNITY_CONSENT, COMMUNITY_CONSENT_ZH_TW};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;
use wefton_transports::acp_manifest::{self, publication::login_guard};

#[path = "runtime_community_import.rs"]
mod import;

fn usage() -> WeftonError {
    failure(
        "usage_error",
        "Use runtime community login --runtime <id> [--import <directory>] --actor human:<name>",
        "請指定社群執行環境及人類操作者",
    )
}
fn failed() -> WeftonError {
    failure(
        "community_login_failed",
        "Community sign-in failed. Check the runtime or import a login directory",
        "社群登入失敗，請檢查執行環境或匯入登入目錄",
    )
}

pub(super) fn run(args: &[String], context: &GlobalContext) -> Result<String, WeftonError> {
    let mut runtime = None;
    let mut source = None;
    let mut actor = None;
    let mut words = args.iter().skip(2).map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "login" | "--json" | "--human" => continue,
            "--runtime" if runtime.is_none() => runtime = Some(words.next().ok_or_else(usage)?),
            "--import" if source.is_none() => {
                source = Some(Path::new(words.next().ok_or_else(usage)?))
            }
            "--actor" if actor.is_none() => actor = Some(words.next().ok_or_else(usage)?),
            "--data-dir" | "--project" => {
                words.next().ok_or_else(usage)?;
            }
            _ => return Err(usage()),
        }
    }
    let id = runtime
        .filter(|id| acp_manifest::valid_community_id(id))
        .ok_or_else(usage)?;
    let actor = actor.or(context.actor.as_deref());
    // Only a person signs in: the one person question, so an MCP or
    // channel caller cannot pass with a made-up human claim.
    if wefton_cli::person::admit_person(actor, context.data_source == "worker-cli").is_err() {
        // A claimed model identity is still refused here (only a person
        // signs in); it only gets the exact command for the person.
        if actor.is_some_and(|claimed| claimed.starts_with("model:")) {
            let login = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "runtime",
                "community",
                "login",
            ])
            .flag("runtime", id)
            .flag_raw("actor", "human:<name>");
            let login_zh = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "runtime",
                "community",
                "login",
            ])
            .flag("runtime", id)
            .flag_raw("actor", "human:<名稱>");
            return Err(failure(
                "community_login_actor_required",
                &format!("only a person can sign in: ask the person to run `{login}`"),
                &format!("只有本人可以登入：請本人執行 `{login_zh}`"),
            ));
        }
        return Err(usage());
    }
    let root = &context.data_dir;
    let preflight = |mut error: WeftonError| {
        if let Some(path) = source {
            error.message = format!("{path:?} — {}", error.message);
        }
        error
    };
    let unavailable = |en, zh| match source {
        Some(path) => import::denied(path, en, zh),
        None => failed(),
    };
    let _lock = login_guard(root)
        .map_err(|_| unavailable("Cannot lock the login store", "無法鎖定登入目錄"))?;
    let (inputs, list) = effective_list(context).map_err(preflight)?;
    let data = root
        .to_str()
        .ok_or_else(|| unavailable("Invalid data directory", "資料目錄無效"))?;
    let plan = runtime_launch::community_identity(data, &inputs, &list, id)
        .map_err(|e| preflight(refusal(e)))?;
    let relative = acp_manifest::login_relative_dir(&plan.manifest)
        .ok_or_else(|| unavailable("Runtime has no login directory", "執行環境未指定登入目錄"))?;
    if let Some(source) = source {
        let home = std::env::home_dir()
            .ok_or_else(|| unavailable("Cannot locate the home directory", "找不到家目錄"))?;
        import::copy(root, &home, id, source)?;
    } else {
        sign_in(root, &plan, &relative)?;
    }
    if context.json_output || args.iter().any(|a| a == "--json") {
        return Ok(
            serde_json::json!({"runtime_id":id,"imported":source.is_some()}).to_string() + "\n",
        );
    }
    let network = if wefton_contracts::runtime_list::community::network_confirmed(&plan.record) {
        format!("{COMMUNITY_CONSENT}\n{COMMUNITY_CONSENT_ZH_TW}")
    } else {
        "It gets no network until a person confirms it: run `wefton runtime community add` again. / 本人確認前它沒有網路：請重新執行 `wefton runtime community add`。".to_owned()
    };
    Ok(format!(
        "{id} sign-in data saved / 已儲存登入資料\n{network}\n"
    ))
}

fn sign_in(
    root: &Path,
    plan: &runtime_launch::CommunityLaunchPlan,
    relative: &str,
) -> Result<(), WeftonError> {
    let manifest = &plan.manifest;
    let scratch = tempfile::tempdir().map_err(|_| failed())?;
    let binary = Path::new(&plan.launch.binary_path);
    let snapshot = scratch.path().join("candidate");
    let stage = |source: &Path, target: &Path, hash: &str| -> Result<(), WeftonError> {
        fs::copy(source, target).map_err(|_| failed())?;
        if sha256_hex(&fs::read(target).map_err(|_| failed())?) != hash {
            return Err(failed());
        }
        fs::set_permissions(target, fs::Permissions::from_mode(0o500)).map_err(|_| failed())
    };
    stage(binary, &snapshot, &plan.record.executable_sha256)?;
    for (name, hash) in &plan.record.pinned_files {
        stage(
            &binary.with_file_name(name),
            &snapshot.with_file_name(name),
            hash,
        )?;
    }
    let store =
        wefton_host_state::community_store::ensure(root, &manifest.id).map_err(|_| failed())?;
    let install = wefton_host_state::run_locks::install_for_digest(&plan.record.executable_sha256)
        .ok_or_else(failed)?;
    // The sign-in starts the installed program, so it holds the install's
    // shared lock like a turn until the tool has ended. Busy names the
    // install and the login to run again, like every other entry.
    let _start_guard = wefton_isolation_backends::run_lease_sync::start_installed(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: root.to_path_buf(),
            runtime: manifest.id.clone(),
            install: install.clone(),
        },
    )
    .map_err(|error| match error {
        wefton_host_state::run_locks::TakeError::Busy => {
            wefton_host_state::run_locks::install_busy_sentence(
                &manifest.id,
                &install,
                wefton_host_state::run_locks::BusySide::SharedTaker,
                &wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "runtime",
                    "community",
                    "login",
                ])
                .flag("runtime", &manifest.id)
                .to_string(),
            )
        }
        _ => failed(),
    })?;
    let launcher = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), scratch.path().into());
    let env = acp_manifest::discovery_env(manifest).map_err(|_| failed())?;
    let mut sealed = launcher.community_invocation(
        &snapshot,
        &manifest.launch.pinned_files,
        &env,
        &["login".into()],
        Some((&store, relative)),
        &_start_guard,
    )?;
    let timeout = Duration::from_millis(wefton_sign_in::signin_login::login_lifetime_ms());
    if io::IsTerminal::is_terminal(&io::stdin()) && io::IsTerminal::is_terminal(&io::stderr()) {
        let end = Instant::now() + timeout;
        // The seal stays alive in `sealed` until the child is spawned; the
        // command it carries is already scope-wrapped and filter-armed.
        let mut child = sealed
            .spawn_scoped(Stdio::inherit(), Stdio::piped(), Stdio::piped())
            .map_err(|_| failed())?;
        let forward = |mut pipe: Box<dyn io::Read + Send>| {
            std::thread::spawn(move || {
                let mut writer = wefton_foundation::redact::RedactingWriter::new(io::stderr());
                let _ = io::copy(&mut pipe, &mut writer);
            })
        };
        let stdout = forward(Box::new(child.take_stdout().expect("piped stdout")));
        let stderr = forward(Box::new(child.take_stderr().expect("piped stderr")));
        let success = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        let _ = stdout.join();
        let _ = stderr.join();
        return if success { Ok(()) } else { Err(failed()) };
    }
    match BubblewrapRuntimeLaunch::run(sealed, None, timeout) {
        Ok((true, _)) => Ok(()),
        _ => Err(failed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> GlobalContext {
        GlobalContext {
            data_dir: std::path::PathBuf::from("/tmp/wefton-test-no-such-dir"),
            data_source: String::new(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".to_string(),
        }
    }

    #[test]
    fn login_as_the_model_asks_the_person_with_the_command() {
        let args: Vec<String> = [
            "runtime",
            "community",
            "login",
            "--runtime",
            "unverified.acme",
            "--actor",
            "model:atlas",
        ]
        .iter()
        .map(|word| word.to_string())
        .collect();
        let error = run(&args, &context()).unwrap_err();
        assert!(
            error.message.contains(
                "wefton runtime community login --runtime unverified.acme --actor human:<name>"
            ),
            "{}",
            error.message
        );
        assert!(!error.message.is_ascii(), "{}", error.message);
    }
}
