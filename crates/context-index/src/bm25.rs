fn log2q16(num: u64, den: u64) -> u64 {
    let Some(y) = num
        .checked_mul(1_u64 << 32)
        .and_then(|v| v.checked_div(den))
    else {
        return 0;
    };
    let e = 63_u32.saturating_sub(y.leading_zeros());
    let mut z = u128::from(y) << 63_u32.saturating_sub(e);
    let mut frac = 0_u64;
    for _ in 0..16 {
        z = z.saturating_mul(z) >> 63;
        frac = frac.saturating_mul(2);
        if z >= (1_u128 << 64) {
            frac = frac.saturating_add(1);
            z >>= 1;
        }
    }
    (u64::from(e.saturating_sub(32)) << 16) | frac
}

pub(crate) fn term_score(n: u64, total: u64, nt: u64, tf: u32, dl: u32) -> u64 {
    let idf = u128::from(log2q16(
        n.saturating_add(1).saturating_mul(2),
        nt.saturating_mul(2).saturating_add(1),
    ));
    let (n, total, tf, dl) = (
        u128::from(n),
        u128::from(total),
        u128::from(tf),
        u128::from(dl),
    );
    let numerator = 22_u128
        .saturating_mul(tf)
        .saturating_mul(total)
        .saturating_mul(65_536);
    let denominator = 10_u128
        .saturating_mul(tf)
        .saturating_mul(total)
        .saturating_add(3_u128.saturating_mul(total))
        .saturating_add(9_u128.saturating_mul(dl).saturating_mul(n));
    let tfp = numerator.checked_div(denominator).unwrap_or(0);
    u64::try_from(idf.saturating_mul(tfp) / 65_536).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::log2q16;

    #[test]
    fn u11_log2_values() {
        for (num, den, expected) in [
            (22, 5, 140083),
            (4, 3, 27199),
            (22, 21, 4398),
            (22, 3, 188381),
            ((1 << 25) + 2, (1 << 25) + 1, 0),
            (24742456, 9214063, 93393),
        ] {
            assert_eq!(log2q16(num, den), expected);
        }
    }
}
