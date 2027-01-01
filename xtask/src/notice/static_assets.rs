use super::*;

/// The one table of third-party parts linked or embedded beyond the crate
/// closures: the faces embedded in the release binary and the C/C++ libraries
/// statically linked into the prebuilt V8 archive. Each row names the part,
/// version, licence, the source address at the exact revision, the vendored
/// file and its sha256; a row with a reason instead of a file makes the
/// release packaging refuse until the text is vendored.
const STATIC_TABLE: &str = "engine/licenses/LICENSES.json";
const STATIC_TABLE_MAX_BYTES: u64 = 1024 * 1024;

pub(super) fn static_entries(root: &Path) -> Result<Vec<Entry>, Problem> {
    if !root.join(ENGINE_LOCK).is_file() {
        return Ok(Vec::new());
    }
    let bytes = crate::notice_texts::read_bounded(&root.join(STATIC_TABLE), STATIC_TABLE_MAX_BYTES)
        .map_err(|e| {
            problem(
                "notice_attribution_missing",
                format!("cannot read the licence table {STATIC_TABLE}: {e}"),
                format!("無法讀取授權表 {STATIC_TABLE}：{e}"),
            )
        })?;
    let table: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        problem(
            "notice_attribution_missing",
            format!("the licence table {STATIC_TABLE} is not valid JSON: {e}"),
            format!("授權表 {STATIC_TABLE} 不是有效的 JSON：{e}"),
        )
    })?;
    let rows = table
        .get("rows")
        .and_then(|rows| rows.as_array())
        .ok_or_else(|| {
            problem(
                "notice_attribution_missing",
                format!("the licence table {STATIC_TABLE} has no rows"),
                format!("授權表 {STATIC_TABLE} 沒有 rows"),
            )
        })?;
    let mut entries = Vec::new();
    for row in rows {
        let field = |key: &str| row.get(key).and_then(|value| value.as_str()).unwrap_or("");
        let (name, version, license, source) = (
            field("part"),
            field("version"),
            field("licence"),
            field("source"),
        );
        if name.is_empty() || version.is_empty() || license.is_empty() || source.is_empty() {
            return Err(problem(
                "notice_manifest_failed",
                format!(
                    "the licence table {STATIC_TABLE} has a row without part, version, licence or source"
                ),
                format!("授權表 {STATIC_TABLE} 有列缺少 part、version、licence 或 source"),
            ));
        }
        let file = row.get("file").and_then(|value| value.as_str());
        let want = row.get("sha256").and_then(|value| value.as_str());
        let reason = row.get("reason").and_then(|value| value.as_str());
        match (file, want, reason) {
            (Some(file), Some(want), None) => {
                let rel = Path::new(file);
                if rel.is_absolute()
                    || rel
                        .components()
                        .any(|c| !matches!(c, std::path::Component::Normal(_)))
                {
                    return Err(problem(
                        "notice_manifest_failed",
                        format!(
                            "licence table row {name} {version} names a file outside the tree: {file}"
                        ),
                        format!("授權表列 {name} {version} 的檔案在樹外：{file}"),
                    ));
                }
                let bytes = crate::notice_texts::read_bounded(
                    &root.join(rel),
                    crate::notice_texts::MAX_FILE_BYTES,
                )
                .map_err(|e| {
                    problem(
                        "notice_attribution_missing",
                        format!("cannot read the {name} license text {file}: {e}"),
                        format!("無法讀取 {name} 的授權文字 {file}：{e}"),
                    )
                })?;
                if sha256_hex(&bytes) != want {
                    return Err(problem(
                        "notice_attribution_missing",
                        format!("{file} is not the tabled {name} text (sha256 mismatch)"),
                        format!("{file} 不是表中的 {name} 文字（sha256 不符）"),
                    ));
                }
                // The sha256 above already proves this is the tabled whole
                // text, byte for byte; its words are never judged.
                entries.push(Entry {
                    name: name.to_string(),
                    version: version.to_string(),
                    license: license.to_string(),
                    vendored: true,
                    attribution: vec!["THIRD-PARTY/crates-LICENSES.txt".to_string()],
                    authors: String::new(),
                    dir: PathBuf::new(),
                    texts: Some(vec![PublishedFile {
                        path: root.join(rel),
                        sha256: want.to_string(),
                    }]),
                    optional: false,
                    missing_reason: None,
                });
            }
            (None, None, Some(reason)) if !reason.trim().is_empty() => {
                entries.push(Entry {
                    name: name.to_string(),
                    version: version.to_string(),
                    license: license.to_string(),
                    vendored: true,
                    attribution: Vec::new(),
                    authors: String::new(),
                    dir: PathBuf::new(),
                    texts: None,
                    optional: false,
                    missing_reason: Some(reason.to_string()),
                });
            }
            _ => {
                return Err(problem(
                    "notice_manifest_failed",
                    format!(
                        "licence table row {name} {version} names neither a file with its sha256 nor a reason"
                    ),
                    format!("授權表列 {name} {version} 既無授權文字亦無理由"),
                ));
            }
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ENGINE_LOCK_TWO, TempDir};
    use super::*;

    #[test]
    fn static_entries_require_their_texts_or_a_reason() {
        let text = crate::notice_texts::MIT_TEXT_FOR_TESTS;
        let dir = TempDir::new();
        dir.write(ENGINE_LOCK, ENGINE_LOCK_TWO);
        dir.write(
            STATIC_TABLE,
            &format!(
                "{{\"rows\": [{{\"part\": \"Fake\", \"version\": \"1.0\", \
                  \"licence\": \"MIT\", \"source\": \"https://example.invalid/fake\", \
                  \"file\": \"texts/fake.txt\", \"sha256\": \"{}\"}}, \
                 {{\"part\": \"Gone\", \"version\": \"2.0\", \"licence\": \"MIT\", \
                  \"source\": \"https://example.invalid/gone\", \
                  \"reason\": \"text not on file\"}}]}}",
                sha256_hex(text.as_bytes())
            ),
        );
        dir.write("texts/fake.txt", text);
        let entries = static_entries(&dir.0).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .all(|e| e.vendored && (e.texts.is_some() || e.missing_reason.is_some()))
        );
        assert!(
            entries
                .iter()
                .any(|e| e.name == "Gone" && e.missing_reason.is_some())
        );

        let missing = TempDir::new();
        missing.write(ENGINE_LOCK, ENGINE_LOCK_TWO);
        let failure = static_entries(&missing.0).expect_err("missing table");
        assert_eq!(failure.reason, "notice_attribution_missing");

        let broken = TempDir::new();
        broken.write(ENGINE_LOCK, ENGINE_LOCK_TWO);
        broken.write(
            STATIC_TABLE,
            &format!(
                "{{\"rows\": [{{\"part\": \"Fake\", \"version\": \"1.0\", \
                  \"licence\": \"MIT\", \"source\": \"https://example.invalid/fake\", \
                  \"file\": \"texts/fake.txt\", \"sha256\": \"{}\"}}]}}",
                sha256_hex(b"other bytes")
            ),
        );
        broken.write("texts/fake.txt", text);
        let failure = static_entries(&broken.0).expect_err("wrong hash");
        assert_eq!(failure.reason, "notice_attribution_missing");
    }

    /// Every tabled text, whole or refused: cut by its last line,
    /// emptied, or changed by one letter, each is red.
    #[test]
    fn every_tabled_text_is_compared_whole() {
        let shipped =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/licenses/LICENSES.json");
        let table: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&shipped).unwrap()).unwrap();
        let rows = table.get("rows").and_then(|rows| rows.as_array()).unwrap();
        assert!(!rows.is_empty());
        let mut checked = 0;
        for row in rows {
            let file = row.get("file").and_then(|value| value.as_str());
            let want = row.get("sha256").and_then(|value| value.as_str());
            let (Some(file), Some(want)) = (file, want) else {
                continue;
            };
            let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../").join(file))
                .unwrap_or_else(|e| panic!("cannot read tabled {file}: {e}"));
            assert!(!bytes.is_empty(), "tabled {file} is empty");
            let dir = TempDir::new();
            dir.write(ENGINE_LOCK, ENGINE_LOCK_TWO);
            dir.write(
                STATIC_TABLE,
                &format!(
                    "{{\"rows\": [{{\"part\": \"P\", \"version\": \"1\", \
                      \"licence\": \"MIT\", \"source\": \"https://example.invalid\", \
                      \"file\": \"texts/t.txt\", \"sha256\": \"{want}\"}}]}}"
                ),
            );
            let text_path = dir.0.join("texts/t.txt");
            std::fs::create_dir_all(text_path.parent().unwrap()).unwrap();
            let run_with = |payload: &[u8]| {
                std::fs::write(&text_path, payload).unwrap();
                static_entries(&dir.0).map(|_| ())
            };
            run_with(&bytes).unwrap_or_else(|e| panic!("whole {file} refused: {e:?}"));
            let body = bytes.strip_suffix(b"\n").unwrap_or(bytes.as_slice());
            let cut_at = body
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            assert!(run_with(&bytes[..cut_at]).is_err(), "cut {file} ships");
            assert!(run_with(&[]).is_err(), "emptied {file} ships");
            let mut changed = bytes.clone();
            let last = changed.len() - 1;
            changed[last] = changed[last].wrapping_add(1);
            assert!(run_with(&changed).is_err(), "changed {file} ships");
            checked += 1;
        }
        assert!(checked > 0, "no tabled text was checked");
    }
}
