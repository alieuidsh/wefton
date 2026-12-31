use thiserror::Error;

#[derive(Debug, Error)]
pub enum OxllmError {
    /// A fault in the configuration: the field it is in, and what is wrong
    /// there. The reason names providers and models, never a key, an address
    /// or the value of a header.
    #[error("{field}: {reason}")]
    Config { field: &'static str, reason: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, OxllmError>;

pub(crate) fn fault(field: &'static str, reason: impl Into<String>) -> OxllmError {
    OxllmError::Config {
        field,
        reason: reason.into(),
    }
}
