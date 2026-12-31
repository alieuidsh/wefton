use std::path::Path;

use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::filesystem::FilesystemPort;

use super::install_stage::{complete_staged, json_string, parse_json, plan_update, verify_staged};
use super::{
    Dir, EXCLUDED, InstallPhase, InstallProgress, MARKER, POINTER, Res, STAGE_PREFIX, STATE,
    STATE_PREV, UpdateExit, UpdatePlanKind, VERSIONS, active_of, check_bookkeeping, emit, fail,
    open, read_version, valid_payload_name,
};

pub(super) fn switch_active(
    install_dir: &std::path::Path,
    candidate_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if candidate_dir.parent() != Some(install_dir.join(VERSIONS).as_path()) {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Refused: invalid candidate folder",
        ));
    }
    let name = candidate_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let candidate = open(fs, candidate_dir)?.ok_or_else(|| {
        fail(
            ErrorCode::Forbidden,
            format!(
                "Refused: the version folder is missing: {}",
                candidate_dir.display()
            ),
        )
    })?;
    let state = read_state(&candidate)?.filter(|s| s.verified);
    let verified = match &state {
        Some(s) => read_version(&candidate, "package.json", "candidate")? == s.candidate,
        None => false,
    };
    if !verified {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Refused: candidate is not verified",
        ));
    }
    let inst = open(fs, install_dir)?.ok_or_else(|| {
        fail(
            ErrorCode::NotFound,
            "Refused: the installation folder is missing",
        )
    })?;
    let current = active_of(install_dir, &inst)?
        .filter(|a| !a.legacy)
        .and_then(|a| a.record);
    if current != state.and_then(|s| s.previous) {
        return Err(fail(
            ErrorCode::IntegrityFailure,
            "Refused: active version changed",
        ));
    }
    inst.put(POINTER, format!("{name}\n").as_bytes())
}

pub(super) fn rollback_active(
    install_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(inst) = open(fs, install_dir)? else {
        return Ok(());
    };
    for name in inst.list("")? {
        if name.starts_with(STAGE_PREFIX) && inst.is_dir(&format!("{name}/old"))? {
            return restore_recovery(&inst, &name);
        }
    }
    let Some(active) = active_of(install_dir, &inst)? else {
        return Ok(());
    };
    if active.legacy {
        return Ok(());
    }
    let active_dir = open(fs, &active.path)?.ok_or_else(|| {
        fail(
            ErrorCode::Forbidden,
            "Refused: the active version folder is missing",
        )
    })?;
    match read_state(&active_dir)? {
        Some(state) if state.candidate == active.version => inst.put(
            POINTER,
            format!("{}\n", state.previous.unwrap_or_else(|| ".".to_string())).as_bytes(),
        ),
        _ => Err(fail(
            ErrorCode::InvalidInput,
            "Refused: update record does not match active version",
        )),
    }
}

fn restore_recovery(inst: &Dir, folder: &str) -> Res<()> {
    let mut files = Vec::new();
    let mut dirs = vec![folder.to_string()];
    let mut stack = vec![folder.to_string()];
    while let Some(dir) = stack.pop() {
        for name in inst.list(&dir)? {
            let child = format!("{dir}/{name}");
            if inst.is_dir(&child)? {
                dirs.push(child.clone());
                stack.push(child);
            } else {
                files.push(child);
            }
        }
    }
    for old_path in files
        .iter()
        .filter(|f| f.starts_with(&format!("{folder}/old/")))
    {
        let rel = &old_path[folder.len() + "/old/".len()..];
        let installed = inst.read(&format!("{folder}/new/{rel}"))?;
        if inst.stat(rel)?.is_none() || inst.read(rel)? != installed {
            return Err(fail(
                ErrorCode::IntegrityFailure,
                format!(
                    "Installation changed: {rel}. Original program files remain in {}.",
                    inst.path(&format!("{folder}/old"))
                ),
            ));
        }
    }
    for old_path in files
        .iter()
        .filter(|f| f.starts_with(&format!("{folder}/old/")))
    {
        let rel = &old_path[folder.len() + "/old/".len()..];
        inst.overwrite(rel, &inst.read(old_path)?)?;
    }
    for path in &files {
        inst.owned(path)?.remove()?;
    }
    for dir in dirs.iter().rev() {
        inst.owned(dir)?.remove()?;
    }
    Ok(())
}

struct State {
    previous: Option<String>,
    candidate: String,
    verified: bool,
}

fn parse_state(bytes: &[u8]) -> Option<State> {
    let Some(JsonValue::Object(map)) = parse_json(std::str::from_utf8(bytes).ok()?) else {
        return None;
    };
    if map.get("product") != Some(&JsonValue::String("wefton".into()))
        || map.get("schema") != Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    {
        return None;
    }
    let candidate = match map.get("candidate") {
        Some(JsonValue::String(c)) => c.clone(),
        _ => return None,
    };
    let verified = match map.get("verified") {
        Some(JsonValue::Bool(v)) => *v,
        _ => return None,
    };
    let previous = match map.get("previous") {
        Some(JsonValue::String(p)) => Some(p.clone()),
        None | Some(JsonValue::Null) => None,
        _ => return None,
    };
    Some(State {
        previous,
        candidate,
        verified,
    })
}

fn read_state(dir: &Dir) -> Res<Option<State>> {
    check_bookkeeping(dir)?;
    let current = if dir.stat(STATE)?.is_some() {
        parse_state(&dir.read(STATE)?)
    } else {
        None
    };
    if current.is_some() {
        return Ok(current);
    }
    let previous = if dir.stat(STATE_PREV)?.is_some() {
        parse_state(&dir.read(STATE_PREV)?)
    } else {
        None
    };
    if previous.is_some() {
        return Ok(previous);
    }
    if dir.stat(STATE)?.is_some() {
        return Err(fail(
            ErrorCode::InvalidInput,
            format!(
                "Refused: the update record is not recognized: {}",
                dir.path(STATE)
            ),
        ));
    }
    Ok(None)
}

fn write_state(fs: &dyn FilesystemPort, dir: &Path, state: &State) -> Res<()> {
    let d = open(fs, dir)?.ok_or_else(|| {
        fail(
            ErrorCode::IoError,
            format!("folder is missing: {}", dir.display()),
        )
    })?;
    check_bookkeeping(&d)?;
    if d.stat(STATE)?.is_some() {
        let raw = d.read(STATE)?;
        if parse_state(&raw).is_some() {
            d.put(STATE_PREV, &raw)?;
        }
    }
    let previous = state
        .previous
        .as_deref()
        .map_or("null".to_string(), json_string);
    let text = format!(
        "{{\"product\":\"wefton\",\"schema\":1,\"previous\":{previous},\"candidate\":{},\"verified\":{}}}\n",
        json_string(&state.candidate),
        state.verified
    );
    d.put(STATE, text.as_bytes())
}

fn finish_update(
    fs: &dyn FilesystemPort,
    process: &dyn ProcessPort,
    on_progress: &mut dyn FnMut(InstallProgress),
    install_dir: &Path,
    dir: &Path,
    candidate: &str,
    previous: Option<String>,
) -> Res<UpdateExit> {
    emit(on_progress, InstallPhase::Verify);
    if !verify_staged(dir, candidate, process)?.ok {
        emit(on_progress, InstallPhase::Rollback);
        return Ok(UpdateExit::RolledBack);
    }
    write_state(
        fs,
        dir,
        &State {
            previous,
            candidate: candidate.to_string(),
            verified: true,
        },
    )?;
    emit(on_progress, InstallPhase::Switch);
    switch_active(install_dir, dir, fs)?;
    Ok(UpdateExit::Ok)
}

fn inventory(fs: &dyn FilesystemPort, source: &Path) -> Res<Vec<String>> {
    let src = open(fs, source)?.ok_or_else(|| {
        fail(
            ErrorCode::NotFound,
            format!(
                "Refused: cannot read the downloaded program: {}",
                source.display()
            ),
        )
    })?;
    let mut files = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        for name in src.list(&rel)? {
            if rel.is_empty() && EXCLUDED.contains(&name.as_str()) {
                continue;
            }
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if !valid_payload_name(&child) {
                return Err(fail(
                    ErrorCode::InvalidInput,
                    format!("Refused: unsupported program filename: {child}"),
                ));
            }
            if src.is_dir(&child)? {
                stack.push(child);
            } else {
                files.push(child);
            }
        }
    }
    files.sort();
    Ok(files)
}

pub(super) fn run_staged_install(
    install_dir: &std::path::Path,
    source_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    on_progress: &mut dyn FnMut(crate::install::InstallProgress),
) -> Result<crate::install::UpdateExit, wefton_foundation::core_error::WeftonError> {
    emit(on_progress, InstallPhase::Detect);
    let plan = plan_update(install_dir, source_dir, fs)?;
    match plan.kind {
        UpdatePlanKind::Older => Ok(UpdateExit::Older),
        UpdatePlanKind::Fresh => {
            let occupied = match open(fs, install_dir)? {
                Some(existing) => {
                    existing.stat(MARKER)?.is_none() && !existing.list("")?.is_empty()
                }
                None => false,
            };
            if occupied {
                return Err(fail(
                    ErrorCode::Conflict,
                    "The destination is not a recognized wefton installation. Choose an empty folder.",
                ));
            }
            emit(on_progress, InstallPhase::Stage);
            complete_staged(source_dir, install_dir, &inventory(fs, source_dir)?, fs)?;
            emit(on_progress, InstallPhase::Verify);
            if verify_staged(install_dir, &plan.candidate, process)?.ok {
                Ok(UpdateExit::Ok)
            } else {
                emit(on_progress, InstallPhase::Rollback);
                Ok(UpdateExit::Failed)
            }
        }
        UpdatePlanKind::Same => {
            let inst = open(fs, install_dir)?.ok_or_else(|| {
                fail(
                    ErrorCode::NotFound,
                    "Refused: the installation folder is missing",
                )
            })?;
            let Some(active) = active_of(install_dir, &inst)? else {
                return Ok(UpdateExit::Same);
            };
            let active_dir = open(fs, &active.path)?.ok_or_else(|| {
                fail(
                    ErrorCode::Forbidden,
                    "Refused: the active version folder is missing",
                )
            })?;
            match read_state(&active_dir)? {
                Some(state)
                    if !state.verified && !active.legacy && state.candidate == plan.candidate =>
                {
                    let previous = state.previous;
                    let pointer = previous.clone().unwrap_or_else(|| ".".to_string());
                    inst.put(POINTER, format!("{pointer}\n").as_bytes())?;
                    finish_update(
                        fs,
                        process,
                        on_progress,
                        install_dir,
                        &active.path,
                        &plan.candidate,
                        previous,
                    )
                }
                _ => Ok(UpdateExit::Same),
            }
        }
        UpdatePlanKind::Update => {
            let dir = plan.dir.clone().ok_or_else(|| {
                fail(
                    ErrorCode::IoError,
                    "The candidate folder is missing from the plan.",
                )
            })?;
            let previous = match open(fs, install_dir)? {
                Some(inst) => active_of(install_dir, &inst)?.and_then(|a| a.record),
                None => None,
            };
            emit(on_progress, InstallPhase::Stage);
            complete_staged(source_dir, &dir, &inventory(fs, source_dir)?, fs)?;
            write_state(
                fs,
                &dir,
                &State {
                    previous: previous.clone(),
                    candidate: plan.candidate.clone(),
                    verified: false,
                },
            )?;
            finish_update(
                fs,
                process,
                on_progress,
                install_dir,
                &dir,
                &plan.candidate,
                previous,
            )
        }
    }
}
