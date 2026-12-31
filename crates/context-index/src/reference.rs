use crate::{RefError, SourceId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefRange {
    Lines { first: u64, last: u64 },
    Bytes { first: u64, last: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reference {
    pub id: SourceId,
    pub range: Option<RefRange>,
}

impl RefRange {
    pub fn lines(first: u64, last: u64) -> Result<RefRange, RefError> {
        if first == 0 || first > last {
            return Err(RefError::RangeOrder);
        }
        Ok(Self::Lines { first, last })
    }

    pub fn bytes(first: u64, last: u64) -> Result<RefRange, RefError> {
        if first > last {
            return Err(RefError::RangeOrder);
        }
        Ok(Self::Bytes { first, last })
    }

    pub fn to_text(&self) -> String {
        match self {
            Self::Lines { first, last } => format!("L{first}-{last}"),
            Self::Bytes { first, last } => format!("B{first}-{last}"),
        }
    }
}

impl Reference {
    pub fn whole(id: SourceId) -> Reference {
        Self { id, range: None }
    }

    pub fn with_range(id: SourceId, range: RefRange) -> Reference {
        Self {
            id,
            range: Some(range),
        }
    }

    pub fn to_text(&self) -> String {
        let mut text = format!("ref:{}", self.id.to_hex());
        if let Some(range) = self.range {
            text.push('#');
            text.push_str(&range.to_text());
        }
        text
    }

    pub fn parse(text: &str) -> Result<Reference, RefError> {
        let body = text.strip_prefix("ref:").ok_or(RefError::MissingPrefix)?;
        let (hash, range) = match body.split_once('#') {
            Some((hash, range)) => (hash, Some(range)),
            None => (body, None),
        };
        let id = SourceId::from_hex(hash).ok_or(RefError::BadHash)?;
        let Some(range) = range else {
            return Ok(Self::whole(id));
        };
        let mut bytes = range.bytes().peekable();
        let unit = match bytes.next() {
            Some(unit @ (b'L' | b'B')) => unit,
            _ => return Err(RefError::BadRange),
        };
        let first = read_number(&mut bytes)?;
        if bytes.next() != Some(b'-') {
            return Err(RefError::BadRange);
        }
        let last = read_number(&mut bytes)?;
        if bytes.next().is_some() {
            return Err(RefError::BadRange);
        }
        let range = if unit == b'L' {
            RefRange::lines(first, last)?
        } else {
            RefRange::bytes(first, last)?
        };
        Ok(Self::with_range(id, range))
    }
}

fn read_number(bytes: &mut std::iter::Peekable<std::str::Bytes<'_>>) -> Result<u64, RefError> {
    let first = match bytes.next() {
        Some(digit @ b'0'..=b'9') => digit,
        _ => return Err(RefError::BadRange),
    };
    if first == b'0' && bytes.peek().is_some_and(u8::is_ascii_digit) {
        return Err(RefError::BadRange);
    }
    let mut number = u64::from(first - b'0');
    while let Some(digit) = bytes.next_if(u8::is_ascii_digit) {
        number = number
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(digit - b'0')))
            .ok_or(RefError::NumberTooLarge)?;
    }
    Ok(number)
}
