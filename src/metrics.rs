//! Bounded in-memory 15-minute interface throughput and error history.
//!
//! Zero flash writes: retains up to 16 interfaces and 90 samples each
//! (15 minutes at the default 10-second interval).

use crate::sanitize::clean_text;
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_INTERFACES: usize = 16;
pub const MAX_SAMPLES: usize = 90;
pub const WINDOW_SECS: u64 = 900;
#[cfg(debug_assertions)]
const SAMPLER_STACK_BYTES: usize = 256 * 1024;
#[cfg(not(debug_assertions))]
const SAMPLER_STACK_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MetricPoint {
    pub ts: u64,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub err_rx: u64,
    pub err_tx: u64,
}

#[derive(Debug, Clone)]
struct PrevCounters {
    ts: u64,
    at: Option<Instant>,
    rx_bytes: u64,
    tx_bytes: u64,
    err_rx: u64,
    err_tx: u64,
}

#[derive(Debug, Clone)]
struct InterfaceHistory {
    id: String,
    name: String,
    alias: String,
    kind: String,
    upstream: bool,
    status: String,
    prev: Option<PrevCounters>,
    points: VecDeque<MetricPoint>,
}

#[derive(Debug, Clone)]
pub struct RawInterfaceSample {
    pub id: String,
    pub name: String,
    pub alias: String,
    pub kind: String,
    pub upstream: bool,
    pub status: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub err_rx: u64,
    pub err_tx: u64,
}

#[derive(Default)]
struct MetricsState {
    interfaces: BTreeMap<String, InterfaceHistory>,
}

pub struct MetricsCollector {
    interval: Duration,
    inner: Mutex<MetricsState>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_u64(map: &BTreeMap<String, String>, key: &str) -> u64 {
    map.get(key)
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

impl MetricsCollector {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            inner: Mutex::new(MetricsState::default()),
        }
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Records a batch of raw interface counters at `ts_unix`.
    /// First observation establishes a baseline; subsequent observations compute rates.
    pub fn record(&self, ts_unix: u64, samples: Vec<RawInterfaceSample>) {
        self.record_at(ts_unix, None, samples);
    }

    fn record_at(&self, ts_unix: u64, now: Option<Instant>, samples: Vec<RawInterfaceSample>) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for s in samples {
            if !st.interfaces.contains_key(&s.id) && st.interfaces.len() >= MAX_INTERFACES {
                continue;
            }
            let entry = st
                .interfaces
                .entry(s.id.clone())
                .or_insert_with(|| InterfaceHistory {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    alias: s.alias.clone(),
                    kind: s.kind.clone(),
                    upstream: s.upstream,
                    status: s.status.clone(),
                    prev: None,
                    points: VecDeque::with_capacity(MAX_SAMPLES),
                });
            entry.name = s.name;
            entry.alias = s.alias;
            entry.kind = s.kind;
            entry.upstream = s.upstream;
            entry.status = s.status;

            if let Some(prev) = &entry.prev {
                // Treat counter resets/wraps safely as zero rather than spiking.
                let rx_delta = s.rx_bytes.saturating_sub(prev.rx_bytes);
                let tx_delta = s.tx_bytes.saturating_sub(prev.tx_bytes);
                let err_rx = s.err_rx.saturating_sub(prev.err_rx);
                let err_tx = s.err_tx.saturating_sub(prev.err_tx);
                let (rx_bps, tx_bps) = match (now, prev.at) {
                    (Some(t), Some(p)) => {
                        let dt_ms = (t.saturating_duration_since(p).as_millis() as u64).max(100);
                        (
                            (u128::from(rx_delta).saturating_mul(8_000) / u128::from(dt_ms)) as u64,
                            (u128::from(tx_delta).saturating_mul(8_000) / u128::from(dt_ms)) as u64,
                        )
                    }
                    _ => {
                        let dt = ts_unix.saturating_sub(prev.ts).max(1);
                        (
                            rx_delta.saturating_mul(8) / dt,
                            tx_delta.saturating_mul(8) / dt,
                        )
                    }
                };
                let pt = MetricPoint {
                    ts: ts_unix,
                    rx_bps,
                    tx_bps,
                    err_rx,
                    err_tx,
                };
                if entry.points.len() >= MAX_SAMPLES {
                    entry.points.pop_front();
                }
                entry.points.push_back(pt);
            }

            entry.prev = Some(PrevCounters {
                ts: ts_unix,
                at: now,
                rx_bytes: s.rx_bytes,
                tx_bytes: s.tx_bytes,
                err_rx: s.err_rx,
                err_tx: s.err_tx,
            });
        }
    }

    pub fn sample_once(&self, usp: &UspBridge) {
        let mut samples = Vec::new();
        if let Ok(found) = usp.get_uncached(&[
            "Device.Ethernet.Interface.*.Name",
            "Device.Ethernet.Interface.*.Alias",
            "Device.Ethernet.Interface.*.Status",
            "Device.Ethernet.Interface.*.Stats.BytesReceived",
            "Device.Ethernet.Interface.*.Stats.BytesSent",
            "Device.Ethernet.Interface.*.Stats.ErrorsReceived",
            "Device.Ethernet.Interface.*.Stats.ErrorsSent",
        ]) {
            for (i, r) in crate::api::group_rows(&found, "Device.Ethernet.Interface.") {
                let name = r
                    .get("Name")
                    .map(|s| clean_text(s, 32))
                    .unwrap_or_else(|| format!("eth{i}"));
                let alias = r
                    .get("Alias")
                    .map(|s| clean_text(s, 32))
                    .unwrap_or_default();
                let is_wan = alias.to_ascii_lowercase().contains("wan")
                    || name.to_ascii_lowercase().contains("wan");
                samples.push(RawInterfaceSample {
                    id: format!("eth-{i}"),
                    name,
                    alias,
                    kind: "ethernet".into(),
                    upstream: is_wan,
                    status: r
                        .get("Status")
                        .map(|s| clean_text(s, 32))
                        .unwrap_or_default(),
                    rx_bytes: parse_u64(&r, "Stats.BytesReceived"),
                    tx_bytes: parse_u64(&r, "Stats.BytesSent"),
                    err_rx: parse_u64(&r, "Stats.ErrorsReceived"),
                    err_tx: parse_u64(&r, "Stats.ErrorsSent"),
                });
            }
        }

        if let Ok(wifi_found) = usp.get_uncached(&[
            "Device.WiFi.SSID.*.Name",
            "Device.WiFi.SSID.*.Alias",
            "Device.WiFi.SSID.*.SSID",
            "Device.WiFi.SSID.*.Status",
            "Device.WiFi.SSID.*.Upstream",
            "Device.WiFi.SSID.*.Stats.BytesReceived",
            "Device.WiFi.SSID.*.Stats.BytesSent",
            "Device.WiFi.SSID.*.Stats.ErrorsReceived",
            "Device.WiFi.SSID.*.Stats.ErrorsSent",
        ]) {
            for (i, r) in crate::api::group_rows(&wifi_found, "Device.WiFi.SSID.") {
                let status = r
                    .get("Status")
                    .map(|s| clean_text(s, 32))
                    .unwrap_or_default();
                if !status.eq_ignore_ascii_case("Up") {
                    continue;
                }
                let name = r
                    .get("Name")
                    .map(|s| clean_text(s, 32))
                    .unwrap_or_else(|| format!("wifi{i}"));
                let upstream = r
                    .get("Upstream")
                    .map(|v| v == "true" || v == "1")
                    .unwrap_or(false);
                let alias = if upstream {
                    "Backhaul".into()
                } else {
                    r.get("SSID")
                        .filter(|s| !s.is_empty())
                        .or_else(|| r.get("Alias"))
                        .map(|s| clean_text(s, 32))
                        .unwrap_or_default()
                };
                samples.push(RawInterfaceSample {
                    id: format!("wifi-{i}"),
                    name,
                    alias,
                    kind: if upstream { "backhaul" } else { "wifi" }.into(),
                    upstream,
                    status,
                    rx_bytes: parse_u64(&r, "Stats.BytesReceived"),
                    tx_bytes: parse_u64(&r, "Stats.BytesSent"),
                    err_rx: parse_u64(&r, "Stats.ErrorsReceived"),
                    err_tx: parse_u64(&r, "Stats.ErrorsSent"),
                });
            }
        }

        if !samples.is_empty() {
            self.record_at(unix_now(), Some(Instant::now()), samples);
        }
    }

    pub fn start_background(collector: Arc<Self>, usp: Arc<UspBridge>) {
        let _ = thread::Builder::new()
            .name("metrics".into())
            .stack_size(SAMPLER_STACK_BYTES)
            .spawn(move || {
                loop {
                    collector.sample_once(&usp);
                    thread::sleep(collector.interval);
                }
            });
    }

    /// Returns current `(rx_bps, tx_bps)` for the active uplink (WAN Ethernet first, then wireless backhaul).
    pub fn wan_rates(&self) -> Option<(String, u64, u64)> {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let is_up = |h: &&InterfaceHistory| h.status.eq_ignore_ascii_case("Up");
        let picked = st
            .interfaces
            .values()
            .find(|i| {
                is_up(i)
                    && i.kind == "ethernet"
                    && (i.alias.to_ascii_lowercase().contains("wan")
                        || i.name.to_ascii_lowercase().contains("wan"))
            })
            .or_else(|| st.interfaces.values().find(|i| is_up(i) && i.upstream))
            .or_else(|| {
                st.interfaces
                    .values()
                    .find(|i| is_up(i) && i.kind == "ethernet")
            })
            .or_else(|| st.interfaces.values().find(is_up))
            .or_else(|| st.interfaces.values().next())?;
        let last = picked.points.back()?;
        Some((picked.name.clone(), last.rx_bps, last.tx_bps))
    }

    pub fn snapshot(&self) -> Value {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut max_samples = 0usize;
        let interfaces: Vec<Value> = st
            .interfaces
            .values()
            .map(|h| {
                max_samples = max_samples.max(h.points.len());
                let (cur_rx, cur_tx) = h
                    .points
                    .back()
                    .map(|p| (p.rx_bps, p.tx_bps))
                    .unwrap_or((0, 0));
                let peak_rx = h.points.iter().map(|p| p.rx_bps).max().unwrap_or(0);
                let peak_tx = h.points.iter().map(|p| p.tx_bps).max().unwrap_or(0);
                let total_err_rx: u64 = h.points.iter().map(|p| p.err_rx).sum();
                let total_err_tx: u64 = h.points.iter().map(|p| p.err_tx).sum();
                let total_rx_bytes = h.prev.as_ref().map(|p| p.rx_bytes).unwrap_or(0);
                let total_tx_bytes = h.prev.as_ref().map(|p| p.tx_bytes).unwrap_or(0);
                json!({
                    "id": h.id,
                    "name": h.name,
                    "alias": h.alias,
                    "kind": h.kind,
                    "upstream": h.upstream,
                    "status": h.status,
                    "current_rx_bps": cur_rx,
                    "current_tx_bps": cur_tx,
                    "peak_rx_bps": peak_rx,
                    "peak_tx_bps": peak_tx,
                    "total_errors_15m": total_err_rx.saturating_add(total_err_tx),
                    "total_err_rx_15m": total_err_rx,
                    "total_err_tx_15m": total_err_tx,
                    "total_rx_bytes": total_rx_bytes,
                    "total_tx_bytes": total_tx_bytes,
                    "points": h.points,
                })
            })
            .collect();
        json!({
            "interval_secs": self.interval.as_secs(),
            "window_secs": WINDOW_SECS,
            "sample_count": max_samples,
            "interfaces": interfaces,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(rx: u64, tx: u64, er: u64, et: u64) -> Vec<RawInterfaceSample> {
        vec![RawInterfaceSample {
            id: "eth-1".into(),
            name: "eth0".into(),
            alias: "wan".into(),
            kind: "ethernet".into(),
            upstream: true,
            status: "Up".into(),
            rx_bytes: rx,
            tx_bytes: tx,
            err_rx: er,
            err_tx: et,
        }]
    }

    #[test]
    fn wan_rates_prefers_up_backhaul_when_ethernet_down() {
        let c = MetricsCollector::new(Duration::from_secs(10));
        let mk = |t: u64, bsta_rx: u64, bsta_tx: u64| {
            vec![
                RawInterfaceSample {
                    id: "eth-2".into(),
                    name: "wan".into(),
                    alias: "cpe-WAN".into(),
                    kind: "ethernet".into(),
                    upstream: true,
                    status: "Down".into(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    err_rx: 0,
                    err_tx: 0,
                },
                RawInterfaceSample {
                    id: "wifi-6".into(),
                    name: "bsta1".into(),
                    alias: "Backhaul".into(),
                    kind: "backhaul".into(),
                    upstream: true,
                    status: "Up".into(),
                    rx_bytes: bsta_rx,
                    tx_bytes: bsta_tx,
                    err_rx: 0,
                    err_tx: 0,
                },
            ]
            .into_iter()
            .map(|s| (t, s))
            .collect::<Vec<_>>()
        };
        let b1 = mk(100, 1000, 2000).into_iter().map(|(_, s)| s).collect();
        c.record(100, b1);
        let b2 = mk(110, 13500, 7000).into_iter().map(|(_, s)| s).collect();
        c.record(110, b2);
        let (name, rx, tx) = c.wan_rates().expect("backhaul rates");
        assert_eq!(name, "bsta1");
        assert_eq!(rx, 10000);
        assert_eq!(tx, 4000);
    }

    #[test]
    fn computes_rates_handles_wraps_and_bounds_ring() {
        let c = MetricsCollector::new(Duration::from_secs(10));
        c.record(100, sample(1000, 500, 1, 0));
        assert_eq!(c.snapshot()["sample_count"], 0);

        c.record(110, sample(13500, 3000, 3, 1));
        let snap = c.snapshot();
        let pt = &snap["interfaces"][0]["points"][0];
        // (13500 - 1000) * 8 / 10 = 10000 bps
        assert_eq!(pt["rx_bps"], 10000);
        // (3000 - 500) * 8 / 10 = 2000 bps
        assert_eq!(pt["tx_bps"], 2000);
        assert_eq!(pt["err_rx"], 2);
        assert_eq!(pt["err_tx"], 1);

        // Counter reset must report 0 instead of underflowing or spiking.
        c.record(120, sample(200, 100, 0, 0));
        let snap = c.snapshot();
        let pt2 = &snap["interfaces"][0]["points"][1];
        assert_eq!(pt2["rx_bps"], 0);
        assert_eq!(pt2["tx_bps"], 0);
        assert_eq!(pt2["err_rx"], 0);
        assert_eq!(pt2["err_tx"], 0);

        // Ring buffer caps at MAX_SAMPLES.
        for i in 1..=120u64 {
            c.record(120 + i * 10, sample(200 + i * 1000, 100 + i * 500, 0, 0));
        }
        let snap = c.snapshot();
        assert_eq!(snap["sample_count"], MAX_SAMPLES);
    }
}
