use std::time::{Duration, Instant};
use wefton_execution_ports::process::{
    ControlFdPurpose, ControlFdRef, InheritedFd, ProcessSpawnRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_process::process_group::controls;

use super::{Scope, ScopeLimits, SealedFilter};

/// A filter file lent to one spawn through the fd registry: unregistered
/// when the prepared launch is dropped, after the spawn.
struct RegisteredFilter(ControlFdRef);

impl Drop for RegisteredFilter {
    fn drop(&mut self) {
        controls::unregister(&self.0);
    }
}

/// A filter file lent to one spawn through the fd registry, for launches
/// that seal a decomposed command (program plus arguments) instead of a
/// whole request: the inherited fd for the request's controls plus the
/// guard that unregisters it after the spawn. The caller keeps the guard
/// alive until the spawn finished.
pub struct InheritedFilter {
    fd: InheritedFd,
    _guard: RegisteredFilter,
}

impl InheritedFilter {
    /// Dup `filter` into the registry and name it for `--seccomp`: the
    /// returned fd carries the number the launch must pass to bubblewrap.
    /// Fails closed when the registry or the number is unusable.
    pub fn create(filter: &SealedFilter) -> Result<Self, WeftonError> {
        let source = filter
            .duplicate()
            .map_err(|_| refusal("sandbox_seccomp_unavailable"))?;
        let source =
            controls::register(source).map_err(|_| refusal("sandbox_seccomp_unavailable"))?;
        let Some(target) = controls::fd_number(&source).filter(|target| *target >= 3) else {
            controls::unregister(&source);
            return Err(refusal("sandbox_seccomp_unavailable"));
        };
        Ok(Self {
            fd: InheritedFd {
                target,
                source: source.clone(),
                purpose: ControlFdPurpose::SeccompFilter,
            },
            _guard: RegisteredFilter(source),
        })
    }

    /// The inherited fd to add to the spawn request's controls.
    pub fn control(&self) -> &InheritedFd {
        &self.fd
    }

    /// The number to name in `--seccomp <fd>`.
    pub fn fd_number(&self) -> u32 {
        self.fd.target
    }

    /// Inherit the lent filter in `command`'s child, for launches that
    /// spawn a command instead of a request: rewind and clear
    /// close-on-exec, like [`SealedFilter::arm`](super::SealedFilter::arm).
    /// Install after any scope wrap. The guard must stay alive until the
    /// spawn finished.
    pub fn arm(&self, command: &mut std::process::Command) {
        // The target came from a live fd number, so the cast cannot wrap.
        debug_assert!(std::os::fd::RawFd::try_from(self.fd.target).is_ok());
        crate::sealed_filter::arm_fd(self.fd.target as std::os::fd::RawFd, command);
    }
}

const SCOPE_UNAVAILABLE: &str = "sandbox_user_scope_unavailable";

/// Launch-to-ready bound: scope detection never waits longer than the cap
/// the app resolved for this launch, no matter how generous the turn
/// deadline is.
pub(crate) fn launch_detect_budget(remaining: Duration, cap: Duration) -> Duration {
    remaining.min(cap)
}

pub(super) fn refusal(reason: &'static str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Linux sandbox launch controls unavailable / Linux 沙盒啟動控制無法使用".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

/// Bubblewrap ends at 9,000 words with a sentence nobody can use, so a
/// launch is refused at 8,900 with one of its own.
const MAX_WORDS: usize = 8_900;

/// The host folder with the most cover words in `mounts`: what the refusal
/// names. Covers stand at their `/host` targets.
fn worst_folder(mounts: &[String]) -> Option<String> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut words = mounts.iter().peekable();
    while let Some(word) = words.next() {
        // A cover is `--tmpfs TARGET` or `--ro-bind /dev/null TARGET`.
        let target = if word == "--tmpfs" {
            words.next()
        } else if word == "--ro-bind"
            && words
                .peek()
                .is_some_and(|source| source.as_str() == "/dev/null")
        {
            words.next();
            words.next()
        } else {
            continue;
        };
        let Some(target) = target else { continue };
        let Some(host) = target.strip_prefix("/host") else {
            continue;
        };
        // The top of the covered folder, as a host path: a home opening
        // names its folder (`/home/<user>/<folder>`), shorter paths whole.
        let depth = if host.starts_with("/home/") { 4 } else { 3 };
        let top: String = host.split('/').take(depth).collect::<Vec<_>>().join("/");
        if top.len() > 1 {
            *counts.entry(top).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(top, _)| top)
}

fn too_much_to_hide(mounts: &[String], words: usize, cap: usize) -> WeftonError {
    let mut refused = refusal("sandbox_too_much_to_hide");
    refused.details.insert(
        "words".into(),
        JsonValue::Number(JsonNumber::Unsigned(words as u64)),
    );
    refused.details.insert(
        "cap".into(),
        JsonValue::Number(JsonNumber::Unsigned(cap as u64)),
    );
    refused.message = match worst_folder(mounts) {
        Some(folder) => format!(
            "too much to hide in {folder}: open a smaller folder / 「{folder}」需要隱藏的內容太多：請開放較小的資料夾。"
        ),
        None => {
            "too much to hide: open a smaller folder / 需要隱藏的內容太多：請開放較小的資料夾。"
                .to_owned()
        }
    };
    refused
}

pub struct PreparedBwrap {
    request: ProcessSpawnRequest,
    _filter: Option<InheritedFilter>,
}

impl PreparedBwrap {
    pub fn request(&self) -> &ProcessSpawnRequest {
        &self.request
    }

    pub fn new(
        launch: &crate::launch_table::Launch,
        command: ProcessSpawnRequest,
        mounts: &[String],
        limits: ScopeLimits,
        secret_words: usize,
        filter: &SealedFilter,
    ) -> Result<Self, WeftonError> {
        Self::prepare(launch, command, mounts, limits, secret_words, filter)
    }

    pub(crate) fn prepare(
        launch: &crate::launch_table::Launch,
        mut command: ProcessSpawnRequest,
        mounts: &[String],
        limits: ScopeLimits,
        secret_words: usize,
        filter: &SealedFilter,
    ) -> Result<Self, WeftonError> {
        let requested = mounts.iter().chain(&command.argv).collect::<Vec<_>>();
        if launch.admit(&requested).is_err() {
            return Err(refusal("launch_table_endpoint_refused"));
        }
        command.argv.splice(0..0, mounts.iter().cloned());
        Self::seal(command, limits, filter, secret_words, mounts)
    }

    /// Seal an already-admitted request: attach the product syscall filter
    /// and wrap the launch in a scope with `limits`. The single way a
    /// request-path launch (turns through [`PreparedBwrap::new`], tier-2
    /// turns, the login probe) starts a sandbox: the limits and the
    /// filter arrive as parameters, so no call can start one without the
    /// other. Refuses when the deadline is spent, the filter
    /// cannot be lent, the words do not fit, or no scope is detected. The
    /// returned launch keeps the filter lent until it is dropped, after
    /// the spawn. `mounts` names the worst folder in a too-much-to-hide
    /// refusal; callers whose mounts already stand in `command.argv`
    /// pass an empty slice and get the generic sentence.
    pub fn seal(
        mut command: ProcessSpawnRequest,
        limits: ScopeLimits,
        filter: &SealedFilter,
        secret_words: usize,
        mounts: &[String],
    ) -> Result<Self, WeftonError> {
        let started = Instant::now();
        let remaining = Duration::from_millis(command.deadline.remaining_ms);
        if remaining.is_zero() {
            return Err(refusal("linux_launch_deadline"));
        }

        let mut options = vec!["--new-session".into()];
        let mut attached = None;
        if !command
            .controls
            .inherited_fds
            .iter()
            .any(|fd| fd.purpose == ControlFdPurpose::SeccompFilter)
        {
            let inherited = InheritedFilter::create(filter)?;
            options.extend(["--seccomp".into(), inherited.fd_number().to_string()]);
            command
                .controls
                .inherited_fds
                .push(inherited.control().clone());
            attached = Some(inherited);
        }
        command.argv.splice(0..0, options);
        // The count is taken after everything is written out: the mounts,
        // the filter words, the program itself, and the `--args` expansion
        // a secret channel carries.
        let words = command.argv.len() + 1 + secret_words;
        if words > MAX_WORDS {
            return Err(too_much_to_hide(mounts, words, MAX_WORDS));
        }
        if command.controls.cgroup.is_none() {
            let detect_budget = launch_detect_budget(
                remaining.saturating_sub(started.elapsed()),
                limits.detect_budget(),
            );
            let scope = match Scope::detect(limits, detect_budget) {
                Ok(scope) => scope,
                Err(error) => {
                    let detail = error.to_string();
                    let Some(cause) = detail
                        .strip_prefix(SCOPE_UNAVAILABLE)
                        .and_then(|detail| detail.strip_prefix(": "))
                    else {
                        return Err(refusal("sandbox_cgroup_probe_unconfirmed"));
                    };
                    let mut denied = refusal(SCOPE_UNAVAILABLE);
                    denied.message.push_str(". ");
                    denied.message.push_str(cause);
                    denied
                        .details
                        .insert("cause_message".into(), JsonValue::String(cause.into()));
                    return Err(denied);
                }
            };
            scope.wrap_request(&mut command);
        }
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        command.deadline.remaining_ms = command.deadline.remaining_ms.saturating_sub(elapsed_ms);
        if command.deadline.remaining_ms == 0 {
            return Err(refusal("linux_launch_deadline"));
        }
        Ok(Self {
            request: command,
            _filter: attached,
        })
    }
}

#[cfg(test)]
mod worst_folder_tests {
    use super::worst_folder;

    fn tmpfs_mounts(targets: &[&str]) -> Vec<String> {
        let mut mounts = Vec::new();
        for target in targets {
            mounts.push("--tmpfs".to_owned());
            mounts.push((*target).to_owned());
        }
        mounts
    }

    #[test]
    fn home_opening_names_covered_folder_not_grandparent() {
        let mounts = tmpfs_mounts(&[
            "/host/home/alice/docs/cache/a",
            "/host/home/alice/docs/cache/b",
            "/host/home/alice/docs/other",
        ]);
        assert_eq!(worst_folder(&mounts).as_deref(), Some("/home/alice/docs"));
    }

    #[test]
    fn ro_bind_home_opening_names_covered_folder() {
        let mounts = vec![
            "--ro-bind".to_owned(),
            "/dev/null".to_owned(),
            "/host/home/bob/notes/secret".to_owned(),
        ];
        assert_eq!(worst_folder(&mounts).as_deref(), Some("/home/bob/notes"));
    }

    #[test]
    fn top_level_mount_still_reports_top() {
        let mounts = tmpfs_mounts(&["/host/usr"]);
        assert_eq!(worst_folder(&mounts).as_deref(), Some("/usr"));
    }

    #[test]
    fn shorter_home_paths_stay_whole() {
        let mounts = tmpfs_mounts(&["/host/home/alice"]);
        assert_eq!(worst_folder(&mounts).as_deref(), Some("/home/alice"));
        let mounts = tmpfs_mounts(&["/host/home/alice/docs"]);
        assert_eq!(worst_folder(&mounts).as_deref(), Some("/home/alice/docs"));
    }

    #[test]
    fn non_home_deep_still_reports_two_levels() {
        let mounts = tmpfs_mounts(&["/host/opt/big/0", "/host/opt/big/1"]);
        assert_eq!(worst_folder(&mounts).as_deref(), Some("/opt/big"));
    }
}
