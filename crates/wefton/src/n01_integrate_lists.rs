use super::*;
pub(super) fn list_union(
    git: &Git<'_>,
    dir: &std::path::Path,
    row: &Fields,
    policy: Option<&JsonValue>,
) -> Result<Option<String>, WeftonError> {
    let Some(JsonValue::Object(root)) = policy else {
        return Ok(None);
    };
    let Some(JsonValue::Object(integration)) = root.get("integration") else {
        return Ok(None);
    };
    let Some(JsonValue::Array(paths)) = integration.get("listFiles") else {
        return Ok(None);
    };
    if !paths.contains(&row["path"]) {
        return Ok(None);
    }
    let mut sides = Vec::new();
    for key in ["stage1", "stage2", "stage3"] {
        let (mode, oid) = val(row, key)
            .and_then(|s| s.split_once(' '))
            .ok_or_else(invalid)?;
        if Some(mode) != val(row, "mode")
            || git
                .stdout(dir, &["cat-file", "-s", oid])
                .and_then(|n| n.parse::<usize>().ok())
                .is_none_or(|n| n > 262144)
        {
            return Ok(None);
        }
        let out = git.run(dir, &["cat-file", "blob", oid])?;
        if out.exit_code != 0 {
            return Err(invalid());
        }
        let Ok(data) = String::from_utf8(out.stdout) else {
            return Ok(None);
        };
        if data.contains(['\0', '\r']) || !data.ends_with('\n') {
            return Ok(None);
        }
        let set = data
            .lines()
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>();
        if set.len() != data.lines().count() || set.contains("") {
            return Ok(None);
        }
        sides.push(set);
    }
    if !sides[1..]
        .iter()
        .all(|s| s.is_superset(&sides[0]) && s.len() > sides[0].len())
    {
        return Ok(None);
    }
    let mut result = String::new();
    for line in sides[1].union(&sides[2]) {
        result.push_str(line);
        result.push('\n');
    }
    if result.len() > 262144 {
        return Ok(None);
    }
    Ok(Some(result))
}

fn entry(
    git: &Git<'_>,
    dir: &std::path::Path,
    rev: &str,
    path: &str,
) -> Result<Option<String>, WeftonError> {
    let output = git.run(
        dir,
        &["--literal-pathspecs", "ls-tree", "-z", rev, "--", path],
    )?;
    if output.exit_code != 0 {
        return Err(invalid());
    }
    if output.stdout.is_empty() {
        return Ok(None);
    }
    let (meta, name) = std::str::from_utf8(&output.stdout)
        .ok()
        .and_then(|s| s.strip_suffix('\0'))
        .and_then(|s| s.split_once('\t'))
        .ok_or_else(invalid)?;
    let mut words = meta.split(' ');
    let mode = words.next().ok_or_else(invalid)?;
    if name != path || words.next() != Some("blob") {
        return Err(invalid());
    }
    let oid = words
        .next()
        .filter(|v| super::super::super::is_oid(v))
        .ok_or_else(invalid)?;
    Ok(Some(format!("{mode} {oid}")))
}

pub(super) fn declared(policy: Option<&JsonValue>) -> Result<Vec<&str>, WeftonError> {
    let Some(JsonValue::Object(root)) = policy else {
        return Ok(Vec::new());
    };
    let Some(JsonValue::Object(integration)) = root.get("integration") else {
        return Ok(Vec::new());
    };
    let Some(paths) = integration.get("listFiles") else {
        return Ok(Vec::new());
    };
    let JsonValue::Array(paths) = paths else {
        return Err(invalid());
    };
    paths
        .iter()
        .map(|path| match path {
            JsonValue::String(p) if !p.is_empty() && !p.contains('\0') => Ok(p.as_str()),
            _ => Err(invalid()),
        })
        .collect()
}
pub(super) fn changed(
    git: &Git<'_>,
    dir: &std::path::Path,
    base: &str,
    tip: &str,
    path: &str,
) -> Result<bool, WeftonError> {
    Ok(entry(git, dir, base, path)? != entry(git, dir, tip, path)?)
}
pub(super) fn stages(
    git: &Git<'_>,
    dir: &std::path::Path,
    batch: &StoredRecord,
    base: &str,
    commit: &str,
    path: &str,
) -> Result<Fields, WeftonError> {
    let mut row = Fields::from([
        ("path".into(), text(path)),
        ("commit".into(), text(commit)),
        ("batch".into(), text(&batch.id)),
        ("snapshot".into(), text(&digest(&batch.fields["snapshot"]))),
    ]);
    for (stage, rev) in ["stage1", "stage2", "stage3"]
        .into_iter()
        .zip([base, "HEAD", commit])
    {
        let Some(value) = entry(git, dir, rev, path)? else {
            return Err(hold(&row));
        };
        let (mode, _) = value.split_once(' ').ok_or_else(invalid)?;
        if !matches!(mode, "100644" | "100755") {
            return Err(hold(&row));
        }
        row.insert("mode".into(), text(mode));
        row.insert(stage.into(), text(&value));
    }
    let key = digest(&JsonValue::Object(row.clone()));
    row.insert("key".into(), text(&key));
    row.insert("id".into(), text(&format!("conflict_{}", &key[..32])));
    Ok(row)
}
pub(super) fn hold(row: &Fields) -> WeftonError {
    let mut error = refusal(
        "declared_list_invalid",
        "Declared list is not a bounded additive union.",
        "宣告的清單無法安全合併。",
    );
    error
        .details
        .insert("listEvidence".into(), JsonValue::Object(row.clone()));
    error
}
pub(super) fn verified(
    git: &Git<'_>,
    dir: &std::path::Path,
    row: &Fields,
) -> Result<bool, WeftonError> {
    let expected = format!(
        "{} {}",
        val(row, "mode").ok_or_else(invalid)?,
        val(row, "resolvedBlob").ok_or_else(invalid)?
    );
    Ok(entry(git, dir, "HEAD", val(row, "path").ok_or_else(invalid)?)?.as_ref() == Some(&expected))
}
