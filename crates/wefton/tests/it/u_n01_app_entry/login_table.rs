use crate::app_entry::login_table::{
    FolderNames, StdFolderNames, looks_logged_in, with_host_login_dirs,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::JsonValue;

#[derive(Default)]
struct Fake {
    names: BTreeMap<PathBuf, Option<Vec<String>>>,
    calls: RefCell<Vec<PathBuf>>,
}
impl FolderNames for Fake {
    fn names(&self, dir: &Path) -> std::io::Result<Vec<String>> {
        self.calls.borrow_mut().push(dir.to_path_buf());
        self.names
            .get(dir)
            .cloned()
            .flatten()
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
}
fn abs(p: &str) -> String {
    if cfg!(windows) {
        format!("C:{p}")
    } else {
        p.into()
    }
}
fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn row() -> JsonValue {
    object(vec![(
        "status",
        object(vec![
            ("command", JsonValue::String("ignored".into())),
            ("args", JsonValue::Array(vec![])),
        ]),
    )])
}
fn table(rows: Vec<(&str, JsonValue)>) -> JsonValue {
    object(vec![
        ("runtimes", object(rows)),
        ("no_login", object(vec![("n", object(vec![]))])),
        ("other", JsonValue::Bool(true)),
    ])
}
fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    if let JsonValue::Object(map) = value {
        map.get(key)
    } else {
        None
    }
}
fn runtime<'a>(value: &'a JsonValue, id: &str) -> Option<&'a JsonValue> {
    field(value, "runtimes").and_then(|rows| field(rows, id))
}
fn fake(path: &Path, names: &[&str]) -> Fake {
    Fake {
        names: [(
            path.to_path_buf(),
            Some(names.iter().map(|s| (*s).into()).collect()),
        )]
        .into(),
        ..Fake::default()
    }
}
fn config(id: &str, path: &Path) -> BTreeMap<String, PathBuf> {
    [(id.into(), path.to_path_buf())].into()
}
pub(super) fn login_table_looks_logged_in() -> bool {
    let path = PathBuf::from(abs("/folder"));
    let cases: &[(&[&str], bool)] = &[
        (&[".credentials.json"], true),
        (&["auth", "log"], true),
        (&["log"], false),
        (&["tmp"], false),
        (&["log", "tmp"], false),
        (&[], false),
        (&["Log"], true),
        (&["log2"], true),
        (&["tmp.json"], true),
    ];
    let missing = Fake::default();
    cases
        .iter()
        .all(|(names, expected)| looks_logged_in(&fake(&path, names), &path) == *expected)
        && !looks_logged_in(&missing, &path)
        && !looks_logged_in(&missing, Path::new("relative/dir"))
        && *missing.calls.borrow() == vec![path]
}
pub(super) fn login_table_writes_one() -> bool {
    let path = PathBuf::from(abs("/home/u/.a"));
    let input = table(vec![("rt.a", row()), ("rt.b", row())]);
    let original = input.clone();
    let output = with_host_login_dirs(&input, &config("rt.a", &path), &fake(&path, &["x"]));
    let mut expected = original.clone();
    if let JsonValue::Object(root) = &mut expected
        && let Some(JsonValue::Object(rows)) = root.get_mut("runtimes")
        && let Some(JsonValue::Object(row)) = rows.get_mut("rt.a")
    {
        row.insert("hostLoginDir".into(), JsonValue::String(abs("/home/u/.a")));
    }
    output == expected && input == original
}
pub(super) fn login_table_failed_folders() -> bool {
    let path = PathBuf::from(abs("/missing"));
    let input = table(vec![("rt.a", row())]);
    let only_helpers = fake(&path, &["log", "tmp"]);
    let relative = Path::new("relative/dir");
    [
        with_host_login_dirs(&input, &config("rt.a", &path), &Fake::default()),
        with_host_login_dirs(&input, &config("rt.a", &path), &only_helpers),
        with_host_login_dirs(&input, &config("rt.a", relative), &Fake::default()),
    ]
    .iter()
    .all(|output| output == &input)
}
pub(super) fn login_table_replaces_untrusted() -> bool {
    let path = PathBuf::from(abs("/good"));
    let mut bad = row();
    if let JsonValue::Object(row) = &mut bad {
        row.insert("hostLoginDir".into(), JsonValue::String(abs("/evil")));
    }
    let input = table(vec![("rt.a", bad)]);
    let removed = with_host_login_dirs(&input, &BTreeMap::new(), &Fake::default());
    let replaced = with_host_login_dirs(&input, &config("rt.a", &path), &fake(&path, &["x"]));
    runtime(&removed, "rt.a") == Some(&row())
        && runtime(&replaced, "rt.a").and_then(|r| field(r, "hostLoginDir"))
            == Some(&JsonValue::String(abs("/good")))
}
pub(super) fn login_table_shapes() -> bool {
    let fake = Fake::default();
    let values = [
        JsonValue::Null,
        JsonValue::String("x".into()),
        object(vec![]),
        object(vec![("runtimes", JsonValue::String("x".into()))]),
        table(vec![("rt.a", JsonValue::String("x".into()))]),
    ];
    let configured = config("rt.a", Path::new(&abs("/folder")));
    values
        .iter()
        .all(|value| with_host_login_dirs(value, &configured, &fake) == *value)
        && fake.calls.borrow().is_empty()
}
pub(super) fn login_table_unknown_id() -> bool {
    let fake = Fake::default();
    let input = table(vec![("rt.a", row())]);
    with_host_login_dirs(&input, &config("other", Path::new(&abs("/folder"))), &fake) == input
        && fake.calls.borrow().is_empty()
}
#[cfg(unix)]
pub(super) fn login_table_non_utf8() -> bool {
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff, b'x']));
    let fake = fake(&path, &["x"]);
    let input = table(vec![("rt.a", row())]);
    with_host_login_dirs(&input, &config("rt.a", &path), &fake) == input
        && *fake.calls.borrow() == vec![path]
}
pub(super) fn login_table_std_folder() -> bool {
    let Ok(temp) = tempfile::tempdir() else {
        return false;
    };
    let root = temp.path();
    let ready = root.join("ready");
    let helper = root.join("helper");
    let missing = root.join("missing");
    let result = (|| -> std::io::Result<bool> {
        std::fs::create_dir_all(ready.join("log"))?;
        std::fs::write(ready.join("auth.json"), b"secret-not-read")?;
        std::fs::create_dir_all(helper.join("tmp"))?;
        let names = StdFolderNames.names(&ready)?;
        Ok(names.contains(&"auth.json".into())
            && names.contains(&"log".into())
            && looks_logged_in(&StdFolderNames, &ready)
            && !looks_logged_in(&StdFolderNames, &helper)
            && StdFolderNames.names(&missing).is_err()
            && !looks_logged_in(&StdFolderNames, &missing))
    })();
    let cleaned = temp.close().is_ok();
    matches!(result, Ok(true)) && cleaned
}
pub(super) fn login_table_readback() -> bool {
    let path = PathBuf::from(abs("/folder"));
    let output = with_host_login_dirs(
        &table(vec![("rt.a", row())]),
        &config("rt.a", &path),
        &fake(&path, &["x"]),
    );
    matches!(
        runtime(&output, "rt.a").and_then(|r| field(r, "hostLoginDir")),
        Some(JsonValue::String(text)) if Path::new(text).is_absolute()
    )
}
