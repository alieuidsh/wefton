use sha2::{Digest, Sha256};

use crate::{Labels, MAX_LABELS, MAX_SOURCE_BYTES, SourceError, SourceKind};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId([u8; 32]);

impl std::fmt::Debug for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SourceId").field(&self.to_hex()).finish()
    }
}

impl SourceId {
    pub fn of_bytes(bytes: &[u8]) -> SourceId {
        Self(Sha256::digest(bytes).into())
    }

    pub fn to_hex(&self) -> String {
        use std::fmt::Write;
        let mut text = String::with_capacity(64);
        for byte in self.0 {
            let _ = write!(text, "{byte:02x}");
        }
        text
    }

    pub fn from_hex(text: &str) -> Option<SourceId> {
        if text.len() != 64 {
            return None;
        }
        fn digit(b: u8) -> Option<u8> {
            match b {
                b'0'..=b'9' => b.checked_sub(b'0'),
                b'a'..=b'f' => b.checked_sub(b'a')?.checked_add(10),
                _ => None,
            }
        }
        let mut id = [0; 32];
        for (slot, [hi, lo]) in id.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
            *slot = (digit(*hi)? << 4) | digit(*lo)?;
        }
        Some(Self(id))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    kind: SourceKind,
    bytes: Vec<u8>,
    labels: Labels,
    id: SourceId,
    byte_len: u64,
    line_count: u64,
}

impl Source {
    pub fn new(kind: SourceKind, bytes: Vec<u8>, labels: Labels) -> Result<Source, SourceError> {
        let len = match u64::try_from(bytes.len()) {
            Ok(len) => len,
            Err(_) => {
                return Err(SourceError::TooLarge {
                    len: u64::MAX,
                    max: MAX_SOURCE_BYTES,
                });
            }
        };
        if len > MAX_SOURCE_BYTES {
            return Err(SourceError::TooLarge {
                len,
                max: MAX_SOURCE_BYTES,
            });
        }
        let count = bytes.iter().filter(|&&b| b == b'\n').count();
        let tail = usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
        let line_count =
            u64::try_from(count.saturating_add(tail)).map_err(|_| SourceError::TooLarge {
                len: u64::MAX,
                max: MAX_SOURCE_BYTES,
            })?;
        Ok(Self {
            id: SourceId::of_bytes(&bytes),
            kind,
            bytes,
            labels,
            byte_len: len,
            line_count,
        })
    }

    pub fn id(&self) -> SourceId {
        self.id
    }
    pub fn kind(&self) -> &SourceKind {
        &self.kind
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn labels(&self) -> &Labels {
        &self.labels
    }
    pub fn byte_len(&self) -> u64 {
        self.byte_len
    }
    pub fn line_count(&self) -> u64 {
        self.line_count
    }

    pub(crate) fn merge(&mut self, incoming: Source) -> (bool, u32) {
        let conflict = self.kind != incoming.kind;
        let mut pairs = self.labels.pairs().to_vec();
        pairs.extend_from_slice(incoming.labels.pairs());
        pairs.sort_unstable();
        pairs.dedup();
        let dropped = pairs.len().saturating_sub(MAX_LABELS);
        pairs.truncate(MAX_LABELS);
        if let Ok(labels) = Labels::new(pairs) {
            self.labels = labels;
        }
        self.kind = std::cmp::min(self.kind.clone(), incoming.kind);
        let dropped = match u32::try_from(dropped) {
            Ok(count) => count,
            Err(_) => return (conflict, 0),
        };
        (conflict, dropped)
    }
}
