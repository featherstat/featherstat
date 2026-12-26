//! Live features: per-second counters, who is active right now, and a tail
//! of rows as they arrive. Fed from the ingest path, read over WebSocket.

use crate::app::App;
use crate::ingest::{ev, Row, EVENTS, LOGS, REQUESTS};
use crate::schema::{Ms, DATASETS};
use ahash::AHashMap;
use parking_lot::Mutex;
use serde_json::{json, Value as J};
use std::sync::Arc;
use tokio::sync::broadcast;

pub const ACTIVE_WINDOW: Ms = 5 * 60_000;

struct Active {
    wall: Ms,
    path: String,
    country: String,
    city: String,
    source: String,
    device: String,
    site: String,
    origin: String,
    lat: Option<f64>,
    lng: Option<f64>,
}

struct Inner {
    /// events, requests, logs per second; slot = second % 60
    counts: [[u32; 60]; 3],
    stamp: [i64; 60],
    /// the same counters per (project, source)
    scoped: AHashMap<(String, String), [[u32; 60]; 3]>,
    active: AHashMap<i64, Active>,
}

pub struct TailItem {
    pub ds: usize,
    pub row: serde_json::Map<String, J>,
}

pub struct Live {
    inner: Mutex<Inner>,
    pub tail: broadcast::Sender<Arc<TailItem>>,
    pub stats: broadcast::Sender<Arc<String>>,
}

impl Live {
    pub fn new() -> Live {
        Live { inner: Mutex::new(Inner { counts: [[0; 60]; 3], stamp: [0; 60], scoped: AHashMap::new(), active: AHashMap::new() }), tail: broadcast::channel(4096).0, stats: broadcast::channel(8).0 }
    }

    pub fn observe(&self, ds: usize, rows: &[Row], wall: Ms) {
        let slot_kind = match ds {
            EVENTS => Some(0),
            REQUESTS => Some(1),
            LOGS => Some(2),
            _ => None,
        };
        if let Some(k) = slot_kind {
            let mut g = self.inner.lock();
            let sec = wall / 1000;
            let slot = (sec % 60) as usize;
            if g.stamp[slot] != sec {
                g.stamp[slot] = sec;
                for c in g.counts.iter_mut() {
                    c[slot] = 0;
                }
                for per in g.scoped.values_mut() {
                    for c in per.iter_mut() {
                        c[slot] = 0;
                    }
                }
            }
            let (si, oi) = crate::schema::scope_cols(&DATASETS[ds]);
            let part = |r: &Row| (si.filter(|i| *i < r.v.len()).map(|i| r.s(i).to_string()).unwrap_or_default(), oi.filter(|i| *i < r.v.len()).map(|i| r.s(i).to_string()).unwrap_or_default());
            // only rows that are happening now count as live (not backfills)
            let fresh = rows.iter().filter(|r| (wall - r.ts).abs() < 120_000);
            if ds == EVENTS {
                let mut n = 0;
                for r in fresh {
                    n += 1;
                    if g.scoped.len() < 4096 {
                        g.scoped.entry(part(r)).or_insert([[0; 60]; 3])[k][slot] += 1;
                    }
                    g.active.insert(
                        r.i(ev::VISITOR),
                        Active {
                            wall,
                            path: r.s(ev::PATH).to_string(),
                            country: r.s(ev::COUNTRY).to_string(),
                            city: r.s(ev::CITY).to_string(),
                            source: r.s(ev::SOURCE).to_string(),
                            device: r.s(ev::DEVICE).to_string(),
                            site: r.s(ev::SITE).to_string(),
                            origin: if r.v.len() > ev::ORIGIN { r.s(ev::ORIGIN).to_string() } else { String::new() },
                            lat: r.n(ev::LAT),
                            lng: r.n(ev::LNG),
                        },
                    );
                }
                g.counts[k][slot] += n;
            } else {
                let mut n = 0;
                for r in fresh {
                    n += 1;
                    if g.scoped.len() < 4096 {
                        g.scoped.entry(part(r)).or_insert([[0; 60]; 3])[k][slot] += 1;
                    }
                }
                g.counts[k][slot] += n;
            }
        }
        if self.tail.receiver_count() > 0 {
            let d = &DATASETS[ds];
            for r in rows.iter().rev().take(200).rev() {
                let _ = self.tail.send(Arc::new(TailItem { ds, row: r.json(d) }));
            }
        }
    }

    pub fn active_visitors(&self, wall: Ms) -> usize {
        self.inner.lock().active.values().filter(|a| wall - a.wall <= ACTIVE_WINDOW).count()
    }

    /// The stats frame. `scope` (project slug, source slug) limits it to one project / source.
    pub fn snapshot(&self, wall: Ms, sessions: usize, scope: (Option<&str>, Option<&str>)) -> J {
        let all = scope.0.is_none() && scope.1.is_none();
        let inside = |site: &str, origin: &str| scope.0.map(|p| p == site).unwrap_or(true) && scope.1.map(|s| s == origin).unwrap_or(true);
        let mut g = self.inner.lock();
        g.active.retain(|_, a| wall - a.wall <= ACTIVE_WINDOW);
        let sec = wall / 1000;
        let at = |g: &Inner, kind: usize, s: i64| -> u32 {
            let slot = (s.rem_euclid(60)) as usize;
            if g.stamp[slot] != s {
                0
            } else if all {
                g.counts[kind][slot]
            } else {
                g.scoped.iter().filter(|(k, _)| inside(&k.0, &k.1)).map(|(_, c)| c[kind][slot]).sum()
            }
        };
        let avg10 = |g: &Inner, kind: usize| -> f64 { (1..=10).map(|i| at(g, kind, sec - i) as f64).sum::<f64>() / 10.0 };
        let per_sec: Vec<u32> = (0..60).map(|i| at(&g, 0, sec - 60 + i)).collect();
        fn top<'a>(it: impl Iterator<Item = &'a str>, key: &str, n: usize) -> Vec<J> {
            let mut m: AHashMap<&str, u32> = AHashMap::new();
            for s in it {
                *m.entry(s).or_default() += 1;
            }
            let mut v: Vec<(&str, u32)> = m.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            v.into_iter().take(n).map(|(k, c)| json!({key: k, "visitors": c})).collect()
        }
        let mut pts: AHashMap<(i64, i64), (f64, f64, &str, &str, u32)> = AHashMap::new();
        for a in g.active.values().filter(|a| inside(&a.site, &a.origin)) {
            if let (Some(lat), Some(lng)) = (a.lat, a.lng) {
                let e = pts.entry(((lat * 10.0) as i64, (lng * 10.0) as i64)).or_insert((lat, lng, &a.city, &a.country, 0));
                e.4 += 1;
            }
        }
        let mut points: Vec<_> = pts.into_values().collect();
        points.sort_by(|a, b| b.4.cmp(&a.4));
        json!({
            "ch": "stats",
            "t": wall,
            "eps": avg10(&g, 0),
            "rps": avg10(&g, 1),
            "lps": avg10(&g, 2),
            "visitors": g.active.values().filter(|a| inside(&a.site, &a.origin)).count(),
            "sessions": sessions,
            "per_sec": per_sec,
            "pages": top(g.active.values().filter(|a| inside(&a.site, &a.origin)).map(|a| a.path.as_str()), "path", 10),
            "countries": top(g.active.values().filter(|a| inside(&a.site, &a.origin)).map(|a| a.country.as_str()), "country", 10),
            "sources": top(g.active.values().filter(|a| inside(&a.site, &a.origin)).map(|a| a.source.as_str()), "source", 8),
            "devices": top(g.active.values().filter(|a| inside(&a.site, &a.origin)).map(|a| a.device.as_str()), "device", 5),
            "points": points.into_iter().take(300).map(|(lat, lng, city, country, n)| json!({"lat": lat, "lng": lng, "city": city, "country": country, "n": n})).collect::<Vec<_>>(),
        })
    }
}

/// Publishes the stats frame once a second while anyone is listening.
pub async fn ticker(app: Arc<App>) {
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(1));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        iv.tick().await;
        if app.live.stats.receiver_count() == 0 {
            continue;
        }
        let wall = crate::app::now_ms();
        let sessions = app.sessions.lock().active(wall, ACTIVE_WINDOW);
        let frame = app.live.snapshot(wall, sessions, (None, None)).to_string();
        let _ = app.live.stats.send(Arc::new(frame));
    }
}
