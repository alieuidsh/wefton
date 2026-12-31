//! The one order in which a seat's model and effort are decided: what
//! is written on the command, then what is stored at the seat, then the
//! policy, then the runtime's own default.

/// Where a decided value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueSource {
    Written,
    Seat,
    Policy,
    Default,
}

/// The first value that is set, in the one order. A blank value is not
/// set. `None` when no level names one.
pub fn in_order<'a>(
    written: Option<&'a str>,
    seat: Option<&'a str>,
    policy: Option<&'a str>,
    default: Option<&'a str>,
) -> Option<(&'a str, ValueSource)> {
    [
        (written, ValueSource::Written),
        (seat, ValueSource::Seat),
        (policy, ValueSource::Policy),
        (default, ValueSource::Default),
    ]
    .into_iter()
    .find_map(|(value, source)| {
        value
            .filter(|value| !value.trim().is_empty())
            .map(|value| (value, source))
    })
}
