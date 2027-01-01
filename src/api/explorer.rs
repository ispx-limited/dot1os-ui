//! Read-only TR-181 Data Model Explorer driven lazily by `GetSupportedDM(first_level_only=true)`
//! and `GetInstances(first_level_only=true)` to stay safely under the 64 KiB Broker cap.

use super::{ApiResponse, map_usp_error};
use crate::sanitize::{clean_text, is_safe_dm_path, is_secret_param};
use crate::usp::UspBridge;
use serde::Serialize;
use serde_json::json;

#[derive(Serialize)]
struct ParamMeta {
    name: String,
    writable: bool,
    value_type: String,
}

#[derive(Serialize)]
struct CommandMeta {
    name: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    async_cmd: bool,
}

#[derive(Serialize)]
struct EventMeta {
    name: String,
    args: Vec<String>,
}

#[derive(Serialize)]
struct InstanceMeta {
    path: String,
    keys: Vec<(String, String)>,
}

#[derive(Serialize)]
struct ObjectMeta {
    path: String,
    creatable: bool,
    is_multi_instance: bool,
    params: Vec<ParamMeta>,
    commands: Vec<CommandMeta>,
    events: Vec<EventMeta>,
    unique_keys: Vec<String>,
    instances: Vec<InstanceMeta>,
}

fn value_type_name(code: u32) -> &'static str {
    match code {
        2 => "boolean",
        3 => "dateTime",
        6 => "int",
        7 => "long",
        8 => "string",
        9 => "unsignedInt",
        10 => "unsignedLong",
        _ => "string",
    }
}

fn instance_sort_key(path: &str) -> (u64, &str) {
    let idx = path
        .trim_end_matches('.')
        .rsplit('.')
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(u64::MAX);
    (idx, path)
}

pub fn get_schema(usp: &UspBridge, path: &str) -> ApiResponse {
    if !is_safe_dm_path(path) {
        return ApiResponse::err(
            400,
            "invalid_path",
            "Path must start with Device., end with ., and contain no wildcards.",
        );
    }
    let dm = match usp.get_supported_dm(&[path], true, true, true, true) {
        Ok(r) => r,
        Err(e) => return map_usp_error(&e),
    };
    let Some(first) = dm.into_iter().next() else {
        return ApiResponse::err(404, "not_found", "No schema returned for path.");
    };
    if let Some((code, msg)) = first.error {
        return map_usp_error(&crate::usp::UspError::Usp { code, message: msg });
    }

    let mut objects = Vec::new();
    for obj in first.objects {
        let mut instances = Vec::new();
        if obj.is_multi_instance && !obj.path.contains("{i}.") {
            // Query instances only for concrete tables.
            if let Ok(ir) = usp.get_instances(&[obj.path.as_str()], true)
                && let Some(item) = ir.into_iter().next()
                && item.error.is_none()
            {
                instances = item
                    .instances
                    .into_iter()
                    .map(|e| InstanceMeta {
                        path: e.path,
                        keys: e
                            .unique_keys
                            .into_iter()
                            .map(|(k, v)| (clean_text(&k, 64), clean_text(&v, 128)))
                            .collect(),
                    })
                    .collect();
            }
        } else if obj.is_multi_instance
            && let Some(table_path) = obj.path.strip_suffix("{i}.")
            && !table_path.contains("{i}.")
            && let Ok(ir) = usp.get_instances(&[table_path], true)
            && let Some(item) = ir.into_iter().next()
            && item.error.is_none()
        {
            instances = item
                .instances
                .into_iter()
                .map(|e| InstanceMeta {
                    path: e.path,
                    keys: e
                        .unique_keys
                        .into_iter()
                        .map(|(k, v)| (clean_text(&k, 64), clean_text(&v, 128)))
                        .collect(),
                })
                .collect();
        }
        let mut params: Vec<ParamMeta> = obj
            .params
            .into_iter()
            .map(|p| ParamMeta {
                name: p.name,
                writable: p.writable,
                value_type: value_type_name(p.value_type).into(),
            })
            .collect();
        params.sort_by(|a, b| a.name.cmp(&b.name));
        let mut commands: Vec<CommandMeta> = obj
            .commands
            .into_iter()
            .map(|c| CommandMeta {
                name: c.name,
                inputs: c.inputs,
                outputs: c.outputs,
                async_cmd: c.command_type == 2,
            })
            .collect();
        commands.sort_by(|a, b| a.name.cmp(&b.name));
        let mut events: Vec<EventMeta> = obj
            .events
            .into_iter()
            .map(|ev| EventMeta {
                name: ev.name,
                args: ev.args,
            })
            .collect();
        events.sort_by(|a, b| a.name.cmp(&b.name));
        instances.sort_by(|a, b| instance_sort_key(&a.path).cmp(&instance_sort_key(&b.path)));
        objects.push(ObjectMeta {
            path: obj.path,
            creatable: obj.creatable,
            is_multi_instance: obj.is_multi_instance,
            params,
            commands,
            events,
            unique_keys: obj.unique_keys,
            instances,
        });
    }
    objects.sort_by(|a, b| a.path.cmp(&b.path));

    ApiResponse::ok(json!({
        "requested": first.requested,
        "read_only": true,
        "objects": objects,
    }))
}

pub fn get_values(usp: &UspBridge, path: &str) -> ApiResponse {
    if !is_safe_dm_path(path) || path == "Device." || path.contains("{i}") {
        return ApiResponse::err(
            400,
            "invalid_path",
            "Provide a concrete object or instance path below Device. ending with .",
        );
    }
    let found = match usp.get(&[path]) {
        Ok(f) => f,
        Err(e) => return map_usp_error(&e),
    };
    let Some(first) = found.into_iter().next() else {
        return ApiResponse::err(404, "not_found", "No values returned for path.");
    };
    if let Some((code, msg)) = first.error {
        return map_usp_error(&crate::usp::UspError::Usp { code, message: msg });
    }
    let mut values: Vec<serde_json::Value> = Vec::new();
    for (k, v) in first.params.into_iter().take(256) {
        let redacted = is_secret_param(&k);
        let display = if redacted {
            String::new()
        } else {
            clean_text(&v, 256)
        };
        values.push(json!({
            "path": k,
            "value": display,
            "redacted": redacted,
        }));
    }
    ApiResponse::ok(json!({
        "requested": first.requested,
        "read_only": true,
        "values": values,
    }))
}
