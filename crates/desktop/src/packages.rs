//! The system programs the desktop needs, and the Ubuntu/Debian package
//! each one comes in. One list for the engine's refusal, the doctor line and
//! the answer to switching the desktop on.
use std::path::Path;

/// Program, the package that carries it, and the fixed paths it lives at.
/// The paths are the ones the engine and the sandbox resolve; `PATH` is
/// never asked.
const PROGRAMS: [(&str, &str, &[&str]); 5] = [
    ("Xvfb", "xvfb", &["/usr/bin/Xvfb", "/bin/Xvfb"]),
    ("xauth", "xauth", &["/usr/bin/xauth", "/bin/xauth"]),
    (
        "dbus-run-session",
        "dbus-daemon",
        &["/usr/bin/dbus-run-session", "/bin/dbus-run-session"],
    ),
    ("xwd", "x11-apps", &["/usr/bin/xwd", "/bin/xwd"]),
    (
        "at-spi-bus-launcher",
        "at-spi2-core",
        &[
            "/usr/libexec/at-spi-bus-launcher",
            "/usr/lib/at-spi2-core/at-spi-bus-launcher",
        ],
    ),
];

/// The packages to install, in the order of the list above; `present` says
/// whether one fixed path holds a program.
pub fn missing_with(present: impl Fn(&Path) -> bool) -> Vec<&'static str> {
    PROGRAMS
        .iter()
        .filter(|(_, _, paths)| !paths.iter().any(|path| present(Path::new(path))))
        .map(|(_, package, _)| *package)
        .collect()
}

/// The real probe for [`missing_with`]: one fixed path holds an
/// executable program.
pub fn present_probe(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// The packages this host lacks for the desktop.
pub fn missing_packages() -> Vec<&'static str> {
    missing_with(present_probe)
}

/// Machine readiness for both doctor and status. A stopped turn has no
/// bearing on what the next turn can start.
pub fn readiness(missing: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "state": if missing.is_empty() { "ready" } else { "missing" },
        "missingPackages": missing,
    })
}

/// The package that carries `program`, if the desktop uses it.
pub fn package_of(program: &str) -> Option<&'static str> {
    // Only native XWD export invokes timeout. Its absence must not
    // disable the display, accessibility, or the default PNG path.
    if program == "timeout" {
        return Some("coreutils");
    }
    PROGRAMS
        .iter()
        .find(|(name, _, _)| *name == program)
        .map(|(_, package, _)| *package)
}

/// The command a person types to install `packages`.
pub fn install_line(packages: &[&str]) -> String {
    // A launch may have recorded missing packages before they were
    // installed. In that case give the complete dependency command.
    let names = if packages.is_empty() {
        PROGRAMS.map(|(_, package, _)| package).join(" ")
    } else {
        packages.join(" ")
    };
    format!("sudo apt update && sudo apt install {names}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_missing_program_names_its_package() {
        assert_eq!(
            missing_with(|_| false),
            ["xvfb", "xauth", "dbus-daemon", "x11-apps", "at-spi2-core"]
        );
        assert!(missing_with(|_| true).is_empty());
        assert_eq!(
            missing_with(|path| !path.ends_with("xwd") && !path.ends_with("Xvfb")),
            ["xvfb", "x11-apps"]
        );
        assert_eq!(
            install_line(&["xvfb", "x11-apps"]),
            "sudo apt update && sudo apt install xvfb x11-apps"
        );
    }

    #[test]
    fn native_capture_names_the_timeout_package() {
        assert_eq!(
            install_line(&[package_of("timeout").unwrap()]),
            "sudo apt update && sudo apt install coreutils"
        );
        assert!(missing_with(|path| !path.ends_with("timeout")).is_empty());
    }

    #[test]
    fn break_empty_install_line_names_no_package() {
        assert_eq!(
            install_line(&[]),
            "sudo apt update && sudo apt install xvfb xauth dbus-daemon x11-apps at-spi2-core"
        );
    }
}
