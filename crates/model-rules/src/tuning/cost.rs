use crate::tuning::TokenUse;
use wefton_feature_ports::model_choice::{BillingChannel, decimal_to_f64};
use wefton_feature_ports::model_tuning::{AttemptCost, CostBasis};

const PRICE_SANITY_CAP_PER_MTOK: f64 = 100000.0;

fn amount_ok(value: f64) -> bool {
    value.is_finite() && (0.0..PRICE_SANITY_CAP_PER_MTOK).contains(&value)
}

fn digits(part: &str, len: usize) -> bool {
    part.len() == len && part.bytes().all(|b| b.is_ascii_digit())
}

fn in_range(part: &str, len: usize, low: u32, high: u32) -> bool {
    digits(part, len) && part.parse::<u32>().is_ok_and(|v| (low..=high).contains(&v))
}

fn time_parses(time: &str) -> bool {
    let (clock, zone) = match time.find(['Z', '+', '-']) {
        Some(at) => time.split_at(at),
        None => (time, ""),
    };
    let zone_ok = match zone.as_bytes().first() {
        None => true,
        Some(b'Z') => zone.len() == 1,
        Some(_) => zone[1..]
            .split_once(':')
            .is_some_and(|(h, m)| in_range(h, 2, 0, 23) && in_range(m, 2, 0, 59)),
    };
    let mut fields = clock.split(':');
    let hour_ok = fields.next().is_some_and(|h| in_range(h, 2, 0, 23));
    let minute_ok = fields.next().is_some_and(|m| in_range(m, 2, 0, 59));
    let second_ok = fields.next().is_none_or(|s| {
        let (whole, frac) = s.split_once('.').map_or((s, None), |(w, f)| (w, Some(f)));
        in_range(whole, 2, 0, 59)
            && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
    });
    zone_ok && hour_ok && minute_ok && second_ok && fields.next().is_none()
}

fn date_parses(text: &str) -> bool {
    let (date, time) = text
        .split_once('T')
        .map_or((text, None), |(d, t)| (d, Some(t)));
    let parts: Vec<&str> = date.split('-').collect();
    let fields_ok = match parts.as_slice() {
        [y] => digits(y, 4),
        [y, m] => digits(y, 4) && in_range(m, 2, 1, 12),
        [y, m, d] => digits(y, 4) && in_range(m, 2, 1, 12) && in_range(d, 2, 1, 31),
        _ => false,
    };
    fields_ok && time.is_none_or(time_parses)
}

fn price_valid(price: &crate::prices::ModelPrice) -> bool {
    let source_ok = match price.verified {
        crate::prices::PriceVerified::FreeRoute => !price.source.trim().is_empty(),
        _ => {
            let source = match price.source.get(..8) {
                Some(scheme) if scheme.eq_ignore_ascii_case("https://") => {
                    format!("https://{}", &price.source[8..])
                }
                _ => price.source.clone(),
            };
            crate::model_policy::policy_https_url(&source)
        }
    };
    amount_ok(price.input_per_mtok)
        && amount_ok(price.output_per_mtok)
        && price.cached_input_per_mtok.is_none_or(amount_ok)
        && price.currency.len() == 3
        && price.currency.bytes().all(|b| b.is_ascii_uppercase())
        && date_parses(&price.fetched_at)
        && source_ok
}

fn token_cost(
    out: &mut AttemptCost,
    tokens: Option<&TokenUse>,
    price: Option<&crate::prices::ModelPrice>,
    price_revision: Option<&str>,
) {
    let counts = tokens.filter(|t| t.complete).and_then(|t| {
        let uncached = t.uncached_input?;
        let output = t.output?;
        let cached = if t.disjoint_cache { t.cached_input? } else { 0 };
        Some((uncached, cached, output))
    });
    let Some((uncached, cached, output)) = counts else {
        out.reasons.push("tokens_incomplete".to_string());
        return;
    };
    let Some(price) = price else {
        out.reasons.push("price_missing".to_string());
        return;
    };
    if !price_valid(price) {
        out.reasons.push("price_invalid".to_string());
        return;
    }
    let cached_price = match (cached, price.cached_input_per_mtok) {
        (0, _) => 0.0,
        (_, Some(p)) => p,
        (_, None) => {
            out.reasons.push("cached_price_missing".to_string());
            return;
        }
    };
    out.basis = CostBasis::TokenPrice;
    out.amount = Some(
        (uncached as f64 * price.input_per_mtok
            + cached as f64 * cached_price
            + output as f64 * price.output_per_mtok)
            / 1_000_000.0,
    );
    out.currency = Some(price.currency.clone());
    out.price_revision = price_revision.map(str::to_string);
    out.price_verified = Some(
        match price.verified {
            crate::prices::PriceVerified::Yes => "true",
            crate::prices::PriceVerified::No => "false",
            crate::prices::PriceVerified::FreeRoute => "free-route",
        }
        .to_string(),
    );
}

pub fn attempt_cost(
    channel: Option<wefton_feature_ports::model_choice::BillingChannel>,
    pool: Option<&crate::tuning::PoolUse>,
    tokens: Option<&crate::tuning::TokenUse>,
    price: Option<&crate::prices::ModelPrice>,
    price_revision: Option<&str>,
) -> wefton_feature_ports::model_tuning::AttemptCost {
    let mut out = AttemptCost {
        basis: CostBasis::Unknown,
        channel: channel.clone(),
        amount: None,
        currency: None,
        percent_used: None,
        price_revision: None,
        price_verified: None,
        reasons: Vec::new(),
    };
    let plan = pool.and_then(|p| p.plan_price.as_ref().map(|plan| (p, plan)));
    match plan {
        None => out.reasons.push("no_plan_price".to_string()),
        Some((p, plan)) => {
            let per = decimal_to_f64(&plan.price_per_percent);
            if !per.is_finite() || per < 0.0 {
                out.reasons.push("price_invalid".to_string());
            } else if p.episode_changed {
                out.reasons.push("episode_changed".to_string());
            } else {
                match p.percent_used {
                    Some(used) if used.is_finite() && used >= 0.0 => {
                        out.basis = CostBasis::PoolPercent;
                        out.amount = Some(used * per);
                        out.currency = Some(plan.currency.clone());
                        out.percent_used = Some(used);
                        return out;
                    }
                    _ => out.reasons.push("no_attribution".to_string()),
                }
            }
        }
    }
    match &channel {
        Some(BillingChannel::Api) | Some(BillingChannel::FreeRoute) => {
            token_cost(&mut out, tokens, price, price_revision);
        }
        Some(BillingChannel::Subscription) => {
            out.reasons.push("subscription_token_value".to_string());
        }
        None => out.reasons.push("billing_basis_unknown".to_string()),
    }
    out
}
