//! Typed HTTP API handlers for each curated view and the read-only Data Model Explorer.

pub mod diagnostics;
pub mod explorer;
pub mod network;
pub mod overview;
pub mod topology;
pub mod wifi;

use crate::sanitize::{MAX_FIELD_CHARS, MAX_TABLE_ROWS, clean_text};
use crate::usp::{FoundPath, OperateOutcome, UspBridge, UspError};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Outcome of an API handler: HTTP status code and JSON body.
pub struct ApiResponse {
    pub status: u16,
    pub body: Value,
}

impl ApiResponse {
    pub fn ok(body: Value) -> Self {
        Self { status: 200, body }
    }

    pub fn created(body: Value) -> Self {
        Self { status: 201, body }
    }

    pub fn err(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: json!({ "error": code, "message": message.into() }),
        }
    }
}

/// Envelope for each subsection in a curated GET view.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Section<T: Serialize> {
    Ok { data: T },
    Denied { message: String },
    Unsupported { message: String },
    Error { message: String },
}

pub fn map_usp_error(err: &UspError) -> ApiResponse {
    match err {
        UspError::Usp { code: 7006, .. } => ApiResponse::err(
            403,
            "permission_denied",
            "Permission denied by gateway role.",
        ),
        UspError::Usp { code: 7026, .. } => {
            ApiResponse::err(404, "unsupported", "Path not supported by this gateway.")
        }
        UspError::Usp {
            code: 7003,
            message,
        } => {
            let msg = if message.to_ascii_lowercase().contains("rate") {
                "Gateway request rate limit reached. Try again shortly."
            } else {
                "Gateway response exceeded the 64 KiB limit."
            };
            ApiResponse::err(429, "limit_exceeded", msg)
        }
        UspError::Usp {
            code: 7005,
            message,
        } => {
            let msg = if message.to_ascii_lowercase().contains("flash")
                || message.to_ascii_lowercase().contains("budget")
            {
                "Daily flash write budget exceeded on gateway."
            } else {
                "Gateway resource limit exceeded."
            };
            ApiResponse::err(429, "budget_exceeded", msg)
        }
        UspError::NoSocket => ApiResponse::err(
            503,
            "broker_unavailable",
            "USP broker socket is not available in this container.",
        ),
        UspError::Timeout => {
            ApiResponse::err(504, "timeout", "Timed out waiting for gateway response.")
        }
        UspError::Io(_) => ApiResponse::err(
            503,
            "broker_io",
            "Lost connection to the gateway USP broker.",
        ),
        UspError::Usp { code, message } => ApiResponse::err(
            502,
            "usp_error",
            format!("USP error {code}: {}", clean_text(message, 128)),
        ),
        UspError::Malformed => {
            ApiResponse::err(502, "usp_malformed", "Received malformed USP message.")
        }
    }
}

pub fn map_operate_outcome(outcome: OperateOutcome) -> ApiResponse {
    match outcome {
        OperateOutcome::Completed { outputs } => {
            let mut map = serde_json::Map::new();
            for (k, v) in outputs {
                map.insert(clean_text(&k, 128), Value::String(clean_text(&v, 256)));
            }
            ApiResponse::ok(json!({ "status": "completed", "outputs": map }))
        }
        OperateOutcome::Failed { code, message } => ApiResponse::err(
            502,
            "command_failed",
            format!("Command failed ({code}): {}", clean_text(&message, 160)),
        ),
        OperateOutcome::Pending { request_path } => ApiResponse::ok(json!({
            "status": "pending",
            "request_path": clean_text(&request_path, 128),
            "message": "Command accepted by gateway. Completion notification has not arrived yet."
        })),
    }
}

/// Fetches a scoped batch of paths and classifies overall transport or per-path failures.
pub fn fetch_section<T: Serialize>(
    usp: &UspBridge,
    paths: &[&str],
    build: impl FnOnce(&[FoundPath]) -> T,
) -> Section<T> {
    let found = match usp.get(paths) {
        Ok(f) => f,
        Err(e) if e.is_permission_denied() => {
            return Section::Denied {
                message: "Permission denied by gateway role.".into(),
            };
        }
        Err(e) if e.is_unsupported() => {
            return Section::Unsupported {
                message: "Not supported by this gateway.".into(),
            };
        }
        Err(e) => {
            return Section::Error {
                message: clean_text(&e.to_string(), 160),
            };
        }
    };
    if !found.is_empty() && found.iter().all(|f| f.error.is_some()) {
        let first_code = found.iter().find_map(|f| f.error.as_ref().map(|(c, _)| *c));
        return match first_code {
            Some(7006) => Section::Denied {
                message: "Permission denied by gateway role.".into(),
            },
            Some(7026) => Section::Unsupported {
                message: "Not supported by this gateway.".into(),
            },
            Some(code) => Section::Error {
                message: format!("USP error {code}"),
            },
            None => Section::Error {
                message: "Unable to read data from gateway.".into(),
            },
        };
    }
    Section::Ok {
        data: build(&found),
    }
}

/// Returns the sanitized scalar value of an exact parameter path, if present.
pub fn scalar(found: &[FoundPath], path: &str) -> Option<String> {
    found
        .iter()
        .flat_map(|f| f.params.iter())
        .find(|(k, _)| k == path)
        .map(|(_, v)| clean_text(v, MAX_FIELD_CHARS))
}

/// Returns sanitized parameters grouped by table instance number (`<prefix><n>.<rel>`).
pub fn group_rows(found: &[FoundPath], table: &str) -> Vec<(u32, BTreeMap<String, String>)> {
    let mut map: BTreeMap<u32, BTreeMap<String, String>> = BTreeMap::new();
    for (path, value) in found.iter().flat_map(|f| f.params.iter()) {
        let Some(rest) = path.strip_prefix(table) else {
            continue;
        };
        let Some((inst_str, rel)) = rest.split_once('.') else {
            continue;
        };
        let Ok(inst) = inst_str.parse::<u32>() else {
            continue;
        };
        if !map.contains_key(&inst) && map.len() >= MAX_TABLE_ROWS {
            continue;
        }
        map.entry(inst)
            .or_default()
            .insert(rel.to_string(), clean_text(value, MAX_FIELD_CHARS));
    }
    map.into_iter().collect()
}

pub fn is_truthy(v: Option<&String>) -> bool {
    matches!(v.map(String::as_str), Some("true" | "1" | "yes"))
}

pub fn parse_json_body(body: &[u8]) -> Result<Value, ApiResponse> {
    serde_json::from_slice(body)
        .map_err(|_| ApiResponse::err(400, "invalid_json", "Invalid JSON request body."))
}

pub fn get_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key).and_then(Value::as_str)
}

/// Returns `true` for real Ethernet ports, excluding `NotPresent` slots and
/// non-Ethernet Wi-Fi/PCIe placeholder rows that some gateways expose.
pub fn is_physical_ethernet(name: &str, alias: &str, status: &str) -> bool {
    if status.eq_ignore_ascii_case("NotPresent") || name.trim().is_empty() {
        return false;
    }
    let name_low = name.trim().to_ascii_lowercase();
    let alias_low = alias.trim().to_ascii_lowercase();
    for s in [name_low.as_str(), alias_low.as_str()] {
        if s.contains(".wifi") || s.ends_with("wifi") || s.contains("0000:") {
            return false;
        }
    }
    true
}

/// Strips internal `cpe-` alias prefixes for subscriber-friendly port labels.
pub fn clean_port_label(alias: &str, name: &str) -> String {
    let trimmed = alias.trim();
    let stripped = if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("cpe-") {
        trimmed[4..].trim()
    } else {
        trimmed
    };
    if !stripped.is_empty() {
        stripped.to_string()
    } else {
        name.trim().to_string()
    }
}

/// Clears the IEEE 802 locally-administered bit (bit 1 of octet 0) so EasyMesh
/// AL-MACs correlate with host/DHCP MACs that share the same burned-in address.
pub fn normalize_mac_laa(mac: &str) -> String {
    let trimmed = mac.trim().to_ascii_lowercase();
    let Some((first, rest)) = trimmed.split_once(':') else {
        return trimmed;
    };
    let Ok(byte) = u8::from_str_radix(first, 16) else {
        return trimmed;
    };
    format!("{:02x}:{rest}", byte & !0x02)
}

/// Converts TR-181/IEEE 802.11 RCPI (`1..=220`) to approximate RSSI in dBm.
pub fn rcpi_to_dbm(rcpi_raw: &str) -> String {
    let Ok(rcpi) = rcpi_raw.trim().parse::<i32>() else {
        return String::new();
    };
    if (1..=220).contains(&rcpi) {
        ((rcpi / 2) - 110).to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_non_ethernet_wifi_and_not_present_ports() {
        assert!(!is_physical_ethernet(
            "wifi0",
            "cpe-18000000.wifi",
            "NotPresent"
        ));
        assert!(!is_physical_ethernet("eth9", "cpe-18000000.wifi", "Down"));
        assert!(!is_physical_ethernet("", "cpe-0000:01:00.0", "NotPresent"));
        assert!(!is_physical_ethernet("phy0", "cpe-0000:01:00.0", "Down"));
        assert!(is_physical_ethernet("lan1", "cpe-LAN 1", "Up"));
        assert!(is_physical_ethernet("wan", "cpe-WAN", "Down"));
        assert_eq!(clean_port_label("cpe-LAN 1", "lan1"), "LAN 1");
        assert_eq!(clean_port_label("cpe-WAN", "wan"), "WAN");
        assert_eq!(clean_port_label("cpe-", "lan2"), "lan2");
        assert_eq!(clean_port_label("", "lan3"), "lan3");
    }

    #[test]
    fn normalizes_laa_mac_and_converts_rcpi() {
        assert_eq!(normalize_mac_laa("3E:F7:5D:F1:87:30"), "3c:f7:5d:f1:87:30");
        assert_eq!(normalize_mac_laa("3c:f7:5d:f1:87:30"), "3c:f7:5d:f1:87:30");
        assert_eq!(rcpi_to_dbm("100"), "-60");
        assert_eq!(rcpi_to_dbm("0"), "");
        assert_eq!(rcpi_to_dbm("255"), "");
    }
}
