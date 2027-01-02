//! Topology view aggregator: WAN, gateway, Ethernet ports, Wi-Fi bands, EasyMesh
//! extenders, and unified clients enriched with Wi-Fi signal and PHY rates.

use super::{
    ApiResponse, clean_port_label, group_rows, is_physical_ethernet, is_truthy, normalize_mac_laa,
    rcpi_to_dbm, scalar,
};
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
    rx_bps: u64,
    tx_bps: u64,
    total_rx_bytes: u64,
    total_tx_bytes: u64,
    has_traffic: bool,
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
    role: String,
    hostname: String,
    ip_address: String,
    manufacturer: String,
    model: String,
    serial: String,
    software_version: String,
    uptime_secs: String,
    join_state: String,
    mesh_state: String,
    backhaul_mac: String,
    backhaul_media: String,
    backhaul_phy_mbps: String,
    backhaul_signal_rcpi: String,
    backhaul_signal_dbm: String,
    backhaul_bytes_sent: String,
    backhaul_bytes_recv: String,
    radio_count: usize,
    sta_total: u64,
    ssids: Vec<String>,
}

fn is_app_interface(row: &BTreeMap<String, String>, name: &str) -> bool {
    let lower = row.get("LowerLayers").map(String::as_str).unwrap_or("");
    lower.starts_with("Device.SoftwareModules.ExecutionUnit.") || name.starts_with("app")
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
            "Device.IP.Interface.*.Alias",
            "Device.IP.Interface.*.LowerLayers",
            "Device.IP.Interface.*.Status",
            "Device.IP.Interface.*.IPv4Address.*.Enable",
            "Device.IP.Interface.*.IPv4Address.*.IPAddress",
            "Device.IP.Interface.*.IPv6Address.*.IPAddress",
            "Device.DHCPv4.Client.*.DHCPStatus",
            "Device.DHCPv4.Client.*.IPAddress",
            "Device.DHCPv4.Client.*.Interface",
            "Device.PPP.Interface.*.ConnectionStatus",
            "Device.PPP.Interface.*.IPCP.LocalIPAddress",
        ])
        .unwrap_or_default();

    let mesh_found = usp
        .get(&[
            "Device.WiFi.DataElements.Network.X_ISPX-CO_Role",
            "Device.WiFi.DataElements.Network.Device.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Manufacturer",
            "Device.WiFi.DataElements.Network.Device.*.ManufacturerModel",
            "Device.WiFi.DataElements.Network.Device.*.SerialNumber",
            "Device.WiFi.DataElements.Network.Device.*.SoftwareVersion",
            "Device.WiFi.DataElements.Network.Device.*.X_ISPX-CO_UpTime",
            "Device.WiFi.DataElements.Network.Device.*.X_ISPX-CO_JoinState",
            "Device.WiFi.DataElements.Network.Device.*.X_ISPX-CO_MeshState",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulMACAddress",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulMediaType",
            "Device.WiFi.DataElements.Network.Device.*.BackhaulPHYRate",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.SignalStrength",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.BytesSent",
            "Device.WiFi.DataElements.Network.Device.*.MultiAPDevice.Backhaul.Stats.BytesReceived",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.ID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.SSID",
            "Device.WiFi.DataElements.Network.Device.*.Radio.*.BSS.*.STANumberOfEntries",
        ])
        .unwrap_or_default();

    let mesh_role = scalar(
        &mesh_found,
        "Device.WiFi.DataElements.Network.X_ISPX-CO_Role",
    )
    .unwrap_or_default();
    let is_extender = mesh_role.eq_ignore_ascii_case("Agent");
    let gateway_role = if is_extender {
        "Extender"
    } else if mesh_role.eq_ignore_ascii_case("Controller") {
        "Controller"
    } else {
        "Gateway"
    };

    // Map interface path (without trailing dot) to its bound DHCPv4 client lease.
    let mut dhcp_by_iface: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (_, dr) in group_rows(&device_found, "Device.DHCPv4.Client.") {
        let iface = dr
            .get("Interface")
            .map(|s| s.trim_end_matches('.').to_string())
            .unwrap_or_default();
        if iface.is_empty() {
            continue;
        }
        let status = dr.get("DHCPStatus").cloned().unwrap_or_default();
        let ip = dr.get("IPAddress").cloned().unwrap_or_default();
        if !ip.is_empty() || !dhcp_by_iface.contains_key(&iface) {
            dhcp_by_iface.insert(iface, (status, ip));
        }
    }

    let ip_rows = group_rows(&device_found, "Device.IP.Interface.");
    let mut wan_name = String::new();
    let mut wan_status = "Unknown".to_string();
    let mut wan_ipv4 = String::new();
    let mut wan_ipv6 = String::new();
    let mut lan_ipv4 = String::new();
    let mut br_dhcp_status = String::new();
    let mut br_dhcp_ip = String::new();

    for (i, r) in &ip_rows {
        let name = r.get("Name").cloned().unwrap_or_default();
        if name.is_empty() || name == "lo" || is_app_interface(r, &name) {
            continue;
        }
        let iface_ref = format!("Device.IP.Interface.{i}");
        // Collect enabled IPv4 address first; ignore disabled static placeholders.
        let mut enabled_v4 = String::new();
        let mut any_v4 = String::new();
        let mut addr_enabled: BTreeMap<String, bool> = BTreeMap::new();
        for (k, v) in r.iter() {
            if let Some(rest) = k.strip_prefix("IPv4Address.")
                && let Some((aidx, field)) = rest.split_once('.')
                && field == "Enable"
            {
                addr_enabled.insert(aidx.to_string(), v == "true" || v == "1");
            }
        }
        for (k, v) in r.iter() {
            if let Some(rest) = k.strip_prefix("IPv4Address.")
                && let Some((aidx, field)) = rest.split_once('.')
                && field == "IPAddress"
                && !v.is_empty()
            {
                if any_v4.is_empty() {
                    any_v4 = v.clone();
                }
                if addr_enabled.get(aidx).copied().unwrap_or(true) && enabled_v4.is_empty() {
                    enabled_v4 = v.clone();
                }
            }
        }
        let dhcp_entry = dhcp_by_iface.get(&iface_ref);
        let v4 = if !enabled_v4.is_empty() {
            enabled_v4
        } else if let Some((_, dip)) = dhcp_entry
            && !dip.is_empty()
        {
            dip.clone()
        } else {
            any_v4
        };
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
            if lan_ipv4.is_empty() && !v4.is_empty() {
                lan_ipv4 = v4.clone();
            }
            if let Some((dst, dip)) = dhcp_entry {
                br_dhcp_status = dst.clone();
                if !dip.is_empty() {
                    br_dhcp_ip = dip.clone();
                }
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

    let mesh_dev_rows = group_rows(&mesh_found, "Device.WiFi.DataElements.Network.Device.");
    let mut wan_label = "WAN";
    let mut wan_mode = "gateway";
    let mut wan_phy_mbps = String::new();
    if is_extender {
        wan_label = "Backhaul";
        wan_mode = "extender";
        let local_dev = mesh_dev_rows.first().map(|(_, d)| d);
        let mesh_state = local_dev
            .and_then(|d| d.get("X_ISPX-CO_MeshState"))
            .cloned()
            .unwrap_or_default();
        let media = local_dev
            .and_then(|d| d.get("BackhaulMediaType"))
            .cloned()
            .unwrap_or_default();
        wan_phy_mbps = local_dev
            .and_then(|d| d.get("BackhaulPHYRate"))
            .cloned()
            .unwrap_or_default();
        wan_name = if media.is_empty() {
            "Backhaul".into()
        } else {
            media
        };
        wan_status = if !mesh_state.is_empty() {
            mesh_state
        } else if !br_dhcp_status.is_empty() {
            br_dhcp_status
        } else {
            "Connected".into()
        };
        wan_ipv4 = if !br_dhcp_ip.is_empty() {
            br_dhcp_ip
        } else {
            lan_ipv4.clone()
        };
        wan_ipv6.clear();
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
        .filter_map(|(i, r)| {
            let name = r.get("Name").cloned().unwrap_or_default();
            let alias = r.get("Alias").cloned().unwrap_or_default();
            let status = r.get("Status").cloned().unwrap_or_default();
            if !is_physical_ethernet(&name, &alias, &status) {
                return None;
            }
            Some(json!({
                "path": format!("Device.Ethernet.Interface.{i}."),
                "name": name,
                "alias": alias,
                "label": clean_port_label(&alias, &name),
                "status": status,
                "mac": r.get("MACAddress").cloned().unwrap_or_default(),
                "bytes_rx": r.get("Stats.BytesReceived").cloned().unwrap_or_default(),
                "bytes_tx": r.get("Stats.BytesSent").cloned().unwrap_or_default(),
            }))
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
    let mut host_by_norm_mac: BTreeMap<String, (String, String)> = BTreeMap::new();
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
        let name = hr.get("HostName").cloned().unwrap_or_default();
        let ip = hr.get("IPAddress").cloned().unwrap_or_default();
        let key = mac.to_ascii_lowercase();
        if !key.is_empty() {
            seen_macs.insert(key.clone());
            host_by_norm_mac.insert(normalize_mac_laa(&key), (ip.clone(), name.clone()));
        }
        let sta = sta_by_mac.get(&key);
        let iface = hr.get("InterfaceType").cloned().unwrap_or_default();
        let is_wifi = iface.to_ascii_lowercase().contains("wi") || sta.is_some();
        let traffic = metrics.client_rates(&key);
        clients.push(TopoClient {
            name,
            ip,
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
            rx_bps: traffic.map(|t| t.0).unwrap_or(0),
            tx_bps: traffic.map(|t| t.1).unwrap_or(0),
            total_rx_bytes: traffic.map(|t| t.2).unwrap_or(0),
            total_tx_bytes: traffic.map(|t| t.3).unwrap_or(0),
            has_traffic: traffic.is_some(),
        });
    }

    // Add DHCPv4 leases when Device.Hosts is empty, and always record them for mesh IP correlation.
    if let Ok(dhcp_found) = usp.get(&[
        "Device.DHCPv4.Server.Pool.*.Client.*.Chaddr",
        "Device.DHCPv4.Server.Pool.*.Client.*.IPv4Address.*.IPAddress",
    ]) {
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
                if !key.is_empty() {
                    host_by_norm_mac
                        .entry(normalize_mac_laa(&key))
                        .or_insert_with(|| (ip.clone(), String::new()));
                }
                if clients.is_empty() && !key.is_empty() && seen_macs.insert(key.clone()) {
                    let sta = sta_by_mac.get(&key);
                    let traffic = metrics.client_rates(&key);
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
                        rx_bps: traffic.map(|t| t.0).unwrap_or(0),
                        tx_bps: traffic.map(|t| t.1).unwrap_or(0),
                        total_rx_bytes: traffic.map(|t| t.2).unwrap_or(0),
                        total_tx_bytes: traffic.map(|t| t.3).unwrap_or(0),
                        has_traffic: traffic.is_some(),
                    });
                }
            }
        }
    }

    let gw_model = scalar(&device_found, "Device.DeviceInfo.ModelName").unwrap_or_default();
    let gw_version = scalar(&device_found, "Device.DeviceInfo.SoftwareVersion").unwrap_or_default();
    let gw_serial = scalar(&device_found, "Device.DeviceInfo.SerialNumber").unwrap_or_default();
    let gw_uptime = scalar(&device_found, "Device.DeviceInfo.UpTime").unwrap_or_default();

    let mesh_nodes: Vec<TopoMeshNode> = mesh_dev_rows
        .into_iter()
        .enumerate()
        .map(|(idx, (_, dev))| {
            let id = dev.get("ID").cloned().unwrap_or_default();
            let bmac = dev.get("BackhaulMACAddress").cloned().unwrap_or_default();
            let mut radios = BTreeSet::new();
            let mut ssids = BTreeSet::new();
            let mut sta_total = 0u64;
            for (k, v) in &dev {
                if let Some(rest) = k.strip_prefix("Radio.")
                    && let Some((ridx, sub)) = rest.split_once('.')
                {
                    if sub == "ID" && v.starts_with("cpe-cpe-") {
                        continue;
                    }
                    radios.insert(ridx.to_string());
                    if sub.ends_with(".SSID") && !v.is_empty() {
                        ssids.insert(v.clone());
                    } else if sub.ends_with(".STANumberOfEntries") {
                        sta_total = sta_total.saturating_add(v.parse::<u64>().unwrap_or(0));
                    }
                }
            }
            let matched = host_by_norm_mac.get(&normalize_mac_laa(&id)).or_else(|| {
                if bmac.is_empty() {
                    None
                } else {
                    host_by_norm_mac.get(&normalize_mac_laa(&bmac))
                }
            });
            let rcpi = dev
                .get("MultiAPDevice.Backhaul.Stats.SignalStrength")
                .cloned()
                .unwrap_or_default();
            let model = dev
                .get("ManufacturerModel")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| {
                    if idx == 0 {
                        gw_model.clone()
                    } else {
                        String::new()
                    }
                });
            let software_version = dev
                .get("SoftwareVersion")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| {
                    if idx == 0 {
                        gw_version.clone()
                    } else {
                        String::new()
                    }
                });
            let serial = dev
                .get("SerialNumber")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| {
                    if idx == 0 {
                        gw_serial.clone()
                    } else {
                        String::new()
                    }
                });
            let uptime_secs = dev
                .get("X_ISPX-CO_UpTime")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| {
                    if idx == 0 {
                        gw_uptime.clone()
                    } else {
                        String::new()
                    }
                });
            let (ip_address, hostname) = if idx == 0 {
                (lan_ipv4.clone(), String::new())
            } else {
                matched
                    .map(|(ip, hn)| (ip.clone(), hn.clone()))
                    .unwrap_or_default()
            };
            TopoMeshNode {
                id,
                is_gateway: idx == 0,
                role: if idx == 0 {
                    gateway_role.into()
                } else {
                    "Wi-Fi Extender".into()
                },
                hostname,
                ip_address,
                manufacturer: dev.get("Manufacturer").cloned().unwrap_or_default(),
                model,
                serial,
                software_version,
                uptime_secs,
                join_state: dev.get("X_ISPX-CO_JoinState").cloned().unwrap_or_default(),
                mesh_state: dev.get("X_ISPX-CO_MeshState").cloned().unwrap_or_default(),
                backhaul_mac: bmac,
                backhaul_media: dev.get("BackhaulMediaType").cloned().unwrap_or_default(),
                backhaul_phy_mbps: dev.get("BackhaulPHYRate").cloned().unwrap_or_default(),
                backhaul_signal_dbm: rcpi_to_dbm(&rcpi),
                backhaul_signal_rcpi: rcpi,
                backhaul_bytes_sent: dev
                    .get("MultiAPDevice.Backhaul.Stats.BytesSent")
                    .cloned()
                    .unwrap_or_default(),
                backhaul_bytes_recv: dev
                    .get("MultiAPDevice.Backhaul.Stats.BytesReceived")
                    .cloned()
                    .unwrap_or_default(),
                radio_count: radios.len(),
                sta_total,
                ssids: ssids.into_iter().collect(),
            }
        })
        .collect();

    ApiResponse::ok(json!({
        "wan": {
            "label": wan_label,
            "mode": wan_mode,
            "name": wan_name,
            "status": wan_status,
            "ipv4": wan_ipv4,
            "ipv6": wan_ipv6,
            "phy_rate_mbps": wan_phy_mbps,
            "rx_bps": wan_rx_bps,
            "tx_bps": wan_tx_bps,
        },
        "gateway": {
            "role": gateway_role,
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
