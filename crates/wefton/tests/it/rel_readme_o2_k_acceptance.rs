#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

#[test]
fn readme_grok_version_matches_reviewed_table() {
    let version = wefton_transports::runtime_identity::production_table()
        .lookup("xai.grok")
        .expect("reviewed table pins xai.grok")
        .runtime_version
        .clone();
    let major = version.split('.').next().expect("version has a major");
    assert!(!major.is_empty() && major.bytes().all(|b| b.is_ascii_digit()));
    let root = workspace_root();
    for name in ["README.md", "README.zh-TW.md"] {
        let text =
            std::fs::read_to_string(root.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"));
        let line = text
            .lines()
            .find(|l| l.contains("xai.grok"))
            .unwrap_or_else(|| panic!("no xai.grok line in {name}"));
        assert!(
            line.contains(&format!("Grok Build {major}.x")),
            "{name} Grok line must name the reviewed major line {major}.x: {line}"
        );
        assert!(
            !line.contains(&format!("Grok Build {version}")),
            "{name} Grok line must not pin a patch version: {line}"
        );
    }
}

#[test]
fn readme_login_rows_match_vendor_commands() {
    for (name, page) in [
        ("README.md", include_str!("../../../../README.md")),
        (
            "README.zh-TW.md",
            include_str!("../../../../README.zh-TW.md"),
        ),
    ] {
        for (id, _, login) in wefton_contracts::runtime_list::aliases::LOGIN_TOOLS {
            let pair = format!("<code>{id}</code></td><td><code>{login}</code>");
            assert!(
                page.lines()
                    .any(|line| line.starts_with("<tr>") && line.contains(&pair)),
                "{name} must pair {id} with {login}"
            );
        }
    }
}

/// Every fenced shell block of a document, in order.
fn sh_blocks(text: &str) -> Vec<&str> {
    text.split("```sh\n")
        .skip(1)
        .map(|rest| rest.split_once("```").expect("closed block").0)
        .collect()
}

/// The Traditional Chinese texts carry the same commands and the same red
/// list as the English ones, and no installer this tree lacks.
#[test]
fn readme_zh_tw_matches_commands_and_red_list() {
    let root = workspace_root();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    let (en, zh) = (read("README.md"), read("README.zh-TW.md"));
    assert_eq!(sh_blocks(&en), sh_blocks(&zh));
    let blocks = sh_blocks(&en);
    assert_eq!(blocks.len(), 3);
    assert_eq!(
        blocks[0],
        "sudo apt update && sudo apt install -y git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core\n"
    );
    assert_eq!(blocks[2], "wefton setup\n");
    use wefton_isolation_backends::red_list_rules::{MAX_EXTENSION_BYTES, MAX_EXTENSION_LINES};
    let lines = format!("{MAX_EXTENSION_LINES} ");
    assert_eq!(
        MAX_EXTENSION_BYTES,
        64 * 1024,
        "update the size limit in docs/sandbox.md"
    );
    for name in ["docs/sandbox.md", "docs/sandbox.zh-TW.md"] {
        let text = read(name);
        assert!(
            text.contains("red-list.txt") && text.contains(&lines) && text.contains("64 KiB"),
            "{name} must say how to hide more paths, with the limits of the file"
        );
    }
    for installer in ["install.ps1", "install.sh"] {
        assert_eq!(
            root.join(installer).is_file(),
            zh.contains(installer),
            "README.zh-TW.md and the tree disagree on {installer}"
        );
    }
}

/// Run the checked alternative in the agent guide as printed, with the release folder replaced
/// by a local one: a good release is installed, and one changed byte in the
/// archive or in install.sh stops it before anything is installed. The
/// packaging really puts install.sh next to the archive and in SHA256SUMS.
#[test]
fn install_block_installs_a_good_release_and_stops_at_a_changed_one() {
    const RELEASES: &str = "https://github.com/alieuidsh/wefton/releases/latest/download";
    let root = workspace_root();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    assert!(
        read("scripts/package-release.sh").contains("runtime-list.json install.sh > SHA256SUMS")
    );
    let guide = read("INSTALL_FOR_AGENTS.md");
    let block = sh_blocks(&guide)[0];
    assert_eq!(block.matches(RELEASES).count(), 1);
    for changed in [None, Some("archive"), Some("install.sh")] {
        let temp = tempfile::tempdir().unwrap();
        let release = temp.path().join("release");
        let home = temp.path().join("home");
        let top = "wefton-9.9.9-x86_64-unknown-linux-gnu";
        std::fs::create_dir_all(release.join(top).join("bin")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let archive = "wefton-9.9.9-x86_64-unknown-linux-gnu.tar.gz";
        std::fs::write(
            release.join(top).join("bin/wefton"),
            "#!/bin/sh\necho made-up\n",
        )
        .unwrap();
        std::fs::write(release.join("runtime-list.json"), "{}").unwrap();
        std::fs::copy(root.join("install.sh"), release.join("install.sh")).unwrap();
        let sh = |script: &str, dir: &std::path::Path| {
            let mut command = std::process::Command::new("sh");
            command
                .args(["-c", script])
                .current_dir(dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home);
            crate::harness::ext::run_command_timeout(
                &mut command,
                std::time::Duration::from_secs(60),
            )
            .unwrap()
        };
        let made = sh(
            &format!(
                "tar -czf {archive} {top} && sha256sum {archive} runtime-list.json install.sh > SHA256SUMS"
            ),
            &release,
        );
        assert!(made.status.success(), "{made:?}");
        if let Some(changed) = changed {
            let file = if changed == "archive" {
                archive
            } else {
                changed
            };
            let mut bytes = std::fs::read(release.join(file)).unwrap();
            bytes.push(b'\n');
            std::fs::write(release.join(file), bytes).unwrap();
        }
        let mut local = block.replace(RELEASES, &format!("file://{}", release.display()));
        // The block downloads with curl, which not every build host has. There
        // a stand-in takes the same options and copies from the made-up release.
        if !std::path::Path::new("/usr/bin/curl").exists() {
            local.insert_str(
                0,
                "curl() { [ \"$1\" = -fsSLO ] && cp -- \"${2#file://}\" .; }\n",
            );
        }
        let ran = sh(&local, &home);
        assert_eq!(
            ran.status.success(),
            changed.is_none(),
            "changed {changed:?}: {ran:?}"
        );
        assert_eq!(
            home.join(".local/bin/wefton").exists(),
            changed.is_none(),
            "changed {changed:?}"
        );
    }
}

/// `wefton help` and docs/experimental.md name the same experimental commands.
#[test]
fn experimental_commands_stand_in_the_help_and_in_the_table() {
    // Only a part of these commands is experimental, so the help does not
    // mark the whole command.
    const IN_PART: [&str; 2] = ["library find", "library index"];
    let root = workspace_root();
    let marked: std::collections::BTreeSet<&str> = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .filter(|route| {
            route
                .about
                .is_some_and(|about| about.contains("(experimental)"))
        })
        .map(|route| route.route)
        .collect();
    let marked_zh: std::collections::BTreeSet<&str> =
        wefton_feature_ports::commands::catalog::GROUPS
            .iter()
            .flat_map(|group| group.routes)
            .filter(|route| {
                route
                    .about
                    .is_some_and(|about| about.contains("（實驗中）"))
            })
            .map(|route| route.route)
            .collect();
    assert_eq!(
        marked_zh, marked,
        "English and Traditional Chinese must mark the same routes experimental"
    );
    assert!(!marked.is_empty());
    for route in &marked {
        assert!(
            !route.starts_with("browser ") && !route.starts_with("desktop "),
            "{route} is a standard tool"
        );
    }
    for name in ["docs/experimental.md", "docs/experimental.zh-TW.md"] {
        let text = std::fs::read_to_string(root.join(name)).unwrap();
        let named: std::collections::BTreeSet<&str> = text
            .lines()
            .filter(|line| line.starts_with("| "))
            .filter_map(|line| line.split("`wefton ").nth(1)?.split('`').next())
            .filter(|route| !IN_PART.contains(route))
            .collect();
        for route in &named {
            assert!(
                marked.contains(route),
                "{name}: the help does not mark {route}"
            );
        }
        for route in &marked {
            let group = route.rsplit_once(' ').map_or(*route, |(group, _)| group);
            assert!(
                named
                    .iter()
                    .any(|shown| shown == route || shown.starts_with(&format!("{group} "))),
                "{name} has no row for {route}"
            );
        }
    }
}

/// Install.sh looks at the processor and the C library before it
/// replaces anything. A machine that reports another processor, a musl
/// C library, or a program that does not start here is refused, and the
/// standing program is untouched. The fakes only shadow `uname`/`ldd`
/// on PATH; every other tool is the host's own.
#[test]
fn install_sh_checks_processor_and_libc_before_replacing() {
    const PROGRAM: &str = env!("CARGO_BIN_EXE_wefton");
    let root = workspace_root();
    let installer = root.join("install.sh");
    assert!(installer.is_file());

    struct Case {
        name: &'static str,
        shadow: Option<(&'static str, &'static str)>,
        member: Member,
        want: &'static str,
    }
    enum Member {
        Real,
        Dead,
    }
    for case in [
        Case {
            name: "other processor",
            shadow: Some(("uname", "#!/bin/sh\necho aarch64\n")),
            member: Member::Real,
            want: "built for x86_64, this machine reports aarch64",
        },
        Case {
            name: "musl libc",
            shadow: Some(("ldd", "#!/bin/sh\necho 'musl libc (x86_64)'\n")),
            member: Member::Real,
            want: "needs glibc, this machine uses musl",
        },
        Case {
            name: "program that does not start",
            shadow: None,
            member: Member::Dead,
            want: "does not start here",
        },
    ] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let home = dir.join("home");
        let prefix = home.join(".local");
        // A standing program the refusal must leave alone.
        let standing = prefix.join("bin/wefton");
        std::fs::create_dir_all(standing.parent().unwrap()).unwrap();
        std::fs::write(&standing, b"standing program\n").unwrap();
        let top = "wefton-9.9.9-x86_64-unknown-linux-gnu";
        let packed = dir.join(top).join("bin/wefton");
        std::fs::create_dir_all(packed.parent().unwrap()).unwrap();
        match case.member {
            Member::Real => {
                std::fs::copy(PROGRAM, &packed).unwrap();
            }
            Member::Dead => {
                std::fs::copy("/bin/false", &packed).unwrap();
            }
        }
        let release = dir.join("release");
        std::fs::create_dir_all(&release).unwrap();
        let archive = format!("{top}.tar.gz");
        let pack = std::process::Command::new("tar")
            .args(["-czf", &archive, top])
            .current_dir(dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(pack.status.success(), "{}: {pack:?}", case.name);
        std::fs::rename(dir.join(&archive), release.join(&archive)).unwrap();
        let sum = std::process::Command::new("sha256sum")
            .arg(&archive)
            .current_dir(&release)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(sum.status.success(), "{}: {sum:?}", case.name);
        std::fs::write(release.join("SHA256SUMS"), &sum.stdout).unwrap();
        let mut path = String::from("/usr/bin:/bin");
        if let Some((tool, body)) = case.shadow {
            let shadow = dir.join("shadow");
            std::fs::create_dir_all(&shadow).unwrap();
            let fake = shadow.join(tool);
            std::fs::write(&fake, body).unwrap();
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
            path = format!("{}:{path}", shadow.display());
        }
        let mut command = std::process::Command::new("sh");
        command
            .arg(&installer)
            .args([
                Path::new("--archive").as_os_str(),
                release.join(&archive).as_os_str(),
                Path::new("--sums").as_os_str(),
                release.join("SHA256SUMS").as_os_str(),
            ])
            .current_dir(dir)
            .env_clear()
            .env("PATH", path)
            .env("HOME", &home);
        let ran = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(120),
        )
        .unwrap();
        let stderr = String::from_utf8_lossy(&ran.stderr);
        assert!(!ran.status.success(), "{}: {ran:?}", case.name);
        assert!(
            stderr.contains(case.want),
            "{}: want {:?} in {stderr:?}",
            case.name,
            case.want
        );
        // Both languages, and the standing program untouched.
        assert!(stderr.contains("未安裝"), "{}: {stderr:?}", case.name);
        assert_eq!(
            std::fs::read(&standing).unwrap(),
            b"standing program\n",
            "{}",
            case.name
        );
    }
}
