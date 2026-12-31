pub use wefton_feature_ports::models::CostTier;

/// Sanity cap (USD per Mtok) applied when deriving a cost tier; matches the
/// bound `model_policy` already enforces on catalog prices.
pub const PRICE_SANITY_CAP_PER_MTOK: f64 = 100_000.0;

/// Blended price in USD per Mtok: mean of input and output per-Mtok prices.
pub fn blended_per_mtok(price: &crate::prices::ModelPrice) -> f64 {
    (price.input_per_mtok + price.output_per_mtok) / 2.0
}

/// Cost tier thresholds: `free` when the route is a
/// verified free route or the blended price is 0; `low` below 3.00 USD/Mtok;
/// `mid` from 3.00 to below 15.00; `high` at 15.00 or more. A missing,
/// invalid or non-USD price is `unknown` (displayed, never dropped).
/// This is a cost tier only; it never feeds capability `Tier` selection.
pub fn cost_tier(price: Option<&crate::prices::ModelPrice>) -> crate::prices::CostTier {
    let Some(price) = price else {
        return CostTier::Unknown;
    };
    if price.currency != "USD" || !valid_price(price, PRICE_SANITY_CAP_PER_MTOK) {
        return CostTier::Unknown;
    }
    let blended = blended_per_mtok(price);
    if price.verified == PriceVerified::FreeRoute || blended == 0.0 {
        CostTier::Free
    } else if blended < 3.0 {
        CostTier::Low
    } else if blended < 15.0 {
        CostTier::Mid
    } else {
        CostTier::High
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PriceVerified {
    Yes,
    No,
    FreeRoute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelPrice {
    pub input_per_mtok: f64,
    pub cached_input_per_mtok: Option<f64>,
    pub output_per_mtok: f64,
    pub currency: String,
    pub source: String,
    pub fetched_at: String,
    pub verified: crate::prices::PriceVerified,
}

pub fn price_keys() -> Vec<String> {
    [
        "input_per_mtok",
        "cached_input_per_mtok",
        "output_per_mtok",
        "currency",
        "source",
        "fetched_at",
        "verified",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

pub fn valid_price(price: &crate::prices::ModelPrice, sanity_cap_per_mtok: f64) -> bool {
    let amount = |v: f64| v.is_finite() && v >= 0.0 && v < sanity_cap_per_mtok;
    sanity_cap_per_mtok.is_finite()
        && amount(price.input_per_mtok)
        && amount(price.output_per_mtok)
        && price.cached_input_per_mtok.is_none_or(amount)
        && price.currency.len() == 3
        && price.currency.bytes().all(|b| b.is_ascii_uppercase())
        && match price.verified {
            PriceVerified::FreeRoute => !price
                .source
                .trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
                .is_empty(),
            _ => crate::route_rules::https_host(&price.source).is_some(),
        }
        && valid_date(&price.fetched_at)
}

pub fn validate_price(
    price: &crate::prices::ModelPrice,
    sanity_cap_per_mtok: f64,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if valid_price(price, sanity_cap_per_mtok) {
        Ok(())
    } else {
        Err(crate::model_policy::policy_error(
            "catalog_entry_invalid",
            "price is invalid",
        ))
    }
}

pub fn price_for_model(
    entries: &[crate::model_policy::CatalogEntry],
    model: &str,
) -> Option<crate::prices::ModelPrice> {
    if model.is_empty() {
        return None;
    }
    entries
        .iter()
        .find(|entry| entry.model == model)
        .or_else(|| {
            entries
                .iter()
                .find(|entry| entry.cli_id.as_deref() == Some(model))
        })
        .and_then(|entry| entry.price.clone())
}

fn valid_date(text: &str) -> bool {
    if !text.is_ascii() || text.len() < 10 {
        return false;
    }
    let b = text.as_bytes();
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return false;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = text.get(range)?;
        if !part.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let (Some(year), Some(month), Some(day)) = (number(0..4), number(5..7), number(8..10)) else {
        return false;
    };
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => return false,
    };
    if day == 0 || day > days {
        return false;
    }
    if b.len() == 10 {
        return true;
    }
    if b.len() < 20
        || b.get(10) != Some(&b'T')
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (number(11..13), number(14..16), number(17..19))
    else {
        return false;
    };
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let mut tail = &text[19..];
    if let Some(fraction) = tail.strip_prefix('.') {
        let count = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return false;
        }
        tail = &fraction[count..];
    }
    if tail == "Z" {
        return true;
    }
    let z = tail.as_bytes();
    z.len() == 6
        && matches!(z[0], b'+' | b'-')
        && z[3] == b':'
        && z[1..3].iter().all(u8::is_ascii_digit)
        && z[4..6].iter().all(u8::is_ascii_digit)
        && &tail[1..3] <= "23"
        && &tail[4..6] <= "59"
}

#[cfg(test)]
mod cost_tier_tests {
    use super::*;

    fn price(input: f64, output: f64, verified: PriceVerified) -> ModelPrice {
        ModelPrice {
            input_per_mtok: input,
            cached_input_per_mtok: None,
            output_per_mtok: output,
            currency: "USD".into(),
            source: if verified == PriceVerified::FreeRoute {
                "free-route".into()
            } else {
                "https://example.com/prices".into()
            },
            fetched_at: "2026-01-01".into(),
            verified,
        }
    }

    #[test]
    fn cost_tier_thresholds_and_unknowns() {
        assert_eq!(cost_tier(None), CostTier::Unknown);
        assert_eq!(
            cost_tier(Some(&price(0.0, 0.0, PriceVerified::FreeRoute))),
            CostTier::Free
        );
        assert_eq!(
            cost_tier(Some(&price(0.0, 0.0, PriceVerified::Yes))),
            CostTier::Free
        );
        assert_eq!(
            cost_tier(Some(&price(1.0, 1.0, PriceVerified::Yes))),
            CostTier::Low
        );
        assert_eq!(
            cost_tier(Some(&price(2.0, 4.0, PriceVerified::Yes))),
            CostTier::Mid
        );
        assert_eq!(
            cost_tier(Some(&price(10.0, 20.0, PriceVerified::Yes))),
            CostTier::High
        );
        let mut eur = price(1.0, 1.0, PriceVerified::Yes);
        eur.currency = "EUR".into();
        assert_eq!(cost_tier(Some(&eur)), CostTier::Unknown);
        let mut invalid = price(1.0, 1.0, PriceVerified::Yes);
        invalid.fetched_at = "not-a-date".into();
        assert_eq!(cost_tier(Some(&invalid)), CostTier::Unknown);
    }
}
