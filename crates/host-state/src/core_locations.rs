/// The person's sign-in folder variables from the environment of the
/// process that calls it (daemon or command). Lives here, not beside
/// [`PersonVars`](wefton_execution_ports::person_login::PersonVars): the
/// ports layer must not read the process environment itself.
pub fn person_vars_from_process() -> wefton_execution_ports::person_login::PersonVars {
    // `vars_os`: `vars` panics when ANY value is not text, and the
    // ambient environment is not ours to judge (a non-text value must
    // not crash `project open`). Entries that are not text are skipped:
    // a sign-in path the program cannot spell is one it cannot bind.
    let map: std::collections::BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    wefton_execution_ports::person_login::PersonVars::from_map(&map)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationSource {
    Flag,
    Environment,
    Pointer,
    DataFolder,
    Default,
}

pub fn pointer_file() -> std::path::PathBuf {
    user_config_dir().join("wefton").join("config.json")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerRecord {
    pub data_dir: std::path::PathBuf,
    pub sandbox: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLocation {
    pub path: std::path::PathBuf,
    pub source: crate::core_locations::LocationSource,
}

pub fn read_pointer()
-> Result<Option<crate::core_locations::PointerRecord>, wefton_foundation::core_error::WeftonError>
{
    let file = pointer_file();
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(broken_pointer(
                &file,
                &format!("it cannot be read ({error})"),
                &format!("無法讀取（{error}）"),
            ));
        }
    };
    let value = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| {
        let (line, column) = (error.line(), error.column());
        broken_pointer(
            &file,
            &format!("it is not valid JSON (line {line}, column {column})"),
            &format!("不是有效的 JSON（第 {line} 行第 {column} 欄）"),
        )
    })?;
    let path = |name: &str| {
        value
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let Some(data_dir) = path("dataDir") else {
        return Err(broken_pointer(
            &file,
            "dataDir is missing or is not a full path",
            "缺少 dataDir，或它不是完整路徑",
        ));
    };
    Ok(Some(PointerRecord {
        data_dir,
        sandbox: path("sandbox"),
    }))
}

fn broken_pointer(
    file: &std::path::Path,
    what: &str,
    what_zh: &str,
) -> wefton_foundation::core_error::WeftonError {
    let file = file.display();
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: format!(
            "the file that names the data folder, {file}, cannot be used: {what}. Fix or delete it, or write it again with `wefton setup --data-dir <your data folder>`. / 指定資料夾位置的檔案 {file} 無法使用：{what_zh}。請修正或刪除它，或用 `wefton setup --data-dir <資料夾>` 重新寫入。"
        ),
        details: [(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String("pointer_file_broken".to_owned()),
        )]
        .into(),
    }
}

pub fn write_pointer(
    record: &crate::core_locations::PointerRecord,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    let path = pointer_file();
    crate::setup_store::write_recorded_sandbox(&path, record)?;
    Ok(path)
}

pub fn default_data_dir() -> std::path::PathBuf {
    if cfg!(windows) {
        env_path("LOCALAPPDATA")
            .unwrap_or_else(|| home().join("AppData").join("Local"))
            .join("wefton")
            .join("data")
    } else {
        xdg_path("XDG_DATA_HOME")
            .unwrap_or_else(|| home().join(".local").join("share"))
            .join("wefton")
    }
}

/// The `reason` of the refusal of a named data folder.
pub const UNSAFE_DATA_DIR: &str = "data_dir_unsafe";

pub fn resolve_data_dir(
    flag: Option<&std::path::Path>,
) -> Result<crate::core_locations::ResolvedLocation, wefton_foundation::core_error::WeftonError> {
    use LocationSource::*;
    let cwd = std::env::current_dir().map_err(|e| wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: format!("cannot resolve working directory: {e}"),
        details: std::collections::BTreeMap::new(),
    })?;
    if let Some(flag) = flag.filter(|p| !p.as_os_str().is_empty()) {
        let path = lexical_absolute(&cwd, flag);
        require_own(&path)?;
        return Ok(ResolvedLocation { path, source: Flag });
    }
    if let Some(path) = env_path("WEFTON_DATA_DIR") {
        let path = lexical_absolute(&cwd, &path);
        require_own(&path)?;
        return Ok(ResolvedLocation {
            path,
            source: Environment,
        });
    }
    if let Some(pointer) = read_pointer()? {
        require_own(&pointer.data_dir)?;
        return Ok(ResolvedLocation {
            path: pointer.data_dir,
            source: Pointer,
        });
    }
    Ok(ResolvedLocation {
        path: default_data_dir(),
        source: Default,
    })
}

/// A `.wefton-data` in the current folder or above it, when no data folder is set or
/// recorded. It is never used by itself: a cloned repository would bring its own settings,
/// approvals and allowed folders. It is only named, so the person can choose it.
/// 目前目錄或上層的 `.wefton-data` 永遠不會自動使用（複製來的儲存庫會帶入自己的設定、核准與
/// 允許目錄）；只告知位置，由使用者決定。
pub fn ignored_data_folder() -> Option<std::path::PathBuf> {
    if env_path("WEFTON_DATA_DIR").is_some() || !matches!(read_pointer(), Ok(None)) {
        return None;
    }
    std::env::current_dir()
        .ok()?
        .ancestors()
        .map(|folder| folder.join(".wefton-data"))
        .find(|path| path.symlink_metadata().is_ok())
}

/// A data folder that is named has to belong to the person naming it, and nobody else
/// may be able to write to it: it holds approvals, allowed folders and logins. A folder
/// that does not exist yet is judged by its parents and will be made by this user.
/// 命名的資料目錄必須屬於使用者本人，且他人不可寫入。
#[cfg(unix)]
fn require_own(path: &std::path::Path) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::os::unix::fs::MetadataExt;
    let user = rustix::process::geteuid().as_raw();
    if let Ok(meta) = std::fs::metadata(path) {
        require_owner(path, meta.uid(), user)?;
        if meta.mode() & 0o002 != 0 {
            return Err(unsafe_data_dir(
                path,
                "data_dir_mode",
                format!(
                    "The data folder {0} can be written by other users; make it private first. / 資料目錄 {0} 可被其他使用者寫入，請先改為私人目錄。",
                    path.display()
                ),
            ));
        }
    }
    require_safe_parents(path, user)
        .map_err(|message| unsafe_data_dir(path, "data_dir_parent", message))
}

/// Every existing folder above `path` must belong to the person or to the system, and
/// must not let the whole machine rename entries in it: otherwise another user could
/// swap the data folder between this check and its use. A sticky folder (like the
/// shared temporary folder) only lets each entry's owner rename it, so it is fine.
#[cfg(unix)]
fn require_safe_parents(path: &std::path::Path, user: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let base = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let unmapped_system = unmapped_system_uid();
    for parent in base.ancestors().skip(1) {
        let Ok(meta) = std::fs::metadata(parent) else {
            continue;
        };
        let foreign = is_foreign_owner(meta.uid(), user, unmapped_system);
        let open = meta.mode() & 0o002 != 0 && meta.mode() & 0o1000 == 0;
        if foreign || open {
            return Err(format!(
                "The folder above the data folder {0} can be changed by another user. / 資料目錄上層的目錄 {0} 可被其他使用者更動。",
                parent.display()
            ));
        }
    }
    Ok(())
}

/// A named data folder that is not used: nothing in it is read. `setup` and `doctor` turn
/// this into their report; every other command stops with it.
/// 不使用的資料目錄：其中內容一概不讀。setup 與 doctor 轉為檢查報告，其他指令直接停止。
#[cfg(unix)]
fn unsafe_data_dir(
    path: &std::path::Path,
    fault: &str,
    message: String,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::JsonValue;
    let mut error = location_error(message);
    for (name, value) in [
        ("reason", UNSAFE_DATA_DIR),
        ("fault", fault),
        ("path", &path.to_string_lossy()),
    ] {
        error
            .details
            .insert(name.to_owned(), JsonValue::String(value.to_owned()));
    }
    error
}

#[cfg(not(unix))]
fn require_own(_path: &std::path::Path) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Ok(())
}

/// In a user namespace that does not map the system's user, the system's
/// folders show as the kernel's overflow user. That number then stands for the system, not
/// for another person. `None` wherever uid 0 is mapped, or when this cannot be read.
/// 在未對應系統使用者的使用者命名空間中，系統目錄顯示為核心的溢位使用者。
#[cfg(unix)]
fn unmapped_system_uid() -> Option<u32> {
    let map = std::fs::read_to_string("/proc/self/uid_map").ok()?;
    let overflow = std::fs::read_to_string("/proc/sys/kernel/overflowuid").ok()?;
    system_stand_in(&map, overflow.trim().parse().ok()?)
}

/// A parent's owner is foreign unless it is the person, the system, or — inside a user
/// namespace that does not map the system's user — the kernel's overflow user standing in
/// for the system. The caller still refuses a foreign-or-open parent either way.
/// 父目錄擁有者若非本人、系統或溢位使用者（未對應系統使用者的命名空間內）即為外部。
/// Residual, accepted: inside such a namespace the kernel shows every unmapped owner — the
/// system and any other person alike — as the overflow user, so an other-owned parent is
/// trusted as the system there. Telling them apart from inside is impossible, and refusing
/// to run there would break the sandbox runs this exception unblocks. The data folder
/// itself must still belong to the person, and an open parent is still refused.
#[cfg(unix)]
fn is_foreign_owner(owner: u32, user: u32, unmapped_system: Option<u32>) -> bool {
    owner != user && owner != 0 && Some(owner) != unmapped_system
}

/// Each line of a uid map is `inside outside count`, `outside` being the parent namespace's
/// number. The system's user is there only when a line maps 0 to 0: a nested sandbox shows
/// `1000 0 1`, whose 0 is not the system.
#[cfg(unix)]
fn system_stand_in(uid_map: &str, overflow: u32) -> Option<u32> {
    let mut lines = 0;
    for line in uid_map.lines() {
        let mut fields = line.split_whitespace().map(str::parse::<u32>);
        let (inside, outside) = (fields.next()?.ok()?, fields.next()?.ok()?);
        if inside == 0 && outside == 0 {
            return None;
        }
        lines += 1;
    }
    (lines > 0).then_some(overflow)
}

#[cfg(unix)]
fn require_owner(
    path: &std::path::Path,
    owner: u32,
    user: u32,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if owner == user {
        return Ok(());
    }
    Err(unsafe_data_dir(
        path,
        "data_dir_owner",
        format!(
            "The data folder {0} belongs to another user. / 資料目錄 {0} 屬於其他使用者。",
            path.display()
        ),
    ))
}

pub fn resolve_sandbox(
    flag: Option<&std::path::Path>,
    data_dir: &std::path::Path,
) -> Result<
    Option<crate::core_locations::ResolvedLocation>,
    wefton_foundation::core_error::WeftonError,
> {
    use LocationSource::*;
    let cwd = std::env::current_dir().map_err(|_| {
        location_error("Cannot resolve working directory. / 無法解析工作目錄。".into())
    })?;
    if let Some(flag) = flag.filter(|p| !p.as_os_str().is_empty()) {
        let path = lexical_absolute(&cwd, flag);
        if readable_sandbox(&path) {
            return Ok(Some(ResolvedLocation { path, source: Flag }));
        }
        let name = flag.to_string_lossy();
        if !name.contains(['/', '\\']) {
            let fallback = data_dir.join(flag);
            if readable_sandbox(&fallback) {
                return Ok(Some(ResolvedLocation {
                    path: fallback,
                    source: DataFolder,
                }));
            }
        }
        return Err(location_error(format!(
            "Cannot read sandbox file: {} / 無法讀取沙箱檔案",
            flag.display()
        )));
    }
    if let Some(pointer) = read_pointer()?
        && is_recorded_sandbox(&pointer, data_dir)
        && let Some(path) = pointer.sandbox.filter(|p| p.exists())
    {
        return Ok(Some(ResolvedLocation {
            path,
            source: Pointer,
        }));
    }
    let path = data_dir.join("sandbox.json");
    Ok(path.exists().then_some(ResolvedLocation {
        path,
        source: DataFolder,
    }))
}

fn readable_sandbox(path: &std::path::Path) -> bool {
    std::fs::File::open(path)
        .and_then(|file| file.metadata())
        .is_ok_and(|meta| meta.is_file())
}

fn location_error(message: String) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message,
        details: Default::default(),
    }
}

pub fn fill_sandbox(
    sandbox: &mut Option<std::path::PathBuf>,
    project_given: bool,
    data_dir: &std::path::Path,
) -> Result<
    Option<crate::core_locations::ResolvedLocation>,
    wefton_foundation::core_error::WeftonError,
> {
    if sandbox.is_some() || project_given {
        return Ok(None);
    }
    let resolved = resolve_sandbox(None, data_dir)?;
    if let Some(found) = &resolved {
        *sandbox = Some(found.path.clone());
    }
    Ok(resolved)
}

pub fn is_recorded_sandbox(
    pointer: &crate::core_locations::PointerRecord,
    data_dir: &std::path::Path,
) -> bool {
    let Ok(cwd) = std::env::current_dir() else {
        return false;
    };
    let a = lexical_absolute(&cwd, &pointer.data_dir);
    let b = lexical_absolute(&cwd, data_dir);
    let equal = if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    };
    pointer.sandbox.is_some() && equal
}

fn env_path(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(Into::into)
}

fn xdg_path(name: &str) -> Option<std::path::PathBuf> {
    env_path(name).filter(|path| path.is_absolute())
}

fn home() -> std::path::PathBuf {
    #[allow(deprecated)]
    env_path("USERPROFILE")
        .or_else(|| env_path("HOME"))
        .or_else(std::env::home_dir)
        .unwrap_or_default()
}

fn user_config_dir() -> std::path::PathBuf {
    if cfg!(windows) {
        env_path("APPDATA").unwrap_or_else(|| home().join("AppData").join("Roaming"))
    } else {
        xdg_path("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"))
    }
}

fn lexical_absolute(cwd: &std::path::Path, path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut normalized = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod data_dir_tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn a_named_folder_of_another_user_is_refused() {
        let path = std::path::Path::new("/somewhere");
        assert!(require_owner(path, 1000, 1000).is_ok());
        assert!(require_owner(path, 1001, 1000).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn the_overflow_user_is_the_system_only_where_uid_0_is_not_mapped() {
        // The initial namespace, and a container that maps the system's user.
        assert_eq!(system_stand_in("0 0 4294967295\n", 65534), None);
        assert_eq!(system_stand_in("0 0 1\n", 65534), None);
        // A sandbox, a nested sandbox, a rootless container: no line maps 0 to 0.
        assert_eq!(
            system_stand_in("      2001          0          1\n", 65534),
            Some(65534)
        );
        assert_eq!(
            system_stand_in("      1000       1000          1\n", 65534),
            Some(65534)
        );
        assert_eq!(
            system_stand_in("0 1000 1\n1 100000 65536\n", 65534),
            Some(65534)
        );
        // Nothing readable: no exception is made.
        assert_eq!(system_stand_in("", 65534), None);
        assert_eq!(system_stand_in("garbage\n", 65534), None);
    }
    #[cfg(unix)]
    #[test]
    fn parent_owner_is_foreign_unless_person_system_or_stand_in() {
        // The person and the system are never foreign.
        assert!(!is_foreign_owner(1000, 1000, None));
        assert!(!is_foreign_owner(1000, 1000, Some(65534)));
        assert!(!is_foreign_owner(0, 1000, None));
        assert!(!is_foreign_owner(0, 1000, Some(65534)));
        // Another person is always foreign.
        assert!(is_foreign_owner(1001, 1000, None));
        assert!(is_foreign_owner(1001, 1000, Some(65534)));
        // The overflow user stands in for the system only where uid 0 is not mapped.
        assert!(is_foreign_owner(65534, 1000, None));
        assert!(!is_foreign_owner(65534, 1000, Some(65534)));
    }
    #[cfg(unix)]
    #[test]
    fn a_named_folder_others_can_write_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let open = root.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(require_own(&open).is_err());
        // The person's own group stays allowed, as do the usual private folders.
        let group = root.join("group");
        std::fs::create_dir(&group).unwrap();
        std::fs::set_permissions(&group, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(require_own(&group).is_ok());
        // A parent the whole machine can write to, without the sticky bit.
        let parent = root.join("parent");
        let child = parent.join("child");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(require_own(&child).is_err());
        // With the sticky bit (like the shared temporary folder) it is fine.
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(require_own(&child).is_ok());
        // A first start under a safe parent is fine.
        assert!(require_own(&root.join("missing").join("deeper")).is_ok());
    }
    #[test]
    fn explicit_relative_path_is_lexically_resolved() {
        let cwd = std::env::current_dir().unwrap();
        let result = resolve_data_dir(Some(std::path::Path::new("a/../chosen"))).unwrap();
        assert_eq!(result.source, LocationSource::Flag);
        assert_eq!(result.path, cwd.join("chosen"));
    }
    fn pointer_json(data: &std::path::Path) -> String {
        serde_json::json!({"dataDir": data}).to_string()
    }

    #[test]
    fn pointer_fixture_preserves_verbatim_paths() {
        let data = std::path::Path::new(r"\\?\C:\folder\recorded");
        let value: serde_json::Value = serde_json::from_str(&pointer_json(data)).unwrap();
        assert_eq!(value["dataDir"].as_str(), data.to_str());
    }

    #[cfg(not(windows))]
    #[test]
    fn precedence_and_invalid_pointer() {
        if let Ok(case) = std::env::var("WEFTON_LOCATION_TEST_CHILD") {
            let cwd = std::env::current_dir().unwrap();
            let expected = match case.as_str() {
                "flag" => (cwd.join("flag"), LocationSource::Flag),
                "env" => (cwd.join("env"), LocationSource::Environment),
                "pointer" => (cwd.join("recorded"), LocationSource::Pointer),
                "default" => (cwd.join("share/wefton"), LocationSource::Default),
                "relative-xdg" => {
                    assert_eq!(pointer_file(), cwd.join(".config/wefton/config.json"));
                    (cwd.join(".local/share/wefton"), LocationSource::Default)
                }
                "broken" => (cwd.clone(), LocationSource::Default),
                _ => panic!("unexpected case"),
            };
            let flag = (case == "flag").then_some(std::path::Path::new("flag"));
            if case == "broken" {
                let error = resolve_data_dir(flag).unwrap_err();
                assert!(error.message.contains("config.json"), "{}", error.message);
                return;
            }
            let actual = resolve_data_dir(flag).unwrap();
            assert_eq!((actual.path, actual.source), expected);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        std::fs::create_dir_all(config.join("wefton")).unwrap();
        let pointer = config.join("wefton/config.json");
        std::fs::write(&pointer, pointer_json(&temp.path().join("recorded"))).unwrap();
        std::fs::create_dir(temp.path().join(".wefton-data")).unwrap();
        let run = |case: &str, with_env: bool| {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "core_locations::data_dir_tests::precedence_and_invalid_pointer",
                ])
                .current_dir(temp.path())
                .env("WEFTON_LOCATION_TEST_CHILD", case)
                .env("XDG_CONFIG_HOME", &config)
                .env("XDG_DATA_HOME", temp.path().join("share"));
            if case == "relative-xdg" {
                command
                    .env_remove("USERPROFILE")
                    .env("HOME", temp.path())
                    .env("XDG_CONFIG_HOME", "config")
                    .env("XDG_DATA_HOME", "share");
            }
            if with_env {
                command.env("WEFTON_DATA_DIR", "env");
            } else {
                command.env_remove("WEFTON_DATA_DIR");
            }
            assert!(command.status().unwrap().success());
        };
        run("flag", true);
        run("env", true);
        run("pointer", false);
        run("relative-xdg", false);
        // The folder in the current folder is not used, whatever the record says.
        std::fs::write(&pointer, r#"{"dataDir":"relative"}"#).unwrap();
        run("broken", false);
        std::fs::remove_file(&pointer).unwrap();
        run("default", false);
    }
    /// XDGDAEMON on Windows (by reading and unit tests only): the program's
    /// own folders come from the person's variables, which the daemon and
    /// helpers inherit through the base allowlist, so both sides resolve the
    /// same data folder and pointer file. Each case runs in a child with a
    /// controlled environment.
    #[cfg(windows)]
    #[test]
    fn windows_folders_come_from_the_persons_variables() {
        if let Ok(case) = std::env::var("WEFTON_LOCATION_TEST_CHILD_WIN") {
            let local = std::env::var_os("LOCALAPPDATA").unwrap();
            let actual = resolve_data_dir(None).unwrap();
            match case.as_str() {
                "plain" => {
                    assert_eq!(actual.source, LocationSource::Default);
                    assert_eq!(
                        actual.path,
                        std::path::Path::new(&local).join("wefton").join("data")
                    );
                }
                "pointer" => {
                    assert_eq!(actual.source, LocationSource::Pointer);
                    assert!(
                        actual.path.ends_with("recorded"),
                        "unexpected pointer path: {}",
                        actual.path.display()
                    );
                }
                _ => panic!("unexpected case"),
            }
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("local");
        let roaming = temp.path().join("roaming");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(roaming.join("wefton")).unwrap();
        std::fs::write(
            roaming.join("wefton/config.json"),
            pointer_json(&roaming.join("recorded")),
        )
        .unwrap();
        let run = |case: &str, with_pointer: bool| {
            if !with_pointer {
                let _ = std::fs::remove_file(roaming.join("wefton/config.json"));
            }
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "core_locations::data_dir_tests::windows_folders_come_from_the_persons_variables",
                ])
                .current_dir(temp.path())
                .env("WEFTON_LOCATION_TEST_CHILD_WIN", case)
                .env("LOCALAPPDATA", &local)
                .env("APPDATA", &roaming)
                .env_remove("WEFTON_DATA_DIR");
            assert!(command.status().unwrap().success());
        };
        run("pointer", true);
        run("plain", false);
    }
}
