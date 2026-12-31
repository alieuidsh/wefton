//! One pinned environment for every child a test starts.
//!
//! A test that starts a program must not depend on the machine it runs
//! on: its language, time zone, home, XDG folders, umask or the ambient
//! identity and secrets. [`pin_child_lang`] fixes all of them on the
//! child, unless the test already chose a value for it: an explicit
//! choice on the command (including an explicit removal) always wins,
//! so a test that checks another language, zone or home names it and
//! the pin leaves it alone. (The helper keeps its first name from when
//! it covered the language alone; it pins the rest too.) On Linux the
//! wefton test binaries pin the language, zone, mask and auto-start for
//! their own process before the tests run; home and the XDG folders stay
//! ambient in-process (tests re-execute the binary with a chosen home)
//! and are pinned per child instead.
//!
//! What stays ambient on purpose: `PATH` (children must find their
//! helpers), `TMPDIR`/`TMP`/`TEMP` (space and non-ASCII handling there
//! is product behaviour under test, and the run owns the directory),
//! `XDG_RUNTIME_DIR` (the launcher and the watchdog compute the
//! control-socket directory from the same value in two processes),
//! the path-bearing `WEFTON_*` variables (same agreement: data,
//! worktree, skill, login, lease and index dirs), the test's own
//! controls (`WEFTON_TEST_*`, `WEFTON_REQUIRE_*`, `WEFTON_FAKE_*`,
//! `WEFTON_DOCTOR_*`), and the Windows shell folders (children need a
//! working profile). `TZ` is pinned, never removed: the system zone
//! from `/etc/localtime` would otherwise leak in wherever `TZ` is
//! unset. On unix the pin records its umask hook in
//! `WEFTON_TESTKIT_UMASK_PINNED`, so re-pinning adds no second hook.

use std::ffi::OsStr;
use std::process::Command;
use std::sync::OnceLock;

/// The language override every child and rendering path honours.
pub const LANG_VAR: &str = "WEFTON_LANG";
/// The fixed language tests run in unless they name another.
pub const ENGLISH: &str = "en";
/// The explicit opt-in for tests that check Traditional Chinese output.
pub const TRADITIONAL_CHINESE: &str = "zh-TW";

/// The time zone tests run children in unless they name another.
const PINNED_TZ: &str = "UTC";
/// The locale children run in unless the test chose one: deterministic
/// byte-order collation with UTF-8 output.
const PINNED_LOCALE: &str = "C.UTF-8";
/// The file-creation mask of children on unix: the de-facto standard.
/// Sensitive product paths set their own modes on top of it.
#[cfg(unix)]
const PINNED_UMASK: u32 = 0o022;

/// Locale variables: when the test chose any of them, the pin leaves
/// the whole locale alone; otherwise it sets `LANG` and removes the
/// rest, so no ambient half-locale leaks through.
const LOCALE_VARS: [&str; 9] = [
    "LC_ALL",
    "LANG",
    "LC_COLLATE",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "LANGUAGE",
];

/// Ambient identity and secret variables removed from children: a
/// machine export (a project, an actor, a key) must never change a
/// test result. Saved-credential references carry random names and are
/// matched by prefix below. Everything else `WEFTON_*` stays ambient
/// (see the module docs).
const SCRUBBED_WEFTON_VARS: [&str; 19] = [
    "WEFTON_PROJECT",
    "WEFTON_PROJECT_ID",
    "WEFTON_ACTOR",
    "WEFTON_AGENT",
    "WEFTON_AGENT_ID",
    "WEFTON_AGENT_PROFILE",
    "WEFTON_PRINCIPAL",
    "WEFTON_TOKEN",
    "WEFTON_API_KEY",
    "WEFTON_SETUP_TIMING",
    "WEFTON_SANDBOX",
    "WEFTON_IN_SANDBOX",
    "WEFTON_WORKER",
    "WEFTON_WORKER_MODE",
    "WEFTON_TURN_TOKEN",
    "WEFTON_WORKER_PIPE",
    "WEFTON_MCP_MAX_CALLS",
    "WEFTON_WATCHDOG_ALERT_HOOK",
    "WEFTON_RUNTIME_LIST_URL",
];
const SCRUBBED_WEFTON_PREFIX: &str = "WEFTON_SAVED_API_";

fn explicitly_set(command: &Command, name: &str) -> bool {
    let name = OsStr::new(name);
    command.get_envs().any(|(key, _)| key == name)
}

/// Pin a child process to the fixed test environment, unless the
/// caller already chose otherwise per variable (see the module docs).
/// Idempotent: pinning twice changes nothing the second time. A
/// command that starts from an empty environment is pinned again with
/// [`pin_child_lang_after_clear`]: [`Command::env_clear`] wipes these
/// pins, so calling this pin a second time would stack a second umask
/// hook beside the surviving first one.
pub fn pin_child_lang(command: &mut Command) -> &mut Command {
    pin_env_vars(command);
    pin_umask(command);
    command
}

/// Pin the environment again after [`Command::env_clear`]: the clear
/// wipes the starter's pins, so a cleared command gets them back with
/// this before it spawns. Only the umask hook survives the clear, so
/// this adds no second hook; it restores the hook's record (see
/// `UMASK_PINNED_MARKER`) that the clear wiped. Only for commands
/// from the starter: the record must never be set without the hook.
/// Explicit choices made after the clear win, as in [`pin_child_lang`].
pub fn pin_child_lang_after_clear(command: &mut Command) -> &mut Command {
    pin_env_vars(command);
    #[cfg(unix)]
    if !explicitly_set(command, UMASK_PINNED_MARKER) {
        command.env(UMASK_PINNED_MARKER, "1");
    }
    command
}

fn pin_env_vars(command: &mut Command) {
    pin_locale(command);
    if !explicitly_set(command, "TZ") {
        command.env("TZ", PINNED_TZ);
    }
    pin_home(command);
    scrub_wefton(command);
    if !explicitly_set(command, LANG_VAR) {
        command.env(LANG_VAR, ENGLISH);
    }
    crate::cli_command::pin_runner_auto_start(command);
}

/// Name a child's language explicitly. This is how a test that checks
/// Traditional Chinese asks for it.
pub fn child_lang<'a>(command: &'a mut Command, lang: &str) -> &'a mut Command {
    command.env(LANG_VAR, lang)
}

fn pin_locale(command: &mut Command) {
    if LOCALE_VARS.iter().any(|name| explicitly_set(command, name)) {
        return;
    }
    // Only `LANG`: with nothing else set it covers every category, and
    // a test that names another locale (or one category) afterwards
    // wins, while a pinned `LC_ALL` would shadow it.
    command.env("LANG", PINNED_LOCALE);
    for name in LOCALE_VARS.iter().filter(|name| **name != "LANG") {
        command.env_remove(name);
    }
}

/// Pin the child's home below the run's temp dir: no child ever sees
/// the developer's real dotfiles. The XDG folders are removed rather
/// than pinned, so the child derives them from its own home: that
/// agrees with a home the test chose afterwards as well as with the
/// pin, while fixed XDG values would split apart from a chosen home.
fn pin_home(command: &mut Command) {
    if !explicitly_set(command, "HOME") {
        command.env("HOME", std::env::temp_dir());
    }
    for name in [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
    ] {
        if !explicitly_set(command, name) {
            command.env_remove(name);
        }
    }
    // XDG_RUNTIME_DIR stays ambient on purpose: the browser control
    // socket's directory derives from it, and the launcher and the
    // watchdog compute that path in two processes, so they must see
    // the same value. Faking it here breaks the launch.
}

/// Remove the ambient identity and secret variables a child would
/// otherwise inherit, unless the test set one on the command itself.
fn scrub_wefton(command: &mut Command) {
    for name in SCRUBBED_WEFTON_VARS {
        if !explicitly_set(command, name) {
            command.env_remove(name);
        }
    }
    // Saved-credential references carry random names; drop whichever
    // the process holds, unless the test set one itself.
    let drops: Vec<String> = std::env::vars()
        .map(|(key, _)| key)
        .filter(|key| key.starts_with(SCRUBBED_WEFTON_PREFIX) && !explicitly_set(command, key))
        .collect();
    for key in drops {
        command.env_remove(key);
    }
}

/// Records that the umask hook is installed: `pre_exec` hooks run in
/// the order they were added, so re-pinning must not append the hook
/// again. A test with its own mask starts from the starter (which sets
/// this) and adds its hook after the pin, so its mask wins and later
/// pins add nothing. The record survives into grandchildren, where the
/// inherited mask is already the pinned one, so skipping stays right.
#[cfg(unix)]
const UMASK_PINNED_MARKER: &str = "WEFTON_TESTKIT_UMASK_PINNED";

/// Pin the child's file-creation mask on unix, at most once: the hook
/// is appended only when [`UMASK_PINNED_MARKER`] is absent.
#[cfg(unix)]
#[allow(unsafe_code)]
fn pin_umask(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    if explicitly_set(command, UMASK_PINNED_MARKER) {
        return;
    }
    command.env(UMASK_PINNED_MARKER, "1");
    // SAFETY: runs after fork, before exec, with no captured state;
    // the hook calls only the async-signal-safe umask.
    unsafe {
        command.pre_exec(|| {
            libc::umask(PINNED_UMASK as libc::mode_t);
            Ok(())
        });
    }
}

/// No umask on Windows: file modes come from ACLs instead.
#[cfg(not(unix))]
fn pin_umask(_command: &mut Command) {}

/// Whether the language variable was already in the environment this
/// process started with, recorded by the start-up pin before it changes
/// anything. `None` until the pin first runs in this process.
static LANG_WAS_PRESENT_AT_STARTUP: OnceLock<bool> = OnceLock::new();

/// Pin in-process rendering to English, unless the process already chose
/// a language. Unit tests that compare rendered text call this first so
/// they hold on every host locale.
#[allow(unsafe_code)]
pub fn pin_process_lang() {
    static PIN: std::sync::Once = std::sync::Once::new();
    let was_present =
        LANG_WAS_PRESENT_AT_STARTUP.get_or_init(|| std::env::var_os(LANG_VAR).is_some());
    if !was_present {
        PIN.call_once(|| {
            // SAFETY: written at most once per process, always the same
            // English default, and only when nothing chose yet; no test in
            // this workspace sets WEFTON_LANG to another value in-process.
            unsafe {
                std::env::set_var(LANG_VAR, ENGLISH);
            }
        });
    }
}

/// The environment names this process's own start-up pin added: the
/// language variable when the pin found it absent and set English, and
/// nothing otherwise. In particular this is empty when the launch sequence
/// passed the variable on purpose (the pin then left it alone) and when
/// the pin never ran in this process. A child that compares the exact set
/// of names it arrived with ignores exactly these.
pub fn startup_added_names() -> &'static [&'static str] {
    match LANG_WAS_PRESENT_AT_STARTUP.get() {
        Some(false) => &[LANG_VAR],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen_lang(command: &Command) -> Option<String> {
        command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(LANG_VAR))
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    #[test]
    fn child_pin_defaults_to_english() {
        let mut command = Command::new("true");
        pin_child_lang(&mut command);
        assert_eq!(chosen_lang(&command), Some(ENGLISH.to_owned()));
    }

    #[test]
    fn child_pin_keeps_an_explicit_choice() {
        let mut command = Command::new("true");
        child_lang(&mut command, TRADITIONAL_CHINESE);
        pin_child_lang(&mut command);
        assert_eq!(chosen_lang(&command), Some(TRADITIONAL_CHINESE.to_owned()));
    }

    fn value_of(command: &Command, name: &str) -> Option<Option<String>> {
        command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(name))
            .map(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
    }

    #[test]
    fn pin_sets_every_default() {
        let mut command = Command::new("true");
        pin_child_lang(&mut command);
        assert_eq!(value_of(&command, LANG_VAR), Some(Some(ENGLISH.to_owned())));
        assert_eq!(
            value_of(&command, crate::cli_command::RUNNER_AUTO_START_ENV),
            Some(Some("0".to_owned()))
        );
        assert_eq!(value_of(&command, "TZ"), Some(Some(PINNED_TZ.to_owned())));
        // The pin sets LANG only and removes LC_ALL, so a locale a
        // test names afterwards wins.
        assert_eq!(value_of(&command, "LC_ALL"), Some(None));
        assert_eq!(
            value_of(&command, "LANG"),
            Some(Some(PINNED_LOCALE.to_owned()))
        );
        #[cfg(unix)]
        assert_eq!(
            value_of(&command, UMASK_PINNED_MARKER),
            Some(Some("1".to_owned()))
        );
        let home = std::env::temp_dir().to_string_lossy().into_owned();
        assert_eq!(value_of(&command, "HOME"), Some(Some(home)));
        // Removed XDG folders derive from the child's own home.
        for name in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            assert_eq!(value_of(&command, name), Some(None), "{name}");
        }
    }

    #[test]
    fn pin_keeps_every_explicit_choice() {
        let mut command = Command::new("true");
        command.env("LANG", "zh_TW.UTF-8");
        command.env("TZ", "Pacific/Kiritimati");
        command.env("HOME", "/chosen/home");
        command.env("XDG_CACHE_HOME", "/chosen/cache");
        command.env(LANG_VAR, TRADITIONAL_CHINESE);
        command.env(crate::cli_command::RUNNER_AUTO_START_ENV, "1");
        pin_child_lang(&mut command);
        assert_eq!(
            value_of(&command, "LANG"),
            Some(Some("zh_TW.UTF-8".to_owned()))
        );
        // A chosen locale leaves the whole locale alone.
        assert_eq!(value_of(&command, "LC_ALL"), None);
        assert_eq!(
            value_of(&command, "TZ"),
            Some(Some("Pacific/Kiritimati".to_owned()))
        );
        assert_eq!(
            value_of(&command, "HOME"),
            Some(Some("/chosen/home".to_owned()))
        );
        assert_eq!(
            value_of(&command, "XDG_CACHE_HOME"),
            Some(Some("/chosen/cache".to_owned()))
        );
        // An unchosen XDG folder is removed even beside a chosen HOME,
        // so the child derives it from that home.
        assert_eq!(value_of(&command, "XDG_CONFIG_HOME"), Some(None));
        assert_eq!(
            value_of(&command, LANG_VAR),
            Some(Some(TRADITIONAL_CHINESE.to_owned()))
        );
        assert_eq!(
            value_of(&command, crate::cli_command::RUNNER_AUTO_START_ENV),
            Some(Some("1".to_owned()))
        );
    }

    #[test]
    fn pin_is_idempotent() {
        let snapshot = |command: &Command| {
            command
                .get_envs()
                .filter(|(key, _)| {
                    // A sibling test mutates these ambient names while
                    // this runs; the pin only ever adds removal marks
                    // for them, which would differ between the snapshots.
                    let key = key.to_string_lossy();
                    key != "WEFTON_PROJECT" && key != "WEFTON_API_KEY"
                })
                .map(|(key, value)| (key.to_os_string(), value.map(|value| value.to_os_string())))
                .collect::<Vec<_>>()
        };
        let mut command = Command::new("true");
        pin_child_lang(&mut command);
        let once = snapshot(&command);
        pin_child_lang(&mut command);
        assert_eq!(once, snapshot(&command));
    }

    #[test]
    #[allow(unsafe_code)]
    fn pin_scrubs_identity_and_secrets_but_leaves_paths_and_controls() {
        // The scrub list's own names with probe values. SAFETY: no
        // other test in this binary reads these names.
        unsafe {
            std::env::set_var("WEFTON_PROJECT", "stable-pin-probe");
            std::env::set_var("WEFTON_API_KEY", "stable-pin-probe");
            std::env::set_var("WEFTON_DATA_DIR", "stable-pin-probe");
            std::env::set_var("WEFTON_TEST_PIN_PROBE_CONTROL", "control");
        }
        let mut command = Command::new("true");
        command.env("WEFTON_ACTOR", "human:chosen");
        pin_child_lang(&mut command);
        // Scrubbed names are marked removed (None).
        assert_eq!(value_of(&command, "WEFTON_PROJECT"), Some(None));
        assert_eq!(value_of(&command, "WEFTON_API_KEY"), Some(None));
        // Paths and the test's own controls pass through untouched.
        assert_eq!(value_of(&command, "WEFTON_DATA_DIR"), None);
        assert_eq!(value_of(&command, "WEFTON_TEST_PIN_PROBE_CONTROL"), None);
        // An explicit choice survives the scrub.
        assert_eq!(
            value_of(&command, "WEFTON_ACTOR"),
            Some(Some("human:chosen".to_owned()))
        );
        // SAFETY: same names as above.
        unsafe {
            std::env::remove_var("WEFTON_PROJECT");
            std::env::remove_var("WEFTON_API_KEY");
            std::env::remove_var("WEFTON_DATA_DIR");
            std::env::remove_var("WEFTON_TEST_PIN_PROBE_CONTROL");
        }
    }

    #[test]
    #[cfg(unix)]
    fn pin_runs_the_child_under_the_pinned_umask() {
        let mut command = Command::new("sh");
        pin_child_lang(&mut command);
        let output = command.arg("-c").arg("umask").output().expect("sh runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0022");
    }

    #[test]
    fn a_locale_named_after_the_pin_wins() {
        let mut command = Command::new("true");
        pin_child_lang(&mut command);
        command.env("LANG", "zh_TW.UTF-8");
        // No LC_ALL shadows it: the pin removes LC_ALL, and the last
        // LANG wins at spawn.
        assert_eq!(value_of(&command, "LC_ALL"), Some(None));
        let lang = command
            .get_envs()
            .filter(|(key, _)| *key == OsStr::new("LANG"))
            .last()
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned());
        assert_eq!(lang, Some("zh_TW.UTF-8".to_owned()));
    }

    #[test]
    fn pin_scrubs_sandbox_worker_and_hook_vars_but_keeps_a_choice() {
        let mut command = Command::new("true");
        command.env("WEFTON_SANDBOX", "1");
        pin_child_lang(&mut command);
        // An explicit choice survives the scrub.
        assert_eq!(
            value_of(&command, "WEFTON_SANDBOX"),
            Some(Some("1".to_owned()))
        );
        // The rest arrive removed, whether ambient or not.
        for name in [
            "WEFTON_IN_SANDBOX",
            "WEFTON_WORKER",
            "WEFTON_WORKER_MODE",
            "WEFTON_TURN_TOKEN",
            "WEFTON_WORKER_PIPE",
            "WEFTON_MCP_MAX_CALLS",
            "WEFTON_WATCHDOG_ALERT_HOOK",
            "WEFTON_RUNTIME_LIST_URL",
        ] {
            assert_eq!(value_of(&command, name), Some(None), "{name}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn pin_adds_the_umask_hook_once() {
        let mut command = Command::new("sh");
        pin_child_lang(&mut command);
        pin_child_lang(&mut command);
        let marks = command
            .get_envs()
            .filter(|(key, _)| *key == OsStr::new(UMASK_PINNED_MARKER))
            .count();
        assert_eq!(marks, 1);
        let output = command.arg("-c").arg("umask").output().expect("sh runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0022");
    }

    #[test]
    #[cfg(unix)]
    #[allow(unsafe_code)]
    fn a_later_umask_hook_wins_over_the_pin() {
        use std::os::unix::process::CommandExt as _;
        let mut command = Command::new("sh");
        pin_child_lang(&mut command);
        // Hooks run in the order added: the test's own hook goes last.
        // SAFETY: runs after fork, before exec; calls only umask.
        unsafe {
            command.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
        // A later pin still adds nothing: the record is already set.
        pin_child_lang(&mut command);
        let output = command.arg("-c").arg("umask").output().expect("sh runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0077");
    }

    #[test]
    #[cfg(unix)]
    fn repin_after_clear_restores_pins_and_keeps_one_umask_hook() {
        let mut command = Command::new("sh");
        pin_child_lang(&mut command);
        command.env_clear();
        command.env("PATH", "/usr/bin:/bin");
        command.env("HOME", "/chosen/home");
        command.env("LANG", "en_US.UTF-8");
        pin_child_lang_after_clear(&mut command);
        // Pins are back; explicit choices made after the clear win.
        assert_eq!(value_of(&command, "TZ"), Some(Some("UTC".to_owned())));
        assert_eq!(value_of(&command, LANG_VAR), Some(Some(ENGLISH.to_owned())));
        assert_eq!(
            value_of(&command, crate::cli_command::RUNNER_AUTO_START_ENV),
            Some(Some("0".to_owned()))
        );
        assert_eq!(
            value_of(&command, "LANG"),
            Some(Some("en_US.UTF-8".to_owned()))
        );
        assert_eq!(value_of(&command, "LC_ALL"), None);
        assert_eq!(
            value_of(&command, "HOME"),
            Some(Some("/chosen/home".to_owned()))
        );
        // The clear wiped the umask record; the re-pin restores it, so
        // a later full pin adds no second hook.
        fn marks(command: &Command) -> usize {
            command
                .get_envs()
                .filter(|(key, _)| *key == OsStr::new(UMASK_PINNED_MARKER))
                .count()
        }
        assert_eq!(marks(&command), 1);
        pin_child_lang(&mut command);
        assert_eq!(marks(&command), 1);
        // The surviving hook still pins the mask.
        let output = command.arg("-c").arg("umask").output().expect("sh runs");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0022");
    }
}
