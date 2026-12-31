pub fn list_for_signing() -> wefton_contracts::runtime_list::document::ListDocument {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let today = i64::try_from(now.as_secs() / 86_400).unwrap();
    let date = |day| iso_ms(day * 86_400_000).replace(".000Z", "Z");
    let mut doc = wefton_contracts::runtime_list::production_floor().unwrap();
    doc.issued_at = date(today);
    doc.expires_at = date(today + 30);
    doc
}

pub fn iso_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

/// Put a block into a list: the one of the same runtime goes, because a
/// second block of one runtime makes the whole list invalid.
pub fn put_block(
    document: &mut wefton_contracts::runtime_list::document::ListDocument,
    block: wefton_contracts::runtime_list::document::CliBlock,
) {
    document
        .clis
        .retain(|have| have.runtime_id != block.runtime_id);
    document.clis.push(block);
}
