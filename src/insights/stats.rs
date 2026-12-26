//! The arithmetic behind Insights, kept free of the database so it can be
//! tested against known numbers: intervals for proportions and means, the
//! robust seasonal baseline, and the straight-line forecast.

/// Standard normal CDF (Abramowitz & Stegun 7.1.26; absolute error < 1.5e-7).
pub fn norm_cdf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.3275911 * x.abs() / std::f64::consts::SQRT_2);
    let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * (-(x * x) / 2.0).exp();
    if x >= 0.0 { 0.5 * (1.0 + y) } else { 0.5 * (1.0 - y) }
}

/// Two-sided p-value of a z score.
pub fn p_two_sided(z: f64) -> f64 {
    (2.0 * (1.0 - norm_cdf(z.abs()))).clamp(0.0, 1.0)
}

pub const Z95: f64 = 1.959963984540054;

/// Wilson score interval for k successes out of n (95%).
pub fn wilson(k: f64, n: f64) -> (f64, f64) {
    if n <= 0.0 {
        return (0.0, 1.0);
    }
    let (z, p) = (Z95, k / n);
    let d = 1.0 + z * z / n;
    let c = p + z * z / (2.0 * n);
    let h = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
    (((c - h) / d).max(0.0), ((c + h) / d).min(1.0))
}

/// Interval for p1 − p2 built from the two Wilson intervals (Newcombe 1998, method 10).
pub fn diff_newcombe(k1: f64, n1: f64, k2: f64, n2: f64) -> (f64, f64) {
    let (p1, p2) = (k1 / n1, k2 / n2);
    let (l1, u1) = wilson(k1, n1);
    let (l2, u2) = wilson(k2, n2);
    let d = p1 - p2;
    (d - ((p1 - l1).powi(2) + (u2 - p2).powi(2)).sqrt(), d + ((u1 - p1).powi(2) + (p2 - l2).powi(2)).sqrt())
}

/// Pooled two-proportion z test: (z, two-sided p). None when it is undefined.
pub fn two_prop(k1: f64, n1: f64, k2: f64, n2: f64) -> Option<(f64, f64)> {
    if n1 <= 0.0 || n2 <= 0.0 {
        return None;
    }
    let p = (k1 + k2) / (n1 + n2);
    let se = (p * (1.0 - p) * (1.0 / n1 + 1.0 / n2)).sqrt();
    if se <= 0.0 {
        return None;
    }
    let z = (k1 / n1 - k2 / n2) / se;
    Some((z, p_two_sided(z)))
}

/// One group's outcome: how many actors, the sum of the outcome and the sum of its squares.
/// For a yes/no outcome `s` is the number of yeses (and `ss == s`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grp {
    pub n: f64,
    pub s: f64,
    pub ss: f64,
}

impl Grp {
    pub fn mean(&self) -> Option<f64> {
        (self.n > 0.0).then(|| self.s / self.n)
    }
    /// Sample variance.
    pub fn var(&self) -> f64 {
        if self.n < 2.0 {
            return 0.0;
        }
        ((self.ss - self.s * self.s / self.n) / (self.n - 1.0)).max(0.0)
    }
    pub fn add(&mut self, o: &Grp) {
        self.n += o.n;
        self.s += o.s;
        self.ss += o.ss;
    }
}

pub const MIN_GROUP: f64 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cmp {
    pub diff: f64,
    pub lo: f64,
    pub hi: f64,
    pub p: Option<f64>,
    /// both groups are big enough for the interval and the test to mean something
    pub enough: bool,
}

/// Exposed minus not exposed, with a 95% interval. Yes/no outcomes get the Newcombe
/// interval and the pooled z test; means get Welch's interval with the normal
/// approximation (fine from 30 per group, which is also the least we accept).
pub fn compare(a: &Grp, b: &Grp, binary: bool) -> Option<Cmp> {
    if a.n <= 0.0 || b.n <= 0.0 {
        return None;
    }
    let mut enough = a.n >= MIN_GROUP && b.n >= MIN_GROUP;
    if binary {
        let (lo, hi) = diff_newcombe(a.s, a.n, b.s, b.n);
        let pooled = (a.s + b.s) / (a.n + b.n);
        // the z test needs a handful of expected yeses and noes in each group
        let valid = [a.n, b.n].iter().all(|n| n * pooled >= 5.0 && n * (1.0 - pooled) >= 5.0);
        enough = enough && valid;
        Some(Cmp { diff: a.s / a.n - b.s / b.n, lo, hi, p: two_prop(a.s, a.n, b.s, b.n).map(|x| x.1), enough })
    } else {
        let d = a.s / a.n - b.s / b.n;
        let se = (a.var() / a.n + b.var() / b.n).sqrt();
        Some(Cmp { diff: d, lo: d - Z95 * se, hi: d + Z95 * se, p: (se > 0.0).then(|| p_two_sided(d / se)), enough })
    }
}

/// The difference with a third factor held constant: the differences inside each stratum
/// (a device, a country, an hour of the week), averaged with weights n1·n2/(n1+n2).
/// Strata where one side is empty cannot be compared and are left out; the second number
/// returned is the share of actors that were in strata that could be used.
pub fn stratified(strata: &[(Grp, Grp)], binary: bool) -> Option<(Cmp, f64)> {
    let (mut sw, mut swd, mut swv, mut used, mut total) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut na, mut nb) = (0.0, 0.0);
    for (a, b) in strata {
        total += a.n + b.n;
        if a.n < 1.0 || b.n < 1.0 {
            continue;
        }
        let w = a.n * b.n / (a.n + b.n);
        let (ma, mb) = (a.s / a.n, b.s / b.n);
        let v = if binary { ma * (1.0 - ma) / a.n + mb * (1.0 - mb) / b.n } else { a.var() / a.n + b.var() / b.n };
        sw += w;
        swd += w * (ma - mb);
        swv += w * w * v;
        used += a.n + b.n;
        na += a.n;
        nb += b.n;
    }
    if sw <= 0.0 {
        return None;
    }
    let d = swd / sw;
    let se = swv.sqrt() / sw;
    let cmp = Cmp { diff: d, lo: d - Z95 * se, hi: d + Z95 * se, p: (se > 0.0).then(|| p_two_sided(d / se)), enough: na >= MIN_GROUP && nb >= MIN_GROUP };
    Some((cmp, if total > 0.0 { used / total } else { 0.0 }))
}

// ------------------------------------------------------------------ baseline

pub fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// how many of something happened in the bucket
    Count,
    /// a share between 0 and 1
    Ratio,
    /// an average or a percentile: any scale
    Level,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub median: f64,
    /// robust spread (1.4826 × MAD, never below the floors)
    pub scale: f64,
    pub low: f64,
    pub high: f64,
    pub n: usize,
}

/// The expected range from earlier values of the same slot (same hour of the week, …):
/// median ± k × spread, where the spread is the scaled median absolute deviation. A few
/// identical past values would make the spread zero and everything an anomaly, so it has
/// floors: 10% of the median, and for counts what chance alone moves a count (√median).
pub fn band(history: &[f64], k: f64, kind: Kind) -> Option<Band> {
    if history.len() < 3 {
        return None;
    }
    let mut h = history.to_vec();
    let med = median(&mut h)?;
    let mut dev: Vec<f64> = h.iter().map(|x| (x - med).abs()).collect();
    let mad = median(&mut dev)? * 1.4826;
    let floor = match kind {
        Kind::Count => (0.10 * med.abs()).max(med.max(1.0).sqrt()),
        Kind::Ratio => (0.10 * med.abs()).max(0.01),
        Kind::Level => (0.10 * med.abs()).max(1e-9),
    };
    let scale = mad.max(floor);
    let (mut low, mut high) = (med - k * scale, med + k * scale);
    if kind != Kind::Level || h.iter().all(|x| *x >= 0.0) {
        low = low.max(0.0);
    }
    if kind == Kind::Ratio {
        high = high.min(1.0);
    }
    Some(Band { median: med, scale, low, high, n: history.len() })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    InBand,
    Above(f64),
    Below(f64),
    /// nothing arrived where something always does
    Stopped,
    /// too little going on to judge
    LowVolume,
}

/// Judge one bucket. `value` None = no data; `volume` is how much the value rests on
/// (the count itself, the denominator of a rate, the number of requests behind a p95)
/// and `usual_volume` the same for the baseline.
pub fn judge(value: Option<f64>, volume: f64, usual_volume: f64, b: &Band, kind: Kind, min_volume: f64) -> Verdict {
    let stopped = usual_volume >= min_volume && volume <= 0.0;
    match (value, kind) {
        (_, Kind::Count) if stopped => Verdict::Stopped,
        (None, _) if stopped => Verdict::Stopped,
        (None, _) => Verdict::LowVolume,
        (Some(v), _) => {
            // tiny numbers jump around: both what is normal and what happened must be small to skip
            let enough = match kind {
                Kind::Count => v.max(b.median) >= min_volume,
                _ => volume >= min_volume,
            };
            if !enough {
                Verdict::LowVolume
            } else if v > b.high {
                Verdict::Above((v - b.median) / b.scale)
            } else if v < b.low {
                Verdict::Below((b.median - v) / b.scale)
            } else {
                Verdict::InBand
            }
        }
    }
}

/// Indexes of the earlier buckets that make up the baseline of bucket `i` in a series with
/// `period` buckets per season (168 for hours of a week), newest first, at most `max`.
/// Buckets before `first` (where the series begins) are not history.
pub fn season_slots(i: usize, period: usize, first: usize, max: usize) -> Vec<usize> {
    (1..=max).filter_map(|k| i.checked_sub(k * period)).filter(|j| *j >= first).collect()
}

// ------------------------------------------------------------------ forecast

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Forecast {
    pub current: f64,
    pub per_day: f64,
    pub days_left: f64,
    /// share of point pairs that agree with the direction (1 = perfectly steady)
    pub steadiness: f64,
}

/// A steadily growing value heading for a limit: a Theil–Sen line (the median of the
/// slopes between all pairs of points, so a few odd samples do not bend it) through
/// (days, value) points. None unless the value grows steadily and is below the limit.
pub fn forecast(points: &[(f64, f64)], limit: f64) -> Option<Forecast> {
    let n = points.len();
    if n < 12 || points[n - 1].0 - points[0].0 < 2.0 {
        return None;
    }
    // at most ~200 points: thin evenly
    let step = n.div_ceil(200);
    let pts: Vec<(f64, f64)> = points.iter().copied().step_by(step).collect();
    let mut slopes = Vec::with_capacity(pts.len() * pts.len() / 2);
    let mut up = 0usize;
    for i in 0..pts.len() {
        for j in i + 1..pts.len() {
            let dt = pts[j].0 - pts[i].0;
            if dt > 0.0 {
                let s = (pts[j].1 - pts[i].1) / dt;
                up += (s > 0.0) as usize;
                slopes.push(s);
            }
        }
    }
    let total = slopes.len();
    let slope = median(&mut slopes)?;
    let steadiness = up as f64 / total as f64;
    // the level now: the median of the last few points, not one noisy sample
    let mut tail: Vec<f64> = points[n.saturating_sub(6)..].iter().map(|p| p.1).collect();
    let current = median(&mut tail)?;
    if slope <= 0.0 || steadiness < 0.7 || current >= limit {
        return None;
    }
    Some(Forecast { current, per_day: slope, days_left: (limit - current) / slope, steadiness })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn normal_distribution() {
        assert!(close(norm_cdf(0.0), 0.5, 1e-7));
        assert!(close(norm_cdf(1.96), 0.975, 1e-4));
        assert!(close(norm_cdf(-1.0), 0.158655, 1e-5));
        assert!(close(p_two_sided(2.5758), 0.01, 1e-4));
    }

    #[test]
    fn wilson_matches_published_values() {
        // 10 of 100: 0.0552 – 0.1744; 0 of 10: 0 – 0.2775; 81 of 263: 0.2553 – 0.3662 (Newcombe 1998)
        let (l, u) = wilson(10.0, 100.0);
        assert!(close(l, 0.0552, 5e-4) && close(u, 0.1744, 5e-4), "{l} {u}");
        let (l, u) = wilson(0.0, 10.0);
        assert!(close(l, 0.0, 1e-9) && close(u, 0.2775, 5e-4), "{l} {u}");
        let (l, u) = wilson(81.0, 263.0);
        assert!(close(l, 0.2553, 5e-4) && close(u, 0.3662, 5e-4), "{l} {u}");
    }

    #[test]
    fn difference_of_proportions_matches_newcombe() {
        // Newcombe's worked example: 56/70 against 48/80 → +0.2000, 0.0524 to 0.3339
        let (l, u) = diff_newcombe(56.0, 70.0, 48.0, 80.0);
        assert!(close(l, 0.0524, 5e-4) && close(u, 0.3339, 5e-4), "{l} {u}");
        let (z, p) = two_prop(56.0, 70.0, 48.0, 80.0).unwrap();
        assert!(close(z, 2.650, 2e-3) && close(p, 0.00805, 2e-4), "{z} {p}");
        let c = compare(&Grp { n: 70.0, s: 56.0, ss: 56.0 }, &Grp { n: 80.0, s: 48.0, ss: 48.0 }, true).unwrap();
        assert!(c.enough && close(c.diff, 0.2, 1e-12));
    }

    #[test]
    fn small_groups_are_not_enough() {
        let c = compare(&Grp { n: 12.0, s: 6.0, ss: 6.0 }, &Grp { n: 5000.0, s: 500.0, ss: 500.0 }, true).unwrap();
        assert!(!c.enough);
        // big groups, but hardly any conversions at all: the z test is not valid
        let c = compare(&Grp { n: 40.0, s: 0.0, ss: 0.0 }, &Grp { n: 40.0, s: 1.0, ss: 1.0 }, true).unwrap();
        assert!(!c.enough);
        assert!(compare(&Grp::default(), &Grp { n: 10.0, s: 1.0, ss: 1.0 }, true).is_none());
    }

    #[test]
    fn means_use_welch() {
        // n=50 mean 10 var 4 against n=60 mean 9 var 9: se = sqrt(4/50 + 9/60) = 0.4796
        let a = Grp { n: 50.0, s: 500.0, ss: 50.0 * 100.0 + 49.0 * 4.0 };
        let b = Grp { n: 60.0, s: 540.0, ss: 60.0 * 81.0 + 59.0 * 9.0 };
        assert!(close(a.var(), 4.0, 1e-9) && close(b.var(), 9.0, 1e-9));
        let c = compare(&a, &b, false).unwrap();
        assert!(close(c.diff, 1.0, 1e-12) && close(c.lo, 1.0 - 1.96 * 0.4796, 2e-3) && close(c.hi, 1.0 + 1.96 * 0.4796, 2e-3));
        assert!(close(c.p.unwrap(), 0.0371, 1e-3), "{:?}", c.p);
    }

    #[test]
    fn stratifying_undoes_a_confounder() {
        // Simpson's paradox: inside each device the exposed do slightly better (+5 points),
        // but most of the exposed are on mobile, where everyone converts less.
        let g = |n: f64, k: f64| Grp { n, s: k, ss: k };
        let mobile = (g(900.0, 135.0), g(100.0, 10.0)); // 15% vs 10%
        let desktop = (g(100.0, 45.0), g(900.0, 360.0)); // 45% vs 40%
        let mut ex = mobile.0;
        ex.add(&desktop.0);
        let mut ct = mobile.1;
        ct.add(&desktop.1);
        let crude = compare(&ex, &ct, true).unwrap();
        assert!(crude.diff < -0.15, "crude {crude:?}"); // 18% vs 37%
        let (adj, used) = stratified(&[mobile, desktop], true).unwrap();
        assert!(close(adj.diff, 0.05, 1e-9) && close(used, 1.0, 1e-12), "{adj:?}");
        // a stratum with nobody on one side is left out, and that is reported
        let (_, used) = stratified(&[mobile, (g(50.0, 5.0), g(0.0, 0.0))], true).unwrap();
        assert!(close(used, 1000.0 / 1050.0, 1e-9));
    }

    #[test]
    fn band_is_robust() {
        // one wild week does not widen the band the way a standard deviation would
        let b = band(&[100.0, 104.0, 96.0, 101.0, 99.0, 900.0], 3.5, Kind::Count).unwrap();
        assert!(close(b.median, 100.5, 1e-9));
        assert!(b.high < 140.0 && b.low > 60.0, "{b:?}");
        // identical history: the floor keeps a 4% wobble inside the band
        let b = band(&[200.0; 6], 3.5, Kind::Count).unwrap();
        assert!(b.low < 192.0 && b.high > 208.0 && b.low > 100.0, "{b:?}");
        // fewer than three points is not a baseline
        assert!(band(&[5.0, 6.0], 3.5, Kind::Count).is_none());
        // a rate stays between 0 and 1
        let b = band(&[0.01, 0.012, 0.009, 0.011], 3.5, Kind::Ratio).unwrap();
        assert!(b.low == 0.0 && b.high <= 1.0 && b.high >= 0.04);
    }

    #[test]
    fn judging_a_bucket() {
        let b = band(&[100.0, 104.0, 96.0, 101.0, 99.0, 102.0], 3.5, Kind::Count).unwrap();
        assert_eq!(judge(Some(103.0), 103.0, 100.0, &b, Kind::Count, 20.0), Verdict::InBand);
        assert!(matches!(judge(Some(30.0), 30.0, 100.0, &b, Kind::Count, 20.0), Verdict::Below(z) if z > 3.5));
        assert!(matches!(judge(Some(400.0), 400.0, 100.0, &b, Kind::Count, 20.0), Verdict::Above(_)));
        // data stopped arriving
        assert_eq!(judge(Some(0.0), 0.0, 100.0, &b, Kind::Count, 20.0), Verdict::Stopped);
        assert_eq!(judge(None, 0.0, 100.0, &b, Kind::Level, 20.0), Verdict::Stopped);
        // tiny counts do not fire: 3 → 9 is "three times normal" and means nothing
        let small = band(&[3.0, 2.0, 4.0, 3.0], 3.5, Kind::Count).unwrap();
        assert_eq!(judge(Some(9.0), 9.0, 3.0, &small, Kind::Count, 20.0), Verdict::LowVolume);
        assert_eq!(judge(Some(0.0), 0.0, 3.0, &small, Kind::Count, 20.0), Verdict::LowVolume);
        // …but a small series that explodes does
        assert!(matches!(judge(Some(90.0), 90.0, 3.0, &small, Kind::Count, 20.0), Verdict::Above(_)));
        // a rate on four requests is not judged
        let r = band(&[0.01, 0.012, 0.009, 0.011], 3.5, Kind::Ratio).unwrap();
        assert_eq!(judge(Some(0.5), 4.0, 400.0, &r, Kind::Ratio, 20.0), Verdict::LowVolume);
        assert!(matches!(judge(Some(0.5), 400.0, 400.0, &r, Kind::Ratio, 20.0), Verdict::Above(_)));
    }

    #[test]
    fn seasonality_and_recovery() {
        // four weeks of hourly data with a strong daily and weekly shape
        let shape = |i: usize| -> f64 {
            let (hour, day) = (i % 24, (i / 24) % 7);
            let base = if (9..18).contains(&hour) { 400.0 } else { 40.0 };
            if day >= 5 { base * 0.3 } else { base }
        };
        let mut v: Vec<f64> = (0..5 * 168).map(shape).collect();
        let judge_at = |v: &[f64], i: usize| {
            let hist: Vec<f64> = season_slots(i, 168, 0, 6).into_iter().map(|j| v[j]).collect();
            let b = band(&hist, 3.5, Kind::Count).unwrap();
            judge(Some(v[i]), v[i], b.median, &b, Kind::Count, 20.0)
        };
        // the nightly dip and the weekend are normal, although far below the weekly mean
        let night = 4 * 168 + 3;
        let weekend_noon = 4 * 168 + 5 * 24 + 12;
        assert_eq!(judge_at(&v, night), Verdict::InBand);
        assert_eq!(judge_at(&v, weekend_noon), Verdict::InBand);
        // a weekday noon at night-time level is not
        let noon = 4 * 168 + 2 * 24 + 12;
        v[noon] = 40.0;
        assert!(matches!(judge_at(&v, noon), Verdict::Below(_)));
        // back in the band the next hour: recovery
        assert_eq!(judge_at(&v, noon + 1), Verdict::InBand);
        // a series that began two weeks ago has two slots of history, which is not enough
        assert_eq!(season_slots(noon, 168, noon - 2 * 168, 6).len(), 2);
        assert_eq!(season_slots(10, 168, 0, 6).len(), 0);
    }

    #[test]
    fn forecast_finds_a_steady_climb() {
        // 81% full, growing 1.2 points a day with a little noise, sampled hourly for 10 days
        let pts: Vec<(f64, f64)> = (0..240).map(|h| (h as f64 / 24.0, 69.0 + 1.2 * h as f64 / 24.0 + if h % 7 == 0 { 0.3 } else { -0.05 })).collect();
        let f = forecast(&pts, 100.0).unwrap();
        assert!(close(f.per_day, 1.2, 0.05), "{f:?}");
        assert!(close(f.current, 80.9, 0.4), "{f:?}");
        assert!(close(f.days_left, 15.9, 1.0), "{f:?}");
        // a few wild samples do not bend the line
        let mut noisy = pts.clone();
        for i in [20, 77, 150] {
            noisy[i].1 = 5.0;
        }
        assert!(close(forecast(&noisy, 100.0).unwrap().per_day, 1.2, 0.08));
        // flat, falling, sawtooth and too-short series give no forecast
        let flat: Vec<(f64, f64)> = (0..240).map(|h| (h as f64 / 24.0, 43.0 + ((h % 5) as f64 - 2.0) * 0.05)).collect();
        assert!(forecast(&flat, 100.0).is_none());
        let falling: Vec<(f64, f64)> = (0..240).map(|h| (h as f64 / 24.0, 80.0 - h as f64 / 24.0)).collect();
        assert!(forecast(&falling, 100.0).is_none());
        let saw: Vec<(f64, f64)> = (0..240).map(|h| (h as f64 / 24.0, 50.0 + (h % 24) as f64)).collect();
        assert!(forecast(&saw, 100.0).is_none());
        assert!(forecast(&pts[..8], 100.0).is_none());
    }
}
