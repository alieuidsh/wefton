use std::io::Write;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const MAX_KEY_BYTES: usize = 8192;
const PASTE: &str = "api-paste";
const STATUS: &str = "api-status";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Paste,
    Status,
}

impl Operation {
    fn parse(name: &str) -> Option<Self> {
        match name {
            PASTE => Some(Self::Paste),
            STATUS => Some(Self::Status),
            _ => None,
        }
    }
}

struct KeyInput([u8; MAX_KEY_BYTES + 1]);

impl Drop for KeyInput {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

pub(crate) fn handle(
    args: &[String],
    root: &Path,
    out: &mut dyn Write,
    on_worker_channel: bool,
) -> Option<i32> {
    #[cfg(test)]
    if let Some(status) = fixture::handle(args, root, out, on_worker_channel) {
        return Some(status);
    }
    #[cfg(target_os = "linux")]
    {
        handle_with(
            args,
            root,
            out,
            on_worker_channel,
            stdin_key,
            |root, runtime, value| {
                use wefton_host_state::signin_store::{ApiKeyringOperation, api_keyring_operation};
                let operation =
                    value.map_or(ApiKeyringOperation::Status, ApiKeyringOperation::Paste);
                api_keyring_operation(root, runtime, operation)
            },
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (args, root, out);
        None
    }
}

fn handle_with(
    args: &[String],
    root: &Path,
    out: &mut dyn Write,
    on_worker_channel: bool,
    input: impl FnOnce(&mut [u8]) -> Result<usize, WeftonError>,
    access: impl FnOnce(&Path, &str, Option<&[u8]>) -> Result<bool, WeftonError>,
) -> Option<i32> {
    let requested = args.iter().enumerate().find_map(|(index, word)| {
        let name = if word == "--operation" {
            args.get(index + 1).map(String::as_str)
        } else {
            word.strip_prefix("--operation=")
        };
        name.and_then(Operation::parse)
    })?;
    let result = (|| {
        let runtime = parse(args, requested)?;
        if requested == Operation::Status {
            return access(root, runtime, None);
        }
        // Pasting a key is a person's act: the one person question, so
        // a call over MCP, a channel, a binding or a sandbox pastes
        // nothing. The paste takes no actor flag; on a terminal the
        // person at it is the claim.
        let claim = wefton_cli::cli_context::outside_sandbox()
            .then(crate::app_entry::setup_flow::human_actor);
        if wefton_cli::person::admit_person(claim.as_deref(), on_worker_channel).is_err() {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: format!(
                    "only a person on the host can paste an API key: run `wefton setup --operation {PASTE} --runtime {runtime}` yourself / 只有主機上的人員可以貼上 API 金鑰：請本人在終端機執行 `wefton setup --operation {PASTE} --runtime {runtime}`"
                ),
                details: [(
                    "reason".to_owned(),
                    JsonValue::String("setup_person_only".into()),
                )]
                .into(),
            });
        }
        let mut buffer = KeyInput([0; MAX_KEY_BYTES + 1]);
        let size = input(&mut buffer.0)?;
        let value = buffer.0.get(..size).filter(|value| {
            (1..=MAX_KEY_BYTES).contains(&value.len())
                && std::str::from_utf8(value)
                    .is_ok_and(|value| !value.chars().any(char::is_control))
        });
        access(root, runtime, Some(value.ok_or_else(invalid_input)?))
    })();
    let (status, output) = match result {
        Ok(true) => (0, serde_json::json!({"source": "keyring", "present": true})),
        Ok(false) => (
            0,
            serde_json::json!({
                "source": "keyring",
                "present": false,
                "status": "missing",
                "hint": "Run wefton setup --operation api-paste again for this runtime.",
                "hintZh": "請為這個執行環境重新執行 wefton setup --operation api-paste。"
            }),
        ),
        Err(error) => {
            let detail = |key| match error.details.get(key) {
                Some(JsonValue::String(value)) => value.as_str(),
                _ => "",
            };
            (
                if error.code == ErrorCode::InvalidInput {
                    2
                } else {
                    1
                },
                serde_json::json!({
                    "ok": false,
                    "code": detail("reason"),
                    "message": error.message,
                    "messageZh": detail("messageZh"),
                }),
            )
        }
    };
    Some(if writeln!(out, "{output}").is_ok() {
        status
    } else {
        1
    })
}

fn parse(args: &[String], requested: Operation) -> Result<&str, WeftonError> {
    let mut runtime = None;
    let mut operation = None;
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        let (flag, inline) = word
            .split_once('=')
            .map_or((word, None), |(flag, value)| (flag, Some(value)));
        match flag {
            "--operation" if operation.is_none() => {
                operation = inline.or_else(|| words.next()).and_then(Operation::parse);
                if operation != Some(requested) {
                    return Err(invalid_args());
                }
            }
            "--runtime" if runtime.is_none() => runtime = inline.or_else(|| words.next()),
            "--json" if inline.is_none() => {}
            "--lang" if matches!(inline.or_else(|| words.next()), Some("en" | "zh-TW")) => {}
            _ => return Err(invalid_args()),
        }
    }
    runtime
        .filter(|runtime| {
            let mut bytes = runtime.bytes();
            runtime.len() <= 128
                && bytes
                    .next()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
                && bytes
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        })
        .ok_or_else(invalid_args)
}

fn invalid_args() -> WeftonError {
    error(
        "invalidApiKeyArguments",
        "Give one --runtime <id> to the API key setup operation.",
        "請為 API 金鑰設定操作提供一個 --runtime <id>。",
    )
}

fn invalid_input() -> WeftonError {
    error(
        "invalidApiKeyInput",
        "Pipe a nonempty UTF-8 API key of at most 8192 bytes on stdin, without control characters or a trailing newline.",
        "請從標準輸入傳入非空、最多 8192 位元組的 UTF-8 API 金鑰，請勿加入控制字元或結尾換行。",
    )
}

fn error(code: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: en.into(),
        details: [
            ("reason".into(), JsonValue::String(code.into())),
            ("messageZh".into(), JsonValue::String(zh.into())),
        ]
        .into(),
    }
}

#[cfg(target_os = "linux")]
fn stdin_key(buffer: &mut [u8]) -> Result<usize, WeftonError> {
    use std::io::{IsTerminal, Read};
    use std::os::fd::AsFd;
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(30);
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(invalid_input());
    }
    let _lock = stdin.lock();
    let mut source = std::fs::File::from(
        stdin
            .as_fd()
            .try_clone_to_owned()
            .map_err(|_| invalid_input())?,
    );
    let mut size = 0;
    while size < buffer.len() {
        if !readable(&source, deadline)? {
            return Err(invalid_input());
        }
        match source.read(&mut buffer[size..]) {
            Ok(0) => break,
            Ok(count) => size += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(invalid_input()),
        }
    }
    Ok(size)
}

#[cfg(target_os = "linux")]
fn readable(source: &std::fs::File, deadline: std::time::Instant) -> Result<bool, WeftonError> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut descriptors = [PollFd::new(source, PollFlags::IN)];
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        let timeout = Timespec {
            tv_sec: remaining.as_secs() as i64,
            tv_nsec: remaining.subsec_nanos().into(),
        };
        match poll(&mut descriptors, Some(&timeout)) {
            Ok(ready) => return Ok(ready > 0),
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(invalid_input()),
        }
    }
}

#[cfg(test)]
pub(super) mod fixture {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    type Keys = BTreeMap<(PathBuf, String), Vec<u8>>;

    struct Fixture {
        input: Vec<u8>,
        denied: bool,
        keys: Keys,
    }

    thread_local! {
        static KEYRING: RefCell<Option<Fixture>> = const { RefCell::new(None) };
    }

    pub(in crate::app_entry) fn with_keyring<T>(
        input: &[u8],
        denied: bool,
        run: impl FnOnce() -> T,
    ) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                KEYRING.with_borrow_mut(|fixture| *fixture = None);
            }
        }
        KEYRING.with_borrow_mut(|fixture| {
            assert!(fixture.is_none());
            *fixture = Some(Fixture {
                input: input.to_vec(),
                denied,
                keys: Keys::new(),
            });
        });
        let _reset = Reset;
        run()
    }

    pub(super) fn handle(
        args: &[String],
        root: &Path,
        out: &mut dyn Write,
        on_worker_channel: bool,
    ) -> Option<i32> {
        KEYRING.with_borrow_mut(|fixture| {
            let Fixture {
                input,
                denied,
                keys,
            } = fixture.as_mut()?;
            handle_with(
                args,
                root,
                out,
                on_worker_channel,
                |buffer| {
                    let size = input.len().min(buffer.len());
                    buffer[..size].copy_from_slice(&input[..size]);
                    Ok(size)
                },
                |root, runtime, value| {
                    if *denied {
                        let mut refusal = error(
                            "storageUnavailable",
                            "The Linux keyring is unavailable.",
                            "無法使用 Linux 金鑰圈。",
                        );
                        refusal.code = ErrorCode::Unsupported;
                        return Err(refusal);
                    }
                    let name = (root.to_owned(), runtime.to_owned());
                    if let Some(value) = value {
                        keys.insert(name.clone(), value.to_vec());
                    }
                    Ok(keys.contains_key(&name))
                },
            )
        })
    }
}
