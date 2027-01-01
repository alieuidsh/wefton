use super::*;

/// The binds of a browser launch: only this space's private socket
/// directory, at the same path inside and outside. The launch has no
/// host view: no host root, no WSLg directory and no display or bus
/// socket of the host is ever visible. The headless browser needs none
/// of them, so none is bound in any network mode.
pub fn browser_binds(
    sock_dir: &Path,
) -> Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind> {
    vec![wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: "browser-sock".into(),
        source: sock_dir.to_path_buf(),
        destination: sock_dir.to_path_buf(),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
    }]
}

/// The person's project folder shown read-only at the space's project
/// view. `None` when the session names no usable folder: an absolute
/// path to a folder that still exists. A missing bind only keeps
/// project pages from loading; anything else launches as before.
pub fn project_view_bind(
    space_root: &Path,
    file_root: Option<&str>,
) -> Option<wefton_execution_ports::linux_launch_inputs::LinuxBind> {
    let source = PathBuf::from(file_root?);
    if !source.is_absolute() || !source.is_dir() {
        return None;
    }
    Some(wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: "browser-project".into(),
        source,
        destination: space_root.join(crate::web_fetch::PROJECT_VIEW),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
    })
}

/// The project bind plus its red-list covers, in mount order: the
/// project folder read-only at the space's project view, then one
/// cover over each protected path below it, so the kernel mount
/// namespace itself hides them from the page — on the checked open
/// and on every later navigation alike. The covers come from the same
/// builders an agent's turn is masked with — the project walk (plus
/// its Windows-drive refusal) and the red-list covers below the
/// folder — from this one function. A refused project refuses the
/// launch, as it does a turn.
pub fn project_binds(
    space_root: &Path,
    file_root: Option<&str>,
    empty_dir: &Path,
    homes: &[String],
    data_dir: &Path,
) -> Result<Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>, String> {
    project_binds_with_drives(
        space_root,
        file_root,
        empty_dir,
        homes,
        data_dir,
        &wefton_isolation_backends::wsl::host_windows_drives(),
    )
}

/// [`project_binds`] over given Windows drives, so tests pin the
/// refusal with synthetic drives on every host.
pub fn project_binds_with_drives(
    space_root: &Path,
    file_root: Option<&str>,
    empty_dir: &Path,
    homes: &[String],
    data_dir: &Path,
    drives: &[PathBuf],
) -> Result<Vec<wefton_execution_ports::linux_launch_inputs::LinuxBind>, String> {
    use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
    let Some(bind) = project_view_bind(space_root, file_root) else {
        return Ok(Vec::new());
    };
    let project_dir = bind.source.clone();
    let found = wefton_isolation_backends::project_view::hidden(&project_dir)
        .map_err(|refusal| wefton_isolation_backends::project_view::refusal_line(&refusal))?;
    if let Some(path) = wefton_isolation_backends::project_view::drive_refusal(&project_dir, &found)
    {
        let text = wefton_contracts::project_autorun::refusal_text(
            wefton_contracts::project_autorun::REFUSED_DRIVE,
            Some(path),
            project_dir.to_str(),
        )
        .unwrap_or_default();
        return Err(format!("wefton: {text}"));
    }
    let covers =
        wefton_isolation_backends::host_inventory::covers_below(homes, data_dir, &project_dir)
            .map_err(|error| format!("wefton: {}", error.message))?;
    // The same Windows-drive red-list refusal as an agent's turn, from
    // the one shared function: on a drive that ignores letter case a
    // cover hides one spelling while the page can name any case alias
    // of it. A project's own settings and autorun entries guard no
    // secret and stay exempt, as in a turn; only a private key under
    // another name refuses. The refusal names the cure.
    {
        use wefton_isolation_backends::bwrap_launch::{DriveMask, drive_red_mask_meeting};
        let mut masked: Vec<DriveMask> = covers
            .iter()
            .map(|mask| DriveMask {
                host: mask.path.to_string_lossy().into_owned(),
                settings: false,
            })
            .collect();
        masked.extend(found.iter().map(|hidden| {
            DriveMask {
                host: project_dir
                    .join(&hidden.path)
                    .to_string_lossy()
                    .into_owned(),
                settings: !hidden.is_secret(),
            }
        }));
        let roots = [project_dir.as_path()];
        if let Some((root, host)) = drive_red_mask_meeting(&roots, &masked, drives) {
            return Err(format!(
                "wefton: the project in {} is on a Windows drive and holds a red-listed file ({}), so the page cannot be shown safely: names there ignore letter case but each cover hides one spelling, and the page could name another spelling of the same file (reason=red_list_drive_workspace). Move the project into the Linux home (for example ~/projects), or open the page through a local server (for example `python3 -m http.server` in the project, then open http://127.0.0.1:8000/page.html). / 專案（{}）在 Windows 磁碟上且含有受保護清單中的檔案（{}），無法安全顯示頁面：磁碟上的檔名不分大小寫，但每個遮蔽只遮住一種寫法。請把專案移到 Linux 家目錄（例如 ~/projects），或透過本機伺服器開啟頁面（例如在專案中執行 `python3 -m http.server`，再開啟 http://127.0.0.1:8000/page.html）。",
                root.display(),
                host.escape_debug(),
                root.display(),
                host.escape_debug(),
            ));
        }
    }
    // The union of both builders as relative paths, then the minimal
    // disjoint set: a cover below a covered folder is dropped, so no
    // mount target vanishes below a later cover.
    let mut covered: Vec<(String, bool)> = found
        .iter()
        .map(|hidden| (hidden.path.clone(), hidden.folder))
        .collect();
    for mask in &covers {
        let rel = mask.path.strip_prefix(&project_dir).map_err(|_| {
            format!(
                "wefton: a protected path is not below the project: {}",
                mask.path.display()
            )
        })?;
        covered.push((rel.to_string_lossy().into_owned(), mask.directory));
    }
    covered.sort();
    covered.dedup();
    let folders: std::collections::BTreeSet<String> = covered
        .iter()
        .filter(|(_, folder)| *folder)
        .map(|(path, _)| path.clone())
        .collect();
    covered.retain(|(path, _)| {
        !folders.iter().any(|folder| {
            path.len() > folder.len()
                && path.starts_with(folder)
                && path[folder.len()..].starts_with('/')
        })
    });
    let view = space_root.join(crate::web_fetch::PROJECT_VIEW);
    let mut binds = vec![bind];
    for (path, folder) in &covered {
        // Fail closed on a path that is not cleanly below the project.
        let clean = !path.is_empty()
            && std::path::Path::new(path)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !clean {
            return Err(format!(
                "wefton: a protected path is not below the project: {}",
                path.escape_debug()
            ));
        }
        // A cover is needed only while its path is what the walk saw:
        // a deleted file has nothing to read, but anything else that
        // changed under the walk refuses instead of guessing. A file
        // cover (`/dev/null`) lands on any non-directory, as in a turn:
        // regular files, Unix sockets, FIFOs and device nodes alike. A
        // link whose target is gone has nothing to read and needs no
        // cover, as in a turn (whose host view skips what does not
        // exist); a link to something present is covered at its own
        // name, and only a folder where a file should be refuses.
        let target = project_dir.join(path);
        match std::fs::symlink_metadata(&target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "wefton: cannot cover {}: {error}",
                    path.escape_debug()
                ));
            }
            Ok(meta) if *folder && !meta.is_dir() => {
                return Err(format!(
                    "wefton: cannot cover {}: not a folder",
                    path.escape_debug()
                ));
            }
            Ok(meta) if !*folder && meta.is_dir() => {
                return Err(format!(
                    "wefton: cannot cover {}: not a file",
                    path.escape_debug()
                ));
            }
            Ok(meta) if !*folder && meta.file_type().is_symlink() && !target.exists() => {
                continue;
            }
            Ok(_) => {}
        }
        let source = if *folder {
            empty_dir.to_path_buf()
        } else {
            PathBuf::from("/dev/null")
        };
        binds.push(LinuxBind {
            source_identity: "browser-project-cover".into(),
            source,
            destination: view.join(path),
            access: LinuxMountAccess::ReadOnly,
        });
    }
    Ok(binds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_project_binds_cover_secrets_after_the_bind() {
        // The bind plus its covers, in mount order: the project
        // read-only at the view, then one cover over each protected
        // path (.env by red-list name, a key by content, a user-listed
        // secret), and nothing over the plain page beside them.
        let base =
            std::env::temp_dir().join(format!("wefton-project-binds-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        std::fs::write(repo.join(".env"), "TOKEN=example-value\n").unwrap();
        std::fs::write(
            repo.join("deploy.key"),
            concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n"),
        )
        .unwrap();
        std::fs::write(repo.join("secret.txt"), "do not show").unwrap();
        std::fs::write(
            data.join("red-list.txt"),
            format!("{}/secret.txt\n", repo.display()),
        )
        .unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let binds = project_binds(&space, Some(&repo.to_string_lossy()), &empty, &[], &data)
            .expect("covers build");
        assert!(
            binds.len() >= 4,
            "the bind plus three covers: {:?}",
            binds
                .iter()
                .map(|bind| &bind.destination)
                .collect::<Vec<_>>()
        );
        assert_eq!(binds[0].source, repo);
        assert_eq!(binds[0].destination, space.join("project"));
        let view = space.join("project");
        for name in [".env", "deploy.key", "secret.txt"] {
            assert!(
                binds[1..]
                    .iter()
                    .any(|bind| bind.destination == view.join(name)
                        && bind.source.as_os_str() == "/dev/null"),
                "{name} is covered: {:?}",
                binds
                    .iter()
                    .map(|bind| &bind.destination)
                    .collect::<Vec<_>>()
            );
        }
        assert!(
            !binds[1..]
                .iter()
                .any(|bind| bind.destination == view.join("page.html")),
            "the plain page stays readable"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_project_binds_refuses_red_list_on_a_windows_drive() {
        // A project on a Windows drive (synthetic drives, so this runs
        // on every host) that holds anything on the red list refuses
        // like an agent's turn does: DrvFs ignores letter case while a
        // cover hides one spelling, so `.ENV` would read past the
        // cover over `.env`. The refusal names the cure.
        let base =
            std::env::temp_dir().join(format!("wefton-project-drive-{}", std::process::id()));
        let data = base.join("data");
        // One project per builder: a red-listed name (the covers), a
        // lowercase private key under another name, and one under an
        // innocent name (the walk, which the odd-spelling check lets
        // through).
        let dot_env = base.join("repo-env");
        let key = base.join("repo-key");
        let notes = base.join("repo-notes");
        for repo in [&dot_env, &key, &notes] {
            std::fs::create_dir_all(repo).unwrap();
            std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        }
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(dot_env.join(".env"), "TOKEN=example-value\n").unwrap();
        std::fs::write(
            key.join("deploy.key"),
            concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n"),
        )
        .unwrap();
        std::fs::write(
            notes.join("notes.txt"),
            concat!("-----BEGIN ", "PRIVATE KEY-----\nbody\n"),
        )
        .unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let drives = vec![base.clone()];
        for repo in [&dot_env, &key, &notes] {
            let refusal = project_binds_with_drives(
                &space,
                Some(&repo.to_string_lossy()),
                &empty,
                &[],
                &data,
                &drives,
            )
            .err()
            .expect("a red-listed project on a drive refuses");
            assert!(
                refusal.contains("red_list_drive_workspace"),
                "the refusal names the reason: {refusal}"
            );
            assert!(
                refusal.contains("Linux home") && refusal.contains("local server"),
                "the refusal names the cure: {refusal}"
            );
            // Off any drive the same project binds with its covers.
            project_binds_with_drives(
                &space,
                Some(&repo.to_string_lossy()),
                &empty,
                &[],
                &data,
                &[],
            )
            .expect("off a drive the project binds");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_project_binds_settings_only_project_on_a_drive_opens() {
        // A project's own settings files guard no secret and stay
        // exempt on a drive, as in a turn: only real secrets refuse.
        let base =
            std::env::temp_dir().join(format!("wefton-project-drive-ok-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        // Program settings, hidden but on no red list: exempt on a
        // drive, as in a turn.
        std::fs::write(repo.join("opencode.json"), "{}\n").unwrap();
        // A command-line folder and a symlinked settings file are the
        // project's own too: hidden, covered, and exempt on a drive.
        std::fs::create_dir_all(repo.join(".claude")).unwrap();
        std::fs::write(repo.join(".claude").join("settings.json"), "{}\n").unwrap();
        std::fs::create_dir_all(repo.join("scripts")).unwrap();
        std::fs::write(repo.join("scripts").join("envrc"), "export SHOP=1\n").unwrap();
        std::os::unix::fs::symlink("scripts/envrc", repo.join(".envrc")).unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let drives = vec![base.clone()];
        let binds = project_binds_with_drives(
            &space,
            Some(&repo.to_string_lossy()),
            &empty,
            &[],
            &data,
            &drives,
        )
        .expect("a settings-only project on a drive opens");
        let view = space.join("project");
        for name in ["opencode.json", ".claude", "scripts/envrc"] {
            assert!(
                binds[1..]
                    .iter()
                    .any(|bind| bind.destination == view.join(name)),
                "{name} is still covered: {:?}",
                binds
                    .iter()
                    .map(|bind| &bind.destination)
                    .collect::<Vec<_>>()
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_project_binds_covers_sockets_and_symlinked_settings() {
        // Sockets, FIFOs and device nodes in the project are covered
        // with `/dev/null` and do not stop the page; a symlinked
        // settings file covers its resolved target, as in a turn.
        let base =
            std::env::temp_dir().join(format!("wefton-project-special-{}", std::process::id()));
        let data = base.join("data");
        let repo = base.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("page.html"), "<title>shop</title>").unwrap();
        let _sock =
            std::os::unix::net::UnixListener::bind(repo.join("dev.sock")).expect("socket binds");
        std::fs::create_dir_all(repo.join("scripts")).unwrap();
        std::fs::write(repo.join("scripts").join("envrc"), "export SHOP=1\n").unwrap();
        std::os::unix::fs::symlink("scripts/envrc", repo.join(".envrc")).unwrap();
        let space = data.join("browser").join("space-a");
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let binds = project_binds(&space, Some(&repo.to_string_lossy()), &empty, &[], &data)
            .expect("specials and links do not stop the page");
        let view = space.join("project");
        for name in ["dev.sock", "scripts/envrc"] {
            assert!(
                binds[1..]
                    .iter()
                    .any(|bind| bind.destination == view.join(name)
                        && bind.source.as_os_str() == "/dev/null"),
                "{name} is covered with /dev/null: {:?}",
                binds
                    .iter()
                    .map(|bind| &bind.destination)
                    .collect::<Vec<_>>()
            );
        }
        assert!(
            !binds[1..]
                .iter()
                .any(|bind| bind.destination == view.join("page.html")),
            "the plain page stays readable"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
