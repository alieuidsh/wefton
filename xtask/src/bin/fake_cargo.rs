//! Test-only fake `cargo` for the check-notice entry tests (REL-NOTICE-01).
//! Selected through `WEFTON_CHECK_NOTICE_CARGO`; never used in production.
//! Modes via `WEFTON_FAKE_CARGO_MODE`: `sleep` blocks past any test timeout,
//! `secret` fails with a credential-shaped marker on stderr, `flood` overflows
//! the stdout cap, `garbage` prints non-JSON with a zero exit.

use std::io::Write;
use std::time::Duration;

fn main() {
    match std::env::var("WEFTON_FAKE_CARGO_MODE").as_deref() {
        Ok("sleep") => {
            std::thread::sleep(Duration::from_secs(60));
            println!("fake cargo woke up");
        }
        Ok("secret") => {
            eprintln!("error: fake registry auth failed for token AKI\x41IOSFODNN7EXAMPLE");
            std::process::exit(1);
        }
        Ok("flood") => {
            let chunk = "x".repeat(1024 * 1024);
            let mut out = std::io::stdout().lock();
            for _ in 0..20 {
                if writeln!(out, "{chunk}").is_err() {
                    break;
                }
            }
        }
        Ok("garbage") => {
            println!("not json");
        }
        _ => {
            eprintln!("fake cargo: unknown WEFTON_FAKE_CARGO_MODE");
            std::process::exit(2);
        }
    }
}
