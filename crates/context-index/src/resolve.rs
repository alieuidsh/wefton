use crate::{Lang, RefRange, Reference, SourceSet, messages};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Lines,
    Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub unit: Unit,
    pub count: u64,
}

impl Bounds {
    pub fn to_text(&self, lang: Lang) -> String {
        let unit = messages::bounds_unit(lang, self.unit);
        if self.count == 0 {
            return format!("{unit} {}", messages::none(lang));
        }
        match self.unit {
            Unit::Lines => format!("{unit} 1..={}", self.count),
            Unit::Bytes => format!("{unit} 0..={}", self.count - 1),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedBytes<'a> {
    pub bytes: &'a [u8],
    pub first_byte: u64,
    pub starts_mid_char: bool,
    pub ends_mid_char: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution<'a> {
    Bytes(ResolvedBytes<'a>),
    UnknownSource,
    RangeOutOfBounds(Bounds),
}

impl Resolution<'_> {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Bytes(_) => "bytes",
            Self::UnknownSource => "unknown_source",
            Self::RangeOutOfBounds(_) => "range_out_of_bounds",
        }
    }

    pub fn failure_text(&self, lang: Lang) -> Option<String> {
        match self {
            Self::Bytes(_) => None,
            Self::UnknownSource => Some(messages::unknown_source(lang).to_owned()),
            Self::RangeOutOfBounds(bounds) => Some(format!(
                "{}{}",
                messages::out_of_bounds(lang),
                bounds.to_text(lang),
            )),
        }
    }
}

impl SourceSet {
    pub fn resolve(&self, r: &Reference) -> Resolution<'_> {
        let Some(source) = self.get(&r.id) else {
            return Resolution::UnknownSource;
        };
        let bytes = source.bytes();
        let Some(range) = r.range else {
            return Resolution::Bytes(ResolvedBytes {
                bytes,
                first_byte: 0,
                starts_mid_char: bytes.first().is_some_and(is_continuation),
                ends_mid_char: false,
            });
        };
        let (bounds, offsets) = match range {
            RefRange::Lines { first, last } => {
                let bounds = Bounds {
                    unit: Unit::Lines,
                    count: source.line_count(),
                };
                let offsets = if first == 0 || first > last || last > bounds.count {
                    None
                } else {
                    line_offsets(bytes, first, last)
                };
                (bounds, offsets)
            }
            RefRange::Bytes { first, last } => {
                let bounds = Bounds {
                    unit: Unit::Bytes,
                    count: source.byte_len(),
                };
                let offsets = if first > last || last >= bounds.count {
                    None
                } else {
                    first
                        .try_into()
                        .ok()
                        .zip(last.checked_add(1).and_then(|end| end.try_into().ok()))
                };
                (bounds, offsets)
            }
        };
        let Some((start, end)) = offsets else {
            return Resolution::RangeOutOfBounds(bounds);
        };
        let Some(selected) = bytes.get(start..end) else {
            return Resolution::RangeOutOfBounds(bounds);
        };
        let Ok(first_byte) = u64::try_from(start) else {
            return Resolution::RangeOutOfBounds(bounds);
        };
        Resolution::Bytes(ResolvedBytes {
            bytes: selected,
            first_byte,
            starts_mid_char: selected.first().is_some_and(is_continuation),
            ends_mid_char: bytes.get(end).is_some_and(is_continuation),
        })
    }
}

fn is_continuation(byte: &u8) -> bool {
    (0x80..=0xbf).contains(byte)
}

pub(crate) fn line_offsets(bytes: &[u8], first: u64, last: u64) -> Option<(usize, usize)> {
    if first == 0 || first > last {
        return None;
    }
    let mut line = 1_u64;
    let mut offset = 0_usize;
    let mut start = None;
    for part in bytes.split_inclusive(|byte| *byte == b'\n') {
        if line == first {
            start = Some(offset);
        }
        offset = offset.checked_add(part.len())?;
        if line == last {
            return Some((start?, offset));
        }
        line = line.checked_add(1)?;
    }
    None
}
