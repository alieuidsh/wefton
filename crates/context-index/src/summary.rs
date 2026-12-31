use crate::{MAX_SUMMARY_BYTES, MAX_SUMMARY_REFS, Reference, SummaryError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    text: String,
    refs: Vec<Reference>,
}

impl Summary {
    pub fn new(text: String, refs: Vec<Reference>) -> Result<Summary, SummaryError> {
        if text.len() > MAX_SUMMARY_BYTES {
            return Err(SummaryError::TextTooLarge {
                len: text.len(),
                max: MAX_SUMMARY_BYTES,
            });
        }
        if refs.len() > MAX_SUMMARY_REFS {
            return Err(SummaryError::TooManyRefs {
                count: refs.len(),
                max: MAX_SUMMARY_REFS,
            });
        }
        Ok(Self { text, refs })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn refs(&self) -> &[Reference] {
        &self.refs
    }
}
