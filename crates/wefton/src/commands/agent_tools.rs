//! Slim CLI verbs for the typed agent tools: `wefton search`,
//! `wefton relations`, `wefton outline`, `wefton index-status`.
//! Same meaning as the MCP tools for runtimes without the machine
//! channel; both project from `agent_facade`.
use super::{GroupEntry, WindowsState};

pub(super) fn entries() -> [GroupEntry; 4] {
    [
        GroupEntry {
            group: "search",
            linux: Some(search_cli),
            windows: Some(search_cli),
            windows_state: WindowsState::Native,
        },
        GroupEntry {
            group: "relations",
            linux: Some(relations_cli),
            windows: None,
            windows_state: WindowsState::Pending("not_registered"),
        },
        GroupEntry {
            group: "outline",
            linux: Some(outline_cli),
            windows: None,
            windows_state: WindowsState::Pending("not_registered"),
        },
        GroupEntry {
            group: "index-status",
            linux: Some(status_cli),
            windows: Some(status_cli),
            windows_state: WindowsState::Native,
        },
    ]
}

fn translate_cli(
    argv: &[String],
    flags: &[wefton_feature_ports::commands::flags::Flag],
    outline: bool,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::commands::flags::find;
    let mut args = argv.to_vec();
    let mut locations = Vec::new();
    let mut scoped = Vec::new();
    let mut i = 1;
    while i < args.len() {
        if let Some(text) = args[i].strip_prefix("--") {
            let (name, inline) = text
                .split_once('=')
                .map_or((text, false), |(n, _)| (n, true));
            let flag = find(flags, name);
            if let Some(flag) = flag.filter(|f| f.value.is_some()) {
                let idx = if inline { i } else { i + 1 };
                if idx < args.len() && flag.value == Some("path") {
                    if name == "path" {
                        scoped.push((idx, inline));
                    } else {
                        locations.push((idx, inline));
                    }
                }
                if !inline {
                    i += 1;
                }
            }
        } else if outline {
            scoped.push((i, false));
        }
        i += 1;
    }
    for (idx, inline) in locations {
        let (prefix, value) = if inline {
            let (a, b) = args[idx].split_once('=').unwrap();
            (format!("{a}="), b.to_owned())
        } else {
            (String::new(), args[idx].clone())
        };
        args[idx] = format!(
            "{prefix}{}",
            crate::context_defaults::translate_cli_path(&value)?
        );
    }
    let mut root = None;
    for i in 1..args.len() {
        if let Some(value) = args[i].strip_prefix("--worktree=") {
            root = Some(std::path::PathBuf::from(value));
        } else if args[i] == "--worktree" && i + 1 < args.len() {
            root = Some(std::path::PathBuf::from(&args[i + 1]));
        }
    }
    if root.is_none() {
        root = std::env::current_dir().ok();
    }
    let root = root
        .as_deref()
        .map(|p| p.ancestors().find(|d| d.join(".git").exists()).unwrap_or(p));
    for (idx, inline) in scoped {
        let (prefix, value) = if inline {
            let (a, b) = args[idx].split_once('=').unwrap();
            (format!("{a}="), b.to_owned())
        } else {
            (String::new(), args[idx].clone())
        };
        let translated = crate::context_defaults::translate_cli_path(&value)?;
        let value = if translated != value {
            let invalid = || wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                message: "path must be inside the worktree / 路徑必須位於工作目錄內".into(),
                details: Default::default(),
            };
            let relative = std::path::Path::new(&translated)
                .strip_prefix(root.ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            if relative
                .components()
                .any(|p| matches!(p, std::path::Component::ParentDir))
            {
                return Err(invalid());
            }
            relative.to_string_lossy().into_owned()
        } else {
            value
        };
        args[idx] = format!("{prefix}{value}");
    }
    Ok(args)
}

macro_rules! cli_wrapper {
    ($name:ident, $function:ident, $flags:ident, $outline:expr) => {
        fn $name(
            argv: &[String],
            context: &wefton_feature_ports::commands::GlobalContext,
            out: &mut dyn std::io::Write,
        ) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
            let args = translate_cli(
                argv,
                wefton_feature_ports::commands::flags::$flags,
                $outline,
            )?;
            crate::agent_facade::$function(&args, context, out)
        }
    };
}
cli_wrapper!(search_cli, search_run, AGENT_SEARCH, false);
cli_wrapper!(relations_cli, relations_run, AGENT_RELATIONS, false);
cli_wrapper!(outline_cli, outline_run, AGENT_OUTLINE, true);
cli_wrapper!(status_cli, status_run, AGENT_STATUS, false);

#[cfg(all(test, target_os = "linux"))]
mod wsl_cli_tests {
    use super::translate_cli;
    use wefton_feature_ports::commands::flags;
    use wefton_isolation_backends::wsl::{self, WslVersion};

    #[test]
    fn windows_retrieval_paths_are_translated_and_scoped() {
        if wsl::detect() != Some(WslVersion::V2) {
            eprintln!("SKIP: requires WSL 2 and a mounted Windows drive");
            return;
        }
        let drives = wsl::host_windows_drives();
        let Some(drive) = drives.iter().find(|d| {
            d.file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_alphabetic())
        }) else {
            eprintln!("SKIP: requires WSL 2 and a mounted Windows drive");
            return;
        };
        let letter = drive.file_name().unwrap().to_str().unwrap();
        let root = drive.join("wefton fixture with spaces");
        let name = format!("{letter}:\\wefton fixture with spaces\\src\\one.rs");
        let argv = vec![
            "outline".into(),
            name.clone(),
            "--worktree".into(),
            root.display().to_string(),
        ];
        let result = translate_cli(&argv, flags::AGENT_OUTLINE, true).unwrap();
        assert_eq!(result[1], "src/one.rs");
        let argv = vec![
            "relations".into(),
            "thing".into(),
            format!("--path={name}"),
            "--worktree".into(),
            root.display().to_string(),
        ];
        let result = translate_cli(&argv, flags::AGENT_RELATIONS, false).unwrap();
        assert_eq!(result[2], "--path=src/one.rs");
        let outside = format!("{letter}:\\elsewhere\\one.rs");
        let argv = vec![
            "outline".into(),
            outside,
            "--worktree".into(),
            root.display().to_string(),
        ];
        assert!(translate_cli(&argv, flags::AGENT_OUTLINE, true).is_err());
        if let Some(missing) =
            ('c'..='z').find(|c| wsl::translate_drive_path(&format!("{c}:/x"), &drives).is_none())
        {
            let argv = vec![
                "search".into(),
                "thing".into(),
                "--index-dir".into(),
                format!("{missing}:\\missing"),
            ];
            let err = translate_cli(&argv, flags::AGENT_SEARCH, false).unwrap_err();
            assert!(
                err.message.contains("which is not mounted here"),
                "{}",
                err.message
            );
        }
    }
}
