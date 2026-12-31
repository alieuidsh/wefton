use super::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::FilesystemPort;

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "filesystem boundary is unavailable".to_string(),
        details: [(
            "reason".to_string(),
            JsonValue::String("filesystem_boundary_unavailable".to_string()),
        )]
        .into_iter()
        .collect(),
    }
}
struct Unavailable;
impl PinnedEntry for Unavailable {
    fn identity(&self) -> Option<EntryIdentity> {
        None
    }
    fn check(&self) -> Result<(), WeftonError> {
        Err(unavailable())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Err(unavailable())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
#[test]
fn unavailable_acquisition_does_not_bind_and_later_call_retries() {
    let path = std::env::temp_dir().canonicalize().expect("temp root");
    let adapter = host_filesystem_adapter(&path).expect("adapter");
    assert_eq!(
        adapter.bound_root_with(|_| Err(unavailable())),
        Err(unavailable())
    );
    assert!(adapter._root_pin.lock().expect("lock").is_none());
    assert_eq!(adapter.bound_data_root(), Ok(path));
}
#[test]
fn unavailable_revalidation_refuses_and_keeps_original_pin() {
    let path = std::env::temp_dir().canonicalize().expect("temp root");
    let adapter = host_filesystem_adapter(&path).expect("adapter");
    *adapter._root_pin.lock().expect("lock") = Some((path.clone(), Box::new(Unavailable)));
    assert_eq!(adapter.bound_data_root(), Err(unavailable()));
    assert_eq!(adapter.clone().bound_data_root(), Err(unavailable()));
    assert_eq!(
        adapter
            ._root_pin
            .lock()
            .expect("lock")
            .as_ref()
            .map(|(p, _)| p),
        Some(&path)
    );
}
