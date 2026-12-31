use crate::{MAX_SOURCES, SetError, Source, SourceId};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertOutcome {
    Added,
    Merged {
        kind_conflict: bool,
        labels_dropped: u32,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceSet {
    sources: BTreeMap<SourceId, Source>,
}

impl SourceSet {
    pub fn new() -> SourceSet {
        Self::default()
    }

    pub fn insert(&mut self, source: Source) -> Result<InsertOutcome, SetError> {
        if let Some(existing) = self.sources.get_mut(&source.id()) {
            let (kind_conflict, labels_dropped) = existing.merge(source);
            return Ok(InsertOutcome::Merged {
                kind_conflict,
                labels_dropped,
            });
        }
        if self.sources.len() >= MAX_SOURCES {
            return Err(SetError::Full { max: MAX_SOURCES });
        }
        self.sources.insert(source.id(), source);
        Ok(InsertOutcome::Added)
    }

    pub fn get(&self, id: &SourceId) -> Option<&Source> {
        self.sources.get(id)
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Source> {
        self.sources.values()
    }
}
