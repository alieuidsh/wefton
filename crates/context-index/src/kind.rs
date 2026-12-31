use crate::MAX_KIND_NAME_BYTES;
use crate::error::SourceError;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceKind {
    Message,
    CommandOutput,
    FilePart,
    Decision,
    Report,
    Other(OtherKind),
}

/// A name validated by [`SourceKind::other`].
///
/// ```compile_fail
/// use wefton_context_index::OtherKind;
/// let _ = OtherKind("Ab".into());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OtherKind(String);

impl OtherKind {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl SourceKind {
    pub fn other(name: &str) -> Result<SourceKind, SourceError> {
        if name.is_empty()
            || name.len() > MAX_KIND_NAME_BYTES
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            || matches!(
                name,
                "message" | "command_output" | "file_part" | "decision" | "report"
            )
        {
            return Err(SourceError::BadKindName);
        }
        Ok(Self::Other(OtherKind(name.to_owned())))
    }

    pub fn to_text(&self) -> String {
        match self {
            Self::Message => "message".to_owned(),
            Self::CommandOutput => "command_output".to_owned(),
            Self::FilePart => "file_part".to_owned(),
            Self::Decision => "decision".to_owned(),
            Self::Report => "report".to_owned(),
            Self::Other(name) => format!("other:{}", name.as_str()),
        }
    }

    pub fn parse(text: &str) -> Result<SourceKind, SourceError> {
        match text {
            "message" => Ok(Self::Message),
            "command_output" => Ok(Self::CommandOutput),
            "file_part" => Ok(Self::FilePart),
            "decision" => Ok(Self::Decision),
            "report" => Ok(Self::Report),
            _ => text
                .strip_prefix("other:")
                .ok_or(SourceError::BadKindName)
                .and_then(Self::other),
        }
    }
}
