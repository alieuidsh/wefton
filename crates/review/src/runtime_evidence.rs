use std::collections::BTreeMap;

use crate::review_assign::err_with_reason;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

type Fields = BTreeMap<String, JsonValue>;

#[derive(Clone, Copy, PartialEq)]
enum Tier {
    Verified,
    Community,
    Legacy,
}

fn unconfirmed() -> WeftonError {
    err_with_reason(
        ErrorCode::InvalidInput,
        "Review runtime evidence is missing or inconsistent / 審查執行環境資料缺漏或不一致",
        "review_runtime_unconfirmed",
    )
}

impl Tier {
    fn label(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Community => "community",
            Self::Legacy => "legacy",
        }
    }

    fn read(store: &dyn StorePort, id: &str, agent: &Fields) -> Result<Self, WeftonError> {
        let runtime = match agent
            .get("runtimePluginId")
            .or_else(|| agent.get("runtime"))
        {
            Some(JsonValue::String(value))
                if !value.is_empty() && !value.chars().any(char::is_whitespace) =>
            {
                value.as_str()
            }
            _ => return Err(unconfirmed()),
        };
        if agent
            .get("runtime")
            .is_some_and(|v| !matches!(v, JsonValue::String(s) if s == runtime))
        {
            return Err(unconfirmed());
        }
        let Some(row) = store.get("agent-admissions", id)? else {
            return Ok(if runtime.starts_with("unverified.") {
                Self::Community
            } else {
                Self::Legacy
            });
        };
        if !matches!(row.fields.get("runtimeId"), Some(JsonValue::String(s)) if s == runtime) {
            return Err(unconfirmed());
        }
        let Some(JsonValue::String(admission)) = row.fields.get("runtime_admission") else {
            return Err(unconfirmed());
        };
        let tier = match wefton_contracts::acp_manifest_facts::acp_runtime_tier_label(
            runtime,
            Some(admission),
        ) {
            Some("verified") => Self::Verified,
            Some("community") => Self::Community,
            _ => return Err(unconfirmed()),
        };
        if row
            .fields
            .get("runtime_tier")
            .is_some_and(|v| !matches!(v, JsonValue::String(s) if s == tier.label()))
        {
            return Err(unconfirmed());
        }
        Ok(tier)
    }
}

pub(crate) struct Evidence {
    author: Tier,
    reviewer: Tier,
}

impl Evidence {
    pub(crate) fn read(
        store: &dyn StorePort,
        author: &StoredRecord,
        reviewer: &StoredRecord,
    ) -> Result<Self, WeftonError> {
        Ok(Self {
            author: Tier::read(store, &author.id, &author.fields)?,
            reviewer: Tier::read(store, &reviewer.id, &reviewer.fields)?,
        })
    }

    pub(crate) fn from_agents(
        store: &dyn StorePort,
        agents: &dyn wefton_feature_ports::agents::AgentService,
        author: &str,
        reviewer: &str,
    ) -> Result<Self, WeftonError> {
        let read = |id: &str| {
            let JsonValue::Object(fields) = agents.get_agent(id)? else {
                return Err(unconfirmed());
            };
            Tier::read(store, id, &fields)
        };
        Ok(Self {
            author: read(author)?,
            reviewer: read(reviewer)?,
        })
    }

    pub(crate) fn require_independent(&self) -> Result<(), WeftonError> {
        if self.reviewer == Tier::Community {
            return Err(err_with_reason(
                ErrorCode::Forbidden,
                "A community review can only be advisory / 社群執行環境的審查僅供參考",
                "community_reviewer_not_gating",
            ));
        }
        Ok(())
    }

    pub(crate) fn stamp(&self, fields: &mut Fields) {
        fields.insert(
            "reviewer_tier".into(),
            JsonValue::String(self.reviewer.label().into()),
        );
        fields.insert(
            "author_tier".into(),
            JsonValue::String(self.author.label().into()),
        );
        fields.insert(
            "advisory".into(),
            JsonValue::Bool(self.reviewer == Tier::Community),
        );
    }
}

/// An unavailable reviewer can still have a stored identity. Validate it
/// before sending an escalation or changing the task.
pub(crate) fn check_unavailable(
    store: &dyn StorePort,
    author: &StoredRecord,
    reviewer: &str,
) -> Result<(), WeftonError> {
    Tier::read(store, &author.id, &author.fields)?;
    if let Some(row) = store.get("agents", reviewer)? {
        Tier::read(store, reviewer, &row.fields)?;
    }
    Ok(())
}
