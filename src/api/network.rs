//! Network and Clients view: interfaces, DHCP pools/leases, clients, DNS relay,
//! IPv4 port forwarding, and IPv6 firewall pinholes.

use super::{
    ApiResponse, clean_port_label, fetch_section, get_str, group_rows, is_physical_ethernet,
    is_truthy, map_usp_error, parse_json_body, scalar,
};
use crate::sanitize::{clean_text, is_row_path};
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Serialize)]
struct NetInterface {
    path: String,
    name: String,
    alias: String,
    label: String,
    status: String,
    mac: String,
    bytes_rx: String,
    bytes_tx: String,
    errors_rx: String,
    errors_tx: String,
}

#[derive(Serialize)]
struct DhcpPool {
    path: String,
    alias: String,
    enable: bool,
    status: String,
    interface: String,
    min_address: String,
    max_address: String,
    lease_time: String,
    dns_servers: String,
    domain_name: String,
    clients: Vec<DhcpLease>,
}

#[derive(Serialize)]
struct DhcpLease {
    mac: String,
    ip: String,
}

#[derive(Serialize)]
struct ClientDevice {
    host_name: String,
    ip_address: String,
    mac_address: String,
    interface_type: String,
    active: bool,
    source: String,
}

#[derive(Serialize)]
struct DnsInfo {
    relay_enable: bool,
    relay_status: String,
    forward_count: String,
    rebind_enable: bool,
    forwarders: Vec<DnsForwarder>,
}

#[derive(Serialize)]
struct DnsForwarder {
    path: String,
    alias: String,
    dns_server: String,
    status: String,
    kind: String,
}

#[derive(Serialize)]
struct PortMapping {
    path: String,
    alias: String,
    enable: bool,
    status: String,
    description: String,
    interface: String,
    protocol: String,
    external_port: String,
    external_port_end: String,
    internal_client: String,
    internal_port: String,
}

#[derive(Serialize)]
struct Pinhole {
    path: String,
    alias: String,
    enable: bool,
    status: String,
    description: String,
    interface: String,
    dest_ip: String,
    dest_mac: String,
    dest_port: String,
    protocol: String,
}

pub fn get_network(usp: &UspBridge) -> ApiResponse {
    let interfaces = fetch_section(
        usp,
        &[
            "Device.Ethernet.Interface.*.Alias",
            "Device.Ethernet.Interface.*.Name",
            "Device.Ethernet.Interface.*.Status",
            "Device.Ethernet.Interface.*.MACAddress",
            "Device.Ethernet.Interface.*.Stats.BytesReceived",
            "Device.Ethernet.Interface.*.Stats.BytesSent",
            "Device.Ethernet.Interface.*.Stats.ErrorsReceived",
            "Device.Ethernet.Interface.*.Stats.ErrorsSent",
        ],
        |f| {
            group_rows(f, "Device.Ethernet.Interface.")
                .into_iter()
                .filter_map(|(i, r)| {
                    let name = r.get("Name").cloned().unwrap_or_default();
                    let alias = r.get("Alias").cloned().unwrap_or_default();
                    let status = r.get("Status").cloned().unwrap_or_default();
                    if !is_physical_ethernet(&name, &alias, &status) {
                        return None;
                    }
                    let label = clean_port_label(&alias, &name);
                    Some(NetInterface {
                        path: format!("Device.Ethernet.Interface.{i}."),
                        name,
                        alias,
                        label,
                        status,
                        mac: r.get("MACAddress").cloned().unwrap_or_default(),
                        bytes_rx: r.get("Stats.BytesReceived").cloned().unwrap_or_default(),
                        bytes_tx: r.get("Stats.BytesSent").cloned().unwrap_or_default(),
                        errors_rx: r.get("Stats.ErrorsReceived").cloned().unwrap_or_default(),
                        errors_tx: r.get("Stats.ErrorsSent").cloned().unwrap_or_default(),
                    })
                })
                .collect::<Vec<_>>()
        },
    );

    let mut fallback_leases: Vec<DhcpLease> = Vec::new();
    let dhcp = fetch_section(
        usp,
        &[
            "Device.DHCPv4.Server.Pool.*.Alias",
            "Device.DHCPv4.Server.Pool.*.Enable",
            "Device.DHCPv4.Server.Pool.*.Status",
            "Device.DHCPv4.Server.Pool.*.Interface",
            "Device.DHCPv4.Server.Pool.*.MinAddress",
            "Device.DHCPv4.Server.Pool.*.MaxAddress",
            "Device.DHCPv4.Server.Pool.*.LeaseTime",
            "Device.DHCPv4.Server.Pool.*.DNSServers",
            "Device.DHCPv4.Server.Pool.*.DomainName",
            "Device.DHCPv4.Server.Pool.*.Client.*.Chaddr",
            "Device.DHCPv4.Server.Pool.*.Client.*.IPv4Address.*.IPAddress",
        ],
        |f| {
            group_rows(f, "Device.DHCPv4.Server.Pool.")
                .into_iter()
                .map(|(i, r)| {
                    let mut clients_by_idx: std::collections::BTreeMap<String, DhcpLease> =
                        std::collections::BTreeMap::new();
                    for (k, v) in &r {
                        if let Some(rest) = k.strip_prefix("Client.")
                            && let Some((cidx, sub)) = rest.split_once('.')
                        {
                            let entry =
                                clients_by_idx.entry(cidx.to_string()).or_insert(DhcpLease {
                                    mac: String::new(),
                                    ip: String::new(),
                                });
                            if sub == "Chaddr" {
                                entry.mac = v.clone();
                            } else if sub.ends_with(".IPAddress") && entry.ip.is_empty() {
                                entry.ip = v.clone();
                            }
                        }
                    }
                    let clients: Vec<DhcpLease> = clients_by_idx.into_values().collect();
                    for c in &clients {
                        if !c.mac.is_empty() || !c.ip.is_empty() {
                            fallback_leases.push(DhcpLease {
                                mac: c.mac.clone(),
                                ip: c.ip.clone(),
                            });
                        }
                    }
                    DhcpPool {
                        path: format!("Device.DHCPv4.Server.Pool.{i}."),
                        alias: r.get("Alias").cloned().unwrap_or_default(),
                        enable: is_truthy(r.get("Enable")),
                        status: r.get("Status").cloned().unwrap_or_default(),
                        interface: r.get("Interface").cloned().unwrap_or_default(),
                        min_address: r.get("MinAddress").cloned().unwrap_or_default(),
                        max_address: r.get("MaxAddress").cloned().unwrap_or_default(),
                        lease_time: r.get("LeaseTime").cloned().unwrap_or_default(),
                        dns_servers: r.get("DNSServers").cloned().unwrap_or_default(),
                        domain_name: r.get("DomainName").cloned().unwrap_or_default(),
                        clients,
                    }
                })
                .collect::<Vec<_>>()
        },
    );

    let clients = fetch_section(
        usp,
        &[
            "Device.Hosts.Host.*.HostName",
            "Device.Hosts.Host.*.IPAddress",
            "Device.Hosts.Host.*.PhysAddress",
            "Device.Hosts.Host.*.InterfaceType",
            "Device.Hosts.Host.*.Active",
        ],
        |f| {
            group_rows(f, "Device.Hosts.Host.")
                .into_iter()
                .map(|(_, r)| ClientDevice {
                    host_name: r.get("HostName").cloned().unwrap_or_default(),
                    ip_address: r.get("IPAddress").cloned().unwrap_or_default(),
                    mac_address: r.get("PhysAddress").cloned().unwrap_or_default(),
                    interface_type: r.get("InterfaceType").cloned().unwrap_or_default(),
                    active: is_truthy(r.get("Active")),
                    source: "Device.Hosts".into(),
                })
                .collect::<Vec<_>>()
        },
    );

    let clients = match clients {
        super::Section::Unsupported { .. } => {
            // Synthesize client list from DHCP leases and Wi-Fi stations on gateways without Device.Hosts.
            let mut seen = BTreeSet::new();
            let mut list = Vec::new();
            for l in fallback_leases {
                let key = l.mac.to_ascii_lowercase();
                if !key.is_empty() && seen.insert(key) {
                    list.push(ClientDevice {
                        host_name: String::new(),
                        ip_address: l.ip,
                        mac_address: l.mac,
                        interface_type: "Ethernet".into(),
                        active: true,
                        source: "DHCPv4".into(),
                    });
                }
            }
            if let Ok(wifi_found) = usp.get(&[
                "Device.WiFi.AccessPoint.*.AssociatedDevice.*.MACAddress",
                "Device.WiFi.AccessPoint.*.AssociatedDevice.*.Active",
            ]) {
                for (_, r) in group_rows(&wifi_found, "Device.WiFi.AccessPoint.") {
                    for (k, v) in &r {
                        if k.starts_with("AssociatedDevice.")
                            && k.ends_with(".MACAddress")
                            && !v.is_empty()
                        {
                            let key = v.to_ascii_lowercase();
                            if seen.insert(key) {
                                list.push(ClientDevice {
                                    host_name: String::new(),
                                    ip_address: String::new(),
                                    mac_address: v.clone(),
                                    interface_type: "Wi-Fi".into(),
                                    active: true,
                                    source: "WiFi".into(),
                                });
                            }
                        }
                    }
                }
            }
            super::Section::Ok { data: list }
        }
        other => other,
    };

    let dns = fetch_section(
        usp,
        &[
            "Device.DNS.Relay.Enable",
            "Device.DNS.Relay.Status",
            "Device.DNS.Relay.ForwardNumberOfEntries",
            "Device.DNS.Relay.ForwardingNumberOfEntries",
            "Device.DNS.RebindProtection.Enable",
            "Device.DNS.Relay.Forwarding.*.Alias",
            "Device.DNS.Relay.Forwarding.*.DNSServer",
            "Device.DNS.Relay.Forwarding.*.Status",
            "Device.DNS.Relay.Forwarding.*.Type",
        ],
        |f| {
            let forwarders = group_rows(f, "Device.DNS.Relay.Forwarding.")
                .into_iter()
                .map(|(i, r)| DnsForwarder {
                    path: format!("Device.DNS.Relay.Forwarding.{i}."),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    dns_server: r.get("DNSServer").cloned().unwrap_or_default(),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    kind: r.get("Type").cloned().unwrap_or_default(),
                })
                .collect::<Vec<_>>();
            // Prefer TR-181 2.22 ForwardNumberOfEntries; fall back to ForwardingNumberOfEntries.
            let forward_count = scalar(f, "Device.DNS.Relay.ForwardNumberOfEntries")
                .or_else(|| scalar(f, "Device.DNS.Relay.ForwardingNumberOfEntries"))
                .unwrap_or_else(|| forwarders.len().to_string());
            DnsInfo {
                relay_enable: scalar(f, "Device.DNS.Relay.Enable")
                    .is_some_and(|v| v == "true" || v == "1"),
                relay_status: scalar(f, "Device.DNS.Relay.Status").unwrap_or_default(),
                forward_count,
                rebind_enable: scalar(f, "Device.DNS.RebindProtection.Enable")
                    .is_some_and(|v| v == "true" || v == "1"),
                forwarders,
            }
        },
    );

    let port_mappings = fetch_section(
        usp,
        &[
            "Device.NAT.PortMapping.*.Alias",
            "Device.NAT.PortMapping.*.Enable",
            "Device.NAT.PortMapping.*.Status",
            "Device.NAT.PortMapping.*.Description",
            "Device.NAT.PortMapping.*.Interface",
            "Device.NAT.PortMapping.*.Protocol",
            "Device.NAT.PortMapping.*.ExternalPort",
            "Device.NAT.PortMapping.*.ExternalPortEndRange",
            "Device.NAT.PortMapping.*.InternalClient",
            "Device.NAT.PortMapping.*.InternalPort",
        ],
        |f| {
            group_rows(f, "Device.NAT.PortMapping.")
                .into_iter()
                .map(|(i, r)| PortMapping {
                    path: format!("Device.NAT.PortMapping.{i}."),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    enable: is_truthy(r.get("Enable")),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    description: r.get("Description").cloned().unwrap_or_default(),
                    interface: r.get("Interface").cloned().unwrap_or_default(),
                    protocol: r.get("Protocol").cloned().unwrap_or_default(),
                    external_port: r.get("ExternalPort").cloned().unwrap_or_default(),
                    external_port_end: r.get("ExternalPortEndRange").cloned().unwrap_or_default(),
                    internal_client: r.get("InternalClient").cloned().unwrap_or_default(),
                    internal_port: r.get("InternalPort").cloned().unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        },
    );

    let pinholes = fetch_section(
        usp,
        &[
            "Device.Firewall.Pinhole.*.Alias",
            "Device.Firewall.Pinhole.*.Enable",
            "Device.Firewall.Pinhole.*.Status",
            "Device.Firewall.Pinhole.*.Description",
            "Device.Firewall.Pinhole.*.Interface",
            "Device.Firewall.Pinhole.*.DestIP",
            "Device.Firewall.Pinhole.*.DestMACAddress",
            "Device.Firewall.Pinhole.*.DestPort",
            "Device.Firewall.Pinhole.*.Protocol",
        ],
        |f| {
            group_rows(f, "Device.Firewall.Pinhole.")
                .into_iter()
                .map(|(i, r)| Pinhole {
                    path: format!("Device.Firewall.Pinhole.{i}."),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    enable: is_truthy(r.get("Enable")),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    description: r.get("Description").cloned().unwrap_or_default(),
                    interface: r.get("Interface").cloned().unwrap_or_default(),
                    dest_ip: r.get("DestIP").cloned().unwrap_or_default(),
                    dest_mac: r.get("DestMACAddress").cloned().unwrap_or_default(),
                    dest_port: r.get("DestPort").cloned().unwrap_or_default(),
                    protocol: r.get("Protocol").cloned().unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        },
    );

    ApiResponse::ok(json!({
        "interfaces": interfaces,
        "dhcp_pools": dhcp,
        "clients": clients,
        "dns": dns,
        "port_mappings": port_mappings,
        "pinholes": pinholes,
    }))
}

pub fn update_dhcp_pool(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(path) = get_str(&payload, "path") else {
        return ApiResponse::err(400, "missing_field", "path is required.");
    };
    if !is_row_path(path, "Device.DHCPv4.Server.Pool.") {
        return ApiResponse::err(400, "invalid_path", "Invalid DHCP pool path.");
    }
    let mut updates: Vec<(&str, String)> = Vec::new();
    if let Some(min_ip) = get_str(&payload, "min_address") {
        if min_ip.parse::<Ipv4Addr>().is_err() {
            return ApiResponse::err(
                400,
                "invalid_ip",
                "min_address must be a valid IPv4 address.",
            );
        }
        updates.push(("MinAddress", min_ip.to_string()));
    }
    if let Some(max_ip) = get_str(&payload, "max_address") {
        if max_ip.parse::<Ipv4Addr>().is_err() {
            return ApiResponse::err(
                400,
                "invalid_ip",
                "max_address must be a valid IPv4 address.",
            );
        }
        updates.push(("MaxAddress", max_ip.to_string()));
    }
    if let Some(lease) = get_str(&payload, "lease_time") {
        let Ok(secs) = lease.parse::<u32>() else {
            return ApiResponse::err(400, "invalid_lease", "lease_time must be an integer.");
        };
        if !(60..=31_536_000).contains(&secs) {
            return ApiResponse::err(400, "invalid_lease", "lease_time must be 60 to 31536000.");
        }
        updates.push(("LeaseTime", secs.to_string()));
    }
    if let Some(dns_raw) = get_str(&payload, "dns_servers") {
        let parts: Vec<&str> = dns_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() > 4 || parts.iter().any(|p| p.parse::<Ipv4Addr>().is_err()) {
            return ApiResponse::err(
                400,
                "invalid_dns",
                "dns_servers accepts up to 4 IPv4 addresses.",
            );
        }
        updates.push(("DNSServers", parts.join(",")));
    }
    if updates.is_empty() {
        return ApiResponse::err(400, "empty_update", "No DHCP fields provided.");
    }
    let refs: Vec<(&str, &str)> = updates.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match usp.set(&[(path, &refs)]) {
        Ok(()) => ApiResponse::ok(json!({ "updated": path })),
        Err(e) => map_usp_error(&e),
    }
}

pub fn add_port_mapping(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let desc = clean_text(get_str(&payload, "description").unwrap_or(""), 64);
    let iface = clean_text(get_str(&payload, "interface").unwrap_or(""), 128);
    let proto = get_str(&payload, "protocol")
        .unwrap_or("TCP")
        .to_ascii_uppercase();
    if proto != "TCP" && proto != "UDP" {
        return ApiResponse::err(400, "invalid_protocol", "protocol must be TCP or UDP.");
    }
    let Some(ext_port) = payload.get("external_port").and_then(|v| v.as_u64()) else {
        return ApiResponse::err(400, "invalid_port", "external_port must be 1 to 65535.");
    };
    let Some(int_port) = payload.get("internal_port").and_then(|v| v.as_u64()) else {
        return ApiResponse::err(400, "invalid_port", "internal_port must be 1 to 65535.");
    };
    if !(1..=65535).contains(&ext_port) || !(1..=65535).contains(&int_port) {
        return ApiResponse::err(400, "invalid_port", "Ports must be 1 to 65535.");
    }
    let Some(client_ip) = get_str(&payload, "internal_client") else {
        return ApiResponse::err(400, "invalid_ip", "internal_client is required.");
    };
    if client_ip.parse::<Ipv4Addr>().is_err() {
        return ApiResponse::err(
            400,
            "invalid_ip",
            "internal_client must be a valid IPv4 address.",
        );
    }
    let ext_s = ext_port.to_string();
    let int_s = int_port.to_string();
    let mut params = vec![
        ("Enable", "true"),
        ("Protocol", proto.as_str()),
        ("ExternalPort", ext_s.as_str()),
        ("InternalPort", int_s.as_str()),
        ("InternalClient", client_ip),
        ("Description", desc.as_str()),
    ];
    if !iface.is_empty() {
        params.push(("Interface", iface.as_str()));
    }
    match usp.add("Device.NAT.PortMapping.", &params) {
        Ok(path) => ApiResponse::created(json!({ "path": path })),
        Err(e) => map_usp_error(&e),
    }
}

pub fn delete_port_mapping(usp: &UspBridge, path: &str) -> ApiResponse {
    if !is_row_path(path, "Device.NAT.PortMapping.") {
        return ApiResponse::err(400, "invalid_path", "Invalid PortMapping path.");
    }
    match usp.delete(&[path]) {
        Ok(deleted) => ApiResponse::ok(json!({ "deleted": deleted })),
        Err(e) => map_usp_error(&e),
    }
}

pub fn add_pinhole(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let desc = clean_text(get_str(&payload, "description").unwrap_or(""), 64);
    let iface = clean_text(get_str(&payload, "interface").unwrap_or(""), 128);
    let dest_ip = get_str(&payload, "dest_ip").unwrap_or("").trim();
    if !dest_ip.is_empty() && dest_ip.parse::<Ipv6Addr>().is_err() {
        return ApiResponse::err(400, "invalid_ip", "dest_ip must be a valid IPv6 address.");
    }
    let Some(dest_port) = payload.get("dest_port").and_then(|v| v.as_u64()) else {
        return ApiResponse::err(400, "invalid_port", "dest_port must be 1 to 65535.");
    };
    if !(1..=65535).contains(&dest_port) {
        return ApiResponse::err(400, "invalid_port", "dest_port must be 1 to 65535.");
    }
    let proto_num = match get_str(&payload, "protocol")
        .unwrap_or("TCP")
        .to_ascii_uppercase()
        .as_str()
    {
        "TCP" | "6" => "6",
        "UDP" | "17" => "17",
        _ => return ApiResponse::err(400, "invalid_protocol", "protocol must be TCP or UDP."),
    };
    let port_s = dest_port.to_string();
    let mut params = vec![
        ("Enable", "true"),
        ("Description", desc.as_str()),
        ("DestPort", port_s.as_str()),
        ("Protocol", proto_num),
    ];
    if !dest_ip.is_empty() {
        params.push(("DestIP", dest_ip));
    }
    if !iface.is_empty() {
        params.push(("Interface", iface.as_str()));
    }
    match usp.add("Device.Firewall.Pinhole.", &params) {
        Ok(path) => ApiResponse::created(json!({ "path": path })),
        Err(e) => map_usp_error(&e),
    }
}

pub fn delete_pinhole(usp: &UspBridge, path: &str) -> ApiResponse {
    if !is_row_path(path, "Device.Firewall.Pinhole.") {
        return ApiResponse::err(400, "invalid_path", "Invalid Pinhole path.");
    }
    match usp.delete(&[path]) {
        Ok(deleted) => ApiResponse::ok(json!({ "deleted": deleted })),
        Err(e) => map_usp_error(&e),
    }
}
