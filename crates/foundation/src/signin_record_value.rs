#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedSigninRecord {
    text: String,
}

pub fn sanitize_signin_record(
    text: &str,
    policy: &crate::signin_redact::SigninRedactionPolicy,
    held: &crate::redact::HeldValueRegistry,
) -> crate::signin_record_value::SanitizedSigninRecord {
    SanitizedSigninRecord {
        text: crate::signin_redact::signin_redact(text, policy, held),
    }
}

pub fn signin_record_text(record: &crate::signin_record_value::SanitizedSigninRecord) -> &str {
    &record.text
}
