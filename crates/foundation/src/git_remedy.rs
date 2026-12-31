//! The way out when git fails for an object store it cannot see: git names the missing
//! folder itself (`unable to normalize alternate object path`), and the remedy packs its
//! objects into the repository (`git -C <path> repack -a -d` pulls alternate objects in;
//! removing the alternates file afterwards leaves a self-sufficient repository). One line, so
//! it survives evidence JSON and error reports as written.
//! git 因看不到物件庫而失敗時的出路：git 會自己說出缺的是哪個目錄。

use std::path::Path;

/// The remedy sentence when `stderr` shows git failed for an outside object store, else `None`.
/// `workspace` is the repository git ran in: the repack runs there.
pub fn alternate_store_remedy(stderr: &[u8], workspace: &Path) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let store = text
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("error: unable to normalize alternate object path:")
        })
        .map(str::trim)
        .filter(|store| !store.is_empty())?;
    let workspace = workspace.display();
    let alternates = workspace.to_string() + "/.git/objects/info/alternates";
    Some(format!(
        "its object store {store} stands outside the sandbox; run `git -C {workspace} repack -a -d` and then remove {alternates}, or open the repository that holds it / 它的物件庫 {store} 在沙盒之外；請執行 `git -C {workspace} repack -a -d` 然後刪除 {alternates}，或開啟持有它的儲存庫"
    ))
}

#[cfg(test)]
mod git_remedy_tests {
    use super::alternate_store_remedy;
    use std::path::Path;

    #[test]
    fn names_the_missing_store_and_the_way_out() {
        let stderr = b"error: unable to normalize alternate object path: /srv/src/.git/objects\nfatal: bad object HEAD\n";
        let remedy = alternate_store_remedy(stderr, Path::new("/work/dst")).unwrap();
        assert!(
            remedy.contains("/srv/src/.git/objects")
                && remedy.contains("git -C /work/dst repack -a -d")
                && remedy.contains("/work/dst/.git/objects/info/alternates")
                && remedy.contains("open the repository that holds it")
                && remedy.contains("repack -a -d")
                && !remedy.contains('\n'),
            "{remedy}"
        );
    }

    #[test]
    fn other_failures_get_no_remedy() {
        for stderr in [
            "fatal: not a git repository\n".as_bytes(),
            b"fatal: bad object HEAD\n",
            b"error: unable to normalize alternate object path: \n",
            b"",
        ] {
            assert!(
                alternate_store_remedy(stderr, Path::new("/work/dst")).is_none(),
                "{stderr:?}"
            );
        }
    }
}
