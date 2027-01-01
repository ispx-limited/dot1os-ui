//! Wi-Fi and EasyMesh view: radios, SSIDs, AccessPoints, stations, and DataElements topology.

use super::{
    ApiResponse, fetch_section, get_str, group_rows, is_truthy, map_usp_error, normalize_mac_laa,
    parse_json_body, rcpi_to_dbm,
};
use crate::sanitize::{clean_text, is_row_path};
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::json;

const ALLOWED_SECURITY_MODES: [&str; 3] =
    ["WPA2-Personal", "WPA3-Personal", "WPA3-Personal-Transition"];

#[derive(Serialize)]
struct RadioInfo {
    path: String,
    name: String,
    alias: String,
    enable: bool,
    status: String,
    band: String,
    channel: String,
    auto_channel: bool,
    bandwidth: String,
    current_bandwidth: String,
    possible_channels: String,
    supported_bandwidths: String,
    standards: String,
}

#[derive(Serialize)]
struct SsidInfo {
    path: String,
    alias: String,
    ssid: String,
    bssid: String,
    enable: bool,
    status: String,
    lower_layers: String,
    ap_path: String,
    ap_enable: bool,
    broadcast: bool,
    isolation: bool,
    security_mode: String,
    modes_supported: String,
    station_count: usize,
}

#[derive(Serialize)]
struct StationInfo {
    ap_path: String,
    ssid: String,
    mac: String,
    active: bool,
    signal_dbm: String,
    downlink_rate: String,
    uplink_rate: String,
}

#[derive(Serialize)]
struct MeshStats {
    btm_attempts: String,
    btm_successes: String,
    btm_failures: String,
    blacklist_attempts: String,
    blacklist_successes: String,
    blacklist_failures: String,
}

#[derive(Serialize)]
struct MeshNode {
    id: String,
    ip_address: String,
    hostname: String,
    manufacturer: String,
    model: String,
    serial: String,
    software_version: String,
    uptime_secs: String,
    join_state: String,
    mesh_state: String,
    backhaul_alid: String,
    backhaul_mac: String,
    backhaul_media: String,
    backhaul_phy_mbps: String,
    backhaul_bytes_sent: String,
    backhaul_bytes_recv: String,
    backhaul_packets_sent: String,
    backhaul_packets_recv: String,
    backhaul_signal_rcpi: String,
    backhaul_signal_dbm: String,
    radios: Vec<MeshRadio>,
}

#[derive(Serialize)]
struct EndPointInfo {
    path: String,
    alias: String,
    status: String,
    ssid_ref: String,
    signal_dbm: String,
    downlink_rate: String,
    uplink_rate: String,
    retransmissions: String,
}

#[derive(Serialize)]
struct MeshRadio {
    id: String,
    steering_policy: String,
    rcpi_threshold: String,
    bsses: Vec<MeshBss>,
}

#[derive(Serialize)]
struct MeshBss {
    bssid: String,
    ssid: String,
    sta_count: String,
}

#[derive(Serialize)]
struct MeshTopology {
    role: String,
    controller_id: String,
    colocated_agent_id: String,
    stats: MeshStats,
    endpoints: Vec<EndPointInfo>,
    devices: Vec<MeshNode>,
}

pub fn get_wifi(usp: &UspBridge) -> ApiResponse {
    let radios = fetch_section(
        usp,
        &[
            "Device.WiFi.Radio.*.Name",
            "Device.WiFi.Radio.*.Alias",
            "Device.WiFi.Radio.*.Enable",
            "Device.WiFi.Radio.*.Status",
            "Device.WiFi.Radio.*.OperatingFrequencyBand",
            "Device.WiFi.Radio.*.Channel",
            "Device.WiFi.Radio.*.AutoChannelEnable",
            "Device.WiFi.Radio.*.OperatingChannelBandwidth",
            "Device.WiFi.Radio.*.CurrentOperatingChannelBandwidth",
            "Device.WiFi.Radio.*.PossibleChannels",
            "Device.WiFi.Radio.*.SupportedOperatingChannelBandwidths",
            "Device.WiFi.Radio.*.OperatingStandards",
        ],
        |f| {
            group_rows(f, "Device.WiFi.Radio.")
                .into_iter()
                .map(|(i, r)| RadioInfo {
                    path: format!("Device.WiFi.Radio.{i}."),
                    name: r.get("Name").cloned().unwrap_or_default(),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    enable: is_truthy(r.get("Enable")),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    band: r.get("OperatingFrequencyBand").cloned().unwrap_or_default(),
                    channel: r.get("Channel").cloned().unwrap_or_default(),
                    auto_channel: is_truthy(r.get("AutoChannelEnable")),
                    bandwidth: r
                        .get("OperatingChannelBandwidth")
                        .cloned()
                        .unwrap_or_default(),
                    current_bandwidth: r
                        .get("CurrentOperatingChannelBandwidth")
                        .cloned()
                        .unwrap_or_default(),
                    possible_channels: r.get("PossibleChannels").cloned().unwrap_or_default(),
                    supported_bandwidths: r
                        .get("SupportedOperatingChannelBandwidths")
                        .cloned()
                        .unwrap_or_default(),
                    standards: r.get("OperatingStandards").cloned().unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        },
    );

    let mut stations: Vec<StationInfo> = Vec::new();
    let networks = fetch_section(
        usp,
        &[
            "Device.WiFi.SSID.*.Alias",
            "Device.WiFi.SSID.*.SSID",
            "Device.WiFi.SSID.*.BSSID",
            "Device.WiFi.SSID.*.Enable",
            "Device.WiFi.SSID.*.Status",
            "Device.WiFi.SSID.*.LowerLayers",
            "Device.WiFi.AccessPoint.*.Enable",
            "Device.WiFi.AccessPoint.*.SSIDReference",
            "Device.WiFi.AccessPoint.*.SSIDAdvertisementEnabled",
            "Device.WiFi.AccessPoint.*.IsolationEnable",
            "Device.WiFi.AccessPoint.*.Security.ModeEnabled",
            "Device.WiFi.AccessPoint.*.Security.ModesSupported",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.MACAddress",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.Active",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.SignalStrength",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.LastDataDownlinkRate",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.LastDataUplinkRate",
        ],
        |f| {
            let ssid_rows = group_rows(f, "Device.WiFi.SSID.");
            let ap_rows = group_rows(f, "Device.WiFi.AccessPoint.");
            let mut list = Vec::new();

            for (si, sr) in &ssid_rows {
                let ssid_path = format!("Device.WiFi.SSID.{si}.");
                let ssid_trimmed = ssid_path.trim_end_matches('.');
                let ssid_name = sr.get("SSID").cloned().unwrap_or_default();
                let mut matched_ap = None;
                for (ai, ar) in &ap_rows {
                    let aref = ar
                        .get("SSIDReference")
                        .map(|s| s.trim_end_matches('.'))
                        .unwrap_or("");
                    if aref == ssid_trimmed {
                        matched_ap = Some((*ai, ar));
                        break;
                    }
                }
                let mut st_count = 0usize;
                let (ap_path, ap_enable, broadcast, isolation, sec_mode, modes_sup) =
                    if let Some((ai, ar)) = matched_ap {
                        let ap_p = format!("Device.WiFi.AccessPoint.{ai}.");
                        let mut by_sta: std::collections::BTreeMap<String, StationInfo> =
                            std::collections::BTreeMap::new();
                        for (k, v) in ar {
                            if let Some(rest) = k.strip_prefix("AssociatedDevice.")
                                && let Some((idx, field)) = rest.split_once('.')
                            {
                                let entry =
                                    by_sta
                                        .entry(idx.to_string())
                                        .or_insert_with(|| StationInfo {
                                            ap_path: ap_p.clone(),
                                            ssid: ssid_name.clone(),
                                            mac: String::new(),
                                            active: false,
                                            signal_dbm: String::new(),
                                            downlink_rate: String::new(),
                                            uplink_rate: String::new(),
                                        });
                                match field {
                                    "MACAddress" => entry.mac = v.clone(),
                                    "Active" => entry.active = v == "true" || v == "1",
                                    "SignalStrength" => entry.signal_dbm = v.clone(),
                                    "LastDataDownlinkRate" => entry.downlink_rate = v.clone(),
                                    "LastDataUplinkRate" => entry.uplink_rate = v.clone(),
                                    _ => {}
                                }
                            }
                        }
                        st_count = by_sta.len();
                        stations.extend(by_sta.into_values());
                        (
                            ap_p,
                            is_truthy(ar.get("Enable")),
                            is_truthy(ar.get("SSIDAdvertisementEnabled")),
                            is_truthy(ar.get("IsolationEnable")),
                            ar.get("Security.ModeEnabled").cloned().unwrap_or_default(),
                            ar.get("Security.ModesSupported")
                                .cloned()
                                .unwrap_or_default(),
                        )
                    } else {
                        (
                            String::new(),
                            false,
                            false,
                            false,
                            String::new(),
                            String::new(),
                        )
                    };
                list.push(SsidInfo {
                    path: ssid_path,
                    alias: sr.get("Alias").cloned().unwrap_or_default(),
                    ssid: ssid_name,
                    bssid: sr.get("BSSID").cloned().unwrap_or_default(),
                    enable: is_truthy(sr.get("Enable")),
                    status: sr.get("Status").cloned().unwrap_or_default(),
                    lower_layers: sr.get("LowerLayers").cloned().unwrap_or_default(),
                    ap_path,
                    ap_enable,
                    broadcast,
                    isolation,
                    security_mode: sec_mode,
                    modes_supported: modes_sup,
                    station_count: st_count,
                });
            }
            list
        },
    );

    let endpoints: Vec<EndPointInfo> = usp
        .get(&[
            "Device.WiFi.EndPoint.*.Alias",
            "Device.WiFi.EndPoint.*.ConnectionStatus",
            "Device.WiFi.EndPoint.*.SSIDReference",
            "Device.WiFi.EndPoint.*.Stats.SignalStrength",
            "Device.WiFi.EndPoint.*.Stats.LastDataDownlinkRate",
            "Device.WiFi.EndPoint.*.Stats.LastDataUplinkRate",
            "Device.WiFi.EndPoint.*.Stats.Retransmissions",
        ])
        .map(|f| {
            group_rows(&f, "Device.WiFi.EndPoint.")
                .into_iter()
                .map(|(i, r)| EndPointInfo {
                    path: format!("Device.WiFi.EndPoint.{i}."),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    status: r.get("ConnectionStatus").cloned().unwrap_or_default(),
                    ssid_ref: r.get("SSIDReference").cloned().unwrap_or_default(),
                    signal_dbm: r.get("Stats.SignalStrength").cloned().unwrap_or_default(),
                    downlink_rate: r
                        .get("Stats.LastDataDownlinkRate")
                        .cloned()
                        .unwrap_or_default(),
                    uplink_rate: r
                        .get("Stats.LastDataUplinkRate")
                        .cloned()
                        .unwrap_or_default(),
                    retransmissions: r.get("Stats.Retransmissions").cloned().unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();

    let mesh_meta = usp
        .get(&[
            "Device.WiFi.DataElements.Network.X_ISPX-CO_Role",
            "Device.WiFi.DataElements.Network.ControllerID",
            "Device.WiFi.DataElements.Network.ColocatedAgentID",
            "Device.WiFi.DataElements.Network.Device.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Manufacturer",
            "Device.WiFi.DataElements.Network.Device.*.ManufacturerModel",
            "Device.WiFi.DataElements.Network.Device.*.SerialNumber",
            "Device.WiFi.DataElements.Network.Device.*.SoftwareVersion",
            "Device.WiFi.DataElements.Network.Device.*.X_ISPX-CO_UpTime",
            "Device.WiFi.DataElements.Network.Device.*.X_ISPX-CO_JoinState",
            "Device.WiFi.DataElements.Network.Device.*.X_ISPX-CO_MeshState",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulALID",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulMACAddress",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulMediaType",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulPHYRate",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.BytesSent",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.BytesReceived",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.PacketsSent",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.PacketsReceived",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.SignalStrength",
        ])
        .unwrap_or_default();
    let meta_rows: std::collections::BTreeMap<u32, std::collections::BTreeMap<String, String>> =
        group_rows(&mesh_meta, "Device.WiFi.DataElements.Network.Device.")
            .into_iter()
            .collect();

    // Index known host/DHCP IPs by LAA-normalized MAC to correlate remote mesh extenders.
    let mut host_by_norm_mac: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::new();
    if let Ok(hosts_found) = usp.get(&[
        "Device.Hosts.Host.*.HostName",
        "Device.Hosts.Host.*.IPAddress",
        "Device.Hosts.Host.*.PhysAddress",
    ]) {
        for (_, hr) in group_rows(&hosts_found, "Device.Hosts.Host.") {
            if let Some(mac) = hr.get("PhysAddress")
                && !mac.is_empty()
            {
                let ip = hr.get("IPAddress").cloned().unwrap_or_default();
                let hn = hr.get("HostName").cloned().unwrap_or_default();
                host_by_norm_mac.insert(normalize_mac_laa(mac), (ip, hn));
            }
        }
    }
    if let Ok(dhcp_found) = usp.get(&[
        "Device.DHCPv4.Server.Pool.*.Client.*.Chaddr",
        "Device.DHCPv4.Server.Pool.*.Client.*.IPv4Address.*.IPAddress",
    ]) {
        for (_, pr) in group_rows(&dhcp_found, "Device.DHCPv4.Server.Pool.") {
            let mut leases: std::collections::BTreeMap<String, (String, String)> =
                std::collections::BTreeMap::new();
            for (k, v) in &pr {
                if let Some(rest) = k.strip_prefix("Client.")
                    && let Some((cidx, sub)) = rest.split_once('.')
                {
                    let e = leases.entry(cidx.to_string()).or_default();
                    if sub == "Chaddr" {
                        e.0 = v.clone();
                    } else if sub.ends_with(".IPAddress") && e.1.is_empty() {
                        e.1 = v.clone();
                    }
                }
            }
            for (_, (mac, ip)) in leases {
                if !mac.is_empty() {
                    host_by_norm_mac
                        .entry(normalize_mac_laa(&mac))
                        .or_insert_with(|| (ip, String::new()));
                }
            }
        }
    }

    let mesh = fetch_section(
        usp,
        &[
            "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMAttempts",
            "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMSuccesses",
            "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMFailures",
            "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistAttempts",
            "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistSuccesses",
            "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistFailures",
            "Device.WiFi.DataElements.Network.Device.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.SteeringPolicy",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.RCPISteeringThreshold",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.BSSID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.SSID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.STANumberOfEntries",
        ],
        |f| {
            let stats = MeshStats {
                btm_attempts: super::scalar(
                    f,
                    "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMAttempts",
                )
                .unwrap_or_default(),
                btm_successes: super::scalar(
                    f,
                    "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMSuccesses",
                )
                .unwrap_or_default(),
                btm_failures: super::scalar(
                    f,
                    "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMFailures",
                )
                .unwrap_or_default(),
                blacklist_attempts: super::scalar(
                    f,
                    "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistAttempts",
                )
                .unwrap_or_default(),
                blacklist_successes: super::scalar(
                    f,
                    "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistSuccesses",
                )
                .unwrap_or_default(),
                blacklist_failures: super::scalar(
                    f,
                    "Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistFailures",
                )
                .unwrap_or_default(),
            };
            let devices = group_rows(f, "Device.WiFi.DataElements.Network.Device.")
                .into_iter()
                .map(|(didx, dev)| {
                    let id = dev.get("ID").cloned().unwrap_or_default();
                    let meta = meta_rows.get(&didx);
                    let mget = |k: &str| meta.and_then(|m| m.get(k)).cloned().unwrap_or_default();
                    let mut radios_map: std::collections::BTreeMap<String, MeshRadio> =
                        std::collections::BTreeMap::new();
                    let mut bss_map: std::collections::BTreeMap<(String, String), MeshBss> =
                        std::collections::BTreeMap::new();
                    for (k, v) in &dev {
                        if let Some(rest) = k.strip_prefix("Radio.")
                            && let Some((ridx, sub)) = rest.split_once('.')
                        {
                            let r =
                                radios_map
                                    .entry(ridx.to_string())
                                    .or_insert_with(|| MeshRadio {
                                        id: String::new(),
                                        steering_policy: String::new(),
                                        rcpi_threshold: String::new(),
                                        bsses: Vec::new(),
                                    });
                            match sub {
                                "ID" => r.id = v.clone(),
                                "SteeringPolicy" => r.steering_policy = v.clone(),
                                "RCPISteeringThreshold" => r.rcpi_threshold = v.clone(),
                                _ if sub.starts_with("BSS.") => {
                                    if let Some(brest) = sub.strip_prefix("BSS.")
                                        && let Some((bidx, bfield)) = brest.split_once('.')
                                    {
                                        let b = bss_map
                                            .entry((ridx.to_string(), bidx.to_string()))
                                            .or_insert_with(|| MeshBss {
                                                bssid: String::new(),
                                                ssid: String::new(),
                                                sta_count: String::new(),
                                            });
                                        match bfield {
                                            "BSSID" => b.bssid = v.clone(),
                                            "SSID" => b.ssid = v.clone(),
                                            "STANumberOfEntries" => b.sta_count = v.clone(),
                                            _ => {}
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    for ((ridx, _), bss) in bss_map {
                        if let Some(r) = radios_map.get_mut(&ridx) {
                            r.bsses.push(bss);
                        }
                    }
                    let radios: Vec<MeshRadio> = radios_map
                        .into_values()
                        .filter(|r| !(r.id.starts_with("cpe-cpe-") && r.bsses.is_empty()))
                        .collect();
                    let bmac = mget("BackhaulMACAddress");
                    let (ip_address, hostname) = host_by_norm_mac
                        .get(&normalize_mac_laa(&id))
                        .or_else(|| {
                            if bmac.is_empty() {
                                None
                            } else {
                                host_by_norm_mac.get(&normalize_mac_laa(&bmac))
                            }
                        })
                        .cloned()
                        .unwrap_or_default();
                    let rcpi = mget("MultiAPDevice.Backhaul.Stats.SignalStrength");
                    MeshNode {
                        id,
                        ip_address,
                        hostname,
                        manufacturer: mget("Manufacturer"),
                        model: mget("ManufacturerModel"),
                        serial: mget("SerialNumber"),
                        software_version: mget("SoftwareVersion"),
                        uptime_secs: mget("X_ISPX-CO_UpTime"),
                        join_state: mget("X_ISPX-CO_JoinState"),
                        mesh_state: mget("X_ISPX-CO_MeshState"),
                        backhaul_alid: mget("BackhaulALID"),
                        backhaul_mac: bmac,
                        backhaul_media: mget("BackhaulMediaType"),
                        backhaul_phy_mbps: mget("BackhaulPHYRate"),
                        backhaul_bytes_sent: mget("MultiAPDevice.Backhaul.Stats.BytesSent"),
                        backhaul_bytes_recv: mget("MultiAPDevice.Backhaul.Stats.BytesReceived"),
                        backhaul_packets_sent: mget("MultiAPDevice.Backhaul.Stats.PacketsSent"),
                        backhaul_packets_recv: mget("MultiAPDevice.Backhaul.Stats.PacketsReceived"),
                        backhaul_signal_dbm: rcpi_to_dbm(&rcpi),
                        backhaul_signal_rcpi: rcpi,
                        radios,
                    }
                })
                .collect();
            MeshTopology {
                role: super::scalar(
                    &mesh_meta,
                    "Device.WiFi.DataElements.Network.X_ISPX-CO_Role",
                )
                .unwrap_or_default(),
                controller_id: super::scalar(
                    &mesh_meta,
                    "Device.WiFi.DataElements.Network.ControllerID",
                )
                .unwrap_or_default(),
                colocated_agent_id: super::scalar(
                    &mesh_meta,
                    "Device.WiFi.DataElements.Network.ColocatedAgentID",
                )
                .unwrap_or_default(),
                stats,
                endpoints,
                devices,
            }
        },
    );

    ApiResponse::ok(json!({
        "radios": radios,
        "networks": networks,
        "stations": stations,
        "mesh": mesh,
    }))
}

pub fn update_radio(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(path) = get_str(&payload, "path") else {
        return ApiResponse::err(400, "missing_field", "path is required.");
    };
    if !is_row_path(path, "Device.WiFi.Radio.") {
        return ApiResponse::err(400, "invalid_path", "Invalid Radio path.");
    }
    let mut params: Vec<(&str, String)> = Vec::new();
    if let Some(enable) = payload.get("enable").and_then(|v| v.as_bool()) {
        params.push(("Enable", enable.to_string()));
    }
    if let Some(auto_ch) = payload.get("auto_channel").and_then(|v| v.as_bool()) {
        params.push(("AutoChannelEnable", auto_ch.to_string()));
    }
    if let Some(ch) = payload.get("channel").and_then(|v| v.as_u64()) {
        if ch > 255 {
            return ApiResponse::err(400, "invalid_channel", "channel must be 0 to 255.");
        }
        params.push(("Channel", ch.to_string()));
    }
    if let Some(bw) = get_str(&payload, "bandwidth") {
        let bw = clean_text(bw, 16);
        if !bw.is_empty() {
            params.push(("OperatingChannelBandwidth", bw));
        }
    }
    if params.is_empty() {
        return ApiResponse::err(400, "empty_update", "No radio fields provided.");
    }
    let refs: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match usp.set(&[(path, &refs)]) {
        Ok(()) => ApiResponse::ok(json!({ "updated": path })),
        Err(e) => map_usp_error(&e),
    }
}

/// Atomically updates SSID, AccessPoint, and Security settings in one USP Set message.
pub fn update_network(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(ssid_path) = get_str(&payload, "ssid_path") else {
        return ApiResponse::err(400, "missing_field", "ssid_path is required.");
    };
    if !is_row_path(ssid_path, "Device.WiFi.SSID.") {
        return ApiResponse::err(400, "invalid_path", "Invalid SSID path.");
    }
    let mut ssid_params: Vec<(&str, String)> = Vec::new();
    let mut ap_params: Vec<(&str, String)> = Vec::new();
    let mut sec_params: Vec<(&str, String)> = Vec::new();

    if let Some(ssid_raw) = get_str(&payload, "ssid") {
        let ssid = clean_text(ssid_raw, 32);
        if ssid.is_empty() {
            return ApiResponse::err(400, "invalid_ssid", "SSID cannot be empty.");
        }
        ssid_params.push(("SSID", ssid));
    }
    if let Some(enable) = payload.get("enable").and_then(|v| v.as_bool()) {
        ssid_params.push(("Enable", enable.to_string()));
        ap_params.push(("Enable", enable.to_string()));
    }
    if let Some(broadcast) = payload.get("broadcast").and_then(|v| v.as_bool()) {
        ap_params.push(("SSIDAdvertisementEnabled", broadcast.to_string()));
    }
    if let Some(isolation) = payload.get("isolation").and_then(|v| v.as_bool()) {
        ap_params.push(("IsolationEnable", isolation.to_string()));
    }
    if let Some(mode) = get_str(&payload, "security_mode") {
        if !ALLOWED_SECURITY_MODES.contains(&mode) {
            return ApiResponse::err(400, "invalid_security", "Unsupported security mode.");
        }
        sec_params.push(("ModeEnabled", mode.to_string()));
    }
    if let Some(pass) = get_str(&payload, "passphrase")
        && !pass.is_empty()
    {
        if pass.len() < 8 || pass.len() > 63 || !pass.is_ascii() {
            return ApiResponse::err(
                400,
                "invalid_passphrase",
                "Passphrase must be 8 to 63 ASCII characters.",
            );
        }
        sec_params.push(("KeyPassphrase", pass.to_string()));
        sec_params.push(("SAEPassphrase", pass.to_string()));
    }

    let ap_path = get_str(&payload, "ap_path").unwrap_or("");
    if (!ap_params.is_empty() || !sec_params.is_empty())
        && !is_row_path(ap_path, "Device.WiFi.AccessPoint.")
    {
        return ApiResponse::err(400, "invalid_path", "Invalid AccessPoint path.");
    }
    let sec_path = format!("{ap_path}Security.");

    let ssid_refs: Vec<(&str, &str)> = ssid_params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let ap_refs: Vec<(&str, &str)> = ap_params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let sec_refs: Vec<(&str, &str)> = sec_params.iter().map(|(k, v)| (*k, v.as_str())).collect();

    let mut objects: Vec<(&str, &[(&str, &str)])> = Vec::new();
    if !ssid_refs.is_empty() {
        objects.push((ssid_path, &ssid_refs));
    }
    if !ap_refs.is_empty() {
        objects.push((ap_path, &ap_refs));
    }
    if !sec_refs.is_empty() {
        objects.push((sec_path.as_str(), &sec_refs));
    }
    if objects.is_empty() {
        return ApiResponse::err(400, "empty_update", "No Wi-Fi fields provided.");
    }

    match usp.set(&objects) {
        Ok(()) => ApiResponse::ok(json!({ "updated": ssid_path })),
        Err(e) => map_usp_error(&e),
    }
}
