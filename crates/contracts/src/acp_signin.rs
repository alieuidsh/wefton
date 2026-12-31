//! Which sign-in a stored probe row belongs to: a probed row carries
//! the program version that answered and the sign-in it answered
//! under, and a row is current only while both still match. Either
//! side unknown means no opinion: unstamped rows (older writers,
//! CLI discovery, fixtures) and unreadable sign-in files keep
//! today's behaviour, and the launch still owns sign-in
//! enforcement.

/// The identity a probed row is bound to: the program version that
/// answered (sha256 of the admitted binary) and the sign-in it
/// answered under (sha256 of the sign-in file's bytes; the bytes
/// themselves are never stored). Either may be unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentProbe {
    pub binary_hash: Option<String>,
    pub sign_in: Option<String>,
}

/// Whether a stored probed row still speaks: a stamp both sides
/// know that differs on either axis (program version, sign-in)
/// retires the row. Unknown on either side is no opinion.
pub fn row_is_current(
    probed_binary_hash: Option<&str>,
    probed_sign_in: Option<&str>,
    current: &CurrentProbe,
) -> bool {
    if let (Some(stamped), Some(now)) = (probed_binary_hash, current.binary_hash.as_deref())
        && stamped != now
    {
        return false;
    }
    if let (Some(stamped), Some(now)) = (probed_sign_in, current.sign_in.as_deref())
        && stamped != now
    {
        return false;
    }
    true
}

#[cfg(test)]
mod acp_signin_tests {
    use super::*;

    #[test]
    fn version_or_sign_in_drift_retires_a_row() {
        let current = CurrentProbe {
            binary_hash: Some("new".into()),
            sign_in: Some("login-a".into()),
        };
        assert!(row_is_current(Some("new"), Some("login-a"), &current));
        assert!(!row_is_current(Some("old"), Some("login-a"), &current));
        assert!(!row_is_current(Some("new"), Some("login-b"), &current));
        // Unknown on either side is no opinion.
        assert!(row_is_current(None, None, &current));
        assert!(row_is_current(
            Some("old"),
            Some("login-b"),
            &CurrentProbe::default()
        ));
        // A known login that differs retires the row even when the
        // binary is unknown; an unknown binary beside a matching
        // login is no opinion.
        assert!(!row_is_current(None, Some("login-b"), &current));
        assert!(row_is_current(None, Some("login-a"), &current));
    }
}
