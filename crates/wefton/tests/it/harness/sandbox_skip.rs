//! The one way a test may leave early because no sandbox can start here. Only
//! a test named `real_iso_*` may call it (checked by `cargo xtask check-src`).

/// True where `/usr` is not owned by root in this uid map, so the sandbox's
/// trusted programs cannot be used. Says so on a line starting
/// `SANDBOX-SKIP`, and fails instead where a real sandbox is required
/// (`WEFTON_REQUIRE_REAL_BWRAP=1`).
pub fn skip_unmapped_root() -> bool {
    use std::io::Write;
    if !unmapped_root() {
        return false;
    }
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("?");
    assert!(
        std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
        "{test} needs a real sandbox and /usr is not owned by root in this uid map"
    );
    // Written to the process stream, not through `eprintln!`, so that the test
    // harness does not hold the line back for a passing test.
    let _ = writeln!(
        std::io::stderr(),
        "SANDBOX-SKIP {test}: /usr is not owned by root in this uid map"
    );
    true
}

fn unmapped_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = std::fs::metadata("/usr") else {
        return false;
    };
    std::fs::read_to_string("/proc/self/uid_map")
        .is_ok_and(|map| uid_map_is_unmapped_root(metadata.uid(), &map))
}

pub(crate) fn uid_map_is_unmapped_root(usr_uid: u32, uid_map: &str) -> bool {
    if usr_uid == 0 {
        return false;
    }
    uid_map.lines().any(|line| {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some(inside), Some(outside)) => inside
                .parse::<u64>()
                .ok()
                .zip(outside.parse::<u64>().ok())
                .is_some_and(|(a, b)| a != b),
            _ => false,
        }
    })
}
