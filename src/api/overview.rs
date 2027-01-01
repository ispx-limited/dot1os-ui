//! Overview view: device info, time sync, WAN status, firmware slots, LEDs, and installed apps.

use super::{
    ApiResponse, Section, fetch_section, get_str, group_rows, is_truthy, map_operate_outcome,
    map_usp_error, parse_json_body, scalar,
};
use crate::sanitize::{clean_text, is_row_path};
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::json;

#[derive(Serialize)]
struct TempSensor {
    name: String,
    value_c: String,
    status: String,
}

#[derive(Serialize)]
struct DeviceSummary {
    manufacturer: String,
    model_name: String,
    product_class: String,
    serial_number: String,
    hardware_version: String,
    software_version: String,
    friendly_name: String,
    uptime_secs: String,
    active_firmware: String,
    boot_firmware: String,
    cpu_usage_pct: String,
    temp_c: String,
    temp_sensors: Vec<TempSensor>,
    mem_total_kib: String,
    mem_free_kib: String,
    time_status: String,
    current_time: String,
    ntp_server: String,
}

#[derive(Serialize)]
struct FirmwareSlot {
    path: String,
    alias: String,
    version: String,
    status: String,
    available: bool,
    boot_failure_log: String,
}

#[derive(Serialize)]
struct WanInterface {
    path: String,
    name: String,
    kind: String,
    status: String,
    ipv4: String,
    ipv6: String,
    dns: String,
}

#[derive(Serialize)]
struct LedInfo {
    path: String,
    name: String,
    alias: String,
    peripheral: String,
    status: String,
    enable: bool,
    location: String,
    reason: String,
    brightness: String,
    color: String,
}

#[derive(Serialize)]
struct ExecEnvInfo {
    path: String,
    name: String,
    status: String,
    allocated_memory_kib: String,
    allocated_disk_kib: String,
    available_disk_kib: String,
    marked_apps: String,
    flash_wear_percent: String,
    flash_daily_budget_kib: String,
    flash_written_today_kib: String,
}

#[derive(Serialize)]
struct AppInfo {
    path: String,
    euid: String,
    alias: String,
    name: String,
    version: String,
    status: String,
    memory_in_use_kib: String,
    allocated_memory_kib: String,
    fault_code: String,
    fault_message: String,
    marked: bool,
    marked_reasons: String,
    flash_budget_exceeded: bool,
    flash_written_today_kib: String,
}

#[derive(Serialize)]
struct AppsSection {
    exec_envs: Vec<ExecEnvInfo>,
    units: Vec<AppInfo>,
}

pub fn get_overview(usp: &UspBridge) -> ApiResponse {
    let device = fetch_section(
        usp,
        &[
            "Device.DeviceInfo.Manufacturer",
            "Device.DeviceInfo.ModelName",
            "Device.DeviceInfo.ProductClass",
            "Device.DeviceInfo.SerialNumber",
            "Device.DeviceInfo.HardwareVersion",
            "Device.DeviceInfo.SoftwareVersion",
            "Device.DeviceInfo.FriendlyName",
            "Device.DeviceInfo.UpTime",
            "Device.DeviceInfo.ActiveFirmwareImage",
            "Device.DeviceInfo.BootFirmwareImage",
            "Device.DeviceInfo.ProcessStatus.CPUUsage",
            "Device.DeviceInfo.MemoryStatus.Total",
            "Device.DeviceInfo.MemoryStatus.Free",
            "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.*.Name",
            "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.*.Value",
            "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.*.Status",
            "Device.Time.Status",
            "Device.Time.CurrentLocalTime",
            "Device.Time.Client.*.ServerInUse",
            "Device.Time.Client.*.Status",
        ],
        |f| {
            let ntp_rows = group_rows(f, "Device.Time.Client.");
            let ntp_server = ntp_rows
                .iter()
                .find_map(|(_, r)| r.get("ServerInUse").filter(|s| !s.is_empty()).cloned())
                .unwrap_or_default();
            let temp_sensors: Vec<TempSensor> =
                group_rows(f, "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.")
                    .into_iter()
                    .map(|(_, r)| TempSensor {
                        name: r.get("Name").cloned().unwrap_or_default(),
                        value_c: r.get("Value").cloned().unwrap_or_default(),
                        status: r.get("Status").cloned().unwrap_or_default(),
                    })
                    .collect();
            let temp_c = temp_sensors
                .iter()
                .filter(|s| {
                    !s.status.eq_ignore_ascii_case("Error")
                        && !s.status.eq_ignore_ascii_case("Disabled")
                })
                .filter_map(|s| s.value_c.parse::<i32>().ok())
                .filter(|v| *v > -100 && *v < 200)
                .max()
                .map(|v| v.to_string())
                .unwrap_or_default();
            DeviceSummary {
                manufacturer: scalar(f, "Device.DeviceInfo.Manufacturer").unwrap_or_default(),
                model_name: scalar(f, "Device.DeviceInfo.ModelName").unwrap_or_default(),
                product_class: scalar(f, "Device.DeviceInfo.ProductClass").unwrap_or_default(),
                serial_number: scalar(f, "Device.DeviceInfo.SerialNumber").unwrap_or_default(),
                hardware_version: scalar(f, "Device.DeviceInfo.HardwareVersion")
                    .unwrap_or_default(),
                software_version: scalar(f, "Device.DeviceInfo.SoftwareVersion")
                    .unwrap_or_default(),
                friendly_name: scalar(f, "Device.DeviceInfo.FriendlyName").unwrap_or_default(),
                uptime_secs: scalar(f, "Device.DeviceInfo.UpTime").unwrap_or_default(),
                active_firmware: scalar(f, "Device.DeviceInfo.ActiveFirmwareImage")
                    .unwrap_or_default(),
                boot_firmware: scalar(f, "Device.DeviceInfo.BootFirmwareImage").unwrap_or_default(),
                cpu_usage_pct: scalar(f, "Device.DeviceInfo.ProcessStatus.CPUUsage")
                    .unwrap_or_default(),
                temp_c,
                temp_sensors,
                mem_total_kib: scalar(f, "Device.DeviceInfo.MemoryStatus.Total")
                    .unwrap_or_default(),
                mem_free_kib: scalar(f, "Device.DeviceInfo.MemoryStatus.Free").unwrap_or_default(),
                time_status: scalar(f, "Device.Time.Status").unwrap_or_default(),
                current_time: scalar(f, "Device.Time.CurrentLocalTime").unwrap_or_default(),
                ntp_server,
            }
        },
    );

    let firmware_slots = fetch_section(
        usp,
        &[
            "Device.DeviceInfo.FirmwareImage.*.Alias",
            "Device.DeviceInfo.FirmwareImage.*.Version",
            "Device.DeviceInfo.FirmwareImage.*.Status",
            "Device.DeviceInfo.FirmwareImage.*.Available",
            "Device.DeviceInfo.FirmwareImage.*.BootFailureLog",
        ],
        |f| {
            group_rows(f, "Device.DeviceInfo.FirmwareImage.")
                .into_iter()
                .map(|(i, r)| FirmwareSlot {
                    path: format!("Device.DeviceInfo.FirmwareImage.{i}."),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    version: r.get("Version").cloned().unwrap_or_default(),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    available: is_truthy(r.get("Available")),
                    boot_failure_log: r.get("BootFailureLog").cloned().unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        },
    );

    let wan = fetch_section(
        usp,
        &[
            "Device.DHCPv4.Client.*.DHCPStatus",
            "Device.DHCPv4.Client.*.IPAddress",
            "Device.DHCPv4.Client.*.DNSServers",
            "Device.DHCPv4.Client.*.Interface",
            "Device.DHCPv6.Client.*.DHCPStatus",
            "Device.DHCPv6.Client.*.X_ISPX-CO_DNSServers",
            "Device.DHCPv6.Client.*.Interface",
            "Device.PPP.Interface.*.Name",
            "Device.PPP.Interface.*.Status",
            "Device.PPP.Interface.*.ConnectionStatus",
            "Device.PPP.Interface.*.IPCP.LocalIPAddress",
            "Device.PPP.Interface.*.IPCP.DNSServers",
            "Device.IP.Interface.*.Name",
            "Device.IP.Interface.*.Alias",
            "Device.IP.Interface.*.LowerLayers",
            "Device.IP.Interface.*.Status",
            "Device.IP.Interface.*.IPv4Address.*.Enable",
            "Device.IP.Interface.*.IPv4Address.*.IPAddress",
            "Device.IP.Interface.*.IPv6Address.*.IPAddress",
        ],
        |f| {
            let mut out = Vec::new();
            let ip_rows = group_rows(f, "Device.IP.Interface.");
            for (i, r) in &ip_rows {
                let name = r.get("Name").cloned().unwrap_or_default();
                let lower = r.get("LowerLayers").map(String::as_str).unwrap_or("");
                if name.is_empty()
                    || name == "lo"
                    || lower.starts_with("Device.SoftwareModules.ExecutionUnit.")
                    || name.starts_with("app")
                {
                    continue;
                }
                let mut enabled_map: std::collections::BTreeMap<String, bool> =
                    std::collections::BTreeMap::new();
                for (k, v) in r.iter() {
                    if let Some(rest) = k.strip_prefix("IPv4Address.")
                        && let Some((aidx, field)) = rest.split_once('.')
                        && field == "Enable"
                    {
                        enabled_map.insert(aidx.to_string(), v == "true" || v == "1");
                    }
                }
                let ipv4 = r
                    .iter()
                    .find(|(k, v)| {
                        if let Some(rest) = k.strip_prefix("IPv4Address.")
                            && let Some((aidx, field)) = rest.split_once('.')
                            && field == "IPAddress"
                            && !v.is_empty()
                        {
                            return enabled_map.get(aidx).copied().unwrap_or(true);
                        }
                        false
                    })
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                let ipv6 = r
                    .iter()
                    .find(|(k, v)| {
                        k.starts_with("IPv6Address.")
                            && k.ends_with(".IPAddress")
                            && !v.is_empty()
                            && !v.starts_with("fe80:")
                    })
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                out.push(WanInterface {
                    path: format!("Device.IP.Interface.{i}."),
                    name,
                    kind: "IP".into(),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    ipv4,
                    ipv6,
                    dns: String::new(),
                });
            }
            for (i, r) in group_rows(f, "Device.PPP.Interface.") {
                out.push(WanInterface {
                    path: format!("Device.PPP.Interface.{i}."),
                    name: r.get("Name").cloned().unwrap_or_default(),
                    kind: "PPP".into(),
                    status: r
                        .get("ConnectionStatus")
                        .or_else(|| r.get("Status"))
                        .cloned()
                        .unwrap_or_default(),
                    ipv4: r.get("IPCP.LocalIPAddress").cloned().unwrap_or_default(),
                    ipv6: String::new(),
                    dns: r.get("IPCP.DNSServers").cloned().unwrap_or_default(),
                });
            }
            for (i, r) in group_rows(f, "Device.DHCPv4.Client.") {
                out.push(WanInterface {
                    path: format!("Device.DHCPv4.Client.{i}."),
                    name: r.get("Interface").cloned().unwrap_or_default(),
                    kind: "DHCPv4".into(),
                    status: r.get("DHCPStatus").cloned().unwrap_or_default(),
                    ipv4: r.get("IPAddress").cloned().unwrap_or_default(),
                    ipv6: String::new(),
                    dns: r.get("DNSServers").cloned().unwrap_or_default(),
                });
            }
            for (i, r) in group_rows(f, "Device.DHCPv6.Client.") {
                out.push(WanInterface {
                    path: format!("Device.DHCPv6.Client.{i}."),
                    name: r.get("Interface").cloned().unwrap_or_default(),
                    kind: "DHCPv6".into(),
                    status: r.get("DHCPStatus").cloned().unwrap_or_default(),
                    ipv4: String::new(),
                    ipv6: String::new(),
                    dns: r.get("X_ISPX-CO_DNSServers").cloned().unwrap_or_default(),
                });
            }
            out
        },
    );

    let leds = fetch_section(
        usp,
        &[
            "Device.LEDs.LED.*.Name",
            "Device.LEDs.LED.*.Alias",
            "Device.LEDs.LED.*.ControllingPeripheral",
            "Device.LEDs.LED.*.Status",
            "Device.LEDs.LED.*.Enable",
            "Device.LEDs.LED.*.Location",
            "Device.LEDs.LED.*.Reason",
            "Device.LEDs.LED.*.BrightnessLimiter",
            "Device.LEDs.LED.*.CurrentCycleElement.Color",
        ],
        |f| {
            group_rows(f, "Device.LEDs.LED.")
                .into_iter()
                .map(|(i, r)| LedInfo {
                    path: format!("Device.LEDs.LED.{i}."),
                    name: r.get("Name").cloned().unwrap_or_default(),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    peripheral: r.get("ControllingPeripheral").cloned().unwrap_or_default(),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    enable: is_truthy(r.get("Enable")),
                    location: r.get("Location").cloned().unwrap_or_default(),
                    reason: r.get("Reason").cloned().unwrap_or_default(),
                    brightness: r.get("BrightnessLimiter").cloned().unwrap_or_default(),
                    color: r
                        .get("CurrentCycleElement.Color")
                        .cloned()
                        .unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        },
    );

    let apps: Section<AppsSection> = fetch_section(
        usp,
        &[
            "Device.SoftwareModules.ExecEnv.*.Name",
            "Device.SoftwareModules.ExecEnv.*.Status",
            "Device.SoftwareModules.ExecEnv.*.AllocatedMemory",
            "Device.SoftwareModules.ExecEnv.*.AllocatedDiskSpace",
            "Device.SoftwareModules.ExecEnv.*.AvailableDiskSpace",
            "Device.SoftwareModules.ExecEnv.*.X_ISPX-CO_MarkedApps",
            "Device.SoftwareModules.ExecEnv.*.X_ISPX-CO_FlashWearPercent",
            "Device.SoftwareModules.ExecEnv.*.X_ISPX-CO_FlashDailyBudgetKiB",
            "Device.SoftwareModules.ExecEnv.*.X_ISPX-CO_FlashWrittenTodayKiB",
            "Device.SoftwareModules.ExecutionUnit.*.EUID",
            "Device.SoftwareModules.ExecutionUnit.*.Alias",
            "Device.SoftwareModules.ExecutionUnit.*.Name",
            "Device.SoftwareModules.ExecutionUnit.*.Version",
            "Device.SoftwareModules.ExecutionUnit.*.Status",
            "Device.SoftwareModules.ExecutionUnit.*.MemoryInUse",
            "Device.SoftwareModules.ExecutionUnit.*.AllocatedMemory",
            "Device.SoftwareModules.ExecutionUnit.*.ExecutionFaultCode",
            "Device.SoftwareModules.ExecutionUnit.*.ExecutionFaultMessage",
            "Device.SoftwareModules.ExecutionUnit.*.X_ISPX-CO_Marked",
            "Device.SoftwareModules.ExecutionUnit.*.X_ISPX-CO_MarkedReasons",
            "Device.SoftwareModules.ExecutionUnit.*.X_ISPX-CO_FlashBudgetExceeded",
            "Device.SoftwareModules.ExecutionUnit.*.X_ISPX-CO_FlashWrittenTodayKiB",
        ],
        |f| {
            let exec_envs = group_rows(f, "Device.SoftwareModules.ExecEnv.")
                .into_iter()
                .map(|(i, r)| ExecEnvInfo {
                    path: format!("Device.SoftwareModules.ExecEnv.{i}."),
                    name: r.get("Name").cloned().unwrap_or_default(),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    allocated_memory_kib: r.get("AllocatedMemory").cloned().unwrap_or_default(),
                    allocated_disk_kib: r.get("AllocatedDiskSpace").cloned().unwrap_or_default(),
                    available_disk_kib: r.get("AvailableDiskSpace").cloned().unwrap_or_default(),
                    marked_apps: r.get("X_ISPX-CO_MarkedApps").cloned().unwrap_or_default(),
                    flash_wear_percent: r
                        .get("X_ISPX-CO_FlashWearPercent")
                        .cloned()
                        .unwrap_or_default(),
                    flash_daily_budget_kib: r
                        .get("X_ISPX-CO_FlashDailyBudgetKiB")
                        .cloned()
                        .unwrap_or_default(),
                    flash_written_today_kib: r
                        .get("X_ISPX-CO_FlashWrittenTodayKiB")
                        .cloned()
                        .unwrap_or_default(),
                })
                .collect();
            let units = group_rows(f, "Device.SoftwareModules.ExecutionUnit.")
                .into_iter()
                .map(|(i, r)| AppInfo {
                    path: format!("Device.SoftwareModules.ExecutionUnit.{i}."),
                    euid: r.get("EUID").cloned().unwrap_or_default(),
                    alias: r.get("Alias").cloned().unwrap_or_default(),
                    name: r.get("Name").cloned().unwrap_or_default(),
                    version: r.get("Version").cloned().unwrap_or_default(),
                    status: r.get("Status").cloned().unwrap_or_default(),
                    memory_in_use_kib: r.get("MemoryInUse").cloned().unwrap_or_default(),
                    allocated_memory_kib: r.get("AllocatedMemory").cloned().unwrap_or_default(),
                    fault_code: r.get("ExecutionFaultCode").cloned().unwrap_or_default(),
                    fault_message: r.get("ExecutionFaultMessage").cloned().unwrap_or_default(),
                    marked: is_truthy(r.get("X_ISPX-CO_Marked")),
                    marked_reasons: r
                        .get("X_ISPX-CO_MarkedReasons")
                        .cloned()
                        .unwrap_or_default(),
                    flash_budget_exceeded: is_truthy(r.get("X_ISPX-CO_FlashBudgetExceeded")),
                    flash_written_today_kib: r
                        .get("X_ISPX-CO_FlashWrittenTodayKiB")
                        .cloned()
                        .unwrap_or_default(),
                })
                .collect();
            AppsSection { exec_envs, units }
        },
    );

    ApiResponse::ok(json!({
        "device": device,
        "firmware_slots": firmware_slots,
        "wan": wan,
        "leds": leds,
        "apps": apps,
    }))
}

pub fn set_friendly_name(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(name_raw) = get_str(&payload, "friendly_name") else {
        return ApiResponse::err(400, "missing_field", "friendly_name is required.");
    };
    let name = clean_text(name_raw, 32);
    match usp.set(&[("Device.DeviceInfo.", &[("FriendlyName", &name)])]) {
        Ok(()) => ApiResponse::ok(json!({ "friendly_name": name })),
        Err(e) => map_usp_error(&e),
    }
}

pub fn set_app_state(usp: &UspBridge, body: &[u8]) -> ApiResponse {
    let payload = match parse_json_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(path) = get_str(&payload, "path") else {
        return ApiResponse::err(400, "missing_field", "path is required.");
    };
    let Some(state) = get_str(&payload, "state") else {
        return ApiResponse::err(400, "missing_field", "state is required.");
    };
    if !is_row_path(path, "Device.SoftwareModules.ExecutionUnit.") {
        return ApiResponse::err(400, "invalid_path", "Invalid ExecutionUnit path.");
    }
    if state != "Active" && state != "Idle" {
        return ApiResponse::err(400, "invalid_state", "state must be Active or Idle.");
    }
    let cmd = format!("{path}SetRequestedState()");
    match usp.operate(&cmd, &[("RequestedState", state)]) {
        Ok(outcome) => map_operate_outcome(outcome),
        Err(e) => map_usp_error(&e),
    }
}
