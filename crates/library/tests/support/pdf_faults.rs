use crate::{AddRequest, Registry};
use rusqlite::Connection;

fn run(input: &[u8]) -> (serde_json::Value, Vec<(String, String)>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let data = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let mut fixture = b"%PDF-1.4\n".to_vec();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 0 /Kids [] >>",
    ];
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(fixture.len());
        fixture.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, object).as_bytes());
    }
    let xref = fixture.len();
    fixture.extend_from_slice(b"xref\n0 3\n0000000000 65535 f \n");
    for offset in offsets {
        fixture.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    fixture.extend_from_slice(
        format!("trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n%").as_bytes(),
    );
    fixture.extend_from_slice(input);
    std::fs::write(root.join("fault.pdf"), fixture).unwrap();
    std::fs::write(root.join("other.txt"), "other file indexed").unwrap();
    let registry = Registry::new(data.clone());
    registry
        .add(AddRequest {
            root,
            scope: "global".into(),
            id: Some("test".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let result = registry.index("test").unwrap().json();
    let db = Connection::open(data.join("libraries/test/library.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT path,text FROM chunks ORDER BY path")
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (result, rows)
}
#[test]
fn timeout_keeps_completed_pages_and_indexes_other_files() {
    let (result, rows) = run(b"test-timeout");
    assert_eq!(result["skipped"][0]["reason"], "timeout:page>=2");
    assert!(
        rows.iter()
            .any(|(path, text)| path == "fault.pdf" && text == "completed page")
    );
    assert!(
        rows.iter()
            .any(|(path, text)| path == "other.txt" && text == "other file indexed")
    );
}
#[test]
fn parser_panic_is_skipped_and_indexing_continues() {
    let (result, rows) = run(b"test-panic");
    assert_eq!(result["skipped"][0]["reason"], "parser panic");
    assert!(
        rows.iter()
            .any(|(path, text)| path == "fault.pdf" && text == "completed page")
    );
    assert!(
        rows.iter()
            .any(|(path, text)| path == "other.txt" && text == "other file indexed")
    );
}
