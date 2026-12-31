use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

pub(crate) struct Stage {
    pub root: PathBuf,
    pub stage: PathBuf,
}

impl Stage {
    pub(super) fn new(tag: &str) -> Self {
        Self::allocate(|| {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            std::env::temp_dir().join(format!("wefton-n01-{}-{tag}-{id}", std::process::id()))
        })
    }

    fn allocate(mut candidate: impl FnMut() -> PathBuf) -> Self {
        for _ in 0..1000 {
            let root = candidate();
            match fs::create_dir(&root) {
                Ok(()) => {
                    let paths = Self {
                        stage: root.join("stage"),
                        root,
                    };
                    fs::create_dir(&paths.stage).unwrap();
                    for dir in [&paths.root, &paths.stage] {
                        fs::write(dir.join("sentinel"), b"keep").unwrap();
                    }
                    return paths;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create fixture directory: {e}"),
            }
        }
        panic!("1000 HTTP transfer fixture directories already exist");
    }

    pub(super) fn leftovers(&self) -> Vec<String> {
        let mut out: Vec<_> = fs::read_dir(&self.stage)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "sentinel")
            .collect();
        out.sort();
        out
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn pmg43_stage_collision() {
    let prior = Stage::new("prior");
    let old = prior.stage.join("old.part");
    let sentinel = prior.stage.join("sentinel");
    fs::write(&old, b"prior").unwrap();
    fs::write(&sentinel, b"old").unwrap();
    let fresh = prior.root.join("new");
    let mut candidates = [prior.root.clone(), fresh.clone()].into_iter();
    let stage = Stage::allocate(|| candidates.next().unwrap());
    assert_eq!(stage.root, fresh);
    assert!(stage.leftovers().is_empty());
    drop(stage);
    assert!(!fresh.exists());
    assert_eq!(fs::read(old).unwrap(), b"prior");
    assert_eq!(fs::read(sentinel).unwrap(), b"old");
}
