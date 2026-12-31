use super::{MODEL_DIR_NAME, MODEL_REV};
use std::path::{Path, PathBuf};

pub fn model_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join(MODEL_DIR_NAME).join(MODEL_REV)
}
