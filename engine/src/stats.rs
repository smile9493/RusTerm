use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::protocol;
use crate::session::{Sessions, run_exec};

/// 采集器内部状态：内存上次 CPU jiffies 与网络计数，用来算百分比和速率
pub struct StatMonitor {
    pub stop_tx: watch::Sender<bool>,
}

pub type StatMonitors = Arc<Mutex<HashMap<String, StatMonitor>>>;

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
                // CPU user nice system idle iowait irq softirq steal ...
                let nums: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
                let sum: u64 = nums.iter().sum();
                let idle = nums.get(3).copied().unwrap_or(0) + nums.get(4).copied().unwrap_or(0);
                s.cpu_total = sum;
                s.cpu_idle = idle;
            }
            Some("MemTotal") => s.mem_total_kb = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            Some("MemAvailable") => s.mem_avail_kb = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0),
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

pub async fn sample_once(
    connections: &crate::session::Connections,
    sessions: &Sessions,
    id: &str,
) -> Result<Value, String> {
    // id 可以是 connectionId 或 sessionId
    let direct = connections.lock().await.get(id).cloned();
    let conn = match direct {
        Some(c) => c,
        None => {
            let map = sessions.lock().await;
            let cid = map.get(id).map(|h| h.connection_id.clone()).ok_or_else(|| format!("unknown connection/session: {id}"))?;
            drop(map);
            connections.lock().await.get(&cid).cloned().ok_or_else(|| format!("unknown connection for session: {id}"))?
        }
    };
    let res = run_exec(&conn.shared, PROBE_CMD, 10).await?;
    let stdout = res["stdout"].as_str().unwrap_or("");
    let sample = parse_sample(stdout);
    Ok(build_payload(id, stdout, &sample, None, None))
}

fn build_payload(
    session_id: &str,
    raw: &str,
    s: &Sample,
    prev: Option<Sample>,
    dt_secs: Option<f64>,
) -> Value {
    let cpu_pct = match (prev, dt_secs) {
        (Some(p), Some(dt)) if dt > 0.0 && s.cpu_total > p.cpu_total => {
            let total_diff = (s.cpu_total - p.cpu_total) as f64;
            let idle_diff = s.cpu_idle.saturating_sub(p.cpu_idle) as f64;
            Some(((total_diff - idle_diff).max(0.0) / total_diff * 100.0).clamp(0.0, 100.0))
        }
        _ => None,
    };
    let (rx_rate, tx_rate) = match (prev, dt_secs) {
        (Some(p), Some(dt)) if dt > 0.0 => (
            Some(s.net_rx.saturating_sub(p.net_rx) as f64 / dt),
            Some(s.net_tx.saturating_sub(p.net_tx) as f64 / dt),
        ),
        _ => (None, None),
    };

    let mut uptime_secs: u64 = 0;
    let mut load = Vec::new();
    let mut procs = 0u64;
    let mut hostname = String::new();
    let mut uname = String::new();
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("UPTIME ") {
            uptime_secs = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("LOAD ") {
            load = rest.split_whitespace().filter_map(|v| v.parse::<f64>().ok()).collect();
        } else if let Some(rest) = line.strip_prefix("PROCS ") {
            procs = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("HOST ") {
            hostname = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("UNAME ") {
            uname = rest.trim().to_string();
        }
    }

    let mem_used_kb = s.mem_total_kb.saturating_sub(s.mem_avail_kb);
    let disk_used_kb = s.disk_total_kb.saturating_sub(s.disk_avail_kb);
    json!({
        "id": session_id,
        "hostname": hostname,
        "uname": uname,
        "uptimeSecs": uptime_secs,
        "load": load,
        "procs": procs,
        "cpuPercent": cpu_pct,
        "mem": {
            "totalKb": s.mem_total_kb,
            "usedKb": mem_used_kb,
            "availableKb": s.mem_avail_kb,
            "percent": if s.mem_total_kb > 0 { Some(mem_used_kb as f64 * 100.0 / s.mem_total_kb as f64) } else { None::<f64> },
        },
        "disk": {
            "totalKb": s.disk_total_kb,
            "usedKb": disk_used_kb,
            "availableKb": s.disk_avail_kb,
            "percent": if s.disk_total_kb > 0 { Some(disk_used_kb as f64 * 100.0 / s.disk_total_kb as f64) } else { None::<f64> },
        },
        "net": {
            "rxBytesPerSec": rx_rate,
            "txBytesPerSec": tx_rate,
        },
    })
}

pub async fn start_monitor(
    id: &str,
    interval_secs: u64,
    connections: &crate::session::Connections,
    sessions: &Sessions,
    monitors: StatMonitors,
    out_tx: mpsc::UnboundedSender<Message>,
) -> Result<(), String> {
    // 支持传 connectionId 或 sessionId（兼容旧式 stats.start {id: sessionId}）
    let conn = {
        let direct = connections.lock().await.get(id).cloned();
        match direct {
            Some(c) => Some(c),
            None => {
                let cid = sessions.lock().await.get(id).map(|h| h.connection_id.clone());
                match cid {
                    Some(cid) => connections.lock().await.get(&cid).cloned(),
                    None => None,
                }
            }
        }
    }
    .ok_or_else(|| format!("unknown connection/session: {id}"))?;
    let key = id.to_string();
    let interval = interval_secs.clamp(2, 300);
    if let Some(old) = monitors.lock().await.remove(&key) {
        let _ = old.stop_tx.send(true);
    }
    let (tx, mut rx) = watch::channel(false);
    monitors.lock().await.insert(key.clone(), StatMonitor { stop_tx: tx });

    let monitors_c = monitors.clone();
    let sid = id.to_string();
    tokio::spawn(async move {
        let mut prev: Option<Sample> = None;
        let mut last_at = Instant::now();
        loop {
            let t0 = Instant::now();
            if let Ok(res) = run_exec(&conn.shared, PROBE_CMD, 10).await {
                let stdout = res["stdout"].as_str().unwrap_or("").to_string();
                let sample = parse_sample(&stdout);
                let dt = last_at.elapsed().as_secs_f64();
                last_at = t0;
                let payload = build_payload(&sid, &stdout, &sample, prev, prev.map(|_| dt));
                prev = Some(sample);
                let _ = out_tx.send(Message::Text(protocol::event("server.stats", payload).into()));
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
                _ = rx.changed() => break,
            }
        }
        monitors_c.lock().await.remove(&key);
        drop(conn);
    });

    Ok(())
}

pub async fn stop_monitor(monitors: &StatMonitors, id: &str) -> Result<(), String> {
    let removed = monitors.lock().await.remove(id);
    if let Some(mon) = removed {
        let _ = mon.stop_tx.send(true);
        Ok(())
    } else {
        Err(format!("no stats monitor for id: {id}"))
    }
}

pub async fn stop_all(monitors: &StatMonitors) {
    let all: Vec<_> = monitors.lock().await.drain().map(|(_, m)| m.stop_tx).collect();
    for tx in all {
        let _ = tx.send(true);
    }
}
