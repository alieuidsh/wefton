/// How long cleanup of a folder an operation created waits for the folder to be let go.
pub const CREATED_TREE_RELEASE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Runs one identity-checked removal (`remove_tree_expect`) again while it fails with an I/O
/// error, until it succeeds or `wait` is spent. On Windows a folder cannot be renamed or deleted
/// while any process still holds it or a file in it, for example as its working directory; a
/// child that was just stopped can still hold it while it exits, and longer on a busy machine.
/// Every attempt checks the identity again. A refusal that is not an I/O error (identity
/// mismatch, link, permission, missing entry) returns at once, as does any success.
pub fn retry_removal_while_held(
    wait: std::time::Duration,
    attempt: &mut dyn FnMut() -> Result<bool, wefton_foundation::core_error::WeftonError>,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let end = std::time::Instant::now() + wait;
    loop {
        match attempt() {
            Err(error) if error.code == wefton_foundation::core_error::ErrorCode::IoError => {
                let left = end.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(error);
                }
                std::thread::sleep(left.min(std::time::Duration::from_millis(100)));
            }
            other => return other,
        }
    }
}
