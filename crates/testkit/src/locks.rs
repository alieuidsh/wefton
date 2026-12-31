use std::sync::Mutex;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, OwnedEntry, PinnedEntry, RenameDestination,
};

fn fixed_identity() -> EntryIdentity {
    EntryIdentity {
        device: 7,
        inode: 7,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::Directory,
    }
}

pub struct FakeAdvisoryLock {
    seen: Mutex<Vec<String>>,
}

impl FakeAdvisoryLock {
    pub fn new() -> Self {
        FakeAdvisoryLock {
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake lock"))
    }
}

impl Default for FakeAdvisoryLock {
    fn default() -> Self {
        Self::new()
    }
}

impl wefton_state_ports::store::AdvisoryLock for FakeAdvisoryLock {
    fn touch(&self) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake lock")
            .push("AdvisoryLock::touch".to_string());
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake lock")
            .push("AdvisoryLock::release".to_string());
        Ok(())
    }
}

pub struct FakePinnedEntry {
    identity: EntryIdentity,
    seen: Mutex<Vec<String>>,
}

impl FakePinnedEntry {
    pub fn new(identity: EntryIdentity) -> Self {
        FakePinnedEntry {
            identity,
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake entry"))
    }
}

impl PinnedEntry for FakePinnedEntry {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.identity.clone())
    }

    fn check(&self) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake entry")
            .push("PinnedEntry::check".to_string());
        Ok(())
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake entry")
            .push("PinnedEntry::check_parents".to_string());
        Ok(())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake entry")
            .push("PinnedEntry::close".to_string());
        Ok(())
    }
}

pub struct FakeOwnedEntry {
    identity: EntryIdentity,
    bytes: Mutex<Vec<u8>>,
    seen: Mutex<Vec<String>>,
}

impl FakeOwnedEntry {
    pub fn file() -> Self {
        FakeOwnedEntry {
            identity: EntryIdentity {
                device: 7,
                inode: 8,
                birth_time: std::time::UNIX_EPOCH,
                kind: EntryKind::File,
            },
            bytes: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn directory() -> Self {
        FakeOwnedEntry {
            identity: fixed_identity(),
            bytes: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.bytes.lock().expect("fake entry").clone()
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake entry"))
    }
}

impl RenameDestination for FakeOwnedEntry {}

impl OwnedEntry for FakeOwnedEntry {
    fn identity(&self) -> EntryIdentity {
        self.identity.clone()
    }

    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake entry")
            .push("OwnedEntry::write".to_string());
        self.bytes
            .lock()
            .expect("fake entry")
            .extend_from_slice(bytes);
        Ok(())
    }

    fn rename(&mut self, _destination: &mut dyn RenameDestination) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake entry")
            .push("OwnedEntry::rename".to_string());
        Ok(())
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake entry")
            .push("OwnedEntry::remove".to_string());
        Ok(())
    }
}

pub struct FakeDestination;

impl RenameDestination for FakeDestination {}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::filesystem::{LeaseOptions, ListedEntry, ListedKind};
    use wefton_state_ports::store::AdvisoryLock;

    #[test]
    fn advisory_lock_records_calls() {
        let lock = FakeAdvisoryLock::new();
        lock.touch().unwrap();
        let boxed: Box<dyn wefton_state_ports::store::AdvisoryLock> = Box::new(lock);
        boxed.release().unwrap();
    }

    #[test]
    fn pinned_entry_reports_identity() {
        let entry = FakePinnedEntry::new(fixed_identity());
        assert_eq!(entry.identity(), Some(fixed_identity()));
        entry.check().unwrap();
        entry.check_parents().unwrap();
        assert_eq!(
            entry.take_seen(),
            vec!["PinnedEntry::check", "PinnedEntry::check_parents"]
        );
    }

    #[test]
    fn owned_entry_buffers_writes() {
        let mut entry = FakeOwnedEntry::file();
        entry.write(b"hello", 0o600).unwrap();
        let mut destination = FakeDestination;
        entry.rename(&mut destination).unwrap();
        assert_eq!(entry.bytes(), b"hello");
        assert_eq!(
            entry.take_seen(),
            vec!["OwnedEntry::write", "OwnedEntry::rename"]
        );
        let listed = ListedEntry {
            name: std::path::PathBuf::from("a"),
            kind: ListedKind::File,
        };
        assert_eq!(listed.kind, ListedKind::File);
        let _ = LeaseOptions {
            allow_missing: false,
            directory: false,
        };
    }
}
