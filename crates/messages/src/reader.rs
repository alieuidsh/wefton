//! Project mail is addressed either to a working seat or to the office
//! of leader. Resolve the seats once per read, never once per envelope.
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::Principal;
use wefton_state_ports::store::{Bounded, StorePort, StoredRecord};

pub struct Reader<'a> {
    project: &'a str,
    active: BTreeSet<String>,
    names: BTreeMap<String, String>,
    leaders: BTreeSet<String>,
    person: bool,
    seat: Option<String>,
    leads: bool,
}

fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

pub fn seat(value: &str) -> &str {
    value.strip_prefix("agent:").unwrap_or(value)
}

impl<'a> Reader<'a> {
    pub fn load(
        store: &dyn StorePort,
        project: &'a str,
        actor: &Principal,
        live_holder: impl FnOnce() -> Result<Option<String>, WeftonError>,
    ) -> Result<Self, WeftonError> {
        let record = wefton_state_ports::leader_inbox::leader_of_record(store, project)
            .map_err(|e| read_error("leader-record", e))?;
        let Bounded::Complete(rows) = store
            .list_bounded(
                "agents",
                &|row| field(row, "projectId") == Some(project),
                10_000,
                100_000,
            )
            .map_err(|e| read_error("agents", e))?
        else {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "agents cannot be read: seat scan limit exceeded".into(),
                details: Default::default(),
            });
        };
        let mut active = BTreeSet::new();
        let mut names = BTreeMap::new();
        let mut leaders = BTreeSet::new();
        for row in rows {
            if let Some(name) = field(&row, "name") {
                names.insert(row.id.clone(), name.into());
            }
            if field(&row, "role") == Some("leader") {
                leaders.insert(row.id.clone());
            }
            if matches!(field(&row, "status"), Some("IDLE" | "BUSY"))
                && matches!(
                    row.fields.get("revoked"),
                    None | Some(JsonValue::Bool(false))
                )
                && matches!(row.fields.get("retiredAt"), None | Some(JsonValue::Null))
                && !row.id.is_empty()
                && !row.id.contains(':')
            {
                active.insert(row.id);
            }
        }
        let seat = match actor {
            Principal::Agent(id) if active.contains(id) => Some(id.clone()),
            _ => None,
        };
        let holder = if seat.is_some() || matches!(actor, Principal::Human(_)) {
            live_holder().map_err(|e| read_error("leases", e))?
        } else {
            None
        };
        let leads = seat.as_ref().is_some_and(|me| Some(me) == holder.as_ref());
        leaders.extend(holder);
        leaders.extend(record);
        Ok(Self {
            project,
            active,
            names,
            leaders,
            person: matches!(actor, Principal::Human(_)),
            seat,
            leads,
        })
    }

    /// None denotes the office queue itself. A named participant never
    /// overrides the lease rule for mail to or from the office.
    pub fn may_read(&self, message: Option<&StoredRecord>) -> bool {
        let Some(row) = message else {
            return self.person || self.leads;
        };
        if field(row, "project_id") != Some(self.project) {
            return false;
        }
        if self.person {
            return true;
        }
        let Some(me) = self.seat.as_deref() else {
            return false;
        };
        let ends = ["to", "from"]
            .into_iter()
            .filter_map(|key| field(row, key).map(seat));
        if ends.clone().any(|id| self.leaders.contains(id)) {
            return self.leads;
        }
        ends.into_iter().any(|id| id == me)
    }

    pub fn name(&self, id: &str) -> String {
        use wefton_contracts::outside_text::{Outside, Screen};
        Screen::label(Outside::read(
            self.names.get(seat(id)).map_or(id, String::as_str),
        ))
    }

    pub fn may_mark(&self) -> bool {
        self.leads
    }

    pub fn to_office(&self, message: &StoredRecord) -> bool {
        field(message, "to").is_some_and(|id| self.leaders.contains(seat(id)))
    }

    pub fn own_send(&self, from: &str) -> bool {
        self.seat.as_deref() == Some(seat(from))
            || (self.may_read(None) && self.leaders.contains(seat(from)))
    }

    pub fn can_answer(&self, id: &str) -> bool {
        self.active.contains(id) && !self.leaders.contains(id)
    }
}

/// A list used for display is either complete or a named failure.
/// An exceeded scan must not turn into an empty queue.
pub fn rows(
    store: &dyn StorePort,
    collection: &str,
    keep: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    match store
        .list_bounded(collection, keep, 100_000, 1_048_576)
        .map_err(|e| read_error(collection, e))?
    {
        Bounded::Complete(rows) => Ok(rows),
        Bounded::Exceeded { .. } => Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: format!("{collection} cannot be read: scan limit exceeded"),
            details: [("reason".into(), JsonValue::String("wait_scan_limit".into()))].into(),
        }),
    }
}

pub fn read_error(collection: &str, mut error: WeftonError) -> WeftonError {
    error.message = format!("{collection} cannot be read: {}", error.message);
    error
}
