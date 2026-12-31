#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    TooLarge { len: u64, max: u64 },
    TooManyLabels { count: usize, max: usize },
    BadLabelKey,
    BadLabelValue,
    BadKindName,
}
impl SourceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooLarge { .. } => "too_large",
            Self::TooManyLabels { .. } => "too_many_labels",
            Self::BadLabelKey => "bad_label_key",
            Self::BadLabelValue => "bad_label_value",
            Self::BadKindName => "bad_kind_name",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetError {
    Full { max: usize },
}
impl SetError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Full { .. } => "full",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefError {
    MissingPrefix,
    BadHash,
    BadRange,
    NumberTooLarge,
    RangeOrder,
}
impl RefError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingPrefix => "missing_prefix",
            Self::BadHash => "bad_hash",
            Self::BadRange => "bad_range",
            Self::NumberTooLarge => "number_too_large",
            Self::RangeOrder => "range_order",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummaryError {
    TextTooLarge { len: usize, max: usize },
    TooManyRefs { count: usize, max: usize },
}
impl SummaryError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TextTooLarge { .. } => "text_too_large",
            Self::TooManyRefs { .. } => "too_many_refs",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexError {
    PassageSizeOutOfRange { given: u32 },
    TooManyPassages { max: usize },
}

impl IndexError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::PassageSizeOutOfRange { .. } => "passage_size_out_of_range",
            Self::TooManyPassages { .. } => "too_many_passages",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    CapOutOfRange { given: u32 },
    ExceedsCap { required: u64, cap: u32 },
}
impl BundleError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::CapOutOfRange { .. } => "cap_out_of_range",
            Self::ExceedsCap { .. } => "exceeds_cap",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    BadMagic,
    UnsupportedFormat { found: u8 },
    Truncated,
    TrailingBytes,
    ChecksumMismatch,
    MissingSource { id: crate::SourceId },
    Malformed { field: &'static str },
}

impl DecodeError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadMagic => "bad_magic",
            Self::UnsupportedFormat { .. } => "unsupported_format",
            Self::Truncated => "truncated",
            Self::TrailingBytes => "trailing_bytes",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::MissingSource { .. } => "missing_source",
            Self::Malformed { .. } => "malformed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchError {
    TopNOutOfRange { given: u32 },
    BudgetOutOfRange { given: u32 },
    TokeniserVersionMismatch { index: u32, current: u32 },
    SourceUnavailable { id: crate::SourceId },
    IndexContentMismatch,
}

impl SearchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TopNOutOfRange { .. } => "top_n_out_of_range",
            Self::BudgetOutOfRange { .. } => "budget_out_of_range",
            Self::TokeniserVersionMismatch { .. } => "tokeniser_version_mismatch",
            Self::SourceUnavailable { .. } => "source_unavailable",
            Self::IndexContentMismatch => "index_content_mismatch",
        }
    }
}
