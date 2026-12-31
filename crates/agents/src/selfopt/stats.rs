//! Integer beta shapes let us integrate polynomial densities without sampling.
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub fn wilson(n: u64, k: u64) -> (f64, f64) {
    if n == 0 {
        return (0., 1.);
    }
    let n = n as f64;
    let p = k as f64 / n;
    let z = 1.64485363;
    let center = p + z * z / (2. * n);
    let half = z * ((p * (1. - p) + z * z / (4. * n)) / n).sqrt();
    let d = 1. + z * z / n;
    ((center - half) / d, (center + half) / d)
}

fn choose(n: i32, k: i32) -> f64 {
    (1..=k.min(n - k)).fold(1., |c, i| c * f64::from(n + 1 - i) / f64::from(i))
}

#[derive(Clone, Copy)]
struct Beta(i32, i32);
impl Beta {
    fn pdf(self, x: f64) -> f64 {
        let Self(a, b) = self;
        f64::from(a) * choose(a + b - 1, a) * x.powi(a - 1) * (1. - x).powi(b - 1)
    }
    fn cdf(self, x: f64) -> f64 {
        let Self(a, b) = self;
        let n = a + b - 1;
        (a..=n)
            .map(|i| choose(n, i) * x.powi(i) * (1. - x).powi(n - i))
            .sum::<f64>()
            .min(1.)
    }
}

// 64-point Gauss-Legendre, exact through degree 127. The largest production
// comparison has degree (80+2)+(40+1). In the paired case the discordance
// density cancels every denominator in the conditional binomial expansion.
fn integrate(start: f64, end: f64, f: impl Fn(f64) -> f64) -> f64 {
    static TABLE: OnceLock<Vec<(f64, f64)>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        (0..64)
            .map(|i| {
                let mut x = (std::f64::consts::PI * (f64::from(i) + 0.75) / 64.5).cos();
                let mut derivative = 0.;
                for _ in 0..10 {
                    let (mut prev, mut cur) = (1., x);
                    for j in 2..=64 {
                        let n = f64::from(j);
                        (prev, cur) = (cur, ((2. * n - 1.) * x * cur - (n - 1.) * prev) / n);
                    }
                    derivative = 64. * (prev - x * cur) / (1. - x * x);
                    x -= cur / derivative;
                }
                ((1. + x) / 2., 1. / ((1. - x * x) * derivative * derivative))
            })
            .collect()
    });
    ((end - start)
        * table
            .iter()
            .map(|(x, w)| w * f(start + x * (end - start)))
            .sum::<f64>())
    .clamp(0., 1.)
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub pass: bool,
    pub merged: bool,
    pub tokens: u64,
}

#[derive(Default, Serialize, Deserialize, Clone, Debug)]
pub struct Score {
    pub pairs: i32,
    pub a_pass: i32,
    pub b_pass: i32,
    pub gain: f64,
    pub better: f64,
    pub noninferior: f64,
    pub worse: f64,
    pub pac_a: Option<f64>,
    pub pac_b: Option<f64>,
    pub tokens: [u64; 2],
    pub merged: [u64; 2],
}

impl Score {
    pub fn paired(rows: &[[Row; 2]]) -> Self {
        let n = rows.len() as i32;
        let mut s = Self {
            pairs: n,
            ..Default::default()
        };
        let (mut w, mut l) = (0, 0);
        for pair in rows {
            let [a, b] = *pair;
            s.a_pass += i32::from(a.pass);
            s.b_pass += i32::from(b.pass);
            w += i32::from(!a.pass && b.pass);
            l += i32::from(a.pass && !b.pass);
            for (i, row) in pair.iter().enumerate() {
                s.tokens[i] += row.tokens;
                s.merged[i] += u64::from(row.merged);
            }
        }
        let pac = |i: usize| (s.merged[i] > 0).then(|| s.tokens[i] as f64 / s.merged[i] as f64);
        s.pac_a = pac(0);
        s.pac_b = pac(1);
        let share = Beta(w + 1, l + 1);
        let discord = Beta(w + l + 2, n - w - l + 2);
        let loss = |margin| {
            integrate(margin, 1., |x| {
                discord.pdf(x) * share.cdf((1. - margin / x) / 2.)
            })
        };
        s.gain = f64::from(w - l) / f64::from(n + 4);
        s.better = 1. - share.cdf(0.5);
        s.noninferior = 1. - loss(0.05);
        s.worse = loss(0.10);
        s
    }

    pub fn entry(&self, save: bool) -> Option<f64> {
        // Compare integer cross-products to avoid rounding away a strict saving.
        let [a, b] = self.tokens.map(u128::from);
        let [ma, mb] = self.merged.map(u128::from);
        if save {
            return (self.pairs >= 40
                && self.noninferior >= 0.95
                && mb > 0
                && (ma == 0 || b * ma < a * mb))
                .then_some(0.95);
        }
        let bar = if mb > 0 && b * ma <= a * mb {
            0.85
        } else {
            0.95
        };
        (self.better >= bar && self.gain >= 0.10).then_some(bar)
    }

    pub fn production(&self, reviews: &[bool], save: bool) -> (f64, f64) {
        let k = reviews.iter().filter(|p| **p).count() as i32;
        let post = Beta(k + 1, reviews.len() as i32 - k + 1);
        let parent = Beta(self.a_pass + 2, self.pairs - self.a_pass + 2);
        let loss = |offset: f64| {
            integrate(offset.max(0.), (1. + offset).min(1.), |p| {
                parent.pdf(p) * post.cdf(p - offset)
            })
        };
        let forward = if save { 1. - loss(0.05) } else { 1. - loss(0.) };
        (forward, loss(0.10))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn posterior_reference_and_bars() {
        let yes = Row {
            pass: true,
            merged: true,
            tokens: 10,
        };
        let no = Row { pass: false, ..yes };
        let mut rows = vec![[no, yes]; 2];
        let s = Score::paired(&rows);
        assert!((s.noninferior - 0.9032773828125).abs() < 1e-12);
        assert_eq!(s.entry(false), Some(0.85));
        rows[0][1].tokens += 1;
        assert_eq!(Score::paired(&rows).entry(false), None);
        rows.extend([[yes, no]; 7]);
        assert!((Score::paired(&rows).worse - 0.888550).abs() < 1e-6);
        rows.push([yes, no]);
        assert!((Score::paired(&rows).worse - 0.926541).abs() < 1e-6);
        let mut s = Score {
            pairs: 39,
            better: 0.95,
            noninferior: 0.95,
            gain: 0.10,
            tokens: [10, 9],
            merged: [1, 1],
            ..Default::default()
        };
        assert_eq!(s.entry(true), None);
        s.pairs += 1;
        assert_eq!(s.entry(true), Some(0.95));
        s.tokens[1] = 10;
        assert_eq!(s.entry(true), None);
        s.merged[1] = 0;
        assert_eq!(s.entry(false), Some(0.95));
        assert_eq!(s.entry(true), None);
    }
}
