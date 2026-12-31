use super::*;

const COLLECTION: &str = "runner-wake-order";

pub(super) struct StartOrder {
    rows: BTreeMap<String, StoredRecord>,
    latest: u64,
}

impl StartOrder {
    pub(super) fn load(
        runner: &RunnerService,
        project: &str,
        candidates: &[(Candidate, StoredRecord)],
        refusals: &BTreeMap<String, WaitingAgent>,
    ) -> Result<Self, WeftonError> {
        let store = runner._state.store();
        let rows = store.list(COLLECTION, &|row| {
            field_str(row, "project_id").as_deref() == Some(project)
        })?;
        let now = now_ms(runner, project)?;
        let latest = rows
            .iter()
            .map(|row| u64_field(row, "order_ms", 0))
            .chain(refusals.values().map(|row| row.refused_ms))
            .max()
            .unwrap_or(0);
        let mut order = Self {
            rows: rows
                .into_iter()
                .filter_map(|row| Some((field_str(&row, "agent_id")?, row)))
                .collect(),
            latest,
        };
        // Give simultaneous arrivals the same position, before any attempts this round.
        // Persist their position too so equal or reversed clocks cannot move them back.
        let arrival = now.max(latest.saturating_add(1));
        for (candidate, _) in candidates {
            let agent = &candidate.agent_id;
            if let Some(row) = order.rows.get(agent)
                && field_str(row, "waiting_for").is_none_or(|id| id == candidate.message_id)
            {
                continue;
            }
            let refusal = refusals
                .get(agent)
                .map(|row| row.refused_ms)
                .filter(|ms| *ms != 0);
            let queued = store
                .get(COLL_MESSAGES, &candidate.message_id)?
                .and_then(|row| field_str(&row, "queued_at"))
                .and_then(|time| wefton_foundation::runtime_time::parse_iso_time(&time))
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .and_then(|age| u64::try_from(age.as_millis()).ok())
                .filter(|ms| *ms < now)
                .unwrap_or(arrival);
            order.save(
                runner,
                project,
                agent,
                refusal.unwrap_or(queued),
                refusal.is_none().then_some(&candidate.message_id),
            )?;
        }
        Ok(order)
    }

    pub(super) fn priority(&self, agent: &str) -> u64 {
        u64_field(&self.rows[agent], "order_ms", 0)
    }

    pub(super) fn attempt(
        &mut self,
        runner: &RunnerService,
        project: &str,
        agent: &str,
    ) -> Result<(), WeftonError> {
        let at = now_ms(runner, project)?.max(self.latest.saturating_add(1));
        self.save(runner, project, agent, at, None)
    }

    fn save(
        &mut self,
        runner: &RunnerService,
        project: &str,
        agent: &str,
        at: u64,
        waiting_for: Option<&str>,
    ) -> Result<(), WeftonError> {
        let store = runner._state.store();
        let mut fields = BTreeMap::from([
            ("project_id".into(), JsonValue::String(project.into())),
            ("agent_id".into(), JsonValue::String(agent.into())),
            (
                "order_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(at)),
            ),
        ]);
        if let Some(message) = waiting_for {
            fields.insert("waiting_for".into(), JsonValue::String(message.into()));
        }
        let committed = if let Some(row) = self.rows.get(agent) {
            store.update(COLLECTION, &row.id, Some(row.version), &mut |row| {
                row.fields.clone_from(&fields);
                Ok(Some(row.clone()))
            })?
        } else {
            store.insert(
                COLLECTION,
                &InsertRecord {
                    id: format!("{project}:{agent}"),
                    fields,
                },
            )?
        };
        self.rows.insert(agent.into(), committed.value);
        self.latest = self.latest.max(at);
        Ok(())
    }
}
