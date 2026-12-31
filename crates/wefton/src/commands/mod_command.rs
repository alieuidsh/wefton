//! `mod`: list, check, copy and choose working-style mods (Linux only).
use super::{GroupEntry, WindowsState};
#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{
    Flags, agents_of, canonical_actor, inputs_of, io_failure, usage, with_services,
};
#[cfg(target_os = "linux")]
use std::io::Write;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use wefton_cli::cli_output::ExitCode;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::GlobalContext;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(mod_command as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "mod",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("not_registered"),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn mod_command(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    match argv.get(1).map(String::as_str) {
        Some("list") => list(&argv[2..], context, out),
        Some("check") => check(&argv[2..], context, out),
        Some("copy") => copy(&argv[2..], context, out),
        Some("use") => use_mod(&argv[2..], context, out),
        _ => Err(usage(
            "usage: mod <list|check|copy|use> ... / 用法：mod <list|check|copy|use> ...",
        )),
    }
}

#[cfg(target_os = "linux")]
fn failure(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

#[cfg(target_os = "linux")]
fn json_flag(flags: &Flags) -> bool {
    flags.has("json")
}

/// The filesystem side of the mod store, wired by the composition crate.
#[cfg(target_os = "linux")]
fn mod_store() -> wefton_host_state::mod_store::FileModStore {
    wefton_host_state::mod_store::FileModStore
}

/// The time and process id a publish stages and sweeps with, as values.
#[cfg(target_os = "linux")]
fn publish_seed() -> (std::time::SystemTime, u32) {
    (std::time::SystemTime::now(), std::process::id())
}

#[cfg(target_os = "linux")]
fn encode_failure(error: impl ToString) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    }
}

#[cfg(target_os = "linux")]
fn write_line(out: &mut dyn Write, text: &str) -> Result<(), WeftonError> {
    writeln!(out, "{text}").map_err(io_failure)
}

#[cfg(target_os = "linux")]
fn write_json(out: &mut dyn Write, value: &serde_json::Value) -> Result<(), WeftonError> {
    let encoded = serde_json::to_string(value).map_err(encode_failure)?;
    write_line(out, &encoded)
}

#[cfg(target_os = "linux")]
fn list(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(argv, wefton_feature_ports::commands::flags::MOD_LIST)?;
    if !flags.words.is_empty() {
        return Err(usage(
            "usage: mod list [--project <id>] [--json] / 用法：mod list",
        ));
    }
    let json = json_flag(&flags);
    let project = flags.project(context);
    let builtin = wefton_mods::builtin::builtin()?;
    let mut installed = wefton_mods::list_installed(&mod_store(), &context.data_dir);
    if !installed.iter().any(|row| row.digest == builtin.digest) {
        installed.push(wefton_mods::store::InstalledMod {
            id: builtin.manifest.id.clone(),
            version: builtin.manifest.version.clone(),
            digest: builtin.digest.clone(),
        });
        installed.sort_by(|a, b| (&a.id, &a.digest).cmp(&(&b.id, &b.digest)));
    }
    let selected = match &project {
        Some(project) => Some(project_selection(context, project)?),
        None => None,
    };
    if json {
        let mods: Vec<serde_json::Value> = installed
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.id,
                    "version": row.version,
                    "digest": row.digest,
                    "digestShort": wefton_mods::short_digest(&row.digest),
                    "selected": selected.as_ref().is_some_and(|s| s.digest == row.digest),
                })
            })
            .collect();
        let value = serde_json::json!({
            "project": project,
            "selected": selected.as_ref().map(|s| serde_json::json!({
                "id": s.id,
                "version": s.version,
                "digest": s.digest,
                "digestShort": wefton_mods::short_digest(&s.digest),
            })),
            "mods": mods,
        });
        write_json(out, &value)?;
        return Ok(ExitCode::Success);
    }
    match (&project, &selected) {
        (Some(project), Some(selected)) => write_line(
            out,
            &format!(
                "project {project}: mod {0} {1} digest {2} / 專案 {project}：mod {0} {1} 摘要 {2}",
                selected.id,
                selected.version,
                wefton_mods::short_digest(&selected.digest)
            ),
        )?,
        (Some(project), None) => write_line(
            out,
            &format!("project {project}: no mod chosen / 專案 {project}：尚未選擇 mod"),
        )?,
        (None, _) => write_line(
            out,
            "installed mods (no project given): / 已安裝的 mod（未指定專案）：",
        )?,
    }
    for row in &installed {
        let mark = selected.as_ref().is_some_and(|s| s.digest == row.digest);
        write_line(
            out,
            &format!(
                "  {} {} digest {}{}",
                row.id,
                row.version,
                wefton_mods::short_digest(&row.digest),
                if mark { " [selected / 已選用]" } else { "" }
            ),
        )?;
    }
    Ok(ExitCode::Success)
}

/// The project's chosen mod: the stored snapshot, or the built-in default.
#[cfg(target_os = "linux")]
fn project_selection(
    context: &GlobalContext,
    project: &str,
) -> Result<wefton_mods::ModSelection, WeftonError> {
    with_services(context, Some(project), |_set, handles| {
        use wefton_feature_ports::projects::ProjectService;
        let record = handles
            .get_project(project)
            .map_err(|_| failure("mod_project_missing", "Project not found", "找不到專案"))?;
        if let JsonValue::Object(policy) = &record.policy
            && let Some(selection) = policy
                .get("mod")
                .and_then(wefton_mods::ModSelection::from_json)
        {
            return Ok(selection);
        }
        Ok(wefton_mods::builtin::builtin()?.selection())
    })
}

/// Check the same assembled documents the launcher will see, including
/// reviewer limits and core rules. A task pins its mod and cannot switch
/// away from a bad role when the runner first needs it.
#[cfg(target_os = "linux")]
fn check_roles(loaded: &wefton_mods::LoadedMod) -> Result<(), WeftonError> {
    let texts = loaded.clone().into_effective_texts();
    for role in wefton_mods::model::ROLES {
        let file = format!("roles/{role}.md");
        let prompt = wefton_session_rules::role_prompts::prompt_for(&texts, role)
            .expect("a checked mod supplies every role");
        wefton_session_rules::l1_rules::resolve_launch_l1(prompt, &file, "", "brief").map_err(
            |mut error| {
                error.message = format!("{file}: {}", error.message);
                error.details.insert("file".into(), JsonValue::String(file));
                error
            },
        )?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let _ = context;
    let flags = Flags::parse_declared(argv, wefton_feature_ports::commands::flags::MOD_CHECK)?;
    if flags.words.len() != 1 {
        return Err(usage(
            "usage: mod check <folder> [--json] / 用法：mod check <資料夾>",
        ));
    }
    let folder = crate::context_defaults::translate_cli_path(&flags.words[0])?;
    let loaded = wefton_mods::load_dir(&mod_store(), Path::new(&folder))?;
    check_roles(&loaded)?;
    if json_flag(&flags) {
        let value = serde_json::json!({
            "ok": true,
            "id": loaded.manifest.id,
            "version": loaded.manifest.version,
            "digest": loaded.digest,
            "digestShort": wefton_mods::short_digest(&loaded.digest),
            "reviewMode": loaded.manifest.review.mode,
            "maxReworkRounds": loaded.manifest.review.max_rework_rounds,
        });
        write_json(out, &value)?;
        return Ok(ExitCode::Success);
    }
    write_line(
        out,
        &format!(
            "mod ok / mod 檢查通過: id={} version={} digest={} review.mode={} max_rework_rounds={}",
            loaded.manifest.id,
            loaded.manifest.version,
            wefton_mods::short_digest(&loaded.digest),
            loaded.manifest.review.mode,
            loaded.manifest.review.max_rework_rounds
        ),
    )?;
    Ok(ExitCode::Success)
}

#[cfg(target_os = "linux")]
fn copy(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let _ = context;
    let flags = Flags::parse_declared(argv, wefton_feature_ports::commands::flags::MOD_COPY)?;
    if flags.words.len() != 2 {
        return Err(usage(
            "usage: mod copy builtin <folder> [--id <id>] [--json] / 用法：mod copy builtin <資料夾>",
        ));
    }
    if flags.words[0] != "builtin" {
        return Err(failure(
            "mod_copy_source_unknown",
            "only the built-in mod can be copied",
            "只能複製內建 mod",
        ));
    }
    let dest = std::path::PathBuf::from(crate::context_defaults::translate_cli_path(
        &flags.words[1],
    )?);
    let exists = || {
        failure(
            "mod_copy_dest_exists",
            "the destination folder already exists",
            "目標資料夾已經存在",
        )
    };
    if dest.exists() {
        return Err(exists());
    }
    let id = match flags.value("id") {
        Some(id) if wefton_mods::loader::is_mod_id(id) => id.to_owned(),
        Some(id) => {
            return Err(failure(
                "mod_id_invalid",
                &format!("`{id}` must match [a-z0-9-]{{1,40}}"),
                &format!("`{id}` 必須符合 [a-z0-9-]{{1,40}}"),
            ));
        }
        None => dest
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(wefton_mods::loader::id_from_folder_name)
            .ok_or_else(|| {
                failure(
                    "mod_id_invalid",
                    "the folder name carries no usable mod id; pass --id <id>",
                    "資料夾名稱無法產生 mod id；請加 --id <id>",
                )
            })?,
    };
    if id == "builtin" {
        return Err(failure(
            "mod_id_taken",
            "the copy needs a new id, not builtin",
            "複本需要新的 id，不能是 builtin",
        ));
    }
    let builtin = wefton_mods::builtin::builtin()?;
    // Keep a failed or interrupted copy out of the requested path. A
    // concurrent creator owns its destination even if it is still empty.
    let io = || {
        failure(
            "mod_copy_io",
            "cannot write the mod copy",
            "無法寫入 mod 複本",
        )
    };
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|_| io())?;
    let stage = tempfile::Builder::new()
        .prefix(".wefton-mod-")
        .tempdir_in(parent)
        .map_err(|_| io())?;
    for folder in ["roles", "details"] {
        std::fs::create_dir(stage.path().join(folder)).map_err(|_| io())?;
    }
    for (rel, text) in &builtin.files {
        if rel != "mod.toml" {
            std::fs::write(stage.path().join(rel), text).map_err(|_| io())?;
        }
    }
    let manifest = format!(
        "format_version = 1\nid = \"{id}\"\nversion = \"0.1.0\"\nmin_wefton = \"{}\"\n[review]\nmode = \"standard\"\nmax_rework_rounds = 3\nblocks_after_first = \"serious\"\n[checks]\nrerun_failed_once = true\n",
        wefton_mods::wefton_version()
    );
    std::fs::write(stage.path().join("mod.toml"), manifest).map_err(|_| io())?;
    let loaded = wefton_mods::load_dir(&mod_store(), stage.path())?;
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        stage.path(),
        rustix::fs::CWD,
        &dest,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(|err| {
        if err == rustix::io::Errno::EXIST {
            exists()
        } else {
            io()
        }
    })?;
    let _ = stage.keep();
    if json_flag(&flags) {
        let value = serde_json::json!({
            "ok": true,
            "id": loaded.manifest.id,
            "path": dest.display().to_string(),
            "digest": loaded.digest,
            "digestShort": wefton_mods::short_digest(&loaded.digest),
        });
        write_json(out, &value)?;
        return Ok(ExitCode::Success);
    }
    write_line(
        out,
        &format!(
            "mod copied / 已複製 mod: id={} path={} digest={}",
            loaded.manifest.id,
            dest.display(),
            wefton_mods::short_digest(&loaded.digest)
        ),
    )?;
    Ok(ExitCode::Success)
}

#[cfg(target_os = "linux")]
fn resolve_target(data_dir: &Path, target: &str) -> Result<wefton_mods::LoadedMod, WeftonError> {
    // The reserved reset name cannot depend on the current checkout.
    // A local folder of that name can still be given as ./builtin.
    let store = mod_store();
    if target == "builtin" {
        let (now, pid) = publish_seed();
        return wefton_mods::ensure_builtin(&store, data_dir, now, pid);
    }
    let path = Path::new(target);
    if target.contains('/')
        || target.contains('\\')
        || std::fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    {
        let loaded = wefton_mods::load_dir(&store, path)?;
        check_roles(&loaded)?;
        let (now, pid) = publish_seed();
        wefton_mods::install(&store, data_dir, &loaded, now, pid)?;
        return Ok(loaded);
    }
    if !wefton_mods::loader::is_mod_id(target) {
        return Err(failure(
            "mod_id_invalid",
            &format!("`{target}` is neither a mod folder nor a mod id"),
            &format!("`{target}` 不是 mod 資料夾也不是 mod id"),
        ));
    }
    let matches: Vec<_> = wefton_mods::list_installed(&store, data_dir)
        .into_iter()
        .filter(|row| row.id == target)
        .collect();
    match matches.as_slice() {
        [] => Err(failure(
            "mod_unknown_id",
            &format!("no installed mod has id `{target}`"),
            &format!("沒有已安裝的 mod 叫做 `{target}`"),
        )),
        [one] => {
            let loaded = wefton_mods::load_installed(&store, data_dir, &one.digest)?;
            check_roles(&loaded)?;
            Ok(loaded)
        }
        many => Err(failure(
            "mod_id_ambiguous",
            &format!(
                "`{target}` matches {} installed copies; pass the folder instead",
                many.len()
            ),
            &format!(
                "`{target}` 符合 {} 個已安裝複本；請改用資料夾路徑",
                many.len()
            ),
        )),
    }
}

/// A mod folder the person's list names is never installed for agents:
/// its texts would serve every role. The ten file names are fixed and
/// can never be secret-shaped, and the reader refuses links, so the
/// red list on each file the install would read is the whole check.
#[cfg(target_os = "linux")]
pub(crate) fn mod_folder_not_protected(data_dir: &Path, folder: &Path) -> Result<(), WeftonError> {
    // Judged on the resolved path: a relative spelling or a linked
    // parent must not hide a listed folder.
    let engine = wefton_code_index::exclusions::ExclusionEngine::compile(
        &wefton_code_index::exclusions::ExclusionConfig {
            data_dir: Some(data_dir.to_path_buf()),
            ..Default::default()
        },
    )?;
    let resolved = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    let mut targets = vec![resolved.clone()];
    for name in wefton_mods::model::mod_files() {
        let file = resolved.join(&name);
        if file.is_file() {
            targets.push(file);
        }
    }
    for file in targets {
        let listed = engine.is_protected_abs(&file);
        if listed {
            return Err(failure(
                "mod_folder_protected",
                &format!(
                    "'{}' is on the protected list; move the mod to another folder and use that",
                    folder.display()
                ),
                &format!(
                    "「{}」在保護清單內；請把 mod 移到別的資料夾再使用",
                    folder.display()
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn use_mod(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(argv, wefton_feature_ports::commands::flags::MOD_USE)?;
    if flags.words.len() != 1 {
        return Err(usage(
            "usage: mod use <folder-or-id> [--project <id>] [--actor <actor>] [--json] / 用法：mod use <資料夾或id>",
        ));
    }
    let project = flags.project_required(context)?;
    let actor = flags.actor(context)?;
    if !context.data_dir.is_dir() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    // Step 1 checks without writing; step 2 publishes the copy atomically;
    // step 3 is one atomic record update. A stop lands on the old choice or
    // the new one, nothing between.
    let target = crate::context_defaults::translate_cli_path(&flags.words[0])?;
    let loaded = with_services(context, Some(&project), |set, handles| {
        use wefton_feature_ports::projects::ProjectService as _;
        let (state, execution) = inputs_of(set)?;
        let mut env = execution.child_environment.clone();
        env.retain(|key, _| !key.starts_with("GIT_"));
        let agents = agents_of(handles)?;
        // One word for one thing: the guide's seat name counts as the
        // actor, turned into the id here, before the gate and the
        // record update below see it.
        let actor = canonical_actor(agents.as_ref(), &actor, Some(&project));
        let store = wefton_projects::project_store::project_store(
            state.state.clone(),
            agents.clone(),
            execution.clock.clone(),
            execution.status_exclusion.clone(),
            (handles.clone(), handles.clone()),
            (handles.clone(), execution.backend.clone()),
            (
                execution.process.clone(),
                (
                    Arc::new(crate::app_entry::n01_project::FsPathProbe {
                        filesystem: state.filesystem.clone(),
                    }),
                    env,
                    "linux".to_owned(),
                    execution.git_run.clone(),
                ),
            ),
        );
        // Authorize and confirm the project exists before installing anything into data/mods.
        if !wefton_projects::project_gate::leader_or_human(&store, &actor, Some(&project), None) {
            let holder = agents.current_leader(&project).ok().flatten();
            return Err(wefton_policy_rules::lead::leader_required(
                "project mod set",
                Some(&project),
                holder.as_deref(),
            ));
        }
        handles.get_project(&project)?;
        {
            let folder = std::path::Path::new(&target);
            if folder.is_dir() {
                mod_folder_not_protected(&context.data_dir, folder)?;
            }
        }
        let loaded = resolve_target(&context.data_dir, &target)?;
        let selection = loaded.selection().to_json();
        wefton_projects::project_store::set_project_mod(&store, &actor, &project, &selection)?;
        Ok::<wefton_mods::LoadedMod, WeftonError>(loaded)
    })?;
    if json_flag(&flags) {
        let value = serde_json::json!({
            "ok": true,
            "project": project,
            "id": loaded.manifest.id,
            "version": loaded.manifest.version,
            "digest": loaded.digest,
            "digestShort": wefton_mods::short_digest(&loaded.digest),
        });
        write_json(out, &value)?;
        return Ok(ExitCode::Success);
    }
    write_line(
        out,
        &format!(
            "project {project}: now uses mod {0} {1} digest {2} / 專案 {project}：現在使用 mod {0} {1} 摘要 {2}",
            loaded.manifest.id,
            loaded.manifest.version,
            wefton_mods::short_digest(&loaded.digest)
        ),
    )?;
    Ok(ExitCode::Success)
}
