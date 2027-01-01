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

/// Pi bills a named route. A written choice still needs a nonempty
/// catalogue. The ordinary model check validates the chosen name.
/// On refusal return the names the caller can offer, empty for no route.
pub fn pi_spawn_choice<'a>(
    policy: &'a crate::models::SpawnModelPolicy,
    picked: Option<(&'a str, ValueSource)>,
) -> Result<(&'a str, ValueSource), Vec<String>> {
    let mut routes = policy
        .catalog
        .iter()
        .filter(|row| matches!(row.runtime.as_str(), "pi" | "pi.pi"))
        .map(|row| row.model.as_str())
        .filter(|name| !name.trim().is_empty());
    let first = routes.next().ok_or_else(Vec::new)?;
    if let Some(picked) = picked {
        return Ok(picked);
    }
    let mut others = routes.filter(|name| *name != first).peekable();
    if others.peek().is_some() {
        return Err(std::iter::once(first)
            .chain(others)
            .map(str::to_owned)
            .collect());
    }
    Ok((first, ValueSource::Default))
}
