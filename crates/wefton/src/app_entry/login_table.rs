use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::JsonValue;

pub(crate) trait FolderNames {
    fn names(&self, dir: &Path) -> std::io::Result<Vec<String>>;
}

pub(crate) struct StdFolderNames;

impl FolderNames for StdFolderNames {
    fn names(&self, dir: &Path) -> std::io::Result<Vec<String>> {
        std::fs::read_dir(dir)?
            .map(|entry| {
                entry.map(|entry| {
                    let name = entry.file_name();
                    match name.to_str() {
                        Some(text) => text.to_owned(),
                        None => name.to_string_lossy().into_owned(),
                    }
                })
            })
            .collect()
    }
}

pub(crate) fn looks_logged_in(folders: &dyn FolderNames, dir: &Path) -> bool {
    dir.is_absolute()
        && folders
            .names(dir)
            .is_ok_and(|names| names.iter().any(|name| name != "log" && name != "tmp"))
}

pub(crate) fn with_host_login_dirs(
    login_table: &JsonValue,
    configured: &BTreeMap<String, PathBuf>,
    folders: &dyn FolderNames,
) -> JsonValue {
    let mut result = login_table.clone();
    if let JsonValue::Object(root) = &mut result
        && let Some(JsonValue::Object(rows)) = root.get_mut("runtimes")
    {
        for (id, row) in rows {
            if let JsonValue::Object(row) = row {
                row.remove("hostLoginDir");
                if let Some(path) = configured.get(id)
                    && looks_logged_in(folders, path)
                    && let Some(text) = path.to_str()
                {
                    row.insert("hostLoginDir".into(), JsonValue::String(text.into()));
                }
            }
        }
    }
    result
}
