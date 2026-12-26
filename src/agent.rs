//! `featherstat agent`: a tiny host agent. Samples CPU, memory, load, disk
//! and network, follows log files, and posts both to a Featherstat server.

use anyhow::Result;
use serde_json::{json, Value as J};
use std::io::{Read, Seek, SeekFrom};
use sysinfo::{Disks, Networks, System};

#[derive(clap::Args)]
pub struct AgentArgs {
    /// Featherstat server
    #[arg(long, env = "FEATHERSTAT_URL", default_value = "http://localhost:7700")]
    url: String,
    #[arg(long, env = "FEATHERSTAT_INGEST_TOKEN")]
    token: Option<String>,
    /// Host name to report (default: this machine's)
    #[arg(long)]
    host: Option<String>,
    /// Seconds between samples
    #[arg(long, default_value_t = 10)]
    interval: u64,
    /// Log files to follow, as `service=/path/to/file.log` (repeatable)
    #[arg(long = "log")]
    logs: Vec<String>,
}

struct Tail {
    service: String,
    path: String,
    pos: u64,
    partial: String,
}

fn level_of(line: &str) -> &'static str {
    let head: String = line.chars().take(160).collect::<String>().to_ascii_uppercase();
    if head.contains("ERROR") || head.contains("FATAL") || head.contains("EXCEPTION") {
        "error"
    } else if head.contains("WARN") {
        "warn"
    } else if head.contains("DEBUG") || head.contains("TRACE") {
        "debug"
    } else {
        "info"
    }
}

impl Tail {
    fn read(&mut self, host: &str, now: i64) -> Vec<J> {
        let mut out = Vec::new();
        let Ok(mut f) = std::fs::File::open(&self.path) else { return out };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.pos {
            self.pos = 0; // rotated or truncated
        }
        if len == self.pos || f.seek(SeekFrom::Start(self.pos)).is_err() {
            return out;
        }
        let mut buf = Vec::new();
        if f.take(4 << 20).read_to_end(&mut buf).is_err() {
            return out;
        }
        self.pos += buf.len() as u64;
        let text = format!("{}{}", self.partial, String::from_utf8_lossy(&buf));
        let mut lines: Vec<&str> = text.split('\n').collect();
        let rest = lines.pop().unwrap_or("").to_string();
        for line in lines {
            let line = line.trim_end();
            if line.is_empty() {
                continue;
            }
            // JSON lines pass their own level/message through
            let row = match serde_json::from_str::<J>(line) {
                Ok(J::Object(o)) => {
                    let msg = o.get("message").or(o.get("msg")).and_then(|v| v.as_str()).unwrap_or(line).to_string();
                    let level = o.get("level").or(o.get("severity")).and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| level_of(line).to_string());
                    json!({"ts": now, "service": self.service, "host": host, "level": level, "message": msg})
                }
                _ => json!({"ts": now, "service": self.service, "host": host, "level": level_of(line), "message": line}),
            };
            out.push(row);
        }
        self.partial = rest;
        out
    }
}

pub fn run(args: &AgentArgs) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async move {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build()?;
        let base = args.url.trim_end_matches('/').to_string();
        let host = args.host.clone().or_else(|| System::host_name().ok()).unwrap_or_else(|| "localhost".into());
        let mut sys = System::new()?;
        let mut nets = Networks::new_with_refreshed_list()?;
        let mut tails: Vec<Tail> = args
            .logs
            .iter()
            .filter_map(|l| l.split_once('='))
            .map(|(service, path)| Tail { service: service.to_string(), path: path.to_string(), pos: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0), partial: String::new() })
            .collect();
        let post = |path: &'static str, body: J| {
            let mut req = client.post(format!("{base}{path}")).json(&body);
            if let Some(t) = &args.token {
                req = req.bearer_auth(t);
            }
            async move {
                if let Err(e) = req.send().await.and_then(|r| r.error_for_status()) {
                    eprintln!("featherstat agent: {path}: {e}");
                }
            }
        };
        println!("featherstat agent: reporting {host} to {base} every {}s, following {} log file(s)", args.interval, tails.len());
        sys.refresh_cpu_usage();
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(args.interval.max(1)));
        iv.tick().await;
        loop {
            iv.tick().await;
            let now = crate::app::now_ms();
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            nets.refresh(true);
            let (load1, load5) = System::load_average().map(|l| (l.one, l.five)).unwrap_or((0.0, 0.0));
            let (mut total, mut avail) = (0u64, 0u64);
            if let Ok(disks) = Disks::new_with_refreshed_list() {
                for d in &disks {
                    total += d.total_space();
                    avail += d.available_space();
                }
            }
            let (mut rx, mut tx) = (0u64, 0u64);
            for (_, n) in &nets {
                rx += n.received();
                tx += n.transmitted();
            }
            let mem_pct = if sys.total_memory() > 0 { sys.used_memory() as f64 / sys.total_memory() as f64 * 100.0 } else { 0.0 };
            let m = |name: &str, value: f64| json!({"ts": now, "name": name, "host": host, "value": value});
            let metrics = vec![
                m("system.cpu.user", sys.global_cpu_usage() as f64),
                m("system.mem.used_pct", mem_pct),
                m("system.mem.used_bytes", sys.used_memory() as f64),
                m("system.load.1", load1),
                m("system.load.5", load5),
                m("system.disk.used_pct", if total > 0 { (total - avail) as f64 / total as f64 * 100.0 } else { 0.0 }),
                m("system.net.rx_bytes", rx as f64),
                m("system.net.tx_bytes", tx as f64),
            ];
            post("/api/ingest/metrics", json!({"metrics": metrics})).await;
            let mut lines = Vec::new();
            for t in tails.iter_mut() {
                lines.extend(t.read(&host, now));
            }
            for chunk in lines.chunks(2000) {
                post("/api/ingest/logs", json!({"logs": chunk})).await;
            }
        }
    })
}
