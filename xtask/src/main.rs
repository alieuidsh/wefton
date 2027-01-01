mod accept;
mod arch;
mod check;
mod ci_tests;
mod fmt_plan;
mod gate;
mod gateway_guards;
mod license;
mod merge_checks;
mod no_script_runtime;
mod notice;
mod notice_families;
mod notice_texts;
mod perf;
mod perf_run;
mod perf_scen;
mod printed_commands;
mod release_features;
mod release_public;
mod release_tools;
mod sandbox_limits;
mod scan;
mod size;
mod test_lang;
mod test_sleep;
mod todo;
mod vendor;

fn main() {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    let code = if let Some(code) = merge_checks::dispatch(&command, &rest) {
        code
    } else {
        match command.as_str() {
            "export-release" => release_tools::export_release(&rest),
            "leak-scan" => release_tools::leak_scan(&rest),
            "check" => check::run(&rest),
            "ci-tests" => ci_tests::run(&rest),
            "gate" => gate::run(&rest),
            // CLI-only: the perf budget check runs in the release check,
            // never as a merge gate (see merge_checks tests).
            "perf" => perf::run(&rest),
            _ => {
                eprintln!(
                    "Usage: cargo xtask <leak-scan [--root DIR] | export-release [--root DIR] DIR | ci-tests <--list | --list-json [--github-output] | parity | run SET [--write-missing FILE]> | check-size [--root DIR] | check-layers [--root DIR] [--map FILE] [--metadata FILE] [--require-all] | check-src [--root DIR] [--map FILE] [--notice FILE] | check-notice [--root DIR] [--notice FILE] [--write] | check [--frozen] [--require-all] [--list] [--skip-tests] | check-license [--root DIR] | check-release-features [--root DIR] [--release-bin PATH] [--engine-bin PATH] | check-release-public [--root DIR] [--warn-only] | check-no-script-runtime [--root DIR] | check-acceptance [--root DIR] | check-test-lang [--root DIR] | check-todo [--root DIR] [--baseline FILE] [--update] [--allow-raise] | check-gateway-guards [--root DIR] | check-engine-lock [--root DIR] | check-printed-commands [--root DIR] | gate [--list|verify TIP] | perf <measure|check|idle>> / 用法：cargo xtask <檢查命令、gate [--list|verify TIP] 或 perf <measure|check|idle> | check-sandbox-limits [--root DIR]>"
                );
                2
            }
        }
    };
    std::process::exit(code);
}
