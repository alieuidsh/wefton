//! The answer of a runtime sign-in check, and the words for a check that could
//! not run. Such a check is neither "expired" nor "fine".

use wefton_execution_ports::person_login::PersonVars;

/// Why the sign-in check could not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unchecked {
    SandboxUnavailable,
    ProgramMissing,
    ProgramChanged,
    SignInFileUnavailable,
    TimedOut,
    CleanupUnconfirmed,
    UnreadableAnswer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignIn {
    Ok,
    Expired,
    Unchecked(Unchecked),
    /// wefton has no sign-in check for this runtime.
    NoCheck,
}

impl SignIn {
    /// The answer for a runtime with several accounts: one that works is
    /// enough; it is expired only when every account is.
    pub(crate) fn of_accounts(answers: &[SignIn]) -> SignIn {
        if answers.contains(&SignIn::Ok) {
            return SignIn::Ok;
        }
        answers
            .iter()
            .copied()
            .find(|answer| matches!(answer, SignIn::Unchecked(_)))
            .or_else(|| answers.first().copied())
            .unwrap_or(SignIn::NoCheck)
    }
}

/// The short name people know the runtime by.
pub(crate) fn tool_name(runtime: &str) -> &str {
    runtime.rsplit('.').next().unwrap_or(runtime)
}

/// Sign-in presence for runtimes WITHOUT a program probe (everything
/// but Codex, Muse and Grok, which keep theirs): the sign-in file or
/// key tells. Absent = signed out (or never signed in); present =
/// signed in as far as anyone can tell without starting the program;
/// unknown = no check, as before. `home` is the account's home for
/// login files, `data_dir` the wefton data dir for manifest checks.
/// Pure over its inputs but the pi key, which lives in this process's
/// environment, like the launch reads it.
pub(crate) fn presence_sign_in_at(
    runtime: &str,
    home: Option<&std::path::Path>,
    data_dir: Option<&std::path::Path>,
    vars: &PersonVars,
) -> SignIn {
    let canonical = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
    // pi runs on an API key, never on a vendor login file; the manifest
    // names the key.
    if canonical == "pi.pi" {
        #[cfg(target_os = "linux")]
        if let Some(dir) = data_dir
            && !crate::api_route_command::pi_route_rows(dir).is_empty()
        {
            return SignIn::Ok;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = data_dir;
        return match std::env::var_os("WEFTON_API_KEY") {
            Some(key) if !key.is_empty() => SignIn::Ok,
            _ => SignIn::Expired,
        };
    }
    presence_files_at(&canonical, home, data_dir, vars)
}

#[cfg(target_os = "linux")]
fn presence_files_at(
    canonical: &str,
    _home: Option<&std::path::Path>,
    data_dir: Option<&std::path::Path>,
    _vars: &PersonVars,
) -> SignIn {
    if let Some(root) = data_dir {
        if matches!(
            canonical,
            "openai.codex" | "meta.muse" | "xai.grok" | "github.copilot" | "google.agy"
        ) {
            return match wefton_isolation_backends::login_holder::check_rights(root, canonical) {
                Ok(true) => SignIn::Ok,
                Ok(false) => SignIn::Expired,
                Err(_) => SignIn::Unchecked(Unchecked::SignInFileUnavailable),
            };
        }
        // A community manifest's current file or environment check.
        if let Some(outcome) = super::runtime_reporting::sign_in_presence(root, canonical) {
            use wefton_sign_in::login_health::ProbeOutcome;
            return match outcome {
                ProbeOutcome::Ok => SignIn::Ok,
                ProbeOutcome::NotLoggedIn | ProbeOutcome::Revoked | ProbeOutcome::RefreshReused => {
                    SignIn::Expired
                }
                ProbeOutcome::Unknown(_) => SignIn::NoCheck,
            };
        }
    }
    SignIn::NoCheck
}

#[cfg(not(target_os = "linux"))]
fn presence_files_at(
    _canonical: &str,
    _home: Option<&std::path::Path>,
    _data_dir: Option<&std::path::Path>,
    _vars: &PersonVars,
) -> SignIn {
    SignIn::NoCheck
}

impl Unchecked {
    const ALL: [Unchecked; 7] = [
        Self::SandboxUnavailable,
        Self::ProgramMissing,
        Self::ProgramChanged,
        Self::SignInFileUnavailable,
        Self::TimedOut,
        Self::CleanupUnconfirmed,
        Self::UnreadableAnswer,
    ];

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::SandboxUnavailable => "sandbox_unavailable",
            Self::ProgramMissing => "program_missing",
            Self::ProgramChanged => "program_changed",
            Self::SignInFileUnavailable => "sign_in_file_unavailable",
            Self::TimedOut => "timed_out",
            Self::CleanupUnconfirmed => "cleanup_unconfirmed",
            Self::UnreadableAnswer => "unreadable_answer",
        }
    }

    pub(crate) fn from_code(code: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|why| why.code() == code)
            .unwrap_or(Self::UnreadableAnswer)
    }

    fn reason(self) -> (&'static str, &'static str) {
        match self {
            Self::SandboxUnavailable => ("the sandbox could not start", "沙箱無法啟動"),
            Self::ProgramMissing => ("the program is missing", "找不到程式"),
            Self::ProgramChanged => (
                "the program is not the one that was set up",
                "程式和設定時的不同",
            ),
            Self::SignInFileUnavailable => (
                "the sign-in file is missing or cannot be used",
                "登入檔案不存在或無法使用",
            ),
            Self::TimedOut => ("the check ran out of time", "檢查逾時"),
            Self::CleanupUnconfirmed => (
                "the check could not be ended cleanly",
                "檢查程序無法確認已結束",
            ),
            Self::UnreadableAnswer => (
                "the program's answer was not understood",
                "無法解讀程式的回應",
            ),
        }
    }

    /// The command that moves this forward.
    pub(crate) fn next(self, runtime: &str) -> String {
        match self {
            Self::ProgramMissing | Self::ProgramChanged => {
                wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                    .flag("runtime", runtime)
                    .to_string()
            }
            Self::SignInFileUnavailable => {
                wefton_contracts::runtime_list::aliases::login_command(runtime)
                    .unwrap_or("wefton doctor")
                    .to_owned()
            }
            Self::TimedOut | Self::CleanupUnconfirmed => "wefton status".to_owned(),
            Self::SandboxUnavailable | Self::UnreadableAnswer => "wefton doctor".to_owned(),
        }
    }

    /// One sentence in English and one in Traditional Chinese.
    pub(crate) fn sentences(self, runtime: &str) -> (String, String) {
        let tool = tool_name(runtime);
        let (en, zh) = self.reason();
        let next = self.next(runtime);
        (
            format!("sign-in of {tool}: could not be checked: {en}. Next: {next}"),
            format!("{tool} 的登入：無法檢查：{zh}。下一步：{next}"),
        )
    }

    /// The `--json` fields.
    pub(crate) fn json(self, runtime: &str) -> serde_json::Value {
        let (en, zh) = self.sentences(runtime);
        serde_json::json!({
            "runtime": runtime,
            "reason": self.code(),
            "message": en,
            "message_zh_tw": zh,
            "next": self.next(runtime),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home dir of this test's own, removed at the end.
    struct Home {
        dir: std::path::PathBuf,
    }

    impl Home {
        fn named(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("wefton-presence-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("home dir");
            Self { dir }
        }

        fn write(&self, relative: &str) {
            let path = self.dir.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
            std::fs::write(&path, b"stand-in").expect("sign-in file");
        }

        fn mkdir(&self, relative: &str) {
            std::fs::create_dir_all(self.dir.join(relative)).expect("sign-in dir");
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn copilot_without_its_file_is_signed_out() {
        use std::os::unix::fs::PermissionsExt;
        let home = Home::named("copilot-absent");
        let data = Home::named("copilot-data");
        // Even if the person's terminal is signed in, wefton checks ONLY `<data>/logins/`.
        home.write(".copilot/config.json");
        assert_eq!(
            presence_sign_in_at(
                "github.copilot",
                Some(&home.dir),
                Some(&data.dir),
                &PersonVars::none()
            ),
            SignIn::Expired,
            "never signed in is signed out"
        );
        data.write("logins/github.copilot/config.json");
        std::fs::set_permissions(
            data.dir.join("logins"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            data.dir.join("logins/github.copilot"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            data.dir.join("logins/github.copilot/config.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert_eq!(
            presence_sign_in_at(
                "github.copilot",
                Some(&home.dir),
                Some(&data.dir),
                &PersonVars::none()
            ),
            SignIn::Ok
        );
        // The bare spelling answers the same.
        let bare = Home::named("copilot-bare");
        assert_eq!(
            presence_sign_in_at(
                "copilot",
                Some(&home.dir),
                Some(&bare.dir),
                &PersonVars::none()
            ),
            SignIn::Expired
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn agy_without_its_login_dir_is_signed_out() {
        use std::os::unix::fs::PermissionsExt;
        let home = Home::named("agy-absent");
        let data = Home::named("agy-data");
        home.mkdir(".gemini/antigravity-cli");
        assert_eq!(
            presence_sign_in_at(
                "google.agy",
                Some(&home.dir),
                Some(&data.dir),
                &PersonVars::none()
            ),
            SignIn::Expired,
            "never signed in is signed out"
        );
        data.write("logins/google.agy/antigravity-oauth-token-unified");
        std::fs::set_permissions(
            data.dir.join("logins"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            data.dir.join("logins/google.agy"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(
            data.dir
                .join("logins/google.agy/antigravity-oauth-token-unified"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert_eq!(
            presence_sign_in_at(
                "google.agy",
                Some(&home.dir),
                Some(&data.dir),
                &PersonVars::none()
            ),
            SignIn::Ok
        );
    }

    #[test]
    fn pi_without_its_key_is_signed_out() {
        struct EnvGuard {
            previous: Option<std::ffi::OsString>,
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                // SAFETY: this test is the only reader and writer of
                // WEFTON_API_KEY in this binary.
                #[allow(unsafe_code)]
                unsafe {
                    if let Some(value) = self.previous.take() {
                        std::env::set_var("WEFTON_API_KEY", value);
                    } else {
                        std::env::remove_var("WEFTON_API_KEY");
                    }
                }
            }
        }
        let previous = std::env::var_os("WEFTON_API_KEY");
        let _guard = EnvGuard { previous };
        // SAFETY: guarded above.
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var("WEFTON_API_KEY");
        }
        assert_eq!(
            presence_sign_in_at("pi.pi", None, None, &PersonVars::none()),
            SignIn::Expired
        );
        // SAFETY: guarded above.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("WEFTON_API_KEY", "");
        }
        assert_eq!(
            presence_sign_in_at("pi.pi", None, None, &PersonVars::none()),
            SignIn::Expired
        );
        // SAFETY: guarded above.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("WEFTON_API_KEY", "stand-in-key");
        }
        assert_eq!(
            presence_sign_in_at("pi.pi", None, None, &PersonVars::none()),
            SignIn::Ok
        );
    }

    #[test]
    fn runtimes_without_a_known_place_keep_no_check() {
        let home = Home::named("unknown-runtime");
        assert_eq!(
            presence_sign_in_at(
                "unverified.demo",
                Some(&home.dir),
                None,
                &PersonVars::none()
            ),
            SignIn::NoCheck
        );
    }
}
