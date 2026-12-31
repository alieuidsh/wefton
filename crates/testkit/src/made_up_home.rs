//! A test program never sees the home of the account that runs it.
//!
//! The product brings the tools of the home into a launch, as judged
//! read-only copies under the data folder. With the real home, what a test
//! copies depends on the host, takes time, and can stay behind. So each test
//! program that launches calls [`crate::made_up_home!`] once: before `main`
//! its `HOME` becomes an empty folder of its own, which every child inherits.
//! A test that needs a home tool makes a stand-in in a home it names itself.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

/// The home of the account that runs the tests, for the few tests that need a
/// fixture installed there. Its presence also says that an ancestor already
/// made the home up, so a child keeps the `HOME` it was given.
pub const ACCOUNT_HOME_VAR: &str = "WEFTON_TEST_ACCOUNT_HOME";

/// The folder under the account's home that holds the made-up homes. Not
/// under the temporary folder: sandboxes seal it, and a test's temporary
/// folder must be empty when the test ends.
const HOMES: &str = ".wt-home";

static MADE: OnceLock<PathBuf> = OnceLock::new();

/// The home of the account that runs the tests.
pub fn account_home() -> Option<PathBuf> {
    std::env::var_os(ACCOUNT_HOME_VAR)
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// For the few tests that need what is installed in the account's own home
/// (its Rust toolchain): run the test `name` again with that home as `HOME`.
/// `true` when this run is done, because the child ran the test.
///
/// # Panics
/// When the child does not run exactly that one test, or it fails.
pub fn rerun_in_account_home(name: &str) -> bool {
    let Some(account) = account_home() else {
        return false;
    };
    if std::env::var_os("HOME").is_some_and(|home| home == account.as_os_str()) {
        return false;
    }
    let program = std::env::current_exe().expect("this test program");
    let out = crate::cli_command::command_from(program)
        .args(["--exact", name, "--nocapture", "--include-ignored"])
        .env("HOME", account)
        .output()
        .expect("run the test again");
    let said = String::from_utf8_lossy(&out.stdout);
    eprintln!("{said}{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success() && said.contains("test result: ok. 1 passed"),
        "{name} with the account's home: {}",
        out.status
    );
    true
}

/// Make the home up. Only [`crate::made_up_home!`] calls this, before `main`.
///
/// Toolchain folders keep naming the account's own, so that a test which runs
/// the compiler still finds it.
#[allow(unsafe_code)]
pub fn enter() {
    if std::env::var_os(ACCOUNT_HOME_VAR).is_some() {
        return;
    }
    let Some(account) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let made = account.join(HOMES).join(std::process::id().to_string());
    crate::force_remove_all(&made);
    // Another test program that ends may remove the empty parent between the
    // two folders being made, so try again.
    let mut made_it = std::fs::create_dir_all(&made);
    for _ in 0..100 {
        if made_it.is_ok() {
            break;
        }
        made_it = std::fs::create_dir_all(&made);
    }
    made_it.expect("cannot make the home of this test program");
    let mut vars: Vec<(&str, OsString)> = vec![
        (ACCOUNT_HOME_VAR, account.clone().into()),
        ("HOME", made.clone().into()),
    ];
    for (var, folder) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
        if std::env::var_os(var).is_none() && account.join(folder).is_dir() {
            vars.push((var, account.join(folder).into()));
        }
    }
    for (var, value) in vars {
        // SAFETY: this runs before `main`, while the process has one thread.
        unsafe { std::env::set_var(var, value) };
    }
    let _ = MADE.set(made);
}

/// Remove the home this process made. Only [`crate::made_up_home!`] calls
/// this, after `main`.
pub fn leave() {
    if let Some(made) = MADE.get() {
        crate::force_remove_all(made);
        // The parent goes with the last home, so that nothing stays where the
        // run's home is a temporary folder. Not empty: another program's.
        if let Some(homes) = made.parent() {
            let _ = std::fs::remove_dir(homes);
        }
    }
}

/// Give this test program a made-up `HOME`; see [`crate::made_up_home`].
#[macro_export]
macro_rules! made_up_home {
    () => {
        #[cfg(target_os = "linux")]
        const _: () = {
            extern "C" fn enter() {
                $crate::made_up_home::enter();
            }
            extern "C" fn leave() {
                $crate::made_up_home::leave();
            }
            #[allow(unsafe_code)]
            #[used]
            #[unsafe(link_section = ".init_array")]
            static ENTER: extern "C" fn() = enter;
            #[allow(unsafe_code)]
            #[used]
            #[unsafe(link_section = ".fini_array")]
            static LEAVE: extern "C" fn() = leave;
        };
    };
}
