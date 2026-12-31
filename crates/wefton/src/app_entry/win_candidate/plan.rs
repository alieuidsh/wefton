use super::{CandidateRequest, ErrorCode, WeftonError, refuse};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Component, Path},
};

pub struct CollectorPaths<'a> {
    pub git: &'a Path,
    pub git_dir: &'a Path,
    pub work_tree: &'a Path,
    pub empty_hooks: &'a Path,
    pub empty_config: &'a Path,
    pub scratch: &'a Path,
    pub temp: &'a Path,
    pub system_root: &'a Path,
    pub com_spec: &'a Path,
    pub closure_path: &'a [std::path::PathBuf],
}

pub struct CollectorPlan {
    pub program: OsString,
    pub env: BTreeMap<&'static str, OsString>,
    pub commands: [Vec<OsString>; 5],
}

fn keyed(key: &str, value: &Path) -> OsString {
    let mut field = OsString::from(key);
    field.push(value);
    field
}

fn absolute_without_parent(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
}

impl CollectorPlan {
    pub fn build(
        request: &CandidateRequest<'_>,
        path: &CollectorPaths<'_>,
    ) -> Result<Self, WeftonError> {
        request.validate()?;
        let bad = || refuse(ErrorCode::InvalidInput, "win_candidate_paths_invalid");
        if ![
            path.git,
            path.git_dir,
            path.work_tree,
            path.empty_hooks,
            path.empty_config,
            path.scratch,
            path.temp,
            path.system_root,
            path.com_spec,
        ]
        .iter()
        .all(|p| absolute_without_parent(p))
            || path.closure_path.is_empty()
            || !path.closure_path.iter().all(|p| absolute_without_parent(p))
            || path.work_tree.starts_with(path.scratch)
            || path.scratch.starts_with(path.work_tree)
            || ![path.git_dir, path.empty_hooks, path.empty_config, path.temp]
                .iter()
                .all(|p| *p != path.scratch && p.starts_with(path.scratch))
            || path.git.starts_with(path.work_tree)
            || path
                .closure_path
                .iter()
                .any(|p| p.starts_with(path.work_tree))
        {
            return Err(bad());
        }

        let mut env = BTreeMap::new();
        for (name, value) in [
            ("SystemRoot", path.system_root),
            ("windir", path.system_root),
            ("ComSpec", path.com_spec),
            ("HOME", path.scratch),
            ("USERPROFILE", path.scratch),
            ("APPDATA", path.scratch),
            ("LOCALAPPDATA", path.scratch),
            ("TEMP", path.temp),
            ("TMP", path.temp),
            (
                "GIT_CEILING_DIRECTORIES",
                path.work_tree.parent().ok_or_else(bad)?,
            ),
            ("GIT_DIR", path.git_dir),
            ("GIT_WORK_TREE", path.work_tree),
            ("GIT_CONFIG_SYSTEM", path.empty_config),
            ("GIT_CONFIG_GLOBAL", path.empty_config),
        ] {
            env.insert(name, value.as_os_str().into());
        }
        for (name, value) in [
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_OPTIONAL_LOCKS", "0"),
        ] {
            env.insert(name, OsString::from(value));
        }
        env.insert(
            "PATH",
            std::env::join_paths(path.closure_path).map_err(|_| bad())?,
        );

        let prefix = [
            "--no-pager".into(),
            "--no-optional-locks".into(),
            keyed("--git-dir=", path.git_dir),
            keyed("--work-tree=", path.work_tree),
            "-c".into(),
            keyed("core.hooksPath=", path.empty_hooks),
            "-c".into(),
            "core.fsmonitor=false".into(),
            "-c".into(),
            "core.untrackedCache=false".into(),
            "-c".into(),
            keyed("core.attributesFile=", path.empty_config),
            "-c".into(),
            keyed("core.excludesFile=", path.empty_config),
            "-c".into(),
            "protocol.allow=never".into(),
            "-c".into(),
            "submodule.recurse=false".into(),
            "-c".into(),
            "gc.auto=0".into(),
        ];
        let branch = format!("refs/heads/{}", request.assigned_branch);
        let base = format!("^{}", request.expected_base);
        let commands: [&[&str]; 5] = [
            &["symbolic-ref", "--quiet", "HEAD"],
            &["rev-parse", "--verify", "HEAD^{commit}"],
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=all",
            ],
            &["rev-list", "--parents", "-n", "1", request.nominated_tip],
            &["bundle", "create", "-", &branch, &base],
        ];
        Ok(Self {
            program: path.git.as_os_str().into(),
            env,
            commands: commands.map(|args| {
                prefix
                    .iter()
                    .cloned()
                    .chain(args.iter().map(|arg| OsString::from(*arg)))
                    .collect()
            }),
        })
    }
}
