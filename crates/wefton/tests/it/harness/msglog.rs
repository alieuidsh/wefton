use std::path::PathBuf;
use wefton_foundation::core_error::{JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort};

pub struct HeldLock;
impl wefton_feature_ports::agents::AgentLockHandle for HeldLock {
    fn path(&self) -> PathBuf {
        PathBuf::from("held")
    }
    fn token(&self) -> String {
        "held".into()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
pub fn insert(store: &dyn StorePort, collection: &str, id: &str, fields: Vec<(&str, V)>) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.into(), value))
                    .collect(),
            },
        )
        .unwrap();
}
