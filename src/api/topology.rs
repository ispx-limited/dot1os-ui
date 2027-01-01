//! Topology view aggregator: WAN, gateway, Ethernet ports, Wi-Fi bands, EasyMesh
//! extenders, and unified clients enriched with Wi-Fi signal and PHY rates.

use super::{ApiResponse, group_rows, is_truthy, scalar};
use crate::metrics::MetricsCollector;
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
struct TopoClient {
    name: String,
    ip: String,
    mac: String,
    connection: String,
    band: String,
    ssid: String,
    active: bool,
    signal_dbm: String,
    downlink_rate: String,
    uplink_rate: String,
}

#[derive(Serialize)]
struct TopoBand {
    band: String,
    channel: String,
    bandwidth: String,
    status: String,
    ssids: Vec<String>,
}

#[derive(Serialize)]
struct TopoMeshNode {
    id: String,
    is_gateway: bool,
    radio_count: usize,
    sta_total: u64,
    ssids: Vec<String>,
}

pub fn get_topology(usp: &UspBridge, metrics: &MetricsCollector) -> ApiResponse {
    let device_found = usp
        .get(&[
            "Device.DeviceInfo.ModelName",
            "Device.DeviceInfo.FriendlyName",
            "Device.DeviceInfo.SoftwareVersion",
            "Device.DeviceInfo.SerialNumber",
            "Device.DeviceInfo.UpTime",
            "Device.IP.Interface.*.Name",
            "Device.IP.Interface.*.Status",
            "Device.IP.Interface.*.IPv4Address.*.IPAddress",
            "Device.IP.Interface.*.IPv6Address.*.IPAddress",
            "Device.PPP.Interface.*.ConnectionStatus",
            "Device.PPP.Interface.*.IPCP.LocalIPAddress",
        ])
        .unwrap_or_default();

    let ip_rows = group_rows(&device_found, "Device.IP.Interface.");
    let mut wan_name = String::new();
    let mut wan_status = "Unknown".to_string();
    let mut wan_ipv4 = String::new();
    let mut wan_ipv6 = String::new();
    let mut lan_ipv4 = String::new();

    for (_, r) in &ip_rows {
        let name = r.get("Name").cloned().unwrap_or_default();
        if name.is_empty() || name == "lo" {
            continue;
        }
        let v4 = r
            .iter()
            .find(|(k, v)| {
                k.starts_with("IPv4Address.") && k.ends_with(".IPAddress") && !v.is_empty()
            })
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let v6 = r
            .iter()
            .find(|(k, v)| {
                k.starts_with("IPv6Address.")
                    && k.ends_with(".IPAddress")
                    && !v.is_empty()
                    && !v.starts_with("fe80:")
            })
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        if name.contains("lan") || name.starts_with("br") {
            if lan_ipv4.is_empty() {
                lan_ipv4 = v4;
            }
        } else if wan_name.is_empty() || name.contains("wan") || name.contains("ppp") {
            wan_name = name;
            wan_status = r.get("Status").cloned().unwrap_or_else(|| "Unknown".into());
            wan_ipv4 = v4;
            wan_ipv6 = v6;
        }
    }

    if let Some((_, ppp)) = group_rows(&device_found, "Device.PPP.Interface.").first()
        && let Some(st) = ppp.get("ConnectionStatus")
        && !st.is_empty()
    {
        wan_status = st.clone();
        if wan_ipv4.is_empty()
            && let Some(ip) = ppp.get("IPCP.LocalIPAddress")
        {
            wan_ipv4 = ip.clone();
        }
    }

    let (wan_rx_bps, wan_tx_bps) = metrics
        .wan_rates()
        .map(|(_, rx, tx)| (rx, tx))
        .unwrap_or((0, 0));

    let eth_found = usp
        .get(&[
            "Device.Ethernet.Interface.*.Name",
            "Device.Ethernet.Interface.*.Alias",
            "Device.Ethernet.Interface.*.Status",
            "Device.Ethernet.Interface.*.MACAddress",
            "Device.Ethernet.Interface.*.Stats.BytesReceived",
            "Device.Ethernet.Interface.*.Stats.BytesSent",
        ])
        .unwrap_or_default();
    let eth_ports: Vec<_> = group_rows(&eth_found, "Device.Ethernet.Interface.")
        .into_iter()
        .map(|(i, r)| {
            json!({
                "path": format!("Device.Ethernet.Interface.{i}."),
                "name": r.get("Name").cloned().unwrap_or_default(),
                "alias": r.get("Alias").cloned().unwrap_or_default(),
                "status": r.get("Status").cloned().unwrap_or_default(),
                "mac": r.get("MACAddress").cloned().unwrap_or_default(),
                "bytes_rx": r.get("Stats.BytesReceived").cloned().unwrap_or_default(),
                "bytes_tx": r.get("Stats.BytesSent").cloned().unwrap_or_default(),
            })
        })
        .collect();

    let wifi_found = usp
        .get(&[
            "Device.WiFi.Radio.*.Alias",
            "Device.WiFi.Radio.*.Status",
            "Device.WiFi.Radio.*.OperatingFrequencyBand",
            "Device.WiFi.Radio.*.Channel",
            "Device.WiFi.Radio.*.CurrentOperatingChannelBandwidth",
            "Device.WiFi.SSID.*.SSID",
            "Device.WiFi.SSID.*.Enable",
            "Device.WiFi.SSID.*.Status",
            "Device.WiFi.SSID.*.LowerLayers",
            "Device.WiFi.AccessPoint.*.SSIDReference",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.MACAddress",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.Active",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.SignalStrength",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.LastDataDownlinkRate",
            "Device.WiFi.AccessPoint.*.AssociatedDevice.*.LastDataUplinkRate",
        ])
        .unwrap_or_default();

    let radio_rows = group_rows(&wifi_found, "Device.WiFi.Radio.");
    let ssid_rows = group_rows(&wifi_found, "Device.WiFi.SSID.");
    let ap_rows = group_rows(&wifi_found, "Device.WiFi.AccessPoint.");

    let mut radio_band_by_path: BTreeMap<String, String> = BTreeMap::new();
    let mut bands: Vec<TopoBand> = Vec::new();
    for (ri, rr) in &radio_rows {
        let rpath = format!("Device.WiFi.Radio.{ri}");
        let band = rr
            .get("OperatingFrequencyBand")
            .cloned()
            .unwrap_or_else(|| "Wi-Fi".into());
        radio_band_by_path.insert(rpath.clone(), band.clone());
        let mut ssids = Vec::new();
        for (_, sr) in &ssid_rows {
            let lower = sr
                .get("LowerLayers")
                .map(|s| s.trim_end_matches('.'))
                .unwrap_or("");
            if lower == rpath
                && let Some(name) = sr.get("SSID")
                && !name.is_empty()
            {
                ssids.push(name.clone());
            }
        }
        bands.push(TopoBand {
            band,
            channel: rr.get("Channel").cloned().unwrap_or_default(),
            bandwidth: rr
                .get("CurrentOperatingChannelBandwidth")
                .cloned()
                .unwrap_or_default(),
            status: rr.get("Status").cloned().unwrap_or_default(),
            ssids,
        });
    }

    let mut ssid_meta_by_ref: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (si, sr) in &ssid_rows {
        let sref = format!("Device.WiFi.SSID.{si}");
        let sname = sr.get("SSID").cloned().unwrap_or_default();
        let lower = sr
            .get("LowerLayers")
            .map(|s| s.trim_end_matches('.'))
            .unwrap_or("");
        let band = radio_band_by_path
            .get(lower)
            .cloned()
            .unwrap_or_else(|| "Wi-Fi".into());
        ssid_meta_by_ref.insert(sref, (sname, band));
    }

    // Index Wi-Fi station telemetry by lowercased MAC address.
    let mut sta_by_mac: BTreeMap<String, (String, String, String, String, String)> =
        BTreeMap::new();
    for (_, ar) in &ap_rows {
        let sref = ar
            .get("SSIDReference")
            .map(|s| s.trim_end_matches('.'))
            .unwrap_or("");
        let (ssid, band) = ssid_meta_by_ref
            .get(sref)
            .cloned()
            .unwrap_or_else(|| (String::new(), "Wi-Fi".into()));
        let mut by_idx: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
        for (k, v) in ar {
            if let Some(rest) = k.strip_prefix("AssociatedDevice.")
                && let Some((idx, field)) = rest.split_once('.')
            {
                let e = by_idx.entry(idx.to_string()).or_default();
                match field {
                    "MACAddress" => e.0 = v.clone(),
                    "SignalStrength" => e.1 = v.clone(),
                    "LastDataDownlinkRate" => e.2 = v.clone(),
                    "LastDataUplinkRate" => e.3 = v.clone(),
                    _ => {}
                }
            }
        }
        for (_, (mac, rssi, dl, ul)) in by_idx {
            if !mac.is_empty() {
                sta_by_mac.insert(
                    mac.to_ascii_lowercase(),
                    (ssid.clone(), band.clone(), rssi, dl, ul),
                );
            }
        }
    }

    let mut clients: Vec<TopoClient> = Vec::new();
    let mut seen_macs: BTreeSet<String> = BTreeSet::new();
    let hosts_found = usp
        .get(&[
            "Device.Hosts.Host.*.HostName",
            "Device.Hosts.Host.*.IPAddress",
            "Device.Hosts.Host.*.PhysAddress",
            "Device.Hosts.Host.*.InterfaceType",
            "Device.Hosts.Host.*.Active",
        ])
        .unwrap_or_default();
    for (_, hr) in group_rows(&hosts_found, "Device.Hosts.Host.") {
        let mac = hr.get("PhysAddress").cloned().unwrap_or_default();
        let key = mac.to_ascii_lowercase();
        if !key.is_empty() {
            seen_macs.insert(key.clone());
        }
        let sta = sta_by_mac.get(&key);
        let iface = hr.get("InterfaceType").cloned().unwrap_or_default();
        let is_wifi = iface.to_ascii_lowercase().contains("wi") || sta.is_some();
        clients.push(TopoClient {
            name: hr.get("HostName").cloned().unwrap_or_default(),
            ip: hr.get("IPAddress").cloned().unwrap_or_default(),
            mac,
            connection: if is_wifi {
                "Wi-Fi".into()
            } else {
                "Ethernet".into()
            },
            band: sta.map(|s| s.1.clone()).unwrap_or_default(),
            ssid: sta.map(|s| s.0.clone()).unwrap_or_default(),
            active: is_truthy(hr.get("Active")),
            signal_dbm: sta.map(|s| s.2.clone()).unwrap_or_default(),
            downlink_rate: sta.map(|s| s.3.clone()).unwrap_or_default(),
            uplink_rate: sta.map(|s| s.4.clone()).unwrap_or_default(),
        });
    }

    // Add DHCPv4 leases or Wi-Fi stations absent from Device.Hosts.
    if clients.is_empty()
        && let Ok(dhcp_found) = usp.get(&[
            "Device.DHCPv4.Server.Pool.*.Client.*.Chaddr",
            "Device.DHCPv4.Server.Pool.*.Client.*.IPv4Address.*.IPAddress",
        ])
    {
        for (_, pr) in group_rows(&dhcp_found, "Device.DHCPv4.Server.Pool.") {
            let mut leases: BTreeMap<String, (String, String)> = BTreeMap::new();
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
                let key = mac.to_ascii_lowercase();
                if !key.is_empty() && seen_macs.insert(key.clone()) {
                    let sta = sta_by_mac.get(&key);
                    clients.push(TopoClient {
                        name: String::new(),
                        ip,
                        mac,
                        connection: if sta.is_some() {
                            "Wi-Fi".into()
                        } else {
                            "Ethernet".into()
                        },
                        band: sta.map(|s| s.1.clone()).unwrap_or_default(),
                        ssid: sta.map(|s| s.0.clone()).unwrap_or_default(),
                        active: true,
                        signal_dbm: sta.map(|s| s.2.clone()).unwrap_or_default(),
                        downlink_rate: sta.map(|s| s.3.clone()).unwrap_or_default(),
                        uplink_rate: sta.map(|s| s.4.clone()).unwrap_or_default(),
                    });
                }
            }
        }
    }

    let mesh_found = usp
        .get(&[
            "Device.WiFi.DataElements.Network.Device.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.SSID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.STANumberOfEntries",
        ])
        .unwrap_or_default();
    let mesh_nodes: Vec<TopoMeshNode> =
        group_rows(&mesh_found, "Device.WiFi.DataElements.Network.Device.")
            .into_iter()
            .enumerate()
            .map(|(idx, (_, dev))| {
                let id = dev.get("ID").cloned().unwrap_or_default();
                let mut radios = BTreeSet::new();
                let mut ssids = BTreeSet::new();
                let mut sta_total = 0u64;
                for (k, v) in &dev {
                    if let Some(rest) = k.strip_prefix("Radio.")
                        && let Some((ridx, sub)) = rest.split_once('.')
                    {
                        radios.insert(ridx.to_string());
                        if sub.ends_with(".SSID") && !v.is_empty() {
                            ssids.insert(v.clone());
                        } else if sub.ends_with(".STANumberOfEntries") {
                            sta_total = sta_total.saturating_add(v.parse::<u64>().unwrap_or(0));
                        }
                    }
                }
                TopoMeshNode {
                    id,
                    is_gateway: idx == 0,
                    radio_count: radios.len(),
                    sta_total,
                    ssids: ssids.into_iter().collect(),
                }
            })
            .collect();

    ApiResponse::ok(json!({
        "wan": {
            "name": wan_name,
            "status": wan_status,
            "ipv4": wan_ipv4,
            "ipv6": wan_ipv6,
            "rx_bps": wan_rx_bps,
            "tx_bps": wan_tx_bps,
        },
        "gateway": {
            "model": scalar(&device_found, "Device.DeviceInfo.ModelName").unwrap_or_default(),
            "friendly_name": scalar(&device_found, "Device.DeviceInfo.FriendlyName").unwrap_or_default(),
            "software_version": scalar(&device_found, "Device.DeviceInfo.SoftwareVersion").unwrap_or_default(),
            "serial_number": scalar(&device_found, "Device.DeviceInfo.SerialNumber").unwrap_or_default(),
            "uptime_secs": scalar(&device_found, "Device.DeviceInfo.UpTime").unwrap_or_default(),
            "lan_ipv4": lan_ipv4,
        },
        "ethernet_ports": eth_ports,
        "wifi_bands": bands,
        "mesh_nodes": mesh_nodes,
        "clients": clients,
    }))
}
