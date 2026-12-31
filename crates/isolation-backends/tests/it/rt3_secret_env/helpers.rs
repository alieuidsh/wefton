use std::sync::Arc;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::linux_launch_inputs::LinuxLaunchInputs;
use wefton_execution_ports::runtime_secret_env::SecretEnvSpec;
use wefton_isolation_backends::linux_bubblewrap::{SecretEnvBinding, with_launch_inputs};

use super::fakes::{FakeProcess, Ports, SimpleStdio};
use super::fixtures::admissions;

pub(crate) fn test_uid() -> String {
    let status =
        std::fs::read_to_string("/proc/self/status").expect("/proc/self/status is readable");
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .expect("Uid line is present")
        .split_whitespace()
        .next()
        .expect("effective uid is present");
    format!("uid:{uid}")
}

pub(crate) fn temp_dir(name: &str) -> crate::test_scratch::Scratch {
    crate::test_scratch::Scratch::new(&format!("rt3-{name}")).expect("scratch dir is creatable")
}

pub(crate) fn launch_context(launch_ref: &str) -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: test_uid(),
        launch_context_ref: launch_ref.to_string(),
        credential_reference: None,
        access_requirements: Vec::new(),
    }
}

pub(crate) fn credential_store(
    dir: &std::path::Path,
    context: &UsageLaunchContext,
) -> wefton_host_state::signin_store::HostCredentialStore {
    let binding =
        wefton_host_state::signin_store::credential_identity_binding(dir, context, "rt3-test")
            .unwrap_or_else(|error| panic!("identity binding: {error:?}"));
    wefton_host_state::signin_store::host_credential_store(dir, vec![binding])
        .unwrap_or_else(|error| panic!("credential store: {error:?}"))
}

pub(crate) fn save_secret(
    store: &wefton_host_state::signin_store::HostCredentialStore,
    context: &UsageLaunchContext,
    value: &[u8],
) -> String {
    use wefton_state_ports::credentials::CredentialPort;
    let commit = store
        .save(context, value)
        .unwrap_or_else(|error| panic!("save secret: {error:?}"));
    wefton_state_ports::credentials::credential_reference_text(&commit.value).to_string()
}

pub(crate) fn parse_one(reference: &str) -> SecretEnvSpec {
    let pair = [("OPENROUTER_API_KEY", reference)];
    SecretEnvSpec::parse(&pair, &ChildEnvironment::new())
        .unwrap_or_else(|error| panic!("parse: {error:?}"))
}

pub(crate) fn random_secret() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).expect("random bytes are available");
    raw.iter()
        .map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char)
        .collect()
}

pub(crate) fn base64_of(value: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in value.chunks(3) {
        let mut bits: u32 = 0;
        for byte in chunk {
            bits = (bits << 8) | u32::from(*byte);
        }
        bits <<= 8 * (3 - chunk.len());
        let chars = chunk.len() + 1;
        for index in 0..4 {
            if index < chars {
                out.push(ALPHABET[((bits >> (18 - 6 * index)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub(crate) fn hex_of(value: &[u8], upper: bool) -> String {
    value
        .iter()
        .map(|byte| {
            if upper {
                format!("{byte:02X}")
            } else {
                format!("{byte:02x}")
            }
        })
        .collect()
}

pub(crate) fn fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .expect("fd dir is readable")
        .count()
}

pub(crate) fn fd_count_settled() -> usize {
    let mut count = fd_count();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let next = fd_count();
        if next == count {
            return next;
        }
        count = next;
    }
    count
}

pub(crate) fn read_channel(target: u32) -> Vec<u8> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(format!("/proc/self/fd/{target}")).expect("channel fd is readable");
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).expect("channel reads to EOF");
    bytes
}

pub(crate) fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut rest = haystack;
    while let Some(found) = rest.windows(needle.len()).position(|w| w == needle) {
        count += 1;
        rest = &rest[found + needle.len()..];
    }
    count
}

pub(crate) fn leak_forms(secret: &str) -> Vec<String> {
    let bytes = secret.as_bytes();
    vec![
        secret.to_string(),
        base64_of(bytes),
        hex_of(bytes, false),
        hex_of(bytes, true),
    ]
}

pub(crate) fn assert_no_leak(where_: &str, text: &str, secret: &str) {
    for form in leak_forms(secret) {
        assert!(
            !text.contains(&form),
            "{where_} leaks a secret form of length {}",
            form.len()
        );
    }
}

pub(crate) fn scrubbed(text: &str, secret: &str) -> String {
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, secret);
    wefton_foundation::redact::scrub_secrets(text, &held)
}

const NESTING_PROBE_TIMEOUT_SECS: u64 = 5;

pub(crate) enum Nesting {
    Usable,
    Unusable(String),
}

pub(crate) fn probe_nesting(bwrap: &std::path::Path, force_no_nest: bool) -> Nesting {
    use std::io::Read;
    if force_no_nest {
        return Nesting::Unusable("WEFTON_TEST_FORCE_NO_NEST=1 defeats the nesting probe".into());
    }
    let probe_true = ["/bin/true", "/usr/bin/true"]
        .into_iter()
        .find(|candidate| std::path::Path::new(candidate).is_file());
    let Some(probe_true) = probe_true else {
        return Nesting::Unusable("no true binary for the nesting probe".into());
    };
    let mut command = std::process::Command::new(bwrap);
    command.args(["--die-with-parent", "--unshare-pid", "--tmpfs", "/"]);
    for dir in ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
        match std::fs::symlink_metadata(dir) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                if let Ok(target) = std::fs::read_link(dir) {
                    command.arg("--symlink").arg(target).arg(dir);
                }
            }
            Ok(_) => {
                command.arg("--ro-bind").arg(dir).arg(dir);
            }
            Err(_) => {}
        }
    }
    command
        .args(["--proc", "/proc", "--dev", "/dev", "--", probe_true])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = match wefton_process::test_guard::ChildGuard::spawn(&mut command) {
        Ok(child) => child,
        Err(error) => {
            return Nesting::Unusable(format!("bwrap nesting probe did not spawn: {error}"));
        }
    };
    let start = std::time::Instant::now();
    let budget = std::time::Duration::from_secs(NESTING_PROBE_TIMEOUT_SECS);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.take_stderr() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                let detail = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
                if status.success() {
                    return Nesting::Usable;
                }
                return Nesting::Unusable(format!(
                    "bwrap nesting probe exited: {status} ({detail})"
                ));
            }
            Ok(None) => {}
            Err(error) => {
                return Nesting::Unusable(format!("bwrap nesting probe wait failed: {error}"));
            }
        }
        if start.elapsed() >= budget {
            let _ = child.kill();
            let _ = child.wait();
            return Nesting::Unusable(format!(
                "bwrap nesting probe timed out after {NESTING_PROBE_TIMEOUT_SECS} s"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub(crate) fn force_no_nest() -> bool {
    std::env::var_os("WEFTON_TEST_FORCE_NO_NEST")
        .is_some_and(|value| value.to_string_lossy() == "1")
}

pub(crate) fn require_real_bwrap() -> bool {
    std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP")
        .is_some_and(|value| value.to_string_lossy() == "1")
}

pub(crate) fn guard_real_bwrap(bwrap: &std::path::Path, force: bool, require: bool) -> bool {
    match probe_nesting(bwrap, force) {
        Nesting::Usable => false,
        Nesting::Unusable(reason) => {
            if require {
                panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but bwrap cannot nest: {reason}");
            }
            eprintln!("SKIP rt3_real_bwrap: {reason}");
            true
        }
    }
}

pub(crate) fn backend_with_secret(
    process: Arc<FakeProcess>,
    ports: Ports,
    store: wefton_host_state::signin_store::HostCredentialStore,
    spec: SecretEnvSpec,
    context: UsageLaunchContext,
    request: &BackendSpawnRequest,
) -> wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend {
    with_launch_inputs(
        process,
        LinuxLaunchInputs {
            admissions: admissions(request),
            profiles: Arc::new(ports.clone()),
            executables: Arc::new(ports.clone()),
            authorization: Arc::new(ports),
            stdio: Arc::new(SimpleStdio),
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w")
    .with_secret_env(SecretEnvBinding {
        spec,
        credentials: Arc::new(store),
        context,
    })
}
