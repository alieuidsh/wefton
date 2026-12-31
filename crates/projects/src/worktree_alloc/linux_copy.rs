use super::{WorktreeAlloc, fixed_error};

mod size;
use size::{Watch, history_of, require_room};
use std::path::Path;
use std::time::Duration;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::git_identity::GitIdentity;
use wefton_execution_ports::process::{GitCopyTiming, GitRunPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Allow a minute without an advance in Git output or pack size.
const IDLE: Duration = Duration::from_secs(60);

fn unavailable() -> WeftonError {
    fixed_error(
        ErrorCode::IoError,
        "Could not initialize private worker Git metadata / 無法初始化工人專用 Git 中繼資料",
        "worker_git_copy_unavailable",
    )
}

pub(super) fn initialize(
    alloc: &WorktreeAlloc,
    repo: &str,
    path: &str,
    branch: &str,
    base: &str,
    identity: Option<&GitIdentity>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    let destination = Path::new(path);
    let source = Path::new(repo);
    if destination.starts_with(source.join(".git"))
        || source.starts_with(destination)
        || [repo, path]
            .iter()
            .any(|value| value.chars().any(char::is_control))
    {
        return Err(unavailable());
    }

    let mut env = ChildEnvironment::new();
    if let Some(path) = alloc._environment.get("PATH") {
        if path.chars().any(char::is_control) {
            return Err(unavailable());
        }
        env.insert("PATH".into(), path.clone());
    }
    env.extend([
        ("LC_ALL".into(), "C".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_ATTR_NOSYSTEM".into(), "1".into()),
        ("GIT_ALLOW_PROTOCOL".into(), "file".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_NO_LAZY_FETCH".into(), "1".into()),
        // Select the new metadata explicitly, including before init creates it.
        ("GIT_DIR".into(), ".git".into()),
        ("GIT_WORK_TREE".into(), ".".into()),
    ]);
    // Asked before anything is written: how much there is, and whether it fits.
    let elapsed = alloc
        ._git_run
        .monitored_git_clock()
        .map_err(|_| unavailable())?;
    let history = history_of(alloc, repo, base, &env, whose);
    // The folder was made empty just now and no agent has had it.
    let _filling = alloc
        ._git_run
        .filling_folder(destination)
        .map_err(|_| unavailable())?;
    require_room(alloc, destination, &history, true)?;
    let format = match base.len() {
        40 => "--object-format=sha1",
        64 => "--object-format=sha256",
        _ => return Err(unavailable()),
    };
    let mut steps = vec![
        vec![
            "init".to_owned(),
            "--quiet".into(),
            "--template=".into(),
            format.into(),
        ],
        vec![
            "fetch".into(),
            "--progress".into(),
            "--no-tags".into(),
            "--no-recurse-submodules".into(),
            "--no-auto-maintenance".into(),
            "--no-write-fetch-head".into(),
            "--".into(),
            repo.into(),
            base.into(),
        ],
        vec![
            "checkout".into(),
            "--progress".into(),
            "-b".into(),
            branch.into(),
            base.into(),
        ],
    ];
    // The host pins the commit identity into the fresh tree: the
    // worker's commits carry it, never one the CLI invents.
    if let Some(identity) = identity {
        steps.push(vec![
            "config".into(),
            "user.name".into(),
            identity.name.clone(),
        ]);
        steps.push(vec![
            "config".into(),
            "user.email".into(),
            identity.email.clone(),
        ]);
    }
    // The destination tree is made by wefton alone; it is not the person's
    // repository and has no stored folder yet.
    let made = wefton_foundation::git_repo::GitRepo::wefton_made();
    copy_steps(
        alloc._git_run.as_ref(),
        destination,
        &env,
        steps,
        &elapsed,
        Watch::new(history),
        &mut |timeout| {
            let keep = alloc
                ._git_run
                .snapshot_git_pack(source, destination, &mut || {
                    verify_pack(
                        alloc._git_run.as_ref(),
                        destination,
                        &env,
                        base,
                        timeout,
                        &made,
                    )
                })?;
            if !keep {
                require_room(alloc, destination, &history, false)?;
            }
            Ok(keep)
        },
        &made,
    )?;
    Ok(())
}

/// A pack that contains objects outside the requested closure could expose
/// unrelated refs or pruned history. The private repository must have exactly
/// the objects reachable from the requested commit, with no alternates.
fn verify_pack(
    git: &dyn GitRunPort,
    destination: &Path,
    env: &ChildEnvironment,
    base: &str,
    timeout: Duration,
    made: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    let elapsed = git.monitored_git_clock()?;
    let count = |args: &[&str]| {
        let remaining = timeout.saturating_sub(elapsed());
        if remaining.is_zero() {
            return None;
        }
        let args: Vec<String> = args.iter().map(|arg| (*arg).into()).collect();
        let out = git
            .run_git_with_timeout(destination, &args, env, remaining, made)
            .ok()?;
        (out.exit_code == 0)
            .then(|| String::from_utf8(out.stdout).ok())
            .flatten()
    };
    let in_pack = count(&["count-objects", "-v"]).and_then(|output| {
        output
            .lines()
            .find_map(|line| line.strip_prefix("in-pack: "))
            .and_then(|count| count.parse::<u64>().ok())
    });
    let reachable = count(&["rev-list", "--objects", "--count", "--missing=error", base])
        .and_then(|value| value.trim().parse::<u64>().ok());
    Ok(in_pack.is_some_and(|count| count != 0 && Some(count) == reachable))
}

#[allow(clippy::too_many_arguments)]
fn copy_steps(
    git: &dyn GitRunPort,
    destination: &Path,
    env: &ChildEnvironment,
    steps: Vec<Vec<String>>,
    elapsed: &dyn Fn() -> Duration,
    mut watch: Watch,
    snapshot: &mut dyn FnMut(Duration) -> Result<bool, WeftonError>,
    made: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    let budget = watch.budget();
    for args in steps {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            return Err(watch.stopped(&args, budget, true));
        }
        if args.first().is_some_and(|word| word == "fetch") && snapshot(remaining.min(IDLE))? {
            git.publish_copy_progress(99);
            continue;
        }
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            return Err(watch.stopped(&args, budget, true));
        }
        watch.begin_step();
        let result = git
            .run_git_while_busy(
                destination,
                &args,
                env,
                GitCopyTiming {
                    idle: IDLE,
                    remaining,
                    max_file_bytes: watch.max_file_bytes(),
                },
                &mut |said, bytes| {
                    let prior = watch.percent();
                    let advanced = watch.observe(said, bytes);
                    if watch.percent() != prior {
                        git.publish_copy_progress(watch.percent());
                    }
                    advanced
                },
                made,
            )
            .map_err(|error| match error.details.get("reason") {
                Some(JsonValue::String(reason)) if reason == "cleanup_unconfirmed" => error,
                Some(JsonValue::String(reason)) if reason == "git_copy_idle" => {
                    watch.stopped(&args, elapsed(), false)
                }
                Some(JsonValue::String(reason)) if reason == "git_copy_total" => {
                    watch.stopped(&args, budget, true)
                }
                _ => unavailable(),
            })?;
        if result.exit_code != 0 {
            return Err(unavailable());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_execution_ports::process::GitRunOutput;

    /// A repository so large that each step takes longer than a minute: a runner that
    /// stops it on a clock fails, one that waits while git works does not.
    #[derive(Default)]
    struct Slow {
        ran: Mutex<Vec<String>>,
        silent: bool,
    }

    fn stopped() -> WeftonError {
        fixed_error(ErrorCode::IoError, "stopped", "git_copy_idle")
    }

    impl GitRunPort for Slow {
        fn run_git(
            &self,
            _: &Path,
            _: &[String],
            _: &ChildEnvironment,
            _: Option<&[u8]>,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            Err(stopped())
        }

        fn run_git_while_busy(
            &self,
            _: &Path,
            args: &[String],
            _: &ChildEnvironment,
            timing: GitCopyTiming,
            observe: &mut wefton_execution_ports::process::GitCopyObserver<'_>,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            self.ran.lock().unwrap().push(args[0].clone());
            assert!(observe(
                b"Receiving objects:  40% (2/5), 1.20 GiB | 9 MiB/s\r",
                None
            ));
            assert_eq!(timing.idle, Duration::from_secs(60));
            if self.silent {
                return Err(stopped());
            }
            Ok(GitRunOutput {
                exit_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    }

    fn run(git: &Slow) -> Result<(), WeftonError> {
        let step = |name: &str| vec![name.to_owned()];
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        copy_steps(
            git,
            Path::new("/nowhere"),
            &ChildEnvironment::new(),
            vec![step("init"), step("fetch"), step("checkout")],
            &|| Duration::from_secs(90),
            Watch::new(Default::default()),
            &mut |_| Ok(false),
            &made,
        )
    }

    #[test]
    fn a_copy_that_takes_longer_than_a_minute_is_finished() {
        let git = Slow::default();
        run(&git).unwrap();
        assert_eq!(*git.ran.lock().unwrap(), ["init", "fetch", "checkout"]);
    }

    #[test]
    fn a_silent_copy_is_stopped_and_says_the_step_and_what_to_do() {
        let error = run(&Slow {
            silent: true,
            ..Slow::default()
        })
        .unwrap_err();
        assert!(error.message.contains("git init"), "{error:?}");
        assert!(error.message.contains("git fsck"), "{error:?}");
        assert!(error.message.contains("工人副本已停止"), "{error:?}");
        assert!(error.message.contains("40%"), "{error:?}");
    }
}
