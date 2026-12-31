use super::*;
use wefton_state_ports::filesystem::FilesystemBoundary;
use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord, StoredRecord};

const RECEIPTS: &str = "packet-delete-receipts";

pub(super) fn record(packet: &PlannedPacket<'_>) -> Result<StoredRecord, WeftonError> {
    let plan = &packet.plan;
    let OwnerExpectation::Present { version, .. } = plan.owner else {
        return Err(sweep_error("packet_owner_missing"));
    };
    let id = wefton_foundation::core_ids::new_id("evt")?;
    let text = |path: &Path| {
        path.to_str()
            .map(|s| JsonValue::String(s.into()))
            .ok_or_else(|| sweep_error("packet_path_invalid"))
    };
    let record = InsertRecord {
        id: wefton_foundation::core_ids::opaque_id_text(&id).into(),
        fields: BTreeMap::from([
            ("actor".into(), JsonValue::String(plan.actor.clone())),
            ("root".into(), text(&plan.root)?),
            ("name".into(), text(&packet.name)?),
            ("ownerVersion".into(), count(version)),
        ]),
    };
    Ok(packet.store.insert(RECEIPTS, &record)?.value)
}

fn packet_name(receipt: &StoredRecord) -> Result<(&str, String), WeftonError> {
    let name = text_field(receipt, "name").ok_or_else(|| sweep_error("packet_receipt_invalid"))?;
    let id = packet_dir_record_id(name).ok_or_else(|| sweep_error("packet_receipt_invalid"))?;
    Ok((name, id))
}

// Only a receipt written by a successful filesystem removal authorizes
// recovery. A missing directory alone says nothing about its owner.
pub(super) fn resume(
    step: &ReviewPacketsStep,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    project_id: &str,
    stores: &[(String, &dyn StorePort)],
    report: &mut SweepReport,
) -> Result<(), WeftonError> {
    for (_, store) in stores.iter().filter(|(owner, _)| owner == project_id) {
        let rows = store.list_bounded(
            RECEIPTS,
            &|row| text_field(row, "root").map(Path::new) == Some(root),
            MAX_SCAN_ENTRIES,
            MAX_SCAN_ENTRIES,
        )?;
        let wefton_state_ports::store::Bounded::Complete(rows) = rows else {
            return Err(sweep_error("packet_receipts_capped"));
        };
        for row in rows {
            let (name, id) = packet_name(&row)?;
            if !matches!(
                lease_verdict(step.lease.as_ref(), &id),
                LeaseVerdict::Proceed
            ) {
                continue;
            }
            if let Err(error) = finish(*store, boundary, &row) {
                fail(report, &id, &root.join(name), &error_reason(&error));
            }
        }
    }
    Ok(())
}

pub(super) fn finish(
    store: &dyn StorePort,
    boundary: &dyn FilesystemBoundary,
    receipt: &StoredRecord,
) -> Result<(), WeftonError> {
    let (name, id) = packet_name(receipt)?;
    let actor =
        text_field(receipt, "actor").ok_or_else(|| sweep_error("packet_receipt_invalid"))?;
    let Some(JsonValue::Number(JsonNumber::Unsigned(version))) = receipt.fields.get("ownerVersion")
    else {
        return Err(sweep_error("packet_receipt_invalid"));
    };
    let absent = match boundary.stat(Path::new(name)) {
        Ok(entry) => entry.is_none(),
        Err(error) if error.code == ErrorCode::NotFound => true,
        Err(error) => return Err(error),
    };
    let mut changes = vec![AuditedChange::Delete {
        collection: RECEIPTS.into(),
        id: receipt.id.clone(),
        version: receipt.version,
    }];
    if absent
        && store
            .get(PACKETS, &id)?
            .is_some_and(|row| row.version == *version)
    {
        changes.push(AuditedChange::Delete {
            collection: PACKETS.into(),
            id: id.clone(),
            version: *version,
        });
    }
    let key = format!(
        "audit.obligation/{}",
        receipt
            .id
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let data = JsonValue::Object(BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        ("target".into(), JsonValue::String(id.clone())),
        ("ownerVersion".into(), count(*version)),
        ("path".into(), JsonValue::String(name.into())),
        ("reason".into(), JsonValue::String("deleted".into())),
        ("bucket".into(), JsonValue::String("deleted".into())),
        ("outcome".into(), JsonValue::String("deleted".into())),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "reverify_delete.deleted",
        &JsonValue::String(id),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    store.commit_audited_at_head(
        &changes,
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}
