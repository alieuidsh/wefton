use crate::win_launch::{OneShotAudit, OneShotEvent};
use crate::win_red_list::window_ledger::WindowHold;
use crate::win_red_list::{RedListHold, RedListLaunch};
use crate::win_rt_acl::ops::{self, GrantAccess, LaunchGrant};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::win_process::{
    self, JobLimits, JobObject, OwnedProcessHandle, RestrictedTokenPlan,
};

fn unconfirmed(reason: &str) -> WeftonError {
    crate::win_mxc_plan::refusal(
        ErrorCode::Conflict,
        reason,
        "A helper run under the restricted token did not close cleanly / 受限權杖下的輔助程序未能乾淨關閉",
    )
}

fn refused(reason: &str) -> WeftonError {
    crate::win_mxc_plan::refusal(
        ErrorCode::Conflict,
        reason,
        "A helper run under the restricted token could not be prepared / 無法準備受限權杖下的輔助程序",
    )
}

fn owners_dir(data: &Path) -> PathBuf {
    data.join("control").join("oneshot")
}

fn grant_lines(grants: &[LaunchGrant]) -> Vec<String> {
    grants
        .iter()
        .map(|grant| format!("{:?} {}", grant.access, grant.path.display()))
        .collect()
}

fn identity_name(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(tag, nonce)| {
        nonce.len() == 16
            && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !tag.is_empty()
            && tag
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
    })
}

fn retire(data: &Path, folder: &str) -> Result<(), WeftonError> {
    match ops::retire_space(data, folder) {
        Ok(_) => Ok(()),
        Err(error)
            if error.code == ErrorCode::NotFound
                && matches!(error.details.get("reason"),Some(JsonValue::String(reason)) if reason=="acl_space_unknown") =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub fn sweep(data: &Path, audit: Option<&OneShotAudit>) -> usize {
    let retried = retry_pending(data);
    retried + sweep_owners(data, audit, crate::win_red_list::owner_alive)
}

fn sweep_owners(
    data: &Path,
    audit: Option<&OneShotAudit>,
    alive: impl Fn(u32, u64) -> Option<bool>,
) -> usize {
    let Ok(entries) = std::fs::read_dir(owners_dir(data)) else {
        return 0;
    };
    let mut swept = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(folder) = name.strip_suffix(".owner").filter(|f| identity_name(f)) else {
            continue;
        };
        let owner = std::fs::read_to_string(entry.path()).ok().and_then(|text| {
            let mut parts = text.split_whitespace();
            Some((
                parts.next()?.parse::<u32>().ok()?,
                parts.next()?.parse::<u64>().ok()?,
            ))
        });
        if owner.is_some_and(|(pid, creation)| alive(pid, creation) == Some(false))
            && retire(data, folder).is_ok()
            && std::fs::remove_file(entry.path()).is_ok()
        {
            swept += 1;
            if let Some(audit) = audit {
                let _ = audit(&OneShotEvent {
                    action: "sandbox.oneshot.swept",
                    identity: folder,
                    grants: Vec::new(),
                });
            }
        }
    }
    swept
}

pub struct HelperImage {
    path: PathBuf,
    _pin: Option<crate::win_mxc_retained::PinnedImage>,
}

impl HelperImage {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn helper_image(
    data: &Path,
    source: &Path,
    digest: Option<&str>,
    end: Instant,
) -> Result<HelperImage, WeftonError> {
    check(end, "oneshot_image")?;
    let pin = match digest {
        Some(digest) => crate::win_mxc_retained::stage_helper_image(data, source, digest, end)?,
        None => None,
    };
    Ok(HelperImage {
        path: pin
            .as_ref()
            .map_or_else(|| source.to_path_buf(), |pin| pin.path().to_path_buf()),
        _pin: pin,
    })
}

pub struct OneShotOutput {
    pub exit_code: Option<u32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub until_seen: bool,
}

fn line_holds(bytes: &[u8], marker: &[u8]) -> bool {
    let complete = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(&[][..], |end| &bytes[..end]);
    // Whole lines only, and the mark as a whole id: the same shared
    // matcher the Linux watcher uses, so id 20 never ends `"id":2`.
    complete
        .split(|byte| *byte == b'\n')
        .any(|line| wefton_process::bounded::until_line_matches(line, marker))
}

pub struct RestrictedOneShot {
    space: PathBuf,
    plan: RestrictedTokenPlan,
    launch_end: Instant,
    cleanup: Cleanup,
}

#[derive(Default)]
struct Cleanup {
    data: PathBuf,
    folder: String,
    grants: Vec<LaunchGrant>,
    job: Option<JobObject>,
    red: Option<RedListHold>,
    window: Option<WindowHold>,
    owner: PathBuf,
    audit: Option<OneShotAudit>,
    login: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(test)]
    block_empty: bool,
}

// Keep the actual job and all its holds together, including the login event.
// A subsequent sweep can retry while this host process is still alive.
static PENDING: Mutex<Vec<Cleanup>> = Mutex::new(Vec::new());

fn pending() -> std::sync::MutexGuard<'static, Vec<Cleanup>> {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn retry_pending(data: &Path) -> usize {
    let jobs: Vec<_> = pending().extract_if(.., |job| job.data == data).collect();
    let mut swept = 0;
    for mut job in jobs {
        if job.finish(Instant::now() + Duration::from_secs(5)).is_ok() {
            swept += 1;
        } else {
            pending().push(job);
        }
    }
    swept
}

pub fn launch_end(end: Instant) -> Instant {
    end.min(Instant::now() + Duration::from_millis(crate::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS))
}

fn check(end: Instant, stage: &str) -> Result<(), WeftonError> {
    if Instant::now() >= end {
        return Err(crate::win_mxc_plan::launch_deadline(stage));
    }
    Ok(())
}

impl RestrictedOneShot {
    pub fn acquire(
        data: &Path,
        tag: &str,
        grants: Vec<LaunchGrant>,
        end: Instant,
    ) -> Result<Self, WeftonError> {
        Self::acquire_with(data, tag, grants, None, None, end)
    }

    pub fn acquire_audited(
        data: &Path,
        tag: &str,
        grants: Vec<LaunchGrant>,
        audit: OneShotAudit,
        turn: Option<&wefton_contracts::usage_records::UsageTurn>,
        end: Instant,
    ) -> Result<Self, WeftonError> {
        Self::acquire_with(data, tag, grants, Some(audit), turn, end)
    }

    fn acquire_with(
        data: &Path,
        tag: &str,
        grants: Vec<LaunchGrant>,
        audit: Option<OneShotAudit>,
        turn: Option<&wefton_contracts::usage_records::UsageTurn>,
        end: Instant,
    ) -> Result<Self, WeftonError> {
        let end = launch_end(end);
        check(end, "oneshot_acquire")?;
        let installed = data.join("control").join(crate::win_rt_acl::INSTALL_FILE);
        if !installed.is_file() {
            return Err(crate::win_mxc_plan::refusal(
                ErrorCode::Conflict,
                "sandbox_setup_required",
                "Run `wefton sandbox setup` first / 請先執行 `wefton sandbox setup`",
            ));
        }
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| unconfirmed("oneshot_identity_random"))?;
        let folder = format!("{tag}-{:016x}", u64::from_ne_bytes(nonce));
        sweep(data, audit.as_ref());
        check(end, "oneshot_sweep")?;
        let me = crate::win_mxc_os::current_owner_identity()
            .ok_or_else(|| refused("oneshot_owner_unknown"))?;
        let owner = owners_dir(data).join(format!("{folder}.owner"));
        std::fs::create_dir_all(owners_dir(data))
            .and_then(|()| std::fs::write(&owner, format!("{} {}", me.pid, me.creation)))
            .map_err(|_| refused("oneshot_owner_unrecorded"))?;
        let converged =
            ops::converge_launch(data, &folder, &grants, &[], &mut ops::RowCounter::default());
        let staged = converged.and_then(|converged| {
            check(end, "oneshot_grants")?;
            let plan =
                RestrictedTokenPlan::new(&converged.agent_sid, &converged.environment_sid, None)?;
            let homes: Vec<String> = std::env::var("USERPROFILE")
                .ok()
                .filter(|home| !home.is_empty())
                .into_iter()
                .collect();
            let red = crate::red_list_rules::CompiledRedList::compile(&homes, Some(data), None)?;
            let launch = RedListLaunch {
                data_root: data.to_path_buf(),
                homes,
                scope_roots: Vec::new(),
                granted: grants
                    .iter()
                    .map(|grant| grant.path.clone())
                    .chain([converged.identities.space.clone()])
                    .collect(),
                agent_sid: converged.agent_sid.clone(),
                restricting_sids: plan.restricting_sids(),
            };
            let hold = crate::win_red_list::enforce_at(
                &launch,
                &red,
                turn.map(crate::win_red_list::TurnStart::Opens),
                Some(end),
            )?;
            check(end, "oneshot_red_list")?;
            let window = WindowHold::acquire_until(data, &converged.environment_sid, end)?;
            check(end, "oneshot_window")?;
            Ok((plan, hold, window, converged.identities.space))
        });
        match staged {
            Ok((plan, red, window, space)) => {
                let run = Self {
                    space,
                    plan,
                    launch_end: end,
                    cleanup: Cleanup {
                        data: data.to_path_buf(),
                        folder,
                        grants,
                        red: Some(red),
                        window: Some(window),
                        owner,
                        audit,
                        ..Cleanup::default()
                    },
                };
                if let Some(audit) = &run.cleanup.audit {
                    let granted = audit(&OneShotEvent {
                        action: "sandbox.oneshot.granted",
                        identity: &run.cleanup.folder,
                        grants: grant_lines(&run.cleanup.grants),
                    });
                    granted?;
                }
                check(end, "oneshot_audit")?;
                Ok(run)
            }
            Err(error) => {
                if retire(data, &folder).is_err() {
                    return Err(unconfirmed("oneshot_identity_retire"));
                }
                let _ = std::fs::remove_file(&owner);
                Err(error)
            }
        }
    }

    pub fn grants(&self) -> &[LaunchGrant] {
        &self.cleanup.grants
    }

    pub fn job(&self) -> Option<&JobObject> {
        self.cleanup.job.as_ref()
    }

    pub fn spawn(
        &mut self,
        request: &ProcessSpawnRequest,
        deadline: Instant,
    ) -> Result<OwnedProcessHandle, WeftonError> {
        let deadline = deadline.min(self.launch_end);
        check(deadline, "oneshot_spawn")?;
        self.cleanup.empty_job(deadline)?;
        check(deadline, "oneshot_job")?;
        let window = self
            .cleanup
            .window
            .as_ref()
            .ok_or_else(|| unconfirmed("oneshot_window_released"))?;
        let job = self.cleanup.job.insert(win_process::create_restricted_job(
            &JobLimits::retained_defaults(),
        )?);
        check(deadline, "oneshot_create")?;
        let mut request = request.clone();
        request.deadline.remaining_ms = request.deadline.remaining_ms.min(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64,
        );
        let suspended =
            win_process::spawn_restricted_suspended(job, &request, &self.plan, window, None)?;
        check(deadline, "oneshot_resume")?;
        suspended.resume()
    }

    pub fn space(&self) -> &Path {
        &self.space
    }

    pub fn environment(&self) -> Result<ChildEnvironment, WeftonError> {
        let tmp = self.space.join("tmp");
        std::fs::create_dir_all(&tmp).map_err(|_| unconfirmed("oneshot_space_layout"))?;
        let mut env = ChildEnvironment::new();
        for name in [
            "SystemRoot",
            "windir",
            "SystemDrive",
            "ComSpec",
            "PATHEXT",
            "PROCESSOR_ARCHITECTURE",
            "NUMBER_OF_PROCESSORS",
            "OS",
        ] {
            if let Ok(value) = std::env::var(name) {
                env.insert(name.to_owned(), value);
            }
        }
        let root = win_process::windows_system_root().unwrap_or_else(|| r"C:\Windows".to_owned());
        env.insert("PATH".to_owned(), format!(r"{root}\System32;{root}"));
        let tmp = tmp.to_string_lossy().into_owned();
        env.insert("TEMP".to_owned(), tmp.clone());
        env.insert("TMP".to_owned(), tmp);
        Ok(env)
    }

    pub fn run(
        &mut self,
        request: &ProcessSpawnRequest,
        input: &[u8],
        until: Option<&str>,
        cap: usize,
        end: Instant,
    ) -> Result<OneShotOutput, WeftonError> {
        let child = self.spawn(request, end)?;
        let stdin = child.take_stdin();
        let input = input.to_vec();
        let keep_open = until.is_some();
        // Feed and drain concurrently. A full pipe must not block the exit/marker wait.
        let writer = std::thread::spawn(move || {
            let mut pipe = stdin?;
            if !input.is_empty() {
                let _ = pipe.write_all(&input).and_then(|()| pipe.flush());
            }
            keep_open.then_some(pipe)
        });
        let (seen, marker_seen) = std::sync::mpsc::channel::<()>();
        let readers: Vec<_> = [
            (
                child.take_stdout(),
                until.map(|marker| marker.as_bytes().to_vec()),
            ),
            (child.take_stderr(), None),
        ]
        .into_iter()
        .map(|(stream, marker)| {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let Some(mut stream) = stream else {
                    return bytes;
                };
                let mut chunk = [0_u8; 8192];
                while let Ok(read) = stream.read(&mut chunk) {
                    if read == 0 || bytes.len() > cap {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..read]);
                    if marker
                        .as_deref()
                        .is_some_and(|marker| line_holds(&bytes, marker))
                    {
                        let _ = seen.send(());
                        break;
                    }
                }
                bytes
            })
        })
        .collect();
        drop(seen);
        let mut until_seen = false;
        while until.is_some() && win_process::owned_process_running(&child) && Instant::now() < end
        {
            let tick = end
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25));
            match marker_seen.recv_timeout(tick) {
                Ok(()) => {
                    until_seen = true;
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        let status = if until_seen {
            Err(unconfirmed("oneshot_stopped_at_marker"))
        } else {
            win_process::wait_process_bounded(&child, end)
        };
        if let Some(job) = &self.cleanup.job {
            win_process::terminate_job(job, Instant::now() + Duration::from_secs(5))?;
        }
        drop(writer.join());
        let mut outputs = readers
            .into_iter()
            .map(|reader| reader.join().unwrap_or_default());
        let stdout = outputs.next().unwrap_or_default();
        let stderr = outputs.next().unwrap_or_default();
        if stderr.len() > cap || stdout.len() > cap {
            return Err(unconfirmed("oneshot_output_exceeded"));
        }
        until_seen |= marker_seen.try_recv().is_ok();
        let exit_code = match status {
            Ok(code) => Some(code),
            Err(_) if until_seen || Instant::now() >= end => None,
            Err(error) => return Err(error),
        };
        Ok(OneShotOutput {
            exit_code,
            stdout,
            stderr,
            until_seen,
        })
    }

    pub(crate) fn hold_login(&mut self, login: std::os::windows::io::OwnedHandle) {
        self.cleanup.login = Some(login);
    }

    pub fn close(mut self, deadline: Instant) -> Result<(), WeftonError> {
        std::mem::take(&mut self.cleanup).close(deadline)
    }
}

impl Cleanup {
    fn empty_job(&mut self, deadline: Instant) -> Result<(), WeftonError> {
        #[cfg(test)]
        if self.block_empty {
            return Err(unconfirmed("oneshot_job_not_empty"));
        }
        if let Some(job) = &self.job {
            if win_process::terminate_job(job, deadline)?
                != win_process::JobVerification::ActiveProcesses(0)
                || !job.member_pids()?.is_empty()
            {
                return Err(unconfirmed("oneshot_job_not_empty"));
            }
            self.job = None;
        }
        Ok(())
    }

    fn close(mut self, deadline: Instant) -> Result<(), WeftonError> {
        let result = self.finish(deadline);
        if result.is_err() {
            pending().push(self);
        }
        result
    }

    fn finish(&mut self, deadline: Instant) -> Result<(), WeftonError> {
        self.empty_job(deadline)?;
        self.login = None;
        if let Some(red) = self.red.as_mut() {
            red.try_release()?;
        }
        if let Some(window) = self.window.as_mut() {
            window.try_release()?;
        }
        retire(&self.data, &self.folder)?;
        std::fs::remove_file(&self.owner).or_else(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(unconfirmed("oneshot_owner_remove"))
            }
        })?;
        if let Some(audit) = &self.audit {
            let _ = audit(&OneShotEvent {
                action: "sandbox.oneshot.revoked",
                identity: &self.folder,
                grants: grant_lines(&self.grants),
            });
        }
        Ok(())
    }
}

impl Drop for RestrictedOneShot {
    fn drop(&mut self) {
        if !self.cleanup.folder.is_empty() {
            let _ =
                std::mem::take(&mut self.cleanup).close(Instant::now() + Duration::from_secs(5));
        }
    }
}

pub fn grants_are(grants: &[LaunchGrant], read: &Path, write: &Path) -> bool {
    let has = |path: &Path, access| {
        grants
            .iter()
            .any(|grant| grant.path == path && grant.access == access)
    };
    has(read, GrantAccess::Read)
        && has(write, GrantAccess::Write)
        && grants.iter().all(|grant| {
            grant.access == GrantAccess::Execute || grant.path == read || grant.path == write
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_acquisition_creates_no_owner() {
        let fx = crate::win_red_list::tests::Fixture::new("expired");
        let data = fx.launch(&[]).data_root;
        let error = RestrictedOneShot::acquire(&data, "usage-query", vec![], Instant::now())
            .err()
            .unwrap();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("launch_deadline".into())
        );
        assert!(!owners_dir(&data).exists());
    }

    #[test]
    fn grants_are_exactly_the_read_and_write_roots_plus_images() {
        let grant = |path: &str, access| LaunchGrant {
            path: PathBuf::from(path),
            access,
        };
        let (read, write) = (Path::new(r"C:\d\work"), Path::new(r"C:\d\scratch"));
        let base = vec![
            grant(r"C:\d\work", GrantAccess::Read),
            grant(r"C:\d\scratch", GrantAccess::Write),
            grant(r"C:\g\git.exe", GrantAccess::Execute),
        ];
        assert!(grants_are(&base, read, write));
        let mut wider = base.clone();
        wider.push(grant(r"C:\other", GrantAccess::Read));
        assert!(!grants_are(&wider, read, write));
        assert!(!grants_are(&base[1..], read, write));
        assert!(!grants_are(&base, write, read));
    }

    #[test]
    fn only_one_shot_identity_names_are_swept() {
        assert!(identity_name("usage-query-0123456789abcdef"));
        assert!(identity_name("git-collector-00000000ffffffff"));
        assert!(!identity_name("agent_68899fd76f2546aeaae8c664edd4ace6"));
        assert!(!identity_name("usage-query-0123"));
        assert!(!identity_name("-0123456789abcdef"));
        assert!(!identity_name("Usage-0123456789abcdef"));
    }

    #[test]
    fn a_marker_counts_only_on_a_complete_line() {
        let marker = br#""id":2"#;
        assert!(!line_holds(br#"{"id":2,"result":{"#, marker));
        assert!(line_holds(b"{\"id\":2,\"result\":{}}\n", marker));
        assert!(line_holds(b"{\"id\":1}\n{\"id\":2}\npartial", marker));
        assert!(!line_holds(b"{\"id\":1}\n", marker));
        assert!(!line_holds(b"anything\n", b""));
    }

    #[test]
    fn a_marker_never_matches_a_longer_id() {
        // The usage probe stops at `"id":2`; a response for id 20 on a
        // whole line must not end the held stdin early.
        let marker = br#""id":2"#;
        assert!(!line_holds(b"{\"id\":20,\"result\":{}}\n", marker));
        assert!(!line_holds(b"{\"id\":200}\n{\"id\":20}\n", marker));
        assert!(line_holds(b"{\"id\":20}\n{\"id\":2}\n", marker));
    }

    #[test]
    fn slow_acquisition_step_refuses_and_retires_before_spawn() {
        use crate::win_red_list::tests::Fixture;
        let fx = Fixture::new("slow-acquire");
        let data = fx.launch(&[]).data_root;
        ops::setup(
            &data,
            &[],
            &|_| Ok(Vec::new()),
            &mut ops::RowCounter::default(),
        )
        .unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        let audit: OneShotAudit = std::sync::Arc::new(move |event| {
            if event.action == "sandbox.oneshot.granted" {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
            }
            Ok(())
        });
        let error =
            RestrictedOneShot::acquire_audited(&data, "usage-query", vec![], audit, None, end)
                .err()
                .expect("no usable grant after the deadline");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "launch_deadline".into()
            ))
        );
        assert_eq!(std::fs::read_dir(owners_dir(&data)).unwrap().count(), 0);
    }

    #[test]
    fn reservation_from_another_process() {
        if let Ok(creation) = std::env::var("FIXTURE_RESERVATION_CREATION") {
            let reserved = crate::win_mxc_plan::reserve_windows_login_identity(
                12345,
                creation.parse().unwrap(),
            );
            assert_eq!(
                reserved.is_some(),
                std::env::var("FIXTURE_AVAILABLE").unwrap() == "yes"
            );
        }
    }

    #[test]
    fn unconfirmed_close_keeps_denies_window_owner_and_login_until_sweep() {
        use crate::win_red_list::tests::{Fixture, dacl};
        let fx = Fixture::new("deferred");
        let red = fx.red("");
        let launch = fx.launch(&[]);
        let data = &launch.data_root;
        ops::setup(
            data,
            &[],
            &|_| Ok(Vec::new()),
            &mut ops::RowCounter::default(),
        )
        .unwrap();
        let file = fx.file("data/.env", "fixture");
        let before = dacl(&file);
        let hold = crate::win_red_list::enforce(&launch, &red).unwrap();
        let protected = dacl(&file);
        assert_ne!(before, protected);
        let ledger = hold.record_path();
        let window = WindowHold::acquire(data, &launch.restricting_sids[1]).unwrap();
        let record = window.record_path();
        let folder = "usage-query-1234567890abcdef";
        std::fs::create_dir_all(owners_dir(data)).unwrap();
        let owner = owners_dir(data).join(format!("{folder}.owner"));
        let me = crate::win_mxc_os::current_owner_identity().unwrap();
        std::fs::write(&owner, format!("{} {}", me.pid, me.creation)).unwrap();
        let reserve = || crate::win_mxc_plan::reserve_windows_login_identity(12345, me.creation);
        let check_process = |available| {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "win_restricted_oneshot::tests::reservation_from_another_process",
                ])
                .env("FIXTURE_RESERVATION_CREATION", me.creation.to_string())
                .env("FIXTURE_AVAILABLE", available)
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{result:?}"
            );
        };
        let cleanup = Cleanup {
            data: data.clone(),
            folder: folder.into(),
            owner: owner.clone(),
            job: Some(win_process::create_restricted_job(&JobLimits::retained_defaults()).unwrap()),
            red: Some(hold),
            window: Some(window),
            login: Some(reserve().unwrap()),
            block_empty: true,
            ..Cleanup::default()
        };
        assert!(cleanup.close(Instant::now()).is_err());
        assert_eq!(sweep(data, None), 0);
        assert!(record.exists() && ledger.exists() && owner.exists());
        assert_eq!(dacl(&file), protected);
        assert!(reserve().is_none());
        check_process("no");
        pending()
            .iter_mut()
            .find(|job| job.owner == owner)
            .unwrap()
            .block_empty = false;
        assert_eq!(sweep(data, None), 1);
        assert!(!record.exists() && !ledger.exists() && !owner.exists());
        assert_eq!(dacl(&file), before);
        assert!(reserve().is_some());
        check_process("yes");
    }

    #[test]
    fn sweep_requires_proof_and_clears_a_dead_owner_without_a_space() {
        let fx = crate::win_red_list::tests::Fixture::new("sweep");
        let data = fx.launch(&[]).data_root;
        ops::setup(
            &data,
            &[],
            &|_| Ok(Vec::new()),
            &mut ops::RowCounter::default(),
        )
        .unwrap();
        std::fs::create_dir_all(owners_dir(&data)).unwrap();
        let path = owners_dir(&data).join("runtime-probe-0123456789abcdef.owner");
        let me = crate::win_mxc_os::current_owner_identity().unwrap();
        std::fs::write(&path, format!("{} {}", me.pid, me.creation)).unwrap();
        assert_eq!(sweep_owners(&data, None, |_, _| None), 0);
        assert!(path.exists());
        std::fs::write(&path, format!("{} 1", me.pid)).unwrap();
        assert_eq!(sweep(&data, None), 1);
        assert!(!path.exists());
    }
}
