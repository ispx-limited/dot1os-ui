//! Diagnostics view: IPPing, TraceRoute, NSLookupDiagnostics, NeighboringWiFiDiagnostic,
//! and redacted in-memory VendorLogFile output.

use super::{
    ApiResponse, fetch_section, get_str, group_rows, map_operate_outcome, map_usp_error,
    parse_json_body,
};
use crate::sanitize::{MAX_LOG_CHARS, clean_log, clean_text, is_safe_host};
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::json;

#[derive(Serialize)]
struct LogFile {
    path: String,
    alias: String,
    name: String,
    max_size: String,
    persistent: bool,
    content: String,
}

pub fn run_ping(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let host = get_str(&payload, "host").unwrap_or("").trim();
    if !is_safe_host(host) {
        return ApiResponse::err(400, "invalid_host", "Enter a valid hostname or IP address.");
    }
    let count = payload
        .get("count")
        .and_then(|v| v.as_u64())
        .unwrap_or(4)
        .clamp(1, 10)
        .to_string();
    let timeout_ms = payload
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(2000)
        .clamp(500, 15000)
        .to_string();
    let block_size = payload
        .get("size")
        .and_then(|v| v.as_u64())
        .unwrap_or(56)
        .clamp(16, 1472)
        .to_string();
    let proto = match get_str(&payload, "protocol").unwrap_or("Any") {
        "IPv4" => "IPv4",
        "IPv6" => "IPv6",
        _ => "Any",
    };
    let args = [
        ("Host", host),
        ("NumberOfRepetitions", count.as_str()),
        ("Timeout", timeout_ms.as_str()),
        ("DataBlockSize", block_size.as_str()),
        ("ProtocolVersion", proto),
    ];
    match usp.operate("Device.IP.Diagnostics.IPPing()", &args) {
        Ok(outcome) => map_operate_outcome(outcome),
        Err(e) => map_usp_error(&e),
    }
}

pub fn run_traceroute(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let host = get_str(&payload, "host").unwrap_or("").trim();
    if !is_safe_host(host) {
        return ApiResponse::err(400, "invalid_host", "Enter a valid hostname or IP address.");
    }
    let max_hops = payload
        .get("max_hops")
        .and_then(|v| v.as_u64())
        .unwrap_or(15)
        .clamp(1, 30)
        .to_string();
    let timeout_ms = payload
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(2000)
        .clamp(500, 15000)
        .to_string();
    let proto = match get_str(&payload, "protocol").unwrap_or("Any") {
        "IPv4" => "IPv4",
        "IPv6" => "IPv6",
        _ => "Any",
    };
    let args = [
        ("Host", host),
        ("MaxHopCount", max_hops.as_str()),
        ("Timeout", timeout_ms.as_str()),
        ("ProtocolVersion", proto),
    ];
    match usp.operate("Device.IP.Diagnostics.TraceRoute()", &args) {
        Ok(outcome) => map_operate_outcome(outcome),
        Err(e) => map_usp_error(&e),
    }
}

pub fn run_nslookup(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let host = get_str(&payload, "host").unwrap_or("").trim();
    if !is_safe_host(host) {
        return ApiResponse::err(400, "invalid_host", "Enter a valid hostname or IP address.");
    }
    let server = get_str(&payload, "dns_server").unwrap_or("").trim();
    if !server.is_empty() && !is_safe_host(server) {
        return ApiResponse::err(400, "invalid_server", "Invalid DNS server address.");
    }
    let timeout_ms = payload
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(3000)
        .clamp(500, 15000)
        .to_string();
    let mut args = vec![
        ("HostName", host),
        ("Timeout", timeout_ms.as_str()),
        ("NumberOfRepetitions", "1"),
    ];
    if !server.is_empty() {
        args.push(("DNSServer", server));
    }
    match usp.operate("Device.DNS.Diagnostics.NSLookupDiagnostics()", &args) {
        Ok(outcome) => map_operate_outcome(outcome),
        Err(e) => map_usp_error(&e),
    }
}

pub fn run_neighbor_scan(usp: &UspBridge) -> ApiResponse {
    match usp.operate("Device.WiFi.NeighboringWiFiDiagnostic()", &[]) {
        Ok(outcome) => map_operate_outcome(outcome),
        Err(e) => map_usp_error(&e),
    }
}

pub fn get_logs(usp: &UspBridge) -> ApiResponse {
    // Use raw Get so log content is preserved with newlines up to MAX_LOG_CHARS.
    let logs = match usp.get(&[
        "Device.DeviceInfo.VendorLogFile.*.Alias",
        "Device.DeviceInfo.VendorLogFile.*.Name",
        "Device.DeviceInfo.VendorLogFile.*.MaximumSize",
        "Device.DeviceInfo.VendorLogFile.*.Persistent",
        "Device.DeviceInfo.VendorLogFile.*.X_ISPX-CO_Content",
    ]) {
        Ok(found) => {
            if !found.is_empty() && found.iter().all(|f| f.error.is_some()) {
                return ApiResponse::ok(json!({
                    "logs": fetch_section(usp, &["Device.DeviceInfo.VendorLogFile.*.Name"], |_| Vec::<LogFile>::new())
                }));
            }
            let mut by_inst: std::collections::BTreeMap<u32, LogFile> =
                std::collections::BTreeMap::new();
            for (path, val) in found.iter().flat_map(|f| f.params.iter()) {
                let Some(rest) = path.strip_prefix("Device.DeviceInfo.VendorLogFile.") else {
                    continue;
                };
                let Some((inst_s, field)) = rest.split_once('.') else {
                    continue;
                };
                let Ok(inst) = inst_s.parse::<u32>() else {
                    continue;
                };
                let entry = by_inst.entry(inst).or_insert_with(|| LogFile {
                    path: format!("Device.DeviceInfo.VendorLogFile.{inst}."),
                    alias: String::new(),
                    name: String::new(),
                    max_size: String::new(),
                    persistent: false,
                    content: String::new(),
                });
                match field {
                    "Alias" => entry.alias = clean_text(val, 64),
                    "Name" => entry.name = clean_text(val, 64),
                    "MaximumSize" => entry.max_size = clean_text(val, 32),
                    "Persistent" => entry.persistent = val == "true" || val == "1",
                    "X_ISPX-CO_Content" => entry.content = clean_log(val, MAX_LOG_CHARS),
                    _ => {}
                }
            }
            // Unused import guard for group_rows.
            let _ = group_rows as fn(&[_], &str) -> _;
            super::Section::Ok {
                data: by_inst.into_values().collect::<Vec<_>>(),
            }
        }
        Err(e) => return map_usp_error(&e),
    };
    ApiResponse::ok(json!({ "logs": logs }))
}
