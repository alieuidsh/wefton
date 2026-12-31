use super::{checked_text, failure, output_error, reason};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::win_process::{self, JobVerification, OwnedProcessHandle};
use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, HANDLE};
use windows::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, FlushConsoleInputBuffer, GetConsoleCP, GetConsoleMode,
    GetNumberOfConsoleInputEvents, GetStdHandle, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW,
    STD_INPUT_HANDLE, SetConsoleCtrlHandler,
};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::core::{BOOL, HRESULT};

const DEVICE_URL: &str = "https://auth.openai.com/codex/device";
const OUTPUT_LIMIT: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(10);
static CANCELLED: AtomicBool = AtomicBool::new(false);

pub(super) struct Cancellation(bool);

#[allow(unsafe_code)]
unsafe extern "system" fn on_cancel(event: u32) -> BOOL {
    let handled = matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT);
    if handled {
        CANCELLED.store(true, Ordering::Relaxed);
    }
    handled.into()
}

impl Cancellation {
    #[allow(unsafe_code)]
    pub(super) fn install() -> Result<Self, WeftonError> {
        CANCELLED.store(false, Ordering::Relaxed);
        // SAFETY: the callback is static and only writes a process-local atomic.
        unsafe {
            let attached = GetConsoleCP() != 0;
            if attached {
                SetConsoleCtrlHandler(Some(on_cancel), true).map_err(|_| console_error())?;
            }
            Ok(Self(attached))
        }
    }

    pub(super) fn check(&self, deadline: Instant) -> Result<(), WeftonError> {
        if CANCELLED.load(Ordering::Relaxed) {
            return Err(failure(
                ErrorCode::Forbidden,
                "login_cancelled",
                "Login was cancelled.",
                "登入已取消。",
            ));
        }
        if Instant::now() >= deadline {
            return Err(failure(
                ErrorCode::IoError,
                "login_timeout",
                "The login deadline elapsed.",
                "已超過登入期限。",
            ));
        }
        Ok(())
    }
}

impl Drop for Cancellation {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: remove the exact static callback installed above.
            let _ = unsafe { SetConsoleCtrlHandler(Some(on_cancel), false) };
        }
    }
}

pub(super) struct ConsoleInput(HANDLE);

impl ConsoleInput {
    #[allow(unsafe_code)]
    pub(super) fn open() -> Result<Self, WeftonError> {
        // SAFETY: GetStdHandle supplies a borrowed handle and GetConsoleMode checks its type.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE).map_err(|_| console_error())?;
            GetConsoleMode(handle, &mut Default::default()).map_err(|_| console_error())?;
            Ok(Self(handle))
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn confirm(
        &self,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> Result<(), WeftonError> {
        // SAFETY: this command is the sole console input reader. Read a single record
        // only when available and inspect the union only for key events.
        unsafe {
            FlushConsoleInputBuffer(self.0).map_err(|_| console_error())?;
            loop {
                cancel.check(deadline)?;
                let mut pending = 0;
                GetNumberOfConsoleInputEvents(self.0, &mut pending).map_err(|_| console_error())?;
                if pending == 0 {
                    std::thread::sleep(
                        POLL.min(deadline.saturating_duration_since(Instant::now())),
                    );
                    continue;
                }
                let mut event = [INPUT_RECORD::default()];
                let mut read = 0;
                ReadConsoleInputW(self.0, &mut event, &mut read).map_err(|_| console_error())?;
                if read != 1 || u32::from(event[0].EventType) != KEY_EVENT {
                    continue;
                }
                let key = event[0].Event.KeyEvent;
                if !key.bKeyDown.as_bool() {
                    continue;
                }
                match char::from_u32(u32::from(key.uChar.UnicodeChar)) {
                    Some('y' | 'Y') => return Ok(()),
                    Some('n' | 'N' | '\u{1b}') => {
                        return Err(failure(
                            ErrorCode::Forbidden,
                            "login_declined",
                            "Login approval was declined.",
                            "登入核准已遭拒絕。",
                        ));
                    }
                    _ => {}
                }
            }
        }
    }
}

fn console_error() -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        "login_console_required",
        "Open a Windows console to confirm the login.",
        "請開啟 Windows 主控台以確認登入。",
    )
}

pub(super) fn codex(
    data_dir: &Path,
    home: &Path,
    deadline: Instant,
    cancel: &Cancellation,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    // Reserve time for Job teardown inside the command's deadline.
    let work_end = deadline - Duration::from_millis(250);
    let (binary, pinned) = codex_binary(data_dir, work_end)?;
    let mut environment = wefton_contracts::child_env::ChildEnvironment::new();
    for name in [
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
    ] {
        if let Some(value) = std::env::var_os(name) {
            environment.insert(name.into(), checked_text(Path::new(&value))?.into());
        }
    }
    environment.insert("CODEX_HOME".into(), checked_text(home)?.into());
    let command = checked_text(&binary)?.to_owned();
    cancel.check(work_end)?;
    let job = win_process::create_job().map_err(|_| spawn_error())?;
    cancel.check(work_end)?;
    let request = ProcessSpawnRequest {
        command,
        argv: [
            "-c",
            "cli_auth_credentials_store=\"file\"",
            "login",
            "--device-auth",
        ]
        .map(str::to_owned)
        .to_vec(),
        cwd: home.into(),
        environment,
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "login".into(),
            phase: "device-auth".into(),
            remaining_ms: work_end
                .saturating_duration_since(Instant::now())
                .as_millis() as u64,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child = win_process::spawn_in_job_checked_null_stdin(&job, &request, &pinned);
    let result = match &child {
        Ok(child) => drive(child, work_end, cancel, out),
        Err(_) => cancel.check(work_end).and_then(|()| Err(spawn_error())),
    };
    if !matches!(
        win_process::terminate_job(&job, deadline),
        Ok(JobVerification::ActiveProcesses(0))
    ) || child
        .as_ref()
        .is_ok_and(|child| win_process::wait_process_bounded(child, deadline).is_err())
    {
        return Err(failure(
            ErrorCode::IoError,
            "login_cleanup_unconfirmed",
            "Could not confirm that the login process tree stopped.",
            "無法確認登入程序樹已停止。",
        ));
    }
    result
}

/// Sign in only with the program admitted for this data directory. Pass
/// the same locked file we hash to the checked Windows spawn.
fn codex_binary(data: &Path, deadline: Instant) -> Result<(std::path::PathBuf, File), WeftonError> {
    use crate::app_entry::host_pin;
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data)?;
    let inventory = wefton_plugins::registry::n01_registry_file::inventory(&fs)?;
    let mut rows = inventory
        .iter()
        .filter(|row| row.id == super::CODEX_RUNTIME_ID);
    let missing = || {
        failure(
            ErrorCode::NotFound,
            "login_cli_missing",
            "Run `wefton setup fetch --runtime openai.codex` before signing in.",
            "登入前請執行 `wefton setup fetch --runtime openai.codex`。",
        )
    };
    let row = rows
        .next()
        .filter(|row| row.state == wefton_contracts::proto_vocab::PluginState::Ready)
        .ok_or_else(missing)?;
    let path = Path::new(row.path.as_deref().ok_or_else(missing)?);
    if rows.next().is_some() || !path.is_absolute() || host_pin::path_has_reparse(path) {
        return Err(missing());
    }
    let file = host_pin::open_locked(path).map_err(|_| missing())?;
    if host_pin::hash_handle_with_deadline(&file, deadline)
        .ok()
        .as_deref()
        != Some(row.digest.as_str())
    {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "login_unverified",
            "The Codex program changed. Run `wefton setup --runtime openai.codex` before signing in.",
            "Codex 程式已變更。登入前請執行 `wefton setup --runtime openai.codex`。",
        ));
    }
    Ok((path.to_owned(), file))
}

fn drive(
    child: &OwnedProcessHandle,
    deadline: Instant,
    cancel: &Cancellation,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let mut stdout = child.take_stdout().ok_or_else(spawn_error)?;
    let mut stderr = child.take_stderr().ok_or_else(spawn_error)?;
    let mut captured = Vec::new();
    let mut stdout_count = 0;
    let mut stderr_count = 0;
    let mut shown = false;
    let mut exit = None;
    loop {
        cancel.check(deadline)?;
        let read_out = drain(&mut stdout, &mut stdout_count, |bytes| {
            if !shown {
                captured.extend_from_slice(bytes);
            }
        })?;
        let read_err = drain(&mut stderr, &mut stderr_count, |_| {})?;
        if !shown && let Some(code) = device_code(&captured) {
            writeln!(
                out,
                "Open {DEVICE_URL} and enter the one-time code {code}.\n請開啟 {DEVICE_URL} 並輸入一次性代碼 {code}。"
            ).and_then(|()| out.flush()).map_err(output_error)?;
            shown = true;
        }
        if let Some(code) = exit {
            if !read_out && !read_err {
                return if code == 0 && shown {
                    Ok(())
                } else {
                    Err(device_error())
                };
            }
            continue;
        }
        match win_process::wait_process_bounded(child, deadline.min(Instant::now() + POLL)) {
            Ok(code) => exit = Some(code),
            Err(error) if reason(&error) == Some("wait_timeout") => {}
            Err(_) => return Err(device_error()),
        }
    }
}

#[allow(unsafe_code)]
fn drain(
    file: &mut File,
    total: &mut usize,
    keep: impl FnOnce(&[u8]),
) -> Result<bool, WeftonError> {
    let mut available = 0;
    // SAFETY: the child pipe is live, and the only out-pointer is a writable stack variable.
    let peek = unsafe {
        PeekNamedPipe(
            HANDLE(file.as_raw_handle()),
            None,
            0,
            None,
            Some(&mut available),
            None,
        )
    };
    match peek {
        Ok(()) if available == 0 => return Ok(false),
        Ok(()) => {}
        Err(error) if error.code() == HRESULT::from_win32(ERROR_BROKEN_PIPE.0) => return Ok(false),
        Err(_) => return Err(device_error()),
    }
    let mut chunk = [0; 4096];
    let want = chunk.len().min(available as usize);
    let read = file.read(&mut chunk[..want]).map_err(|_| device_error())?;
    *total += read;
    if *total > OUTPUT_LIMIT {
        return Err(failure(
            ErrorCode::IoError,
            "login_output_limit",
            "The login process exceeded its output limit.",
            "登入程序超過輸出上限。",
        ));
    }
    keep(&chunk[..read]);
    Ok(read != 0)
}

fn device_code(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(str::trim);
    while let Some(line) = lines.next() {
        if prompt_field(line) != DEVICE_URL {
            continue;
        }
        let label = lines.find(|line| !line.is_empty())?;
        if !label.starts_with("2. Enter this one-time code") {
            continue;
        }
        let line = lines.next()?;
        let code = prompt_field(line);
        let (left, right) = code.split_once('-')?;
        if left.len() == 4
            && right.len() == 5
            && left
                .bytes()
                .chain(right.bytes())
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Some(code);
        }
    }
    None
}

fn prompt_field(line: &str) -> &str {
    line.strip_prefix("\x1b[94m")
        .and_then(|line| line.strip_suffix("\x1b[0m"))
        .unwrap_or(line)
}

fn spawn_error() -> WeftonError {
    failure(
        ErrorCode::IoError,
        "login_spawn_failed",
        "Could not start the dedicated Codex sign-in process.",
        "無法啟動專用 Codex 登入程序。",
    )
}

fn device_error() -> WeftonError {
    failure(
        ErrorCode::IoError,
        "login_device_failed",
        "Codex did not complete device sign-in.",
        "Codex 未完成裝置登入。",
    )
}
