use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_host_state::data_dir_state_read::read_data_dir_state;
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
};

const STATE_PATH: &str = "config/data-dir-state.json";

struct FakeBoundary {
    outcome: Result<Vec<u8>, WeftonError>,
    reads: Mutex<Vec<PathBuf>>,
}

impl FakeBoundary {
    fn serving(bytes: &[u8]) -> Self {
        Self {
            outcome: Ok(bytes.to_vec()),
            reads: Mutex::new(Vec::new()),
        }
    }

    fn failing(error: WeftonError) -> Self {
        Self {
            outcome: Err(error),
            reads: Mutex::new(Vec::new()),
        }
    }

    fn reads(&self) -> Vec<PathBuf> {
        self.reads.lock().expect("reads lock").clone()
    }
}

fn unused_port_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fake boundary: operation not used by this test".to_string(),
        details: BTreeMap::new(),
    }
}

impl FilesystemBoundary for FakeBoundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: 0,
            inode: 0,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused_port_error())
    }

    fn stat(&self, _relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        Err(unused_port_error())
    }

    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Err(unused_port_error())
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        self.reads
            .lock()
            .expect("reads lock")
            .push(relative.to_path_buf());
        self.outcome.clone()
    }

    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(unused_port_error())
    }

    fn create_directory(&self, _relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(unused_port_error())
    }

    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(unused_port_error())
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(unused_port_error())
    }

    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(unused_port_error())
    }

    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(unused_port_error())
    }

    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(unused_port_error())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn object(members: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        members
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

fn parsed_ok_eq(result: &Result<JsonValue, WeftonError>, expected: JsonValue) -> bool {
    matches!(result, Ok(got) if *got == expected)
}

fn result_err_eq(result: &Result<JsonValue, WeftonError>, expected: &WeftonError) -> bool {
    matches!(result, Err(got) if got.code == expected.code && got.message == expected.message && got.details == expected.details)
}

#[test]
fn f23_read_returns_parsed_value_unvalidated() {
    let fake =
        FakeBoundary::serving(br#"{"entries":{"x":{"kind":"bogus"}},"transient":{"patterns":[]}}"#);
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    let expected = object(vec![
        (
            "entries",
            object(vec![("x", object(vec![("kind", text("bogus"))]))]),
        ),
        (
            "transient",
            object(vec![("patterns", JsonValue::Array(Vec::new()))]),
        ),
    ]);
    assert!(parsed_ok_eq(&result, expected), "parsed value differs");
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}

#[test]
fn f23_read_error_from_boundary_propagates() {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), text("EUNSAFE"));
    let refusal = WeftonError {
        code: ErrorCode::Forbidden,
        message: "path refused by the filesystem boundary".to_string(),
        details,
    };
    let fake = FakeBoundary::failing(refusal.clone());
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(result_err_eq(&result, &refusal), "error differs");
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}

#[test]
fn f23_read_invalid_json_is_error() {
    let fake = FakeBoundary::serving(b"{ not json");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(matches!(result, Err(e) if e.code == ErrorCode::IntegrityFailure));
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}

#[test]
fn read_missing_entry_error_passes_through_unchanged() {
    let missing = WeftonError {
        code: ErrorCode::NotFound,
        message: "no such entry in the boundary".to_string(),
        details: BTreeMap::new(),
    };
    let fake = FakeBoundary::failing(missing.clone());
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(result_err_eq(&result, &missing), "error differs");
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}

#[test]
fn read_empty_path_is_read_once() {
    let fake = FakeBoundary::serving(b"{}");
    let result = read_data_dir_state(&fake, Path::new(""));
    assert!(
        parsed_ok_eq(&result, object(Vec::new())),
        "parsed value differs"
    );
    assert!(fake.reads() == vec![PathBuf::new()], "reads differ");
}

#[test]
fn read_whitespace_path_is_read_once() {
    let fake = FakeBoundary::serving(b"{}");
    let result = read_data_dir_state(&fake, Path::new("   "));
    assert!(
        parsed_ok_eq(&result, object(Vec::new())),
        "parsed value differs"
    );
    assert!(fake.reads() == vec![PathBuf::from("   ")], "reads differ");
}

#[test]
fn read_non_ascii_path_is_read_once() {
    let path = "config/設定.json";
    let fake = FakeBoundary::serving(b"{}");
    let result = read_data_dir_state(&fake, Path::new(path));
    assert!(
        parsed_ok_eq(&result, object(Vec::new())),
        "parsed value differs"
    );
    assert!(fake.reads() == vec![PathBuf::from(path)], "reads differ");
}

#[test]
fn read_empty_payload_is_integrity_failure() {
    let fake = FakeBoundary::serving(b"");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(matches!(result, Err(e) if e.code == ErrorCode::IntegrityFailure));
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}

#[test]
fn read_whitespace_payload_is_integrity_failure() {
    let fake = FakeBoundary::serving(b" \n\t ");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(matches!(result, Err(e) if e.code == ErrorCode::IntegrityFailure));
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}

#[test]
fn read_empty_object_payload_is_empty_map() {
    let fake = FakeBoundary::serving(b"{}");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(&result, object(Vec::new())),
        "parsed value differs"
    );
}

#[test]
fn read_zero_payload_is_unsigned_zero() {
    let fake = FakeBoundary::serving(b"0");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(&result, JsonValue::Number(JsonNumber::Unsigned(0))),
        "parsed value differs"
    );
}

#[test]
fn read_missing_top_level_keys_are_not_validated() {
    let fake = FakeBoundary::serving(b"{\"entries\":{}}");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(&result, object(vec![("entries", object(Vec::new()))])),
        "parsed value differs"
    );
}

#[test]
fn read_unknown_field_is_kept() {
    let fake = FakeBoundary::serving(br#"{"entries":{},"extra":true}"#);
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(
            &result,
            object(vec![
                ("entries", object(Vec::new())),
                ("extra", JsonValue::Bool(true)),
            ])
        ),
        "parsed value differs"
    );
}

#[test]
fn read_negative_integer_is_signed() {
    let fake = FakeBoundary::serving(b"-5");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(&result, JsonValue::Number(JsonNumber::Signed(-5))),
        "parsed value differs"
    );
}

#[test]
fn read_top_level_array_is_not_rejected() {
    let fake = FakeBoundary::serving(b"[1,\"two\"]");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(
            &result,
            JsonValue::Array(vec![
                JsonValue::Number(JsonNumber::Unsigned(1)),
                text("two"),
            ])
        ),
        "parsed value differs"
    );
}

#[test]
fn read_non_ascii_payload_keeps_text() {
    let fake = FakeBoundary::serving("{\"name\":\"設定\"}".as_bytes());
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(&result, object(vec![("name", text("設定"))])),
        "parsed value differs"
    );
}

#[test]
fn read_duplicate_key_last_value_wins() {
    let fake = FakeBoundary::serving(br#"{"a":1,"a":2}"#);
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(
            &result,
            object(vec![("a", JsonValue::Number(JsonNumber::Unsigned(2)))])
        ),
        "parsed value differs"
    );
}

#[test]
fn read_state_file_path_is_read_once() {
    let fake = FakeBoundary::serving(b"{}");
    let result = read_data_dir_state(&fake, Path::new(STATE_PATH));
    assert!(
        parsed_ok_eq(&result, object(Vec::new())),
        "parsed value differs"
    );
    assert!(
        fake.reads() == vec![PathBuf::from(STATE_PATH)],
        "reads differ"
    );
}
