use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "../runtime_community_command.rs"]
pub mod runtime_community_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(runtime_community_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "runtime",
        linux,
        // Community runtimes need Linux isolation: elsewhere the command is
        // known but refused with one bilingual line, never run.
        windows: Some(crate::n01_commands::linux_only),
        windows_state: WindowsState::Pending("linux_only"),
    }
}

#[cfg(test)]
mod windows_entry_tests {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    #[test]
    fn every_community_subcommand_is_refused_off_linux_without_effects() {
        let entry = super::entry();
        assert_eq!(
            entry.windows_state,
            super::WindowsState::Pending("linux_only")
        );
        let handler = entry.windows.expect("a Windows handler that refuses");
        let root =
            std::env::temp_dir().join(format!("wefton-community-win-{}", std::process::id()));
        let data_dir = root.join("data");
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: data_dir.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "win32".into(),
        };
        for argv in [
            &["runtime", "community"][..],
            &[
                "runtime",
                "community",
                "add",
                "--consent",
                "--binary",
                "C:\\demo.exe",
            ],
            &[
                "runtime",
                "community",
                "login",
                "unverified.demo",
                "--import",
            ],
            &["runtime", "community", "remove", "unverified.demo"],
            &["runtime", "community", "list", "--json"],
            &["runtime", "--data-dir", "C:\\elsewhere"],
        ] {
            let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
            let mut out = Vec::new();
            let error = handler(&argv, &context, &mut out).expect_err("refused off Linux");
            assert_eq!(error.code, ErrorCode::Unsupported, "{argv:?}");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("linux_only".into())),
                "{argv:?}"
            );
            let (english, chinese) = error.message.split_once(" / ").expect("bilingual line");
            assert!(
                english.is_ascii() && english.contains("only on Linux"),
                "{argv:?}"
            );
            assert!(chinese.contains("Linux") && !chinese.is_ascii(), "{argv:?}");
            assert!(!error.message.contains('\n'), "{argv:?}");
            assert!(out.is_empty(), "{argv:?}");
        }
        assert!(!root.exists(), "a refusal never creates the data directory");
    }
}
