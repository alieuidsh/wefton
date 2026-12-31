use crate::error::SourceError;
use crate::{MAX_LABEL_KEY_BYTES, MAX_LABEL_VALUE_BYTES, MAX_LABELS};

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Labels(Vec<(String, String)>);

impl Labels {
    pub fn new(mut pairs: Vec<(String, String)>) -> Result<Labels, SourceError> {
        if pairs.len() > MAX_LABELS {
            return Err(SourceError::TooManyLabels {
                count: pairs.len(),
                max: MAX_LABELS,
            });
        }
        for (key, _) in &pairs {
            if key.is_empty()
                || key.len() > MAX_LABEL_KEY_BYTES
                || !key.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b == b'_'
                        || b == b'.'
                        || b == b'-'
                })
            {
                return Err(SourceError::BadLabelKey);
            }
        }
        for (_, value) in &pairs {
            if value.len() > MAX_LABEL_VALUE_BYTES
                || value.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
            {
                return Err(SourceError::BadLabelValue);
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        Ok(Self(pairs))
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.0
    }

    pub fn contains(&self, key: &str, value: &str) -> bool {
        self.0.iter().any(|(k, v)| k == key && v == value)
    }
}
