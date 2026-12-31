//! ONE type for "nobody chose".
//!
//! A seat's model and level are chosen in exactly three places: a
//! person writes `--model`/`--effort`, a leader writes a policy cell or
//! a `set-model`, or the router (`dispatch_choice`, `launch_judge`)
//! picks one. Everywhere else the pair is only carried: spawn, ask,
//! dispatch, the run record, the start and the status. [`Choice`] is
//! that carried pair: `model` and `level` are each `None` when nobody
//! chose that half, and neither half is ever filled from the other.
//!
//! The empty string is refused by the type: [`ModelId`] and [`Level`]
//! cannot hold a blank, and [`Choice::parse`] refuses one with the
//! reason the start prints. Stored rows from before this type map a
//! blank to unnamed through [`Choice::stored`].

/// A chosen model id. Never blank: the constructor refuses it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelId(String);

/// A chosen level. Never blank: the constructor refuses it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Level(String);

/// Why a written choice is refused: a stable reason plus the bilingual
/// message the start prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceError {
    pub reason: &'static str,
    pub message: String,
}

fn blank_error(which: &str) -> ChoiceError {
    let (reason, message) = match which {
        "effort" => (
            "effort_blank",
            "effort must not be blank; leave it out for the vendor default / 強度不可為空；不填則用廠商預設",
        ),
        _ => (
            "model_blank",
            "model must not be blank; leave it out for the vendor default / 模型不可為空；不填則用廠商預設",
        ),
    };
    ChoiceError {
        reason,
        message: message.to_owned(),
    }
}

impl ModelId {
    /// The id as written, or [`ChoiceError`] when it is blank.
    pub fn parse(name: &str) -> Result<ModelId, ChoiceError> {
        if name.trim().is_empty() {
            return Err(blank_error("model"));
        }
        Ok(ModelId(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Level {
    /// The level as written, or [`ChoiceError`] when it is blank.
    pub fn parse(name: &str) -> Result<Level, ChoiceError> {
        if name.trim().is_empty() {
            return Err(blank_error("effort"));
        }
        Ok(Level(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What was chosen for a seat: each half `None` when nobody chose it.
/// A model without a level starts without a level; a level without a
/// model is judged against the vendor default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub model: Option<ModelId>,
    pub level: Option<Level>,
}

impl Choice {
    /// A choice nobody made: the vendor default decides both halves.
    pub fn unnamed() -> Choice {
        Choice {
            model: None,
            level: None,
        }
    }

    /// A freshly written choice: a blank on either half is refused.
    pub fn parse(model: Option<&str>, level: Option<&str>) -> Result<Choice, ChoiceError> {
        Ok(Choice {
            model: model.map(ModelId::parse).transpose()?,
            level: level.map(Level::parse).transpose()?,
        })
    }

    /// A stored choice: a blank half means nobody chose it (rows from
    /// before this type), so it reads as unnamed, never as refused.
    pub fn stored(model: Option<&str>, level: Option<&str>) -> Choice {
        Choice {
            model: model
                .filter(|name| !name.trim().is_empty())
                .map(|name| ModelId(name.to_owned())),
            level: level
                .filter(|name| !name.trim().is_empty())
                .map(|name| Level(name.to_owned())),
        }
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_ref().map(|id| id.as_str())
    }

    pub fn level(&self) -> Option<&str> {
        self.level.as_ref().map(|level| level.as_str())
    }

    pub fn is_unnamed(&self) -> bool {
        self.model.is_none()
    }
}

/// What to show for a seat that chose no model: the name the program
/// reported, or that it did not say. `chinese` picks 繁體中文.
pub fn vendor_default_shown_in(reported: Option<&str>, chinese: bool) -> String {
    let named = reported.map(str::trim).filter(|name| !name.is_empty());
    match (named, chinese) {
        (Some(name), false) => format!("vendor default: {name}"),
        (Some(name), true) => format!("廠商預設：{name}"),
        (None, false) => "vendor default (not told)".to_owned(),
        (None, true) => "廠商預設（未告知）".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_is_refused_not_stored() {
        assert!(Choice::parse(Some(""), None).is_err());
        assert!(Choice::parse(Some("   "), None).is_err());
        assert!(Choice::parse(None, Some("")).is_err());
        let stored = Choice::stored(Some(""), Some("  "));
        assert_eq!(stored, Choice::unnamed());
    }

    #[test]
    fn each_half_travels_alone() {
        let choice = Choice::parse(Some("muse-spark-1.3"), None).expect("model");
        assert_eq!(choice.model(), Some("muse-spark-1.3"));
        assert_eq!(choice.level(), None);
        assert!(!choice.is_unnamed());
        assert!(Choice::unnamed().is_unnamed());
    }

    #[test]
    fn vendor_default_both_languages() {
        assert_eq!(
            vendor_default_shown_in(Some("muse-spark-1.3"), false),
            "vendor default: muse-spark-1.3"
        );
        assert_eq!(
            vendor_default_shown_in(None, false),
            "vendor default (not told)"
        );
        assert_eq!(
            vendor_default_shown_in(Some("muse-spark-1.3"), true),
            "廠商預設：muse-spark-1.3"
        );
        assert_eq!(vendor_default_shown_in(None, true), "廠商預設（未告知）");
        assert_eq!(
            vendor_default_shown_in(Some("  "), true),
            "廠商預設（未告知）"
        );
    }
}
