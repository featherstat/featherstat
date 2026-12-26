//! Latency of every answer the query endpoint gives, for /api/perf.

use crate::schema::Ms;
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::collections::{BTreeMap, VecDeque};

const BOUNDS: [f64; 15] = [0.25, 0.5, 1.0, 2.0, 3.0, 5.0, 7.5, 10.0, 15.0, 25.0, 50.0, 100.0, 250.0, 1000.0, f64::INFINITY];
const WINDOW: usize = 20_000;

#[derive(Default)]
struct Inner {
    count: u64,
    under10: u64,
    hist: [u64; 15],
    recent: VecDeque<f32>,
    by_source: BTreeMap<String, (u64, VecDeque<f32>)>,
    slow: VecDeque<(Ms, f64, String, String)>,
}

pub struct Perf {
    inner: Mutex<Inner>,
}

fn pct(sorted: &[f32], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i] as f64
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl Perf {
    pub fn new() -> Perf {
        Perf { inner: Mutex::new(Inner::default()) }
    }

    pub fn record(&self, ms: f64, source: &str, summary: impl FnOnce() -> String) {
        let mut g = self.inner.lock();
        g.count += 1;
        if ms < 10.0 {
            g.under10 += 1;
        }
        let bin = BOUNDS.iter().position(|b| ms <= *b).unwrap_or(BOUNDS.len() - 1);
        g.hist[bin] += 1;
        g.recent.push_back(ms as f32);
        if g.recent.len() > WINDOW {
            g.recent.pop_front();
        }
        // group "rollup:path/1h+raw" style labels by their kind
        let kind = source.split(['/', ':']).next().unwrap_or(source).to_string();
        let kind = if source.starts_with("rollup") { "rollup".to_string() } else { kind };
        let e = g.by_source.entry(kind).or_default();
        e.0 += 1;
        e.1.push_back(ms as f32);
        if e.1.len() > 4000 {
            e.1.pop_front();
        }
        if ms >= 10.0 {
            g.slow.push_back((crate::app::now_ms(), ms, source.to_string(), summary()));
            if g.slow.len() > 60 {
                g.slow.pop_front();
            }
        }
    }

    pub fn reset(&self) {
        *self.inner.lock() = Inner::default();
    }

    pub fn json(&self) -> J {
        let g = self.inner.lock();
        let mut s: Vec<f32> = g.recent.iter().copied().collect();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let by_source: Vec<J> = g
            .by_source
            .iter()
            .map(|(k, (n, v))| {
                let mut v: Vec<f32> = v.iter().copied().collect();
                v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                json!({"source": k, "count": n, "p50": round(pct(&v, 0.5)), "p95": round(pct(&v, 0.95))})
            })
            .collect();
        json!({
            "count": g.count,
            "p50": round(pct(&s, 0.5)),
            "p95": round(pct(&s, 0.95)),
            "p99": round(pct(&s, 0.99)),
            "under_10ms": if g.count == 0 { 1.0 } else { g.under10 as f64 / g.count as f64 },
            "by_source": by_source,
            "slow": g.slow.iter().rev().map(|(at, ms, src, sum)| json!({"at": at, "ms": round(*ms), "source": src, "summary": sum})).collect::<Vec<_>>(),
            "hist": BOUNDS.iter().zip(g.hist.iter()).map(|(b, c)| json!({"le": if b.is_finite() { json!(b) } else { J::Null }, "count": c})).collect::<Vec<_>>(),
        })
    }
}
