use super::*;
/// The lease number (`high`) counts every grant on this install and is unique
/// per grant; the install `generation` only moves when the install itself
/// changes (stage, switch, replace, remove, cleanup). A neighbour's run lease
/// moves the number but never the generation.
pub(crate) fn encode_group(
    high: u64,
    generation: u64,
    leases: &[InstallationLease],
) -> Result<Map, WeftonError> {
    let mut result = Vec::new();
    for l in leases {
        let duration = l
            .expires_at_utc
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| failure(ErrorCode::InvalidInput))?;
        if duration.subsec_nanos() % 1_000_000 != 0 {
            return Err(failure(ErrorCode::InvalidInput));
        }
        let expiry =
            u64::try_from(duration.as_millis()).map_err(|_| failure(ErrorCode::InvalidInput))?;
        let purpose = match &l.purpose {
            LeasePurpose::Stage => "stage",
            LeasePurpose::Switch => "switch",
            LeasePurpose::RunUse => "run_use",
            LeasePurpose::RecoveryHold => "recovery_hold",
            LeasePurpose::Cleanup => "cleanup",
        };
        let scope = map(vec![
            ("os", text(&l.scope.os)),
            ("user_identity", text(&l.scope.user_identity)),
            ("data_dir_identity", text(&l.scope.data_dir_identity)),
            (
                "project_id",
                l.scope.project_id.as_deref().map_or(JsonValue::Null, text),
            ),
        ]);
        result.push(JsonValue::Object(map(vec![
            ("interface_revision", text(&l.interface_revision)),
            ("schema_version", num(l.schema_version.into())),
            ("request_id", text(&l.request_id)),
            ("scope", JsonValue::Object(scope)),
            ("reason_code", text(&l.reason_code)),
            ("lease_id", text(&l.lease_id)),
            ("runtime_id", text(&l.runtime_id)),
            ("install_id", text(&l.install_id)),
            ("version_identity_ref", text(&l.version_identity_ref)),
            ("purpose", text(purpose)),
            ("owner_identity", text(&l.owner_identity)),
            ("owner_epoch", num(l.owner_epoch)),
            ("fencing_revision", num(l.fencing_revision)),
            ("expires_at_utc", num(expiry)),
            ("operation_id", text(&l.operation_id)),
        ])));
    }
    let mut group = map(vec![
        ("record_version", num(1)),
        ("high_water_fence", num(high)),
        ("leases", JsonValue::Array(result)),
    ]);
    // Zero is not written: an older version refuses a field it does not know,
    // and a missing generation reads as zero.
    if generation != 0 {
        group.insert("install_generation".into(), num(generation));
    }
    Ok(group)
}
pub(crate) fn decode_group(
    mut fields: Map,
) -> Result<(u64, u64, Vec<InstallationLease>), WeftonError> {
    if number(&mut fields, "record_version")? != 1 {
        return Err(failure(ErrorCode::IntegrityFailure));
    }
    let high = number(&mut fields, "high_water_fence")?;
    // Records written before the generation existed read as generation 0 and
    // are not refused for that; the next write stores the generation.
    let generation = match fields.remove("install_generation") {
        None => 0,
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => v,
        Some(JsonValue::Number(JsonNumber::Signed(v))) => {
            u64::try_from(v).map_err(|_| failure(ErrorCode::IntegrityFailure))?
        }
        _ => return Err(failure(ErrorCode::IntegrityFailure)),
    };
    let rows = match fields.remove("leases") {
        Some(JsonValue::Array(v)) => v,
        _ => return Err(failure(ErrorCode::IntegrityFailure)),
    };
    empty(&fields)?;
    let mut leases = Vec::new();
    for row in rows {
        let mut m = object(row)?;
        let mut s = object(
            m.remove("scope")
                .ok_or_else(|| failure(ErrorCode::IntegrityFailure))?,
        )?;
        let scope = PlatformScope {
            os: string(&mut s, "os")?,
            user_identity: string(&mut s, "user_identity")?,
            data_dir_identity: string(&mut s, "data_dir_identity")?,
            project_id: match s.remove("project_id") {
                Some(JsonValue::Null) => None,
                Some(JsonValue::String(v)) => Some(v),
                _ => return Err(failure(ErrorCode::IntegrityFailure)),
            },
        };
        empty(&s)?;
        let purpose = match string(&mut m, "purpose")?.as_str() {
            "stage" => LeasePurpose::Stage,
            "switch" => LeasePurpose::Switch,
            "run_use" => LeasePurpose::RunUse,
            "recovery_hold" => LeasePurpose::RecoveryHold,
            "cleanup" => LeasePurpose::Cleanup,
            _ => return Err(failure(ErrorCode::IntegrityFailure)),
        };
        let l = InstallationLease {
            interface_revision: string(&mut m, "interface_revision")?,
            schema_version: u32::try_from(number(&mut m, "schema_version")?)
                .map_err(|_| failure(ErrorCode::IntegrityFailure))?,
            request_id: string(&mut m, "request_id")?,
            scope,
            reason_code: string(&mut m, "reason_code")?,
            lease_id: string(&mut m, "lease_id")?,
            runtime_id: string(&mut m, "runtime_id")?,
            install_id: string(&mut m, "install_id")?,
            version_identity_ref: string(&mut m, "version_identity_ref")?,
            purpose,
            owner_identity: string(&mut m, "owner_identity")?,
            owner_epoch: number(&mut m, "owner_epoch")?,
            fencing_revision: number(&mut m, "fencing_revision")?,
            expires_at_utc: std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_millis(number(
                    &mut m,
                    "expires_at_utc",
                )?))
                .ok_or_else(|| failure(ErrorCode::IntegrityFailure))?,
            operation_id: string(&mut m, "operation_id")?,
        };
        empty(&m)?;
        if l.fencing_revision > high {
            return Err(failure(ErrorCode::IntegrityFailure));
        }
        leases.push(l);
    }
    Ok((high, generation, leases))
}
