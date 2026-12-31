use std::path::{Path, PathBuf};

/// Wefton's own sign-in candidates inside `data_dir` (`<data_dir>/logins/<vendor>/`).
/// Never inspects `$HOME` or the person's terminal sign-ins.
pub(crate) fn auto_login_candidates(
    runtime: &str,
    data_dir: Option<&Path>,
) -> Vec<(PathBuf, String)> {
    let Some(data_dir) = data_dir else {
        return Vec::new();
    };
    wefton_isolation_backends::bwrap_launch::login::login_candidates(runtime, data_dir)
}

#[cfg(test)]
pub(crate) fn auto_login_candidates_in(runtime: &str, data_dir: &Path) -> Vec<(PathBuf, String)> {
    wefton_isolation_backends::bwrap_launch::login::login_candidates(runtime, data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_come_from_data_dir_logins_only() {
        let data = Path::new("/tmp/wefton-data-candidates");
        assert_eq!(
            auto_login_candidates("github.copilot", Some(data)),
            vec![
                (data.join("logins/github.copilot"), "config.json".to_owned()),
                (data.join("logins/github.copilot"), "hosts.json".to_owned()),
                (data.join("logins/github.copilot"), "apps.json".to_owned()),
            ]
        );
        assert_eq!(
            auto_login_candidates("meta.muse", Some(data)),
            vec![(data.join("logins/meta.muse/muse"), "auth.json".to_owned())]
        );
        assert!(auto_login_candidates("openai.codex", None).is_empty());
    }
}
