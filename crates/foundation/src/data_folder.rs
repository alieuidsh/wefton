//! Where a path lies with respect to a wefton data folder. Folders agents write are inside one.
//! 路徑與 wefton 資料夾的相對位置；代理可寫入的資料夾都在資料夾之內。

use std::path::Path;

/// The state database whose presence makes a folder a wefton data folder.
pub const DATA_STORE_FILE: &str = "wefton.db";

/// Whether `path` lies inside a data folder, where git settings are never obeyed.
pub fn in_data_folder(path: &Path) -> bool {
    data_folder_above(path).is_some()
}

/// The data folder that holds `path` two or more levels down, when there is one. Every
/// folder an agent can write is at least that deep (`worktrees/<project>/<name>` and the
/// like); a folder placed directly in a data folder is not one of them.
pub fn data_folder_above(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(2)
        .find(|dir| dir.join(DATA_STORE_FILE).is_file())
}
