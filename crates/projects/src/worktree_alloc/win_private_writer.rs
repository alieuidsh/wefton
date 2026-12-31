use super::fixed_error;
use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub struct PrivateWriterPaths<'a> {
    pub source_git_dir: &'a Path,
    pub destination: &'a Path,
    pub empty_hooks: &'a Path,
    pub empty_config: &'a Path,
}

pub struct PrivateWriterPlan {
    pub cwd: PathBuf,
    pub branch: String,
    pub commands: Vec<Vec<OsString>>,
}

fn invalid() -> WeftonError {
    fixed_error(
        ErrorCode::InvalidInput,
        "invalid Windows private writer allocation inputs",
        "win_private_writer_plan_invalid",
    )
}

fn absolute(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(
            path.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) {
            return false;
        }
    }
    path.to_str()
        .is_some_and(|text| !text.chars().any(char::is_control))
}

fn path_option(prefix: &str, path: &Path) -> OsString {
    let mut option = OsString::from(prefix);
    option.push(path);
    option
}

fn valid_branch(name: &str) -> bool {
    name.starts_with("wefton/")
        && name.len() <= 128
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
                && !part.contains("..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.".contains(&b))
        })
}

fn valid_identity(text: &str) -> bool {
    !text.is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)
}

impl PrivateWriterPlan {
    pub fn build(
        paths: &PrivateWriterPaths<'_>,
        branch: &str,
        reviewed_base: &str,
        identity: Option<&wefton_execution_ports::git_identity::GitIdentity>,
    ) -> Result<Self, WeftonError> {
        if !valid_branch(branch)
            || identity.is_some_and(|identity| {
                !valid_identity(&identity.name) || !valid_identity(&identity.email)
            })
            || reviewed_base.len() != 40
            || !reviewed_base
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || reviewed_base.bytes().all(|b| b == b'0')
            || ![
                paths.source_git_dir,
                paths.destination,
                paths.empty_hooks,
                paths.empty_config,
            ]
            .into_iter()
            .all(absolute)
        {
            return Err(invalid());
        }
        let key = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
        let source = key(paths.source_git_dir);
        let dest = key(paths.destination);
        let source_checkout = source.parent().ok_or_else(invalid)?;
        if dest.starts_with(source_checkout)
            || source.starts_with(&dest)
            || [paths.empty_hooks, paths.empty_config]
                .into_iter()
                .any(|p| key(p).starts_with(&dest) || key(p).starts_with(source_checkout))
        {
            return Err(invalid());
        }
        let metadata = paths.destination.join(".git");
        let prefix = [
            "--no-pager".into(),
            "--no-optional-locks".into(),
            path_option("--git-dir=", &metadata),
            path_option("--work-tree=", paths.destination),
            "-c".into(),
            path_option("core.hooksPath=", paths.empty_hooks),
            "-c".into(),
            path_option("core.attributesFile=", paths.empty_config),
            "-c".into(),
            path_option("core.excludesFile=", paths.empty_config),
            "-c".into(),
            "core.fsmonitor=false".into(),
            "-c".into(),
            "core.untrackedCache=false".into(),
            "-c".into(),
            "protocol.allow=never".into(),
            "-c".into(),
            "submodule.recurse=false".into(),
            "-c".into(),
            "gc.auto=0".into(),
        ];
        let mut tail = vec![
            vec![
                "init".into(),
                "--quiet".into(),
                "--template=".into(),
                "--object-format=sha1".into(),
            ],
            vec![
                "-c".into(),
                "protocol.file.allow=always".into(),
                "fetch".into(),
                "--no-tags".into(),
                "--no-recurse-submodules".into(),
                "--no-auto-maintenance".into(),
                "--no-write-fetch-head".into(),
                "--".into(),
                paths.source_git_dir.as_os_str().into(),
                reviewed_base.into(),
            ],
            vec![
                "checkout".into(),
                "-q".into(),
                "-b".into(),
                branch.into(),
                reviewed_base.into(),
                "--".into(),
            ],
            vec!["symbolic-ref".into(), "--quiet".into(), "HEAD".into()],
            vec![
                "rev-parse".into(),
                "--verify".into(),
                "HEAD^{commit}".into(),
            ],
        ];
        // The host pins the commit identity into the fresh tree:
        // the worker's commits carry it, never one the CLI invents.
        if let Some(identity) = identity {
            tail.push(vec![
                "config".into(),
                "user.name".into(),
                identity.name.clone().into(),
            ]);
            tail.push(vec![
                "config".into(),
                "user.email".into(),
                identity.email.clone().into(),
            ]);
        }
        Ok(Self {
            cwd: paths.destination.into(),
            branch: branch.into(),
            commands: tail
                .into_iter()
                .map(|step| prefix.iter().cloned().chain(step).collect())
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_writer_plan_pins_base_and_uses_only_one_local_fetch() {
        let root = PathBuf::from(if cfg!(windows) {
            r"C:\fixture\private-writer-plan"
        } else {
            "/fixture/private-writer-plan"
        });
        let source = root.join("repo/.git");
        let dest = root.join("writer");
        let hooks = root.join("scratch/hooks");
        let empty = root.join("scratch/empty");
        let mut paths = PrivateWriterPaths {
            source_git_dir: &source,
            destination: &dest,
            empty_hooks: &hooks,
            empty_config: &empty,
        };
        let oid = "0123456789abcdef0123456789abcdef01234567";
        let plan = PrivateWriterPlan::build(&paths, "wefton/p1/worker", oid, None).unwrap();
        assert_eq!(plan.cwd, dest);
        assert_eq!(plan.commands.len(), 5);
        assert_eq!(
            &plan.commands[1][20..24],
            ["-c", "protocol.file.allow=always", "fetch", "--no-tags"]
        );
        assert_eq!(plan.commands[1].last().unwrap(), oid);
        assert_eq!(plan.commands[2][24], oid);
        assert!(PrivateWriterPlan::build(&paths, "wefton/p1/worker", "HEAD", None).is_err());
        assert!(PrivateWriterPlan::build(&paths, "wefton/../worker", oid, None).is_err());
        let nested = source.join("another");
        paths.destination = &nested;
        assert!(PrivateWriterPlan::build(&paths, "wefton/p1/worker", oid, None).is_err());
    }

    #[test]
    fn private_writer_plan_pins_the_commit_identity() {
        let root = PathBuf::from(if cfg!(windows) {
            r"C:\fixture\private-writer-identity"
        } else {
            "/fixture/private-writer-identity"
        });
        let source = root.join("repo/.git");
        let dest = root.join("writer");
        let hooks = root.join("scratch/hooks");
        let empty = root.join("scratch/empty");
        let paths = PrivateWriterPaths {
            source_git_dir: &source,
            destination: &dest,
            empty_hooks: &hooks,
            empty_config: &empty,
        };
        let oid = "0123456789abcdef0123456789abcdef01234567";
        let identity = wefton_execution_ports::git_identity::GitIdentity {
            name: "Ada Lovelace".into(),
            email: "ada@example.com".into(),
        };
        let plan =
            PrivateWriterPlan::build(&paths, "wefton/p1/worker", oid, Some(&identity)).unwrap();
        assert_eq!(plan.commands.len(), 7);
        let tail = |index: usize| {
            plan.commands[index]
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            &tail(5)[tail(5).len() - 3..],
            ["config", "user.name", "Ada Lovelace"]
        );
        assert_eq!(
            &tail(6)[tail(6).len() - 3..],
            ["config", "user.email", "ada@example.com"]
        );
        let bad = wefton_execution_ports::git_identity::GitIdentity {
            name: "a\nb".into(),
            email: "ada@example.com".into(),
        };
        assert!(PrivateWriterPlan::build(&paths, "wefton/p1/worker", oid, Some(&bad)).is_err());
    }
}
