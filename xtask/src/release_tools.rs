use std::process::Command;

fn is_python3(output: &[u8]) -> bool {
    output.starts_with(b"Python 3")
}

fn candidates() -> &'static [(&'static str, &'static [&'static str])] {
    if cfg!(windows) {
        &[("py", &["-3"]), ("python", &[]), ("python3", &[])]
    } else {
        &[("python3", &[]), ("python", &[])]
    }
}

fn find_python() -> Option<(&'static str, &'static [&'static str])> {
    candidates().iter().copied().find(|(program, args)| {
        Command::new(program)
            .args(*args)
            .arg("--version")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && (is_python3(&output.stdout) || is_python3(&output.stderr))
            })
    })
}

pub(crate) fn leak_scan(args: &[String]) -> i32 {
    run("leak_scan.py", args)
}

pub(crate) fn export_release(args: &[String]) -> i32 {
    run("export_release.py", args)
}

fn run(script: &str, args: &[String]) -> i32 {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tools/release")
        .join(script);
    let Some((python, prefix)) = find_python() else {
        let tried = candidates()
            .iter()
            .map(|(program, args)| {
                std::iter::once(*program)
                    .chain(args.iter().copied())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "發行工具需要 Python 3；找不到 / release tools need Python 3; none was found (tried: {tried})"
        );
        return 2;
    };
    match Command::new(python)
        .args(prefix)
        .arg(script)
        .args(args)
        .status()
    {
        Ok(status) => match status.code() {
            Some(9009) | None => 2,
            Some(code) => code,
        },
        Err(error) => {
            eprintln!("工具啟動失敗 / Could not start tool ({python}; Python 3 required): {error}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_python3;

    #[test]
    fn parses_python_version() {
        assert!(is_python3(b"Python 3.12.1"));
        assert!(!is_python3(b"Python 2.7.18"));
        assert!(!is_python3(b""));
        assert!(!is_python3(
            b"Python was not found; run without arguments to install from the Microsoft Store"
        ));
    }
}
