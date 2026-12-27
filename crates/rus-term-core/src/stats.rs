use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{Mutex, mpsc, watch};

use crate::context::CoreContext;
use crate::types::CoreEvent;

pub struct StatMonitor {
    pub stop_tx: watch::Sender<bool>,
}

pub type StatMonitors = Arc<Mutex<HashMap<String, StatMonitor>>>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSnapshot {
    pub id: String,
    pub hostname: String,
    pub uname: String,
    pub uptime_secs: u64,
    pub load: Vec<f64>,
    pub procs: u64,
    pub cpu_percent: Option<f64>,
    pub mem: StatsUsage,
    pub disk: StatsUsage,
    pub net: StatsNet,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsUsage {
    pub total_kb: u64,
    pub used_kb: u64,
    pub available_kb: u64,
    pub percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsNet {
    pub rx_bytes_per_sec: Option<f64>,
    pub tx_bytes_per_sec: Option<f64>,
}

#[derive(Clone, Copy, Default)]
struct Sample {
    cpu_total: u64,
    cpu_idle: u64,
    mem_total_kb: u64,
    mem_avail_kb: u64,
    net_rx: u64,
    net_tx: u64,
    disk_total_kb: u64,
    disk_avail_kb: u64,
}

fn parse_sample(text: &str) -> Sample {
    let mut s = Sample::default();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("CPU") => {
                let nums: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
                s.cpu_total = nums.iter().sum();
                s.cpu_idle = nums.get(3).copied().unwrap_or(0) + nums.get(4).copied().unwrap_or(0);
            }
            Some("MemTotal") => {
                s.mem_total_kb = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            Some("MemAvailable") => {
                s.mem_avail_kb = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0)
            }
            Some("NET") => {
                s.net_rx = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                s.net_tx = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            Some("DISK") => {
                s.disk_total_kb = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                s.disk_avail_kb = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            _ => {}
        }
    }
    s
}

const PROBE_CMD: &str = "printf 'HOST '; hostname; \
head -n 1 /proc/stat | { read -r _ a b c d e f g h i j; echo CPU $a $b $c $d $e $f $g $h $i $j; }; \
awk '/MemTotal:/ {print \"MemTotal\", $2} /MemAvailable:/ {print \"MemAvailable\", $2}' /proc/meminfo; \
awk -F'[: ]+' 'NR>2 && $2!=\"lo\" {rx+=$3; tx+=$11} END {print \"NET\", rx+0, tx+0}' /proc/net/dev; \
df -Pk / | awk 'END {print \"DISK\", $2, $4}'; \
printf 'UPTIME '; awk '{printf \"%.0f\", $1}' /proc/uptime; printf '\\n'; \
printf 'LOAD '; cut -d' ' -f1-3 /proc/loadavg; \
printf 'PROCS '; ps -e --no-headers 2>/dev/null | wc -l; \
printf 'UNAME '; uname -sr 2>/dev/null; echo";

async fn resolve_conn(
    ctx: &CoreContext,
    id: &str,
) -> Result<Arc<crate::session::Connection>, String> {
    if let Some(c) = ctx.connections.lock().await.get(id).cloned() {
        return Ok(c);
    }
    let cid = ctx
        .sessions
        .lock()
        .await
        .get(id)
        .map(|h| h.connection_id.clone());
    match cid {
        Some(cid) => ctx
            .connections
            .lock()
            .await
            .get(&cid)
            .cloned()
            .ok_or_else(|| format!("unknown connection for session: {id}")),
        None => Err(format!("unknown connection/session: {id}")),
    }
}

fn usage(total_kb: u64, avail_kb: u64) -> StatsUsage {
    let used_kb = total_kb.saturating_sub(avail_kb);
    let percent = if total_kb > 0 {
        Some(used_kb as f64 * 100.0 / total_kb as f64)
    } else {
        None
    };
    StatsUsage {
        total_kb,
        used_kb,
        available_kb: avail_kb,
        percent,
    }
}

fn build_snapshot(
    id: &str,
    raw: &str,
    s: &Sample,
    prev: Option<Sample>,
    dt: Option<f64>,
) -> StatsSnapshot {
    let cpu_percent = match (prev, dt) {
        (Some(p), Some(dt)) if dt > 0.0 && s.cpu_total > p.cpu_total => {
            let total_diff = (s.cpu_total - p.cpu_total) as f64;
            let idle_diff = s.cpu_idle.saturating_sub(p.cpu_idle) as f64;
            Some(((total_diff - idle_diff).max(0.0) / total_diff * 100.0).clamp(0.0, 100.0))
        }
        _ => None,
    };
    let (rx, tx) = match (prev, dt) {
        (Some(p), Some(dt)) if dt > 0.0 => (
            Some(s.net_rx.saturating_sub(p.net_rx) as f64 / dt),
            Some(s.net_tx.saturating_sub(p.net_tx) as f64 / dt),
        ),
        _ => (None, None),
    };
    let (mut uptime_secs, mut load, mut procs, mut hostname, mut uname) =
        (0, Vec::new(), 0, String::new(), String::new());
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("UPTIME ") {
            uptime_secs = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("LOAD ") {
            load = rest
                .split_whitespace()
                .filter_map(|v| v.parse::<f64>().ok())
                .collect();
        } else if let Some(rest) = line.strip_prefix("PROCS ") {
            procs = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("HOST ") {
            hostname = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("UNAME ") {
            uname = rest.trim().to_string();
        }
    }
    StatsSnapshot {
        id: id.to_string(),
        hostname,
        uname,
        uptime_secs,
        load,
        procs,
        cpu_percent,
        mem: usage(s.mem_total_kb, s.mem_avail_kb),
        disk: usage(s.disk_total_kb, s.disk_avail_kb),
        net: StatsNet {
            rx_bytes_per_sec: rx,
            tx_bytes_per_sec: tx,
        },
    }
}

pub async fn sample_once(ctx: &Arc<CoreContext>, id: &str) -> Result<StatsSnapshot, String> {
    let conn = resolve_conn(ctx, id).await?;
    let res = crate::session::run_exec(&conn.shared, PROBE_CMD, 10).await?;
    let sample = parse_sample(&res.stdout);
    Ok(build_snapshot(id, &res.stdout, &sample, None, None))
}

pub async fn start_monitor(
    ctx: &Arc<CoreContext>,
    id: &str,
    interval_secs: u64,
) -> Result<(), String> {
    let conn = resolve_conn(ctx, id).await?;
    let key = id.to_string();
    let interval = interval_secs.clamp(2, 300);
    if let Some(old) = ctx.stats_monitors.lock().await.remove(&key) {
        let _ = old.stop_tx.send(true);
    }
    let (tx, mut rx) = watch::channel(false);
    ctx.stats_monitors
        .lock()
        .await
        .insert(key.clone(), StatMonitor { stop_tx: tx });
    let ctx2 = Arc::clone(ctx);
    let sid = id.to_string();
    tokio::spawn(async move {
        let mut prev: Option<Sample> = None;
        let mut last_at = Instant::now();
        loop {
            let t0 = Instant::now();
            if let Ok(res) = crate::session::run_exec(&conn.shared, PROBE_CMD, 10).await {
                let sample = parse_sample(&res.stdout);
                let dt = last_at.elapsed().as_secs_f64();
                last_at = t0;
                let snap = build_snapshot(&sid, &res.stdout, &sample, prev, prev.map(|_| dt));
                prev = Some(sample);
                let _ = ctx2.event_tx.send(CoreEvent::ServerStats(snap));
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
                _ = rx.changed() => break,
            }
        }
        ctx2.stats_monitors.lock().await.remove(&key);
    });
    Ok(())
}

pub async fn stop_monitor(ctx: &Arc<CoreContext>, id: &str) -> Result<(), String> {
    let removed = ctx.stats_monitors.lock().await.remove(id);
    match removed {
        Some(mon) => {
            let _ = mon.stop_tx.send(true);
            Ok(())
        }
        None => Err(format!("no stats monitor for id: {id}")),
    }
}

pub async fn stop_all(monitors: &StatMonitors) {
    let all: Vec<mpsc::Sender<()>> = Vec::new();
    let _ = all;
    let senders: Vec<_> = monitors
        .lock()
        .await
        .drain()
        .map(|(_, m)| m.stop_tx)
        .collect();
    for tx in senders {
        let _ = tx.send(true);
    }
}
