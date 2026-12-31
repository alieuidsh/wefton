use std::path::{Path, PathBuf};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::runtime_launch::{
    LaunchVia, ResolvedLaunch, find_on_path as find, resolve_launch as resolve,
};

const PATHEXT_UPPER: &str = ".COM;.EXE;.BAT;.CMD";
const PATHEXT_LOWER: &str = ".com;.exe;.bat;.cmd";

macro_rules! windows_host_only {
    () => {
        if !cfg!(windows) {
            return;
        }
    };
}

struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        Scratch(
            tempfile::Builder::new()
                .prefix(&format!("wefton-c5-{tag}-"))
                .tempdir()
                .expect("create scratch folder"),
        )
    }

    fn with(tag: &str, names: &[&str]) -> Scratch {
        let scratch = Scratch::new(tag);
        for name in names {
            scratch.file(name, "");
        }
        scratch
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        write_file(&self.path().join(name), text)
    }
}

fn write_file(path: &Path, text: &str) -> PathBuf {
    std::fs::write(path, text).expect("write fixture file");
    path.to_path_buf()
}

fn make_dir(dir: &Scratch, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::create_dir_all(&path).expect("create sub folder");
    path
}

fn txt(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn vars<V: AsRef<str>>(pairs: &[(&str, V)]) -> ChildEnvironment {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.as_ref().to_string()))
        .collect()
}

fn path_only(dir: &Path) -> ChildEnvironment {
    vars(&[("PATH", txt(dir))])
}

fn pathext_env(dir: &Path, pathext: &str) -> ChildEnvironment {
    vars(&[("PATH", txt(dir)), ("PATHEXT", pathext.to_string())])
}

fn win_env(dir: &Path) -> ChildEnvironment {
    pathext_env(dir, PATHEXT_UPPER)
}

fn lower_env(dir: &Path) -> ChildEnvironment {
    pathext_env(dir, PATHEXT_LOWER)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

fn plain(command: &str, args: &[&str]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: command.to_string(),
        args: strings(args),
        via: LaunchVia::Direct,
    }
}

fn exe_at(path: &Path, args: &[&str]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: txt(path),
        args: strings(args),
        via: LaunchVia::Direct,
    }
}

fn program_name(command: &str) -> Option<String> {
    Path::new(command)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
}

fn refused(result: Result<ResolvedLaunch, WeftonError>) -> (ErrorCode, Option<String>) {
    let err = result.expect_err("a shim the launcher cannot read with confidence is refused");
    let reason = match err.details.get("reason") {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    };
    (err.code, reason)
}

const NPM_NODE_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\__TARGET__\" %*\r\n";

fn install_node_shim(dir: &Path, name: &str) -> PathBuf {
    write_file(&dir.join("argv-recorder.mjs"), "");
    write_file(
        &dir.join(format!("{name}.cmd")),
        &NPM_NODE_SHIM.replace("__TARGET__", "argv-recorder.mjs"),
    )
}

fn resolve_node_shim(dir: &Scratch, args: &[String]) -> ResolvedLaunch {
    let shim = install_node_shim(dir.path(), "tool");
    write_file(&dir.path().join("node.exe"), "");
    resolve(&txt(&shim), args, &ChildEnvironment::new(), "win32").expect("the node shim resolves")
}

#[test]
fn find_on_path_cases() {
    for (name, scratch, file, query, platform) in [
        (
            "f30_find_on_path_finds_a_regular_file",
            "finds",
            "tool-x",
            "tool-x",
            "linux",
        ),
        (
            "edge_find_non_ascii_name_is_found",
            "edge-ascii-name",
            "tool-é",
            "tool-é",
            "linux",
        ),
        (
            "edge_find_non_ascii_path_entry_is_searched",
            "edge-dír",
            "tool-x",
            "tool-x",
            "linux",
        ),
        (
            "edge_platform_empty_is_posix",
            "edge-platform-empty",
            "tool-x",
            "tool-x",
            "",
        ),
        (
            "edge_platform_blank_is_posix",
            "edge-platform-blank",
            "tool-x",
            "tool-x",
            "  ",
        ),
        (
            "edge_platform_non_ascii_is_posix",
            "edge-platform-ascii",
            "tool-x",
            "tool-x",
            "winé32",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        if cfg!(windows) {
            return;
        }
        let dir = Scratch::new(scratch);
        let tool = dir.file(file, "");
        assert_eq!(
            find(query, &path_only(dir.path()), platform),
            Some(tool),
            "{name}"
        );
    }
}

#[test]
fn f30_find_on_path_searches_entries_in_order() {
    let (platform, file) = if cfg!(windows) {
        ("win32", "tool-second.exe")
    } else {
        ("linux", "tool-second")
    };
    let first = Scratch::new("order-first");
    let second = Scratch::new("order-second");
    let tool = second.file(file, "");
    let delimiter = if platform == "win32" { ";" } else { ":" };
    let path = format!("{}{delimiter}{}", txt(first.path()), txt(second.path()));
    assert_eq!(find(file, &vars(&[("PATH", path)]), platform), Some(tool));
}

#[test]
fn f30_find_on_path_missing_name_is_none() {
    let dir = Scratch::new("missing");
    assert_eq!(find("tool-missing", &path_only(dir.path()), "linux"), None);
}

#[test]
fn f30_find_on_path_directory_is_not_a_match() {
    let dir = Scratch::new("directory");
    std::fs::create_dir(dir.path().join("tool-dir")).expect("create directory fixture");
    assert_eq!(find("tool-dir", &path_only(dir.path()), "linux"), None);
}

#[test]
fn f30_find_on_path_skips_relative_entries() {
    assert!(
        Path::new("Cargo.toml").is_file(),
        "the working directory holds Cargo.toml"
    );
    assert_eq!(find("Cargo.toml", &vars(&[("PATH", ".")]), "linux"), None);
}

#[test]
fn f30_find_on_path_win32_appends_pathext() {
    let dir = Scratch::new("pathext");
    let tool = dir.file("tool-y.CMD", "");
    assert_eq!(find("tool-y", &win_env(dir.path()), "win32"), Some(tool));
}

#[test]
fn f30_find_on_path_win32_extensionless_never_shadows_cmd() {
    let dir = Scratch::with("shadow", &["tool-z"]);
    let cmd = dir.file("tool-z.CMD", "");
    assert_eq!(find("tool-z", &win_env(dir.path()), "win32"), Some(cmd));
}

#[test]
fn f30_find_on_path_win32_extensionless_alone_is_none() {
    let dir = Scratch::with("alone", &["tool-w"]);
    assert_eq!(find("tool-w", &win_env(dir.path()), "win32"), None);
}

#[test]
fn f30_find_on_path_win32_name_with_pathext_extension_matches() {
    let dir = Scratch::new("named");
    let tool = dir.file("tool-v.exe", "");
    assert_eq!(
        find("tool-v.exe", &win_env(dir.path()), "win32"),
        Some(tool)
    );
}

/// D33: an explicitly named `tool.exe` must resolve to that file, not to a
/// `tool.exe.EXE` sibling, on PATH-based and absolute lookup alike.
#[test]
fn crprocess_08_exact_exe_beats_double_extension_sibling() {
    let dir = Scratch::new("exact-exe");
    let exact = dir.file("tool.exe", "");
    dir.file("tool.exe.EXE", "");
    let env = win_env(dir.path());
    assert_eq!(find("tool.exe", &env, "win32"), Some(exact));
    let launch = resolve(
        &dir.path().join("tool.exe").to_string_lossy(),
        &[],
        &env,
        "win32",
    )
    .expect("absolute exe must resolve");
    assert_eq!(launch.via, LaunchVia::Direct);
    assert_eq!(PathBuf::from(launch.command), dir.path().join("tool.exe"));
}

#[test]
fn f30_resolve_posix_passes_command_and_args_through() {
    let launch = resolve(
        "example-cli",
        &strings(&["serve", "--x"]),
        &ChildEnvironment::new(),
        "linux",
    );
    assert_eq!(launch, Ok(plain("example-cli", &["serve", "--x"])));
}

#[test]
fn f30_resolve_posix_cmd_name_is_not_interpreted() {
    assert_eq!(
        resolve("pi.cmd", &[], &ChildEnvironment::new(), "linux"),
        Ok(plain("pi.cmd", &[]))
    );
}

#[test]
fn f30_resolve_win32_exe_on_path_runs_directly() {
    windows_host_only!();
    let dir = Scratch::new("exe-direct");
    let exe = dir.file("plain-tool.exe", "");
    let launch = resolve(
        "plain-tool",
        &strings(&["a"]),
        &win_env(dir.path()),
        "win32",
    );
    let launch = launch.expect("an exe on PATH resolves");
    assert_eq!(launch.command.to_lowercase(), txt(&exe).to_lowercase());
    assert_eq!(launch.args, strings(&["a"]));
    assert_eq!(launch.via, LaunchVia::Direct);
}

#[test]
fn f30_resolve_win32_absent_name_passes_through() {
    windows_host_only!();
    let dir = Scratch::new("absent");
    let launch = resolve(
        "absent-tool-5c1e",
        &strings(&["a"]),
        &win_env(dir.path()),
        "win32",
    );
    assert_eq!(launch, Ok(plain("absent-tool-5c1e", &["a"])));
}

#[test]
fn f30_resolve_win32_npm_node_shim_becomes_node_script() {
    windows_host_only!();
    let shim_dir = Scratch::new("npm-shim");
    let node_dir = Scratch::new("npm-node");
    let shim = install_node_shim(shim_dir.path(), "tool");
    write_file(&node_dir.path().join("node.exe"), "");
    let path = format!("{};{}", txt(shim_dir.path()), txt(node_dir.path()));
    let environment = vars(&[("PATH", path), ("PATHEXT", PATHEXT_UPPER.to_string())]);
    let launch = resolve("tool", &strings(&["--flag", "x y"]), &environment, "win32");
    let launch = launch.expect("the shim resolves");
    assert_eq!(launch.via, LaunchVia::NodeScript);
    assert_eq!(program_name(&launch.command), Some("node.exe".to_string()));
    let script = txt(&shim_dir.path().join("argv-recorder.mjs"));
    assert_eq!(
        launch.args,
        vec![script, "--flag".to_string(), "x y".to_string()]
    );
    let found = find("tool", &environment, "win32").map(|path| txt(&path).to_lowercase());
    assert_eq!(found, Some(txt(&shim).to_lowercase()));
}

#[test]
fn f30_resolve_win32_node_beside_the_shim_is_preferred() {
    windows_host_only!();
    let dir = Scratch::new("beside");
    install_node_shim(dir.path(), "tool");
    write_file(&dir.path().join("node.exe"), "");
    let environment = vars(&[("PATH", ""), ("PATHEXT", PATHEXT_UPPER)]);
    let launch = resolve(
        &txt(&dir.path().join("tool.cmd")),
        &[],
        &environment,
        "win32",
    );
    let launch = launch.expect("the shim resolves");
    assert_eq!(launch.command, txt(&dir.path().join("node.exe")));
}

#[test]
fn f30_resolve_win32_shim_naming_an_exe_runs_it_natively() {
    windows_host_only!();
    let dir = Scratch::new("native");
    let exe = write_file(&make_dir(&dir, "bin").join("x.exe"), "");
    let shim = dir.file(
        "native.cmd",
        "@ECHO off\r\n\r\n\"%dp0%\\bin\\x.exe\"   %*\r\n",
    );
    let launch = resolve(
        &txt(&shim),
        &strings(&["q"]),
        &ChildEnvironment::new(),
        "win32",
    );
    assert_eq!(
        launch,
        Ok(ResolvedLaunch {
            command: txt(&exe),
            args: strings(&["q"]),
            via: LaunchVia::NativeExe,
        })
    );
}

#[test]
fn f30_resolve_win32_shim_without_a_target_is_refused() {
    windows_host_only!();
    let dir = Scratch::new("odd");
    let shim = dir.file("odd.cmd", "@echo off\r\necho acp shim 1.0\r\n");
    assert_eq!(
        refused(resolve(
            &txt(&shim),
            &strings(&["--acp"]),
            &win_env(dir.path()),
            "win32"
        )),
        (ErrorCode::IoError, Some("shim_unresolvable".to_string()))
    );
}

#[test]
fn f30_resolve_win32_shim_with_missing_target_is_refused() {
    windows_host_only!();
    let dir = Scratch::new("gone");
    let shim = install_node_shim(dir.path(), "gone");
    std::fs::remove_file(dir.path().join("argv-recorder.mjs")).expect("remove the target fixture");
    assert_eq!(
        refused(resolve(&txt(&shim), &[], &win_env(dir.path()), "win32")),
        (ErrorCode::IoError, Some("shim_unresolvable".to_string()))
    );
}

#[test]
fn f30_resolve_win32_shim_with_two_program_lines_is_refused() {
    windows_host_only!();
    let dir = Scratch::new("twice");
    let shim = install_node_shim(dir.path(), "twice");
    let text = format!(
        "{}\r\n\"%dp0%\\argv-recorder.mjs\" %*\r\n",
        NPM_NODE_SHIM.replace("__TARGET__", "argv-recorder.mjs")
    );
    write_file(&shim, &text);
    assert_eq!(
        refused(resolve(&txt(&shim), &[], &win_env(dir.path()), "win32")),
        (ErrorCode::IoError, Some("shim_unresolvable".to_string()))
    );
}

#[test]
fn f30_resolve_win32_injection_text_argument_is_unchanged() {
    windows_host_only!();
    let texts = [
        "x\"&echo INJECTED&\"y".to_string(),
        "x^\"&echo INJECTED&^\"y".to_string(),
        "& calc".to_string(),
        "x | y".to_string(),
        "%USERNAME%".to_string(),
        "a!b".to_string(),
        "first line\nsecond line".to_string(),
        format!("long-{}", "0123456789".repeat(200)),
    ];
    for argument in &texts {
        let dir = Scratch::new("argv");
        let launch = resolve_node_shim(&dir, std::slice::from_ref(argument));
        assert_eq!(launch.via, LaunchVia::NodeScript);
        assert_eq!(
            launch.args,
            vec![txt(&dir.path().join("argv-recorder.mjs")), argument.clone()]
        );
        assert_eq!(program_name(&launch.command), Some("node.exe".to_string()));
    }
}

#[test]
fn f30_resolve_win32_redirect_text_argument_is_unchanged() {
    windows_host_only!();
    let texts = [
        "x\"&echo INJECTED>canary.txt&\"y",
        "x^\"&echo INJECTED>canary.txt&^\"y",
        "x\" & echo INJECTED>canary.txt & \"y",
    ];
    for argument in texts {
        let dir = Scratch::new("canary");
        let launch = resolve_node_shim(&dir, &[argument.to_string()]);
        assert_eq!(
            launch.args,
            vec![
                txt(&dir.path().join("argv-recorder.mjs")),
                argument.to_string()
            ]
        );
        assert_eq!(program_name(&launch.command), Some("node.exe".to_string()));
        assert!(!dir.path().join("canary.txt").exists());
    }
}

#[test]
fn f30_resolve_win32_2000_char_argument_is_whole() {
    windows_host_only!();
    let argument = "z".repeat(2000);
    let dir = Scratch::new("long");
    let launch = resolve_node_shim(&dir, std::slice::from_ref(&argument));
    assert_eq!(launch.args[1].len(), 2000);
    assert_eq!(launch.args[1], argument);
}

#[test]
fn edge_find_empty_name_is_none() {
    let dir = Scratch::with("edge-empty-name", &["tool-x"]);
    assert_eq!(find("", &path_only(dir.path()), "linux"), None);
}

#[test]
fn edge_find_whitespace_name_is_none() {
    let dir = Scratch::with("edge-blank-name", &["tool-x"]);
    assert_eq!(find("   ", &path_only(dir.path()), "linux"), None);
}

#[test]
fn edge_find_path_value_empty_is_none() {
    let _dir = Scratch::with("edge-path-empty", &["tool-x"]);
    assert_eq!(find("tool-x", &vars(&[("PATH", "")]), "linux"), None);
}

#[test]
fn edge_find_env_without_entries_is_none() {
    assert_eq!(find("tool-x", &ChildEnvironment::new(), "linux"), None);
}

#[test]
fn edge_find_path_value_blank_is_none() {
    let _dir = Scratch::with("edge-path-blank", &["tool-x"]);
    assert_eq!(find("tool-x", &vars(&[("PATH", "   ")]), "linux"), None);
}

#[test]
fn edge_find_env_without_path_key_is_none() {
    let dir = Scratch::with("edge-path-key", &["tool-x"]);
    assert_eq!(
        find("tool-x", &vars(&[("HOME", txt(dir.path()))]), "linux"),
        None
    );
}

#[test]
fn edge_find_unknown_env_keys_are_ignored() {
    if cfg!(windows) {
        return;
    }
    let dir = Scratch::new("edge-unknown-key");
    let tool = dir.file("tool-x", "");
    let environment = vars(&[("PATH", txt(dir.path())), ("WEFTON_X", "1".to_string())]);
    assert_eq!(find("tool-x", &environment, "linux"), Some(tool));
}

#[test]
fn edge_find_path_key_case_variant_is_read() {
    if cfg!(windows) {
        return;
    }
    let first = Scratch::new("edge-variant-first");
    let second = Scratch::new("edge-variant-second");
    let tool = first.file("tool-x", "");
    let mut environment = vars(&[("PATH", txt(first.path()))]);
    environment.insert("path".to_string(), txt(second.path()));
    assert_eq!(find("tool-x", &environment, "linux"), Some(tool));
}

#[test]
fn edge_pathext_empty_uses_default() {
    let dir = Scratch::new("edge-pathext-empty");
    let tool = dir.file("tool-y.CMD", "");
    assert_eq!(
        find("tool-y", &pathext_env(dir.path(), ""), "win32"),
        Some(tool)
    );
}

#[test]
fn edge_pathext_absent_uses_default() {
    let dir = Scratch::new("edge-pathext-absent");
    let tool = dir.file("tool-y.CMD", "");
    assert_eq!(find("tool-y", &path_only(dir.path()), "win32"), Some(tool));
}

#[test]
fn edge_pathext_semicolons_only_is_none() {
    let dir = Scratch::with("edge-pathext-semi", &["tool-y.CMD"]);
    assert_eq!(find("tool-y", &pathext_env(dir.path(), ";"), "win32"), None);
}

#[test]
fn edge_pathext_blank_is_none() {
    let dir = Scratch::with("edge-pathext-blank", &["tool-y.CMD"]);
    assert_eq!(
        find("tool-y", &pathext_env(dir.path(), "  "), "win32"),
        None
    );
}

#[test]
fn edge_pathext_unknown_entries_are_ignored() {
    let dir = Scratch::new("edge-pathext-unknown");
    let tool = dir.file("tool-y.CMD", "");
    assert_eq!(
        find("tool-y", &pathext_env(dir.path(), ".FOO;.CMD"), "win32"),
        Some(tool)
    );
}

#[test]
fn edge_pathext_lists_no_real_extension_is_none() {
    let dir = Scratch::with("edge-pathext-slot", &["tool-y.CMD"]);
    assert_eq!(
        find("tool-y", &pathext_env(dir.path(), ".XYZ"), "win32"),
        None
    );
}

#[test]
fn edge_pathext_non_ascii_extension_matches() {
    let dir = Scratch::new("edge-pathext-ascii");
    let tool = dir.file("tool-q.ÉXE", "");
    assert_eq!(
        find("tool-q", &pathext_env(dir.path(), ".ÉXE"), "win32"),
        Some(tool)
    );
}

#[test]
fn edge_pathext_duplicate_entries_find_once() {
    let dir = Scratch::new("edge-pathext-dup");
    let tool = dir.file("tool-y.CMD", "");
    assert_eq!(
        find("tool-y", &pathext_env(dir.path(), ".CMD;.CMD"), "win32"),
        Some(tool)
    );
}

#[test]
fn edge_platform_name_is_matched_exactly() {
    let dir = Scratch::with("edge-platform-case", &["tool-y.CMD"]);
    assert_eq!(find("tool-y", &win_env(dir.path()), "WIN32"), None);
}

#[test]
fn edge_resolve_empty_command_passes_through() {
    let launch = resolve("", &strings(&["a"]), &ChildEnvironment::new(), "win32");
    assert_eq!(launch, Ok(plain("", &["a"])));
}

#[test]
fn edge_resolve_blank_command_passes_through() {
    assert_eq!(
        resolve("   ", &[], &ChildEnvironment::new(), "win32"),
        Ok(plain("   ", &[]))
    );
}

#[test]
fn edge_resolve_non_ascii_command_passes_through() {
    assert_eq!(
        resolve("tool-é", &[], &ChildEnvironment::new(), "win32"),
        Ok(plain("tool-é", &[]))
    );
}

#[test]
fn edge_resolve_empty_arg_text_is_kept() {
    let launch = resolve(
        "example-cli",
        &strings(&[""]),
        &ChildEnvironment::new(),
        "linux",
    );
    assert_eq!(launch, Ok(plain("example-cli", &[""])));
}

#[test]
fn edge_resolve_no_args_is_empty() {
    let launch = resolve("example-cli", &[], &ChildEnvironment::new(), "linux");
    assert_eq!(launch, Ok(plain("example-cli", &[])));
}

#[test]
fn edge_resolve_blank_arg_is_kept() {
    let launch = resolve(
        "example-cli",
        &strings(&["   "]),
        &ChildEnvironment::new(),
        "linux",
    );
    assert_eq!(launch, Ok(plain("example-cli", &["   "])));
}

#[test]
fn edge_resolve_non_ascii_arg_reaches_node() {
    let dir = Scratch::new("edge-arg-ascii");
    let launch = resolve_node_shim(&dir, &strings(&["é"]));
    assert_eq!(launch.via, LaunchVia::NodeScript);
    assert_eq!(
        launch.args,
        vec![txt(&dir.path().join("argv-recorder.mjs")), "é".to_string()]
    );
}

#[test]
fn edge_resolve_duplicate_args_are_kept_in_order() {
    let launch = resolve(
        "example-cli",
        &strings(&["a", "a"]),
        &ChildEnvironment::new(),
        "linux",
    );
    assert_eq!(launch, Ok(plain("example-cli", &["a", "a"])));
}

#[test]
fn edge_resolve_empty_env_leaves_exe_unresolved() {
    let launch = resolve("plain-tool", &[], &ChildEnvironment::new(), "win32");
    assert_eq!(launch, Ok(plain("plain-tool", &[])));
}

#[test]
fn edge_resolve_blank_path_refuses_shim_without_node() {
    let dir = Scratch::new("edge-blank-path");
    let shim = install_node_shim(dir.path(), "tool");
    assert_eq!(
        refused(resolve(
            &txt(&shim),
            &[],
            &vars(&[("PATH", "   ")]),
            "win32"
        )),
        (ErrorCode::IoError, Some("shim_unresolvable".to_string()))
    );
}

#[test]
fn edge_resolve_shim_runs_node_beside_without_path_key() {
    let dir = Scratch::new("edge-no-path");
    let shim = install_node_shim(dir.path(), "tool");
    write_file(&dir.path().join("node.exe"), "");
    let launch = resolve(&txt(&shim), &[], &ChildEnvironment::new(), "win32");
    let launch = launch.expect("the shim resolves");
    assert_eq!(launch.command, txt(&dir.path().join("node.exe")));
    assert_eq!(launch.via, LaunchVia::NodeScript);
}

#[test]
fn edge_resolve_unknown_env_keys_are_ignored() {
    let dir = Scratch::new("edge-env-unknown");
    let exe = dir.file("plain-tool.exe", "");
    let mut environment = lower_env(dir.path());
    environment.insert("WEFTON_X".to_string(), "1".to_string());
    assert_eq!(
        resolve("plain-tool", &[], &environment, "win32"),
        Ok(exe_at(&exe, &[]))
    );
}

#[test]
fn edge_resolve_relative_path_entry_refuses_shim() {
    let dir = Scratch::new("edge-relative");
    let shim = install_node_shim(dir.path(), "tool");
    assert_eq!(
        refused(resolve(&txt(&shim), &[], &vars(&[("PATH", ".")]), "win32")),
        (ErrorCode::IoError, Some("shim_unresolvable".to_string()))
    );
}

#[test]
fn edge_resolve_non_ascii_path_entry_is_searched() {
    let dir = Scratch::new("edge-env-dír");
    let exe = dir.file("plain-tool.exe", "");
    assert_eq!(
        resolve("plain-tool", &[], &lower_env(dir.path()), "win32"),
        Ok(exe_at(&exe, &[]))
    );
}

#[test]
fn edge_resolve_path_key_case_variant_is_read() {
    let first = Scratch::new("edge-resolve-first");
    let second = Scratch::new("edge-resolve-second");
    let exe = first.file("plain-tool.exe", "");
    let mut environment = lower_env(first.path());
    environment.insert("path".to_string(), txt(second.path()));
    assert_eq!(
        resolve("plain-tool", &[], &environment, "win32"),
        Ok(exe_at(&exe, &[]))
    );
}

#[test]
fn edge_resolve_node_absent_is_refused() {
    let dir = Scratch::new("edge-node-absent");
    let shim = install_node_shim(dir.path(), "tool");
    let empty = make_dir(&dir, "empty");
    assert_eq!(
        refused(resolve(
            &txt(&shim),
            &[],
            &vars(&[("PATH", txt(&empty))]),
            "win32"
        )),
        (ErrorCode::IoError, Some("shim_unresolvable".to_string()))
    );
}

#[test]
fn edge_resolve_node_found_on_path_is_used() {
    let shim_dir = Scratch::new("edge-node-path-shim");
    let node_dir = Scratch::new("edge-node-path-node");
    let shim = install_node_shim(shim_dir.path(), "tool");
    let node = write_file(&node_dir.path().join("node.exe"), "");
    let launch = resolve(&txt(&shim), &[], &lower_env(node_dir.path()), "win32");
    let launch = launch.expect("the shim resolves");
    assert_eq!(launch.command, txt(&node));
    assert_eq!(launch.via, LaunchVia::NodeScript);
    assert_eq!(
        launch.args,
        vec![txt(&shim_dir.path().join("argv-recorder.mjs"))]
    );
}

#[test]
fn edge_resolve_empty_platform_is_direct() {
    assert_eq!(
        resolve("pi.cmd", &[], &ChildEnvironment::new(), ""),
        Ok(plain("pi.cmd", &[]))
    );
}

#[test]
fn edge_resolve_blank_platform_is_direct() {
    assert_eq!(
        resolve("pi.cmd", &[], &ChildEnvironment::new(), "  "),
        Ok(plain("pi.cmd", &[]))
    );
}

#[test]
fn edge_resolve_platform_name_is_matched_exactly() {
    let dir = Scratch::with("edge-resolve-case", &["plain-tool.exe"]);
    let launch = resolve("plain-tool", &[], &lower_env(dir.path()), "WIN32");
    assert_eq!(launch, Ok(plain("plain-tool", &[])));
}

#[test]
fn edge_resolve_non_ascii_platform_is_direct() {
    let launch = resolve("pi.cmd", &[], &ChildEnvironment::new(), "winé32");
    assert_eq!(launch, Ok(plain("pi.cmd", &[])));
}
