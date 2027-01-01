use super::*;

/// The cargo cache source folder of an engine-only crate, when this
/// machine has it (it built the engine). Nothing is downloaded: a miss
/// renders a placeholder the release packaging refuses.
fn engine_crate_dir(name: &str, version: &str) -> Option<PathBuf> {
    if name.is_empty() || version.is_empty() || name.len() > 128 || version.len() > 128 {
        return None;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
    {
        return None;
    }
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cargo"))
        })?;
    let folder = format!("{name}-{version}");
    let src = home.join("registry").join("src");
    let entries = std::fs::read_dir(&src).ok()?;
    let mut count = 0;
    for entry in entries.flatten() {
        count += 1;
        if count > 64 {
            return None;
        }
        let dir = entry.path().join(&folder);
        if dir.join("Cargo.toml").is_file() {
            return Some(dir);
        }
    }
    None
}

/// The components the texts render: every expected entry except vendored
/// binaries, whose texts live in the tree for packaging to copy. Embedded
/// fonts and natively linked libraries ride along here with their explicit
/// files (or their reason, when no text is on file). A no-browser binary
/// links no engine-only crate, so its texts leave those out (`optional`
/// marks exactly the engine-table entries): their sources are absent
/// where no engine was built, and their texts do not belong to it.
fn texts_parts(
    root: &Path,
    without_browser: bool,
) -> Result<Vec<crate::notice_texts::Component>, Problem> {
    Ok(texts_components(expected_entries(root)?, without_browser))
}

/// The render list from the expected entries: vendored binaries stay out
/// (their texts live in the tree), and a no-browser binary leaves the
/// engine-only (`optional`) entries out with them.
fn texts_components(
    expected: BTreeMap<(String, String), Entry>,
    without_browser: bool,
) -> Vec<crate::notice_texts::Component> {
    expected
        .into_values()
        .filter(|e| !e.vendored || e.texts.is_some() || e.missing_reason.is_some())
        .filter(|e| !without_browser || !e.optional)
        .map(|e| {
            let dir = if e.optional && e.dir.as_os_str().is_empty() {
                engine_crate_dir(&e.name, &e.version).unwrap_or_default()
            } else {
                e.dir
            };
            crate::notice_texts::Component {
                name: e.name,
                version: e.version,
                license: e.license,
                authors: e.authors,
                dir,
                texts: e.texts,
                optional: e.optional,
                missing_reason: e.missing_reason,
            }
        })
        .collect()
}

/// Writes the licence texts that a binary copy must carry.
pub(super) fn run_texts(root: &Path, path: &Path, without_browser: bool) -> i32 {
    let fail = |failure: Problem| {
        emit(&mut std::io::stdout(), &[failure]);
        println!("check-notice: FAIL texts");
        1
    };
    let parts = match texts_parts(root, without_browser) {
        Ok(parts) => parts,
        Err(failure) => return fail(failure),
    };
    let written = crate::notice_texts::render(root, &parts)
        .and_then(|text| write_texts(path, &text).map_err(|e| e.to_string()));
    match written {
        Ok(()) => {
            println!(
                "check-notice: wrote licence texts of {} components",
                parts.len()
            );
            0
        }
        Err(error) => fail(problem(
            "notice_text_missing",
            format!("cannot write the licence texts: {error}"),
            format!("無法寫出授權文字：{error}"),
        )),
    }
}

/// Publish only a complete notice, using the same directory as its final
/// path and the usual permissions for a new output file.
fn write_texts(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let stamp = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_file_name(format!(".wefton-notice-{}-{stamp}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Verifies that a texts file written by `--texts` is complete: it must be
/// byte-identical to a fresh render (not stale, truncated or foreign), and
/// every entry's own block must be a real text. The release packaging
/// refuses anything else, so a placeholder or a reason never ships.
pub(super) fn run_verify_texts(root: &Path, path: &Path, without_browser: bool) -> i32 {
    let fail = |failure: Problem| {
        emit(&mut std::io::stdout(), &[failure]);
        println!("check-notice: FAIL verify texts");
        1
    };
    let parts = match texts_parts(root, without_browser) {
        Ok(parts) => parts,
        Err(failure) => return fail(failure),
    };
    let (rendered, blocks) = match crate::notice_texts::render_mapped(root, &parts) {
        Ok(mapped) => mapped,
        Err(error) => {
            return fail(problem(
                "notice_text_missing",
                format!("cannot render the licence texts: {error}"),
                format!("無法產生授權文字：{error}"),
            ));
        }
    };
    let bytes = match crate::notice_texts::read_bounded(path, crate::notice_texts::TEXTS_MAX_BYTES)
    {
        Ok(bytes) => bytes,
        Err(e) => {
            return fail(problem(
                "notice_text_missing",
                format!(
                    "cannot read {} for verification (run check-notice --texts first): {e}",
                    path.display()
                ),
                format!(
                    "無法讀取 {} 以供驗證（請先執行 check-notice --texts）：{e}",
                    path.display()
                ),
            ));
        }
    };
    if bytes != rendered {
        return fail(problem(
            "notice_text_missing",
            format!(
                "{} is not the current licence texts (stale, truncated or foreign); re-run check-notice --texts",
                path.display()
            ),
            format!(
                "{} 不是最新的授權文字（過期、截斷或外來）；請重新執行 check-notice --texts",
                path.display()
            ),
        ));
    }
    let missing = crate::notice_texts::verify_blocks(root, &parts, &blocks);
    if missing.is_empty() {
        println!(
            "check-notice: licence texts of {} components are complete",
            parts.len()
        );
        0
    } else {
        let mut problems = Vec::new();
        for (label, reason) in missing {
            let (en, zh) = match reason {
                Some(reason) => (format!("{label}: {reason}"), format!("{label}：{reason}")),
                None => (
                    format!("{label} has no real licence text; refusing to package"),
                    format!("{label} 沒有真正的授權文字；拒絕打包"),
                ),
            };
            problems.push(problem("notice_text_missing", en, zh));
        }
        emit(&mut std::io::stdout(), &problems);
        println!("check-notice: FAIL verify texts");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A no-browser binary links no engine-only crate, so its texts
    /// leave those out: no placeholders where no engine was built. The
    /// full list keeps them.
    #[test]
    fn without_browser_leaves_out_engine_only_crates() {
        let entries = || {
            let mut expected = BTreeMap::new();
            expected.insert(
                ("main-crate".to_string(), "1.0".to_string()),
                Entry::authored(
                    "main-crate".to_string(),
                    "1.0".to_string(),
                    "MIT".to_string(),
                    String::new(),
                    PathBuf::from("/cache/main-crate"),
                ),
            );
            let mut engine = Entry::authored(
                "engine-crate".to_string(),
                "2.0".to_string(),
                "MIT".to_string(),
                String::new(),
                PathBuf::from(""),
            );
            engine.optional = true;
            expected.insert(("engine-crate".to_string(), "2.0".to_string()), engine);
            let mut vendored = Entry::authored(
                "vendored-blob".to_string(),
                "3.0".to_string(),
                "MIT".to_string(),
                String::new(),
                PathBuf::from(""),
            );
            vendored.vendored = true;
            expected.insert(("vendored-blob".to_string(), "3.0".to_string()), vendored);
            expected
        };
        let names = |parts: Vec<crate::notice_texts::Component>| {
            parts.into_iter().map(|part| part.name).collect::<Vec<_>>()
        };
        assert_eq!(
            names(texts_components(entries(), true)),
            vec!["main-crate".to_string()]
        );
        assert_eq!(
            names(texts_components(entries(), false)),
            vec!["engine-crate".to_string(), "main-crate".to_string()]
        );
    }
}
