/// Maximum characters in the description of a skill that wefton ships. The
/// open format allows more; a pack line shows this much of it.
pub const DESCRIPTION_CAP: usize = 200;

/// The description of a shipped skill is valid when it is non-empty after trimming, at most
/// [`DESCRIPTION_CAP`] characters, contains no control characters or line
/// breaks, and says both what the skill does and when to use it: non-empty
/// text before and after the English phrase "use when" (case-insensitive)
/// or the zh-TW phrases 適用於 / 使用時機.
pub fn check_description(description: &str) -> bool {
    if description.trim().is_empty() {
        return false;
    }
    if description.chars().count() > DESCRIPTION_CAP {
        return false;
    }
    if description.chars().any(char::is_control) {
        return false;
    }
    has_what_and_when(description)
}

fn has_what_and_when(description: &str) -> bool {
    let lowered = description.to_lowercase();
    if let Some(at) = lowered.find("use when") {
        let (before, after) = lowered.split_at(at);
        let after = after.strip_prefix("use when").unwrap_or(after);
        return !before.trim().is_empty() && !after.trim().is_empty();
    }
    for phrase in ["適用於", "使用時機"] {
        if let Some(at) = description.find(phrase) {
            let (before, rest) = description.split_at(at);
            let after = rest.strip_prefix(phrase).unwrap_or(rest);
            if !before.trim().is_empty() && !after.trim().is_empty() {
                return true;
            }
        }
    }
    false
}
