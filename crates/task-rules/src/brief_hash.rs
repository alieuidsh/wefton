use crate::brief_cap::{brief_error, check_brief_size, parse_brief};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::sha256_hex;

/// A complete brief with its original UTF-8 text and lowercase SHA-256 digest.
#[derive(Debug)]
pub struct ParsedBrief<'a> {
    pub text: &'a str,
    pub sha256: String,
    pub acceptance: Vec<&'a str>,
}

/// Validate before hashing. Invalid UTF-8 offsets count bytes from zero.
pub fn parse_brief_bytes(bytes: &[u8]) -> Result<ParsedBrief<'_>, WeftonError> {
    check_brief_size(bytes)?;
    let text = std::str::from_utf8(bytes).map_err(|error| {
        let offset = error.valid_up_to();
        let mut refusal = brief_error(
            ErrorCode::InvalidInput,
            &format!("brief file is not valid UTF-8 at byte {offset} / 簡報檔第 {offset} 位元組不是有效的 UTF-8"),
            "brief_not_utf8",
            "brief",
        );
        refusal.details.insert("byte".into(), JsonValue::Number(JsonNumber::Unsigned(offset as u64)));
        refusal
    })?;
    let acceptance = parse_brief(text)?;
    Ok(ParsedBrief {
        text,
        sha256: sha256_hex(bytes),
        acceptance,
    })
}
