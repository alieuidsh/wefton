use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::process::{ControlFdPurpose, ControlFdRef, InheritedFd};
use wefton_execution_ports::runtime_secret_env::SecretEnvSpec;
use wefton_foundation::redact::HeldValueRegistry;
#[cfg(unix)]
use wefton_foundation::redact::{held_value_registry, register_held_value};
use wefton_state_ports::credentials::CredentialPort;
#[cfg(unix)]
use wefton_state_ports::credentials::credential_reference;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretResolveError {
    pub env_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretChannelTestState {
    pub write_closed: bool,
    pub buffer_zeroed: bool,
    pub read_open: bool,
    pub target: u32,
}

#[derive(Default)]
struct ZeroizingBuffer {
    bytes: Vec<u8>,
}

impl ZeroizingBuffer {
    #[cfg(unix)]
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    #[cfg(unix)]
    fn push(&mut self, byte: u8) {
        self.bytes.push(byte);
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[cfg(unix)]
    fn as_mut_bytes(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl Drop for ZeroizingBuffer {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.bytes);
    }
}

pub struct SecretPayload {
    target: u32,
    source: Option<ControlFdRef>,
    buffer: ZeroizingBuffer,
    write_closed: bool,
    held: HeldValueRegistry,
    scoped: Vec<wefton_foundation::redact::ScopedSecret>,
    words: usize,
}

impl SecretPayload {
    pub fn channel(&self) -> InheritedFd {
        InheritedFd {
            target: self.target,
            source: self
                .source
                .clone()
                .expect("secret channel read end is open while the payload is alive"),
            purpose: ControlFdPurpose::SecretArgs,
        }
    }

    /// The words on the channel: one `--setenv` name and value per entry.
    /// The word count of a launch counts the expansion too, after everything
    /// is written out. Only the count travels; never the words. The count is
    /// taken while the buffer is written: the channel wipes the buffer
    /// after, so counting it later would count the wipe.
    pub fn words(&self) -> usize {
        self.words
    }

    pub(crate) fn take_scoped(&mut self) -> Vec<wefton_foundation::redact::ScopedSecret> {
        std::mem::take(&mut self.scoped)
    }

    pub fn held_registry(&self) -> &HeldValueRegistry {
        &self.held
    }

    pub fn inspect_for_tests(&self) -> SecretChannelTestState {
        SecretChannelTestState {
            write_closed: self.write_closed,
            buffer_zeroed: self.buffer.as_bytes().iter().all(|byte| *byte == 0),
            read_open: self.source.is_some(),
            target: self.target,
        }
    }
}

impl std::fmt::Debug for SecretPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretPayload")
            .field("target", &self.target)
            .field("payload", &format_args!("<redacted>"))
            .finish()
    }
}

impl Drop for SecretPayload {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(source) = self.source.take() {
            wefton_process::process_group::controls::unregister(&source);
        }
    }
}

pub fn resolve_secret_env(
    spec: &SecretEnvSpec,
    credentials: &dyn CredentialPort,
    context: &UsageLaunchContext,
) -> Result<SecretPayload, SecretResolveError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (credentials, context);
        Err(SecretResolveError {
            env_name: spec
                .entries()
                .first()
                .map_or_else(String::new, |entry| entry.env_name().to_string()),
        })
    }
    #[cfg(target_os = "linux")]
    {
        let mut held = held_value_registry();
        let mut scoped = Vec::new();
        let mut buffer = ZeroizingBuffer::default();
        for entry in spec.entries() {
            let fail = || SecretResolveError {
                env_name: entry.env_name().to_string(),
            };
            let reference = credential_reference(entry.reference()).map_err(|_| fail())?;
            let lease = credentials
                .acquire(&reference, context)
                .map_err(|_| fail())?;
            let mut value = ZeroizingBuffer::default();
            lease
                .with_secret(&mut |secret: &[u8]| {
                    value.extend_from_slice(secret);
                    Ok(())
                })
                .map_err(|_| fail())?;

            if value.as_bytes().contains(&0) {
                return Err(fail());
            }
            let text = std::str::from_utf8(value.as_bytes()).map_err(|_| fail())?;
            register_held_value(&mut held, text);
            if let Some(guard) = wefton_foundation::redact::remember_scoped_secret(text) {
                scoped.push(guard);
            }
            buffer.extend_from_slice(b"--setenv\0");
            buffer.extend_from_slice(entry.env_name().as_bytes());
            buffer.push(0);
            buffer.extend_from_slice(value.as_bytes());
            buffer.push(0);
        }
        let failed = || SecretResolveError {
            env_name: spec
                .entries()
                .first()
                .map_or_else(String::new, |entry| entry.env_name().to_string()),
        };
        let words = buffer.as_bytes().iter().filter(|byte| **byte == 0).count();
        let (target, source) = open_secret_channel(buffer.as_mut_bytes()).map_err(|_| failed())?;
        Ok(SecretPayload {
            target,
            source: Some(source),
            buffer,
            write_closed: true,
            held,
            scoped,
            words,
        })
    }
}

#[cfg(target_os = "linux")]
const MAX_SECRET_PAYLOAD_BYTES: usize = 64 * 1024;

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn open_secret_channel(buffer: &mut [u8]) -> std::io::Result<(u32, ControlFdRef)> {
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    if buffer.len() > MAX_SECRET_PAYLOAD_BYTES {
        zeroize_bytes(buffer);
        return Err(std::io::Error::other("secret payload over size cap"));
    }
    let mut pair = [0; 2];
    // SAFETY: `pair` is a live two-element array; on success `pipe2` fills both
    if unsafe { libc::pipe2(pair.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded, so each entry is an owned descriptor wrapped
    let (read, mut write) = unsafe {
        (
            std::os::fd::OwnedFd::from_raw_fd(pair[0]),
            std::fs::File::from_raw_fd(pair[1]),
        )
    };
    let refuse = |read: std::os::fd::OwnedFd, write: std::fs::File, buffer: &mut [u8]| {
        zeroize_bytes(buffer);
        drop(write);
        drop(read);
        std::io::Error::other("secret channel delivery refused")
    };

    if !buffer.is_empty() {
        // SAFETY: `write` owns a live pipe descriptor; `F_SETPIPE_SZ` only
        let _ = unsafe {
            libc::fcntl(
                write.as_raw_fd(),
                libc::F_SETPIPE_SZ,
                buffer.len() as libc::c_int,
            )
        };
    }
    // SAFETY: `write` owns a live pipe descriptor; `F_GETFL`/`F_SETFL` only
    let flags = unsafe { libc::fcntl(write.as_raw_fd(), libc::F_GETFL, 0) };
    let nonblock =
        unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
    if flags < 0 || nonblock != 0 {
        return Err(refuse(read, write, buffer));
    }

    let written = match write.write(buffer) {
        Ok(written) => written,
        Err(_) => return Err(refuse(read, write, buffer)),
    };
    let short = written != buffer.len();
    drop(write);
    zeroize_bytes(buffer);
    if short {
        drop(read);
        return Err(std::io::Error::other("secret channel delivery refused"));
    }
    let source = wefton_process::process_group::controls::register(read)
        .map_err(|_| std::io::Error::other("secret channel registration failed"))?;
    let Some(target) = wefton_process::process_group::controls::fd_number(&source) else {
        wefton_process::process_group::controls::unregister(&source);
        return Err(std::io::Error::other("secret channel descriptor vanished"));
    };
    Ok((target, source))
}

#[allow(unsafe_code)]
fn zeroize_bytes(buffer: &mut [u8]) {
    for byte in buffer.iter_mut() {
        // SAFETY: `byte` borrows one live exclusive byte of `buffer`.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}
