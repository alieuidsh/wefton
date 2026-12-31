macro_rules! merge_checks {
    ($($name:literal => $run:path),+ $(,)?) => {
        pub(crate) const NAMES: &[&str] = &[$($name),+];
        pub(crate) fn dispatch(name: &str, args: &[String]) -> Option<i32> {
            match name {
                $($name => Some($run(args)),)+
                _ => None,
            }
        }
    };
}

merge_checks! {
    "check-engine-lock" => crate::check::run_engine_lock,
    "check-src" => crate::arch::run_src,
    "check-notice" => crate::notice::run,
    "check-layers" => crate::arch::run_layers,
    "check-size" => crate::size::run,
    "check-acceptance" => crate::accept::run,
    "check-license" => crate::license::run,
    "check-todo" => crate::todo::run,
    "check-release-features" => crate::release_features::run,
    "check-release-public" => crate::release_public::run,
    "check-no-script-runtime" => crate::no_script_runtime::run,
    "check-sandbox-limits" => crate::sandbox_limits::run,
    "check-test-lang" => crate::test_lang::run,
    "check-gateway-guards" => crate::gateway_guards::run,
    "check-printed-commands" => crate::printed_commands::run,
}

#[cfg(test)]
mod tests {
    use super::NAMES;

    #[test]
    fn perf_is_a_cli_command_not_a_merge_gate() {
        // The perf budget check runs in the release check, not on every
        // merge (a full measure takes hours); `cargo xtask perf` stays
        // routed through main.rs. It must never be registered here: the
        // gate runs `<name> --root <dir>` and fails the merge on any
        // non-zero exit, and perf has no --root form.
        // 效能檢查只跑在發行檢查，不在每次合併跑。
        assert!(!NAMES.contains(&"perf"));
    }
}
