//! From inside a real sandbox: an unknown secret in the home cannot be read,
//! the project's tests run, and only an opening shows a sibling folder.
#![cfg(target_os = "linux")]

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use wefton_contracts::isolation_plan::MountPlanEntry;
use wefton_isolation_backends::bwrap_launch::{HostView, scoped_mounts};
use wefton_isolation_backends::home_view::NOTE_NAME;
use wefton_isolation_backends::host_inventory::view_without_homes;

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        // The fixture may hold read-only judged copies.
        wefton_isolation_backends::home_view::remove_copy_tree(&self.0);
        if !std::thread::panicking() {
            assert!(!self.0.exists(), "left behind: {}", self.0.display());
        }
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The mounts of a launch for `project`, with the host's home `home`.
fn planned(
    home: &Path,
    data: &Path,
    project: &Path,
    opened: &[PathBuf],
    guest: &Path,
    writable: bool,
) -> Vec<String> {
    let project_text = project.display().to_string();
    let masks = view_without_homes(
        &[home.display().to_string()],
        data,
        std::slice::from_ref(&project_text),
        &[],
        opened,
        Vec::new(),
    )
    .unwrap();
    let plans: Vec<MountPlanEntry> = masks
        .iter()
        .filter_map(|mask| mask.host_view_entry(mask.path.to_str()?))
        .collect();
    scoped_mounts(
        project,
        Some(HostView::new(&plans, None, data)),
        &std::env::current_exe().unwrap(),
        writable,
        &[],
        guest,
    )
    .unwrap()
}

fn start(mounts: &[String], cwd: &Path, script: &str) -> Child {
    Command::new("bwrap")
        .args(mounts)
        .arg("--chdir")
        .arg(cwd)
        .args(["/bin/sh", "-c", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// What the script says in a sandbox with the mounts `plan` makes.
fn ask(plan: &dyn Fn() -> Vec<String>, cwd: &Path, script: &str) -> (bool, String) {
    let script = wefton_testkit::guest_script(script);
    let out = start(&plan(), cwd, &script).wait_with_output().unwrap();
    let out = wefton_testkit::started(wefton_testkit::output_streams, out);
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn run(home: &Path, data: &Path, opened: &[PathBuf], script: &str) -> (bool, String) {
    let project = home.join("project");
    let plan = || planned(home, data, &project, opened, &project, false);
    ask(&plan, &project, script)
}

/// Like `planned`, plus the home tools plan: the guest mounts and a PATH with
/// the private bin folder, exactly as a turn launch builds them.
fn planned_turn(
    home: &Path,
    data: &Path,
    project: &Path,
    opened: &[PathBuf],
    guest: &Path,
    writable: bool,
) -> Vec<String> {
    use wefton_isolation_backends::home_view::{PlanMode, append_plan, path_with_home_tools, plan};
    let mut mounts = planned(home, data, project, opened, guest, writable);
    let tool_plan = plan(
        home,
        &[project.to_path_buf()],
        &[],
        opened,
        PlanMode::Turn,
        data,
    );
    append_plan(&mut mounts, &tool_plan);
    if !tool_plan.entries.is_empty() {
        mounts.extend([
            String::from("--setenv"),
            String::from("PATH"),
            path_with_home_tools("/usr/bin:/bin"),
        ]);
    }
    mounts
}

fn run_turn(home: &Path, data: &Path, opened: &[PathBuf], script: &str) -> (bool, String) {
    let project = home.join("project");
    let plan = || planned_turn(home, data, &project, opened, &project, false);
    ask(&plan, &project, script)
}

/// The ONE table, end to end: a home built as each manager builds it (small
/// stand-ins, no downloads), a project using every row, a closed home. Each
/// tool answers `--version` in the sandbox; each credentials file beside it is
/// not to be seen; a link out of a tool folder brings nothing else in.
#[test]
fn real_iso_every_home_tool_row_brings_programs_not_credentials() {
    use std::os::unix::fs::PermissionsExt;
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-table-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    // (row, home-relative tool path, version line, project markers for it)
    let tools: &[(&str, &str, &str, &[&str])] = &[
        (
            "nvm",
            ".nvm/versions/node/v20.0.0/bin/node",
            "node-nvm",
            &["package.json"],
        ),
        (
            "volta",
            ".volta/tools/image/node/20.0.0/bin/node",
            "node-volta",
            &["package.json"],
        ),
        (
            "fnm",
            ".fnm/node-versions/v20.0.0/installation/bin/node",
            "node-fnm",
            &[".nvmrc"],
        ),
        ("bun", ".bun/bin/bun", "bun-1.0", &["bun.lockb"]),
        ("deno", ".deno/bin/deno", "deno-1.40", &["deno.json"]),
        (
            "pnpm",
            ".local/share/pnpm/pnpm",
            "pnpm-8.0",
            &["pnpm-lock.yaml"],
        ),
        (
            "pyenv",
            ".pyenv/versions/3.12.0/bin/python",
            "py-pyenv",
            &["pyproject.toml"],
        ),
        (
            "uv",
            ".local/share/uv/tools/ruff/bin/ruff",
            "ruff-1.0",
            &["uv.lock"],
        ),
        (
            "pipx",
            ".local/share/pipx/venvs/black/bin/black",
            "black-1.0",
            &["pyproject.toml"],
        ),
        (
            "conda",
            "miniconda3/bin/conda",
            "conda-1.0",
            &["environment.yml"],
        ),
        ("go", ".local/go/bin/go", "go-1.22", &["go.mod"]),
        ("go", "go/bin/mytool", "go-mytool", &["go.mod"]),
        (
            "asdf",
            ".asdf/installs/python/3.12.0/bin/python",
            "py-asdf",
            &[".tool-versions"],
        ),
        (
            "mise",
            ".local/share/mise/installs/node/20.0.0/bin/node",
            "node-mise",
            &[".tool-versions"],
        ),
        (
            "sdkman",
            ".sdkman/candidates/java/21.0.0/bin/java",
            "java-sdkman",
            &[".sdkmanrc"],
        ),
        (
            "jenv",
            ".jenv/versions/21/bin/java",
            "java-jenv",
            &[".java-version"],
        ),
        (
            "rbenv",
            ".rbenv/versions/3.3.0/bin/ruby",
            "rb-rbenv",
            &["Gemfile"],
        ),
        (
            "rvm",
            ".rvm/rubies/ruby-3.3.0/bin/ruby",
            "rb-rvm",
            &["Gemfile"],
        ),
        (
            "rvm",
            ".rvm/wrappers/ruby-3.3.0/gem",
            "gem-rvm",
            &["Gemfile"],
        ),
        ("dotnet", ".dotnet/dotnet", "dotnet-8.0", &["global.json"]),
    ];
    let mut markers = std::collections::BTreeSet::new();
    for (_, tool, version, row_markers) in tools {
        let path = home.join(tool);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        markers.extend(row_markers.iter().copied());
    }
    // Single programs in the bin folders, and absolute shims into row tools.
    for (tool, version) in [
        ("bin/mytool", "bin-mytool"),
        (".local/bin/mytool2", "mytool2-1.0"),
    ] {
        let path = home.join(tool);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::os::unix::fs::symlink(
        home.join(".local/share/uv/tools/ruff/bin/ruff"),
        home.join(".local/bin/ruff"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        home.join(".local/share/pipx/venvs/black/bin/black"),
        home.join(".local/bin/black"),
    )
    .unwrap();
    // Public caches come in too (markers that they are readable).
    let caches: &[(&str, &str)] = &[
        ("uv", ".cache/uv/cache-marker"),
        ("pyenv", ".cache/pip/cache-marker"),
        ("go", "go/pkg/mod/cache/download/marker"),
        ("java", ".m2/repository/marker"),
        ("java", ".gradle/caches/marker"),
        ("dotnet", ".nuget/packages/marker"),
    ];
    for (_, cache) in caches {
        write(&home.join(cache), "public-cache");
    }
    markers.extend(["go.mod", "pom.xml", "global.json"]);
    for marker in &markers {
        write(&home.join("project").join(marker), "{}");
    }
    // Credentials beside the tools: none of these may be seen.
    let secrets: &[(&str, &str)] = &[
        (".npmrc", "registry-token hunter2"),
        (".pypirc", "password = hunter2"),
        (".condarc", "token: hunter2"),
        (".config/go/env", "GOPROXY=https://user:pass@proxy"),
        (".m2/settings.xml", "<password>hunter2</password>"),
        (".gradle/gradle.properties", "password=hunter2"),
        (".gem/credentials", "hunter2"),
        (".config/NuGet/NuGet.Config", "<password>hunter2</password>"),
        (".local/share/uv/credentials/token", "hunter2"),
        ("bunfig.toml", "[install] token = hunter2"),
    ];
    for (secret, text) in secrets {
        write(&home.join(secret), text);
    }
    // A link out of a tool folder brings nothing else in.
    write(&home.join("private/secret.txt"), "hunter2-private");
    std::os::unix::fs::symlink(home.join("private/secret.txt"), home.join(".nvm/evil-link"))
        .unwrap();
    // Every row tool runs at its guest place.
    let mut guest_calls = Vec::new();
    for (row, tool, _, _) in tools {
        guest_calls.push(format!("'/opt/wefton/tools/{row}/{tool}' --version"));
    }
    for (row, cache) in caches {
        guest_calls.push(format!("cat '/opt/wefton/tools/{row}/{cache}'"));
    }
    let (ok, text) = run_turn(&home, &data, &[], &guest_calls.join("; "));
    assert!(ok, "guest places run: {text}");
    for (_, _, version, _) in tools {
        assert!(text.contains(version), "{version} missing: {text}");
    }
    assert_eq!(
        text.matches("public-cache").count(),
        caches.len(),
        "every cache readable: {text}"
    );
    // Shared names resolve by name, first row wins; shims and single programs
    // run by name too.
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        "node --version; python --version; ruby --version; java --version; \
         bun --version; deno --version; pnpm --version; ruff --version; black --version; \
         conda --version; go version; mytool --version; mytool2 --version; gem --version; dotnet --version",
    );
    assert!(ok, "tools run by name: {text}");
    for version in [
        "node-nvm",
        "py-pyenv",
        "rb-rbenv",
        "java-sdkman",
        "bun-1.0",
        "deno-1.40",
        "pnpm-8.0",
        "ruff-1.0",
        "black-1.0",
        "conda-1.0",
        "go-1.22",
        "go-mytool",
        "mytool2-1.0",
        "gem-rvm",
        "dotnet-8.0",
    ] {
        assert!(text.contains(version), "{version} missing: {text}");
    }
    assert!(
        !text.contains("node-volta")
            && !text.contains("node-fnm")
            && !text.contains("node-mise")
            && !text.contains("py-asdf")
            && !text.contains("rb-rvm")
            && !text.contains("java-jenv")
            && !text.contains("bin-mytool"),
        "shared names resolve to the first row, deterministically: {text}"
    );
    // No credential anywhere the tools stand, and the evil link dangles.
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        "grep -r hunter2 /opt/wefton/tools 2>/dev/null; echo grep-done; \
         cat /opt/wefton/tools/nvm/.nvm/evil-link 2>/dev/null; echo evil-done",
    );
    assert!(ok, "grep runs: {text}");
    assert!(
        text.contains("grep-done") && !text.contains("hunter2"),
        "no credential at the guest places: {text}"
    );
    assert!(
        text.contains("evil-done") && !text.contains("hunter2-private"),
        "evil link dangles: {text}"
    );
    let view = format!("/host{}", home.display());
    let mut secret_calls = Vec::new();
    for (secret, _) in secrets {
        secret_calls.push(format!("cat '{view}/{secret}' 2>/dev/null"));
    }
    let (_, text) = run_turn(&home, &data, &[], &secret_calls.join("; "));
    assert!(!text.contains("hunter2"), "a secret is visible: {text}");
    // A bin link to a single program brings that program in, by name; a bin
    // link to a private dir, or into a refused folder, brings nothing.
    std::fs::write(home.join("solo-tool"), "#!/bin/sh\necho solo-1.0\n").unwrap();
    std::fs::set_permissions(
        home.join("solo-tool"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(home.join("solo-tool"), home.join("bin/solo")).unwrap();
    std::os::unix::fs::symlink(home.join("private"), home.join("bin/private")).unwrap();
    let helper = home.join(".aws/secret-helper");
    std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
    std::fs::write(&helper, "#!/bin/sh\necho helper-1.0\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&helper, home.join("bin/helper")).unwrap();
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        "solo --version; command -v private || echo missing-private; command -v helper || echo missing-helper",
    );
    assert!(ok, "bin links resolve: {text}");
    assert!(text.contains("solo-1.0"), "solo tool: {text}");
    assert!(
        text.contains("missing-private"),
        "bin link to private: {text}"
    );
    assert!(
        text.contains("missing-helper"),
        "bin link into a refused folder: {text}"
    );
}

/// A row brings only what it is: a Node project brings its node and its bin
/// programs, nothing of the Python user site or any pip cache.
#[test]
fn real_iso_a_node_project_brings_no_python_site_or_cache() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-nodeonly-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/package.json"), "{}");
    let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
    std::fs::create_dir_all(node.parent().unwrap()).unwrap();
    std::fs::write(&node, "#!/bin/sh\necho node-nvm\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(
        &home.join(".local/lib/python3.12/site-packages/marker.py"),
        "python-site",
    );
    write(&home.join(".cache/pip/marker"), "pip-cache");
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        "node --version; test ! -e /opt/wefton/tools/pyenv && echo no-pyenv; \
         grep -r 'python-site\\|pip-cache' /opt/wefton/tools 2>/dev/null; echo grep-done",
    );
    assert!(ok, "node runs: {text}");
    assert!(text.contains("node-nvm"), "{text}");
    assert!(text.contains("no-pyenv"), "no Python row mounts: {text}");
    assert!(
        text.contains("grep-done") && !text.contains("python-site") && !text.contains("pip-cache"),
        "neither site nor cache stands anywhere: {text}"
    );
}

/// A listening socket inside a tool folder answers nowhere the sandbox
/// sees: the copy holds no socket, and the home stays hidden.
#[test]
fn real_iso_a_socket_in_a_tool_folder_answers_nowhere() {
    // Short: a socket path has at most 107 bytes. Not under /tmp, which every
    // view seals.
    let base = PathBuf::from(std::env::var_os("HOME").unwrap())
        .canonicalize()
        .unwrap()
        .join(format!(".wts{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/package.json"), "{}");
    let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
    std::fs::create_dir_all(node.parent().unwrap()).unwrap();
    std::fs::write(&node, "#!/bin/sh\necho node-ok\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let socket = home.join(".nvm/t.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        "node --version; test ! -e /opt/wefton/tools/nvm/.nvm/t.sock && echo no-socket-file",
    );
    assert!(ok && text.contains("node-ok"), "the tool runs: {text}");
    assert!(
        text.contains("no-socket-file"),
        "no socket in the copy: {text}"
    );
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        &format!("{CONNECT} /opt/wefton/tools/nvm/.nvm/t.sock"),
    );
    assert!(!ok, "the guest-place socket answers: {text}");
    let view = format!("/host{}", home.display());
    let (ok, text) = run_turn(
        &home,
        &data,
        &[],
        &format!("{CONNECT} '{view}/.nvm/t.sock'"),
    );
    assert!(!ok, "the host-view socket answers: {text}");
}

/// Judged once: a tool file changed in the home after the copy, below the
/// fingerprint's top levels, still runs as copied — the sandbox never sees
/// the home itself.
#[test]
fn real_iso_a_tool_changed_after_the_copy_runs_as_copied() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-changed-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/package.json"), "{}");
    // Below the fingerprint's top levels: no rebuild, a snapshot.
    let deep = home.join(".nvm/versions/node/v20.0.0/lib/node_modules/tool/deep-tool");
    std::fs::create_dir_all(deep.parent().unwrap()).unwrap();
    std::fs::write(&deep, "#!/bin/sh\necho deep-v1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&deep, std::fs::Permissions::from_mode(0o755)).unwrap();
    let guest = "/opt/wefton/tools/nvm/.nvm/versions/node/v20.0.0/lib/node_modules/tool/deep-tool";
    let (ok, text) = run_turn(&home, &data, &[], &format!("'{guest}'"));
    assert!(ok && text.contains("deep-v1"), "the copy runs: {text}");
    std::fs::write(&deep, "#!/bin/sh\necho deep-v2\n").unwrap();
    let (ok, text) = run_turn(&home, &data, &[], &format!("'{guest}'"));
    assert!(
        ok && text.contains("deep-v1") && !text.contains("deep-v2"),
        "the sandbox still sees the judged copy: {text}"
    );
}

/// An opening swapped after the opening to a refused path stays out of the
/// sandbox: every launch judges it again.
#[test]
fn real_iso_a_swapped_opening_stays_out_of_the_sandbox() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-swap-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/run.sh"), "#!/bin/sh\ntrue\n");
    write(&home.join("opened-note"), "reading notes");
    write(&home.join(".aws/secret"), "hunter2-swap");
    // After the opening, the path becomes a link into a refused folder.
    std::fs::remove_file(home.join("opened-note")).unwrap();
    std::os::unix::fs::symlink(home.join(".aws/secret"), home.join("opened-note")).unwrap();
    let view = format!("/host{}", home.display());
    let (ok, text) = run(
        &home,
        &data,
        &[home.join("opened-note")],
        &format!("cat '{view}/opened-note' 2>/dev/null; echo done"),
    );
    assert!(ok && text.contains("done"), "the sandbox runs: {text}");
    assert!(
        !text.contains("hunter2-swap"),
        "the swapped opening stays out: {text}"
    );
}

/// A folder the leader opened provides its programs by name in a turn.
#[test]
fn real_iso_opened_tools_run_by_name() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-opened-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/run.sh"), "#!/bin/sh\nzig build\n");
    let zig = home.join("opt/zig/zig");
    std::fs::create_dir_all(zig.parent().unwrap()).unwrap();
    std::fs::write(&zig, "#!/bin/sh\necho zig-1.0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&zig, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, text) = run_turn(&home, &data, &[home.join("opt/zig")], "zig --version");
    assert!(ok && text.contains("zig-1.0"), "opened tool runs: {text}");
}

/// A listening host socket in a folder the leader opened answers a worker
/// nowhere: the connect fails.
#[test]
fn real_iso_a_socket_in_an_opened_folder_answers_a_worker_nowhere() {
    // Short: a socket path has at most 107 bytes. Not under /tmp, which every
    // view seals.
    let base = PathBuf::from(std::env::var_os("HOME").unwrap())
        .canonicalize()
        .unwrap()
        .join(format!(".wto{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/run.sh"), "#!/bin/sh\nzig build\n");
    let zig = home.join("opt/zig/zig");
    std::fs::create_dir_all(zig.parent().unwrap()).unwrap();
    std::fs::write(&zig, "#!/bin/sh\necho zig-1.0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&zig, std::fs::Permissions::from_mode(0o755)).unwrap();
    let socket = home.join("opt/zig/s.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let opened = [home.join("opt/zig")];
    let (ok, text) = run_turn(&home, &data, &opened, "zig --version");
    assert!(ok && text.contains("zig-1.0"), "opened tool runs: {text}");
    let view = format!("/host{}", home.display());
    let (ok, text) = run_turn(
        &home,
        &data,
        &opened,
        &format!("{CONNECT} '{view}/opt/zig/s.sock'"),
    );
    assert!(!ok, "the opened socket answers the worker: {text}");
}

/// A listening socket under a red-listed folder of an opening is already gone
/// with that folder: the turn starts and the socket is not there.
#[test]
fn real_iso_a_socket_under_a_red_listed_folder_does_not_stop_the_turn() {
    let base = PathBuf::from(std::env::var_os("HOME").unwrap())
        .canonicalize()
        .unwrap()
        .join(format!(".wtr{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/run.sh"), "#!/bin/sh\n");
    std::fs::create_dir_all(home.join(".config/op")).unwrap();
    let _listener = UnixListener::bind(home.join(".config/op/s")).unwrap();
    let opened = [home.join(".config")];
    let script = format!("test ! -e '/host{}/.config/op/s'", home.display());
    let (ok, text) = run_turn(&home, &data, &opened, &script);
    assert!(ok, "the turn starts without the socket: {text}");
}

#[test]
fn real_iso_home_is_closed_until_the_leader_opens_a_path() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-view-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("my-passwords.txt"), "hunter2");
    write(&home.join("lib/value.py"), "VALUE = 1\n");
    write(&home.join("project/app.py"), "print('project-ran')\n");
    write(
        &home.join("project/key.pem"),
        concat!("-----BEGIN ", "PRIVATE KEY-----\n"),
    );
    std::os::unix::fs::symlink(home.join("my-passwords.txt"), home.join("project/link.txt"))
        .unwrap();
    let view = format!("/host{}", home.display());

    let (ok, text) = run(&home, &data, &[], "python3 -B app.py");
    assert!(ok && text.contains("project-ran"), "{text}");
    for secret in [
        format!("{view}/my-passwords.txt"),
        format!("{}/my-passwords.txt", home.display()),
        "link.txt".to_owned(),
        format!("{view}/lib/value.py"),
        "../lib/value.py".to_owned(),
    ] {
        let (ok, text) = run(&home, &data, &[], &format!("cat '{secret}'"));
        assert!(!ok && !text.contains("hunter2"), "{secret}: {text}");
    }
    // What is put back is still under the red list.
    let (_, text) = run(&home, &data, &[], &format!("cat '{view}/project/key.pem'"));
    assert!(!text.contains("PRIVATE KEY"), "{text}");
    let (_, text) = run(&home, &data, &[], "cat key.pem");
    assert!(!text.contains("PRIVATE KEY"), "{text}");
    // Beside it stands what to do.
    let (ok, text) = run(&home, &data, &[], &format!("cat '/host/{NOTE_NAME}'"));
    assert!(ok && text.contains("wefton home open"), "{text}");

    let opened = [home.join("lib")];
    let (ok, text) = run(&home, &data, &opened, &format!("cat '{view}/lib/value.py'"));
    assert!(ok && text.contains("VALUE"), "{text}");
    let (ok, _) = run(
        &home,
        &data,
        &opened,
        &format!("echo x > '{view}/lib/value.py'"),
    );
    assert!(!ok, "an opening is read-only");
    let (ok, _) = run(
        &home,
        &data,
        &opened,
        &format!("cat '{view}/my-passwords.txt'"),
    );
    assert!(!ok);
}

const CONNECT: &str =
    "python3 -c 'import socket,sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])'";

/// Sockets in what a launch puts back and in the project, by every name the
/// sandbox has for them, writable or not, for a project in the home and for a
/// copy under the data folder (a review).
#[test]
fn real_iso_sockets_in_what_is_put_back_are_covered() {
    // Short: a socket path has at most 107 bytes. Not under /tmp, which every
    // view seals.
    let base = PathBuf::from(std::env::var_os("HOME").unwrap())
        .canonicalize()
        .unwrap()
        .join(format!(".wst{}", std::process::id()));
    let _guard = Folder(base.clone());
    let home = base.join("home");
    let data = base.join("data");
    let guest = Path::new("/work");
    for (project, writable) in [
        (home.join("project"), true),
        (home.join("project"), false),
        (data.join("review-copies/r1/work/files"), true),
    ] {
        write(&project.join("package.json"), "{}");
        write(&home.join("lib/keep"), "");
        write(&home.join(".nvm/keep"), "");
        let _ = std::fs::create_dir_all(&data);
        let bind = |path: PathBuf| {
            let _ = std::fs::remove_file(&path);
            (UnixListener::bind(&path).unwrap(), path)
        };
        let in_project = bind(project.join("s.sock"));
        let opened_socket = bind(home.join("lib/o.sock"));
        let tool_socket = bind(home.join(".nvm/t.sock"));
        let _ = std::fs::remove_file(project.join("d.sock"));
        let _datagram = std::os::unix::net::UnixDatagram::bind(project.join("d.sock")).unwrap();
        let in_review = project.starts_with(&data);
        let opened = [home.join("lib")];
        let plan = || planned(&home, &data, &project, &opened, guest, writable);
        let mut names = vec![
            "s.sock".to_owned(),
            format!("/work/{}", "s.sock"),
            in_project.1.display().to_string(),
        ];
        if !in_review {
            names.push(format!("/host{}", in_project.1.display()));
        }
        names.push(format!("/host{}", opened_socket.1.display()));
        names.push(format!("/host{}", tool_socket.1.display()));
        for name in &names {
            let (ok, text) = ask(&plan, guest, &format!("{CONNECT} '{name}'"));
            assert!(!ok, "{name} answers ({writable}, {in_review}): {text}");
        }
        let datagram = CONNECT.replace("AF_UNIX", "AF_UNIX,socket.SOCK_DGRAM");
        let (ok, text) = ask(&plan, guest, &format!("{datagram} d.sock"));
        assert!(!ok, "a datagram socket answers ({writable}): {text}");
    }
}

/// The project under its second name keeps the red list too.
#[test]
fn real_iso_the_work_name_of_a_project_in_the_home_keeps_the_red_list() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("home-work-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let (home, data) = (base.join("home"), base.join("data"));
    std::fs::create_dir_all(&data).unwrap();
    let project = home.join("project");
    write(&project.join("app.txt"), "app");
    write(
        &project.join("key.pem"),
        concat!("-----BEGIN ", "PRIVATE KEY-----\nsecret\n"),
    );
    let guest = Path::new("/work");
    let plan = || planned(&home, &data, &project, &[], guest, false);
    let (ok, text) = ask(&plan, guest, "cat app.txt");
    assert!(ok && text.contains("app"), "{text}");
    let (_, text) = ask(&plan, guest, "cat /work/key.pem");
    assert!(!text.contains("secret"), "{text}");
}

/// Any place of the disk can be opened, and the protected list holds in it, also
/// for a copy of a home folder. What is not opened does not exist, `/etc` is a
/// list, and nothing of the computer stands beside it.
#[test]
fn real_iso_only_what_was_opened_exists() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .unwrap()
        .join(format!("show-only-{}", std::process::id()));
    let _guard = Folder(base.clone());
    let (home, data) = (base.join("home"), base.join("data"));
    std::fs::create_dir_all(&data).unwrap();
    write(&home.join("project/app.txt"), "app");
    // Innocently named files carry plain words: they are the positive cases
    // for "opened exists". A key under a harmless name hides even when its
    // folder is opened (draft below), like a secret name.
    let innocent = [
        "srv/app/plain.txt",
        "media/disk/notes.txt",
        "other/user/letter.txt",
        "home/letter.txt",
    ];
    let secrets = [
        "srv/app/.env",
        "srv/app/credentials.json",
        "srv/app/plain.txt",
        "srv/app/notes-draft.txt",
        "var/www/.env",
        "opt/x/token.json",
        "opt/x/secrets/key.pem",
        "mnt/backup/u/.ssh/id_ed25519",
        "mnt/backup/u/.ssh/config",
        "mnt/backup/u/.aws/credentials",
        "mnt/backup/u/.codex/auth.json",
        "media/disk/notes.txt",
        "media/disk/wallet.dat",
        "other/user/.gnupg/private",
        "other/user/letter.txt",
        "data/wefton.db",
        "data/keys/k",
        "home/letter.txt",
        "home/.ssh/id_rsa",
        "home/.config/gh/hosts.yml",
        "home/.netrc",
    ];
    for secret in secrets {
        let content = if innocent.contains(&secret) {
            "plain words\n"
        } else {
            concat!("-----BEGIN ", "PRIVATE KEY-----\nmade-up-secret\n")
        };
        write(&base.join(secret), content);
    }
    let read_all = |opened: &[PathBuf]| -> Vec<&str> {
        secrets
            .into_iter()
            .filter(|secret| {
                let marker = if innocent.contains(secret) {
                    "plain words"
                } else {
                    "made-up-secret"
                };
                let path = base.join(secret).display().to_string();
                let script = format!("cat '/host{path}' '{path}'; true");
                run(&home, &data, opened, &script).1.contains(marker)
            })
            .collect()
    };
    assert_eq!(read_all(&[]), Vec::<&str>::new());
    let opened = ["srv", "opt/x", "mnt/backup", "media", "other"].map(|name| base.join(name));
    assert_eq!(
        read_all(&opened),
        [
            "srv/app/plain.txt",
            "media/disk/notes.txt",
            "other/user/letter.txt"
        ]
    );
    // What never opens, asked for all the same.
    let refused = [&base, &home, &data, Path::new("/"), Path::new("/run")].map(Path::to_owned);
    assert_eq!(read_all(&refused), Vec::<&str>::new());
    let (ok, text) = run(
        &home,
        &data,
        &refused,
        "echo \"[$(ls -A /host)]\"; ls /etc/passwd /etc/shadow /etc/ssh /etc/fstab; true",
    );
    assert!(ok && text.contains("/etc/passwd\n"), "{text}");
    // The project, whose path leads through the first folder, and the note.
    let first = home
        .components()
        .nth(1)
        .unwrap()
        .as_os_str()
        .to_str()
        .unwrap();
    let mut there = [first, NOTE_NAME];
    there.sort_by_key(|name| name.to_lowercase());
    assert!(
        text.contains(&format!("[{}]", there.join("\n")))
            || text.contains(&format!("[{NOTE_NAME}\n{first}]")),
        "{text}"
    );
    for closed in ["/etc/shadow\n", "/etc/ssh\n", "/etc/fstab\n"] {
        assert!(!text.contains(closed), "{closed}: {text}");
    }
}
