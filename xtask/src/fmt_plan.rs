use serde::Deserialize;
use std::{io::Write, path::Path};

const MAX_FMT_COMMAND_CHARS: usize = 8000;

#[derive(Deserialize)]
struct Metadata {
    workspace_members: Vec<String>,
    packages: Vec<Package>,
}
#[derive(Deserialize)]
struct Package {
    id: String,
    edition: String,
    targets: Vec<Source>,
}
#[derive(Deserialize)]
struct Source {
    src_path: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    edition: String,
    path: String,
}
#[derive(Debug)]
struct Chunk {
    edition: String,
    paths: Vec<String>,
}

fn arg_len(arg: &str) -> usize {
    1 + 2 + 2 * arg.encode_utf16().count()
}
fn base_len(edition: &str) -> usize {
    "rustfmt".len() + arg_len("--check") + arg_len("--edition") + arg_len(edition)
}
fn plan(targets: Vec<Target>) -> Vec<Chunk> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for target in targets {
        if let Some((_, paths)) = groups.iter_mut().find(|(e, _)| *e == target.edition) {
            paths.push(target.path);
        } else {
            groups.push((target.edition, vec![target.path]));
        }
    }
    let mut chunks = Vec::new();
    for (edition, paths) in groups {
        let mut chunk = Chunk {
            edition,
            paths: Vec::new(),
        };
        let mut len = base_len(&chunk.edition);
        for path in paths {
            let next = arg_len(&path);
            if !chunk.paths.is_empty() && len + next >= MAX_FMT_COMMAND_CHARS {
                len = base_len(&chunk.edition);
                chunks.push(chunk);
                chunk = Chunk {
                    edition: chunks.last().unwrap().edition.clone(),
                    paths: Vec::new(),
                };
            }
            len += next;
            chunk.paths.push(path);
        }
        if !chunk.paths.is_empty() {
            chunks.push(chunk);
        }
    }
    chunks
}
fn targets(json: &str, root: &Path) -> Result<Vec<Target>, String> {
    let metadata: Metadata = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    for package in metadata.packages {
        if !metadata.workspace_members.contains(&package.id) {
            continue;
        }
        for source in package.targets {
            let path = Path::new(&source.src_path);
            let root_parts: Vec<_> = root.components().collect();
            let path_parts: Vec<_> = path.components().collect();
            if !root.is_absolute()
                || !path.is_absolute()
                || root_parts.first() != path_parts.first()
            {
                return Err(format!("cannot make target relative: {}", path.display()));
            }
            let common = root_parts
                .iter()
                .zip(&path_parts)
                .take_while(|(a, b)| a == b)
                .count();
            let mut relative = std::path::PathBuf::new();
            for _ in common..root_parts.len() {
                relative.push("..");
            }
            for part in &path_parts[common..] {
                relative.push(part.as_os_str());
            }
            let path = relative
                .to_str()
                .filter(|p| !p.is_empty())
                .ok_or("invalid target path")?;
            result.push(Target {
                edition: package.edition.clone(),
                path: path.into(),
            });
        }
    }
    if result.is_empty() {
        return Err("no format targets".into());
    }
    Ok(result)
}
pub(crate) fn run(
    root: &Path,
    metadata: &mut dyn FnMut(&Path) -> Result<String, String>,
    runner: &mut dyn FnMut(&str, &[String], &Path) -> i32,
    out: &mut dyn Write,
) -> i32 {
    let targets = metadata(root).and_then(|json| targets(&json, root));
    let targets = match targets {
        Ok(targets) => targets,
        Err(error) => {
            let _ = writeln!(out, "fmt: {error}");
            return 1;
        }
    };
    let mut failed = false;
    for chunk in plan(targets) {
        let mut args = vec!["--check".into(), "--edition".into(), chunk.edition];
        args.extend(chunk.paths.iter().cloned());
        if runner("rustfmt", &args, root) != 0 {
            failed = true;
            let _ = writeln!(
                out,
                "fmt: failed chunk starting at {} ({} files)",
                chunk.paths[0],
                chunk.paths.len()
            );
        }
    }
    i32::from(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }
    fn fixture(count: usize, long: usize) -> String {
        let packages: Vec<_> = (0..2).map(|edition| json!({
            "id": format!("p{edition}"), "edition": if edition == 0 { "2018" } else { "2021" },
            "targets": (0..count).map(|i| json!({"src_path": root().join(format!("{edition}/{i}{}.rs", "x".repeat(long)))})).collect::<Vec<_>>()
        })).collect();
        json!({"workspace_members": ["p0", "p1"], "packages": packages}).to_string()
    }
    #[test]
    fn metadata_coverage_and_bounded_chunks() {
        let input = targets(&fixture(200, 120), root()).unwrap();
        let chunks = plan(input.clone());
        assert!(chunks.len() > 2);
        for edition in ["2018", "2021"] {
            let expected: Vec<_> = input
                .iter()
                .filter(|t| t.edition == edition)
                .map(|t| &t.path)
                .collect();
            let actual: Vec<_> = chunks
                .iter()
                .filter(|c| c.edition == edition)
                .flat_map(|c| &c.paths)
                .collect();
            assert_eq!(actual, expected);
        }
        assert_eq!(chunks.iter().map(|c| c.paths.len()).sum::<usize>(), 400);
        assert!(chunks.iter().all(|c| base_len(&c.edition)
            + c.paths.iter().map(|p| arg_len(p)).sum::<usize>()
            < MAX_FMT_COMMAND_CHARS));
    }
    #[test]
    fn overlong_path_runs_alone() {
        let input = vec![
            Target {
                edition: "2021".into(),
                path: "x".repeat(MAX_FMT_COMMAND_CHARS),
            },
            Target {
                edition: "2021".into(),
                path: "ok.rs".into(),
            },
        ];
        let chunks = plan(input);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].paths.len(), 1);
    }
    #[test]
    fn invalid_metadata_fails_closed() {
        for json in [
            "not json",
            &fixture(0, 0),
            r#"{"workspace_members":["p"],"packages":[{"id":"p","edition":"2021","targets":[{}]}]}"#,
        ] {
            let mut metadata = |_: &Path| Ok(json.to_string());
            let mut runner = |_: &str, _: &[String], _: &Path| panic!("must not run");
            assert_eq!(run(root(), &mut metadata, &mut runner, &mut Vec::new()), 1);
        }
        let mut metadata = |_: &Path| Err("failed".into());
        let mut runner = |_: &str, _: &[String], _: &Path| panic!("must not run");
        assert_eq!(run(root(), &mut metadata, &mut runner, &mut Vec::new()), 1);
    }
    #[test]
    fn chunk_failure_does_not_stop_other_chunks() {
        for fail in [false, true] {
            let mut metadata = |_: &Path| Ok(fixture(4, 3000));
            let mut calls = 0;
            let mut runner = |_: &str, _: &[String], _: &Path| {
                calls += 1;
                i32::from(fail && calls == 1)
            };
            let mut out = Vec::new();
            assert_eq!(
                run(root(), &mut metadata, &mut runner, &mut out),
                i32::from(fail)
            );
            assert_eq!(calls, 8);
            assert_eq!(
                String::from_utf8(out)
                    .unwrap()
                    .contains("failed chunk starting at"),
                fail
            );
        }
    }
}
