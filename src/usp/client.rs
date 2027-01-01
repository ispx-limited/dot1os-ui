//! Pure-Rust TR-369 USP Controller client over Unix domain sockets.
//!
//! Implements `Get`, `GetSupportedDM`, `GetInstances`, `Set`, `Add`, `Delete`,
//! and `Operate` (including asynchronous `Notify(OperationComplete)` matching by
//! unique `command_key`).

use super::pb::{self, Value, Writer};
use super::uds;
use rand_core::{OsRng, RngCore};
use std::fmt;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

pub const AGENT_SOCKETS: [&str; 2] = [
    "/run/usp/broker_agent_path",
    "/var/run/usp/broker_agent_path",
];

const RECORD_VERSION: &str = "1.3";

const ERROR: u64 = 0;
const GET: u64 = 1;
const NOTIFY: u64 = 3;
const SET: u64 = 4;
const OPERATE: u64 = 6;
const ADD: u64 = 8;
const DELETE: u64 = 10;
const GET_SUPPORTED_DM: u64 = 12;
const GET_INSTANCES: u64 = 14;

const MAX_FRAMES: usize = 128;

#[derive(Debug)]
pub enum UspError {
    Io(io::Error),
    Usp { code: u32, message: String },
    Malformed,
    Timeout,
    NoSocket,
}

impl UspError {
    pub fn is_permission_denied(&self) -> bool {
        matches!(self, UspError::Usp { code: 7006, .. })
    }

    pub fn is_unsupported(&self) -> bool {
        matches!(self, UspError::Usp { code: 7026, .. })
    }

    pub fn is_rate_or_size_limit(&self) -> bool {
        matches!(self, UspError::Usp { code: 7003, .. })
    }

    pub fn is_budget_exceeded(&self) -> bool {
        matches!(self, UspError::Usp { code: 7005, .. })
    }

    pub fn code(&self) -> Option<u32> {
        match self {
            UspError::Usp { code, .. } => Some(*code),
            _ => None,
        }
    }
}

impl fmt::Display for UspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UspError::Io(e) => write!(f, "{e}"),
            UspError::Usp { code, message } => write!(f, "USP error {code}: {message}"),
            UspError::Malformed => write!(f, "malformed USP message"),
            UspError::Timeout => write!(f, "USP request timed out"),
            UspError::NoSocket => write!(f, "USP broker socket not found"),
        }
    }
}

impl From<io::Error> for UspError {
    fn from(e: io::Error) -> Self {
        UspError::Io(e)
    }
}

impl From<pb::Malformed> for UspError {
    fn from(_: pb::Malformed) -> Self {
        UspError::Malformed
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPath {
    pub requested: String,
    pub error: Option<(u32, String)>,
    pub params: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedParam {
    pub name: String,
    pub writable: bool,
    pub value_type: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedCommand {
    pub name: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub command_type: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedEvent {
    pub name: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedObject {
    pub path: String,
    pub creatable: bool,
    pub is_multi_instance: bool,
    pub params: Vec<SupportedParam>,
    pub commands: Vec<SupportedCommand>,
    pub events: Vec<SupportedEvent>,
    pub unique_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedDmResult {
    pub requested: String,
    pub error: Option<(u32, String)>,
    pub objects: Vec<SupportedObject>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceEntry {
    pub path: String,
    pub unique_keys: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstancesResult {
    pub requested: String,
    pub error: Option<(u32, String)>,
    pub instances: Vec<InstanceEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperateOutcome {
    Completed { outputs: Vec<(String, String)> },
    Failed { code: u32, message: String },
    Pending { request_path: String },
}

pub struct UspClient {
    stream: UnixStream,
    endpoint: String,
    broker: String,
    next_id: u64,
}

fn find_socket(override_path: Option<&str>) -> Option<&str> {
    if let Some(p) = override_path {
        return Path::new(p).exists().then_some(p);
    }
    AGENT_SOCKETS
        .iter()
        .copied()
        .find(|p| Path::new(p).exists())
}

fn wrap_record(from: &str, to: &str, id: &str, ty: u64, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut msg = Writer::default();
    msg.msg(1, |h| {
        h.str(1, id).uint(2, ty);
    })
    .msg(2, body);
    let mut rec = Writer::default();
    rec.str(1, RECORD_VERSION)
        .str(2, to)
        .str(3, from)
        .msg(7, |n| {
            n.bytes(2, &msg.buf);
        });
    rec.buf
}

fn parse_failure(fs: &[(u32, Value<'_>)]) -> UspError {
    UspError::Usp {
        code: pb::get(fs, 1).map(Value::uint).unwrap_or(0) as u32,
        message: pb::get(fs, 2).map(Value::str).unwrap_or("").to_string(),
    }
}

fn random_key(prefix: &str, seq: u64) -> String {
    let mut buf = [0u8; 6];
    OsRng.fill_bytes(&mut buf);
    let mut hex = String::with_capacity(12);
    for b in buf {
        hex.push_str(&format!("{b:02x}"));
    }
    format!("{prefix}-{seq}-{hex}")
}

fn settings(w: &mut Writer, object: &str, params: &[(&str, &str)]) {
    w.str(1, object);
    for (k, v) in params {
        w.msg(2, |ps| {
            ps.str(1, k).str(2, v).bool(3, true);
        });
    }
}

fn outcomes(resp: &[u8], field: u32) -> Result<Vec<Vec<u8>>, UspError> {
    let resp = pb::fields(resp)?;
    let body = pb::fields(pb::get(&resp, field).ok_or(UspError::Malformed)?.bytes())?;
    let mut out = Vec::new();
    for result in pb::all(&body, 1) {
        let result = pb::fields(result.bytes())?;
        let status = pb::fields(pb::get(&result, 2).ok_or(UspError::Malformed)?.bytes())?;
        if let Some(f) = pb::get(&status, 1) {
            return Err(parse_failure(&pb::fields(f.bytes())?));
        }
        out.push(
            pb::get(&status, 2)
                .ok_or(UspError::Malformed)?
                .bytes()
                .to_vec(),
        );
    }
    if out.is_empty() {
        return Err(UspError::Malformed);
    }
    Ok(out)
}

impl UspClient {
    pub fn connect(
        socket_override: Option<&str>,
        endpoint: &str,
        timeout: Duration,
    ) -> Result<Self, UspError> {
        let path = find_socket(socket_override).ok_or(UspError::NoSocket)?;
        let stream = UnixStream::connect(path)?;
        Self::over(stream, endpoint, timeout)
    }

    pub fn over(
        mut stream: UnixStream,
        endpoint: &str,
        timeout: Duration,
    ) -> Result<Self, UspError> {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        uds::send(&mut stream, &[(uds::HANDSHAKE, endpoint.as_bytes())])?;
        for _ in 0..MAX_FRAMES {
            let frame = uds::recv(&mut stream)?;
            if let Some((_, v)) = frame.iter().find(|(t, _)| *t == uds::HANDSHAKE) {
                return Ok(Self {
                    stream,
                    endpoint: endpoint.to_string(),
                    broker: String::from_utf8_lossy(v).into_owned(),
                    next_id: 1,
                });
            }
            if let Some((_, v)) = frame.iter().find(|(t, _)| *t == uds::ERROR) {
                return Err(UspError::Io(io::Error::other(
                    String::from_utf8_lossy(v).into_owned(),
                )));
            }
        }
        Err(UspError::Malformed)
    }

    pub fn broker(&self) -> &str {
        &self.broker
    }

    fn next_msg_id(&mut self) -> String {
        let id = format!("{}-{}", self.endpoint, self.next_id);
        self.next_id += 1;
        id
    }

    fn call(&mut self, ty: u64, request: impl FnOnce(&mut Writer)) -> Result<Vec<u8>, UspError> {
        let id = self.next_msg_id();
        let rec = wrap_record(&self.endpoint, &self.broker, &id, ty, |b| {
            b.msg(1, request);
        });
        uds::send(&mut self.stream, &[(uds::RECORD, &rec)])?;
        for _ in 0..MAX_FRAMES {
            for (t, v) in uds::recv(&mut self.stream)? {
                if t == uds::ERROR {
                    return Err(UspError::Io(io::Error::other(
                        String::from_utf8_lossy(&v).into_owned(),
                    )));
                }
                if t != uds::RECORD {
                    continue;
                }
                let r = pb::fields(&v)?;
                let Some(nsc) = pb::get(&r, 7) else { continue };
                let nsc = pb::fields(nsc.bytes())?;
                let msg = pb::fields(pb::get(&nsc, 2).map(Value::bytes).unwrap_or(&[]))?;
                let header = pb::fields(pb::get(&msg, 1).map(Value::bytes).unwrap_or(&[]))?;
                if pb::get(&header, 1).map(Value::str) != Some(id.as_str()) {
                    // Interleaved notifications or unrelated records are ignored here.
                    continue;
                }
                let body = pb::fields(pb::get(&msg, 2).map(Value::bytes).unwrap_or(&[]))?;
                let answer = pb::get(&header, 2).map(Value::uint).unwrap_or(ERROR);
                if answer == ERROR {
                    let e = pb::fields(pb::get(&body, 3).map(Value::bytes).unwrap_or(&[]))?;
                    return Err(parse_failure(&e));
                }
                if answer != ty + 1 {
                    return Err(UspError::Malformed);
                }
                return Ok(pb::get(&body, 2)
                    .ok_or(UspError::Malformed)?
                    .bytes()
                    .to_vec());
            }
        }
        Err(UspError::Malformed)
    }

    pub fn get(&mut self, paths: &[&str]) -> Result<Vec<FoundPath>, UspError> {
        let resp = self.call(GET, |r| {
            r.msg(1, |g| {
                for p in paths {
                    g.str_item(1, p);
                }
            });
        })?;
        let resp = pb::fields(&resp)?;
        let get_resp = pb::fields(pb::get(&resp, 1).ok_or(UspError::Malformed)?.bytes())?;
        let mut out = Vec::new();
        for rpr in pb::all(&get_resp, 1) {
            let rpr = pb::fields(rpr.bytes())?;
            let code = pb::get(&rpr, 2).map(Value::uint).unwrap_or(0) as u32;
            let mut params = Vec::new();
            for res in pb::all(&rpr, 4) {
                let res = pb::fields(res.bytes())?;
                let object = pb::get(&res, 1).map(Value::str).unwrap_or("");
                for (k, v) in pb::map(&res, 2) {
                    params.push((format!("{object}{k}"), v.to_string()));
                }
            }
            out.push(FoundPath {
                requested: pb::get(&rpr, 1).map(Value::str).unwrap_or("").to_string(),
                error: (code != 0).then(|| {
                    (
                        code,
                        pb::get(&rpr, 3).map(Value::str).unwrap_or("").to_string(),
                    )
                }),
                params,
            });
        }
        Ok(out)
    }

    pub fn get_supported_dm(
        &mut self,
        paths: &[&str],
        first_level_only: bool,
        return_commands: bool,
        return_events: bool,
        return_params: bool,
    ) -> Result<Vec<SupportedDmResult>, UspError> {
        let resp = self.call(GET_SUPPORTED_DM, |r| {
            r.msg(2, |g| {
                for p in paths {
                    g.str_item(1, p);
                }
                g.bool(2, first_level_only)
                    .bool(3, return_commands)
                    .bool(4, return_events)
                    .bool(5, return_params);
            });
        })?;
        let resp = pb::fields(&resp)?;
        let dm = pb::fields(pb::get(&resp, 2).ok_or(UspError::Malformed)?.bytes())?;
        let mut results = Vec::new();
        for item in pb::all(&dm, 1) {
            let item = pb::fields(item.bytes())?;
            let code = pb::get(&item, 2).map(Value::uint).unwrap_or(0) as u32;
            let mut objects = Vec::new();
            for so in pb::all(&item, 5) {
                let so = pb::fields(so.bytes())?;
                let path = pb::get(&so, 1).map(Value::str).unwrap_or("").to_string();
                let access = pb::get(&so, 2).map(Value::uint).unwrap_or(0);
                let is_multi_instance = pb::get(&so, 3).map(Value::uint).unwrap_or(0) != 0;
                let mut commands = Vec::new();
                for c in pb::all(&so, 4) {
                    let c = pb::fields(c.bytes())?;
                    commands.push(SupportedCommand {
                        name: pb::get(&c, 1).map(Value::str).unwrap_or("").to_string(),
                        inputs: pb::all(&c, 2).map(|v| v.str().to_string()).collect(),
                        outputs: pb::all(&c, 3).map(|v| v.str().to_string()).collect(),
                        command_type: pb::get(&c, 4).map(Value::uint).unwrap_or(0) as u32,
                    });
                }
                let mut events = Vec::new();
                for ev in pb::all(&so, 5) {
                    let ev = pb::fields(ev.bytes())?;
                    events.push(SupportedEvent {
                        name: pb::get(&ev, 1).map(Value::str).unwrap_or("").to_string(),
                        args: pb::all(&ev, 2).map(|v| v.str().to_string()).collect(),
                    });
                }
                let mut params = Vec::new();
                for p in pb::all(&so, 6) {
                    let p = pb::fields(p.bytes())?;
                    params.push(SupportedParam {
                        name: pb::get(&p, 1).map(Value::str).unwrap_or("").to_string(),
                        writable: pb::get(&p, 2).map(Value::uint).unwrap_or(0) != 0,
                        value_type: pb::get(&p, 3).map(Value::uint).unwrap_or(8) as u32,
                    });
                }
                let unique_keys = pb::get(&so, 8)
                    .and_then(|v| pb::fields(v.bytes()).ok())
                    .map(|k| pb::all(&k, 1).map(|v| v.str().to_string()).collect())
                    .unwrap_or_default();
                objects.push(SupportedObject {
                    path,
                    creatable: access != 0,
                    is_multi_instance,
                    params,
                    commands,
                    events,
                    unique_keys,
                });
            }
            results.push(SupportedDmResult {
                requested: pb::get(&item, 1).map(Value::str).unwrap_or("").to_string(),
                error: (code != 0).then(|| {
                    (
                        code,
                        pb::get(&item, 3).map(Value::str).unwrap_or("").to_string(),
                    )
                }),
                objects,
            });
        }
        Ok(results)
    }

    pub fn get_instances(
        &mut self,
        paths: &[&str],
        first_level_only: bool,
    ) -> Result<Vec<InstancesResult>, UspError> {
        let resp = self.call(GET_INSTANCES, |r| {
            r.msg(3, |gi| {
                for p in paths {
                    gi.str_item(1, p);
                }
                gi.bool(2, first_level_only);
            });
        })?;
        let resp = pb::fields(&resp)?;
        let gi = pb::fields(pb::get(&resp, 3).ok_or(UspError::Malformed)?.bytes())?;
        let mut results = Vec::new();
        for item in pb::all(&gi, 1) {
            let item = pb::fields(item.bytes())?;
            let code = pb::get(&item, 2).map(Value::uint).unwrap_or(0) as u32;
            let mut instances = Vec::new();
            for cur in pb::all(&item, 4) {
                let cur = pb::fields(cur.bytes())?;
                instances.push(InstanceEntry {
                    path: pb::get(&cur, 1).map(Value::str).unwrap_or("").to_string(),
                    unique_keys: pb::map(&cur, 2)
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                });
            }
            results.push(InstancesResult {
                requested: pb::get(&item, 1).map(Value::str).unwrap_or("").to_string(),
                error: (code != 0).then(|| {
                    (
                        code,
                        pb::get(&item, 3).map(Value::str).unwrap_or("").to_string(),
                    )
                }),
                instances,
            });
        }
        Ok(results)
    }

    /// Sends one atomic `Set` covering all supplied objects (counts as one flash commit).
    pub fn set(&mut self, objects: &[(&str, &[(&str, &str)])]) -> Result<(), UspError> {
        let resp = self.call(SET, |r| {
            r.msg(4, |s| {
                s.bool(1, false);
                for (object, params) in objects {
                    s.msg(2, |uo| settings(uo, object, params));
                }
            });
        })?;
        outcomes(&resp, 4).map(|_| ())
    }

    pub fn add(&mut self, table: &str, params: &[(&str, &str)]) -> Result<String, UspError> {
        let resp = self.call(ADD, |r| {
            r.msg(5, |a| {
                a.bool(1, false);
                a.msg(2, |co| settings(co, table, params));
            });
        })?;
        let created = outcomes(&resp, 5)?;
        let path = pb::get(&pb::fields(&created[0])?, 1)
            .map(Value::str)
            .ok_or(UspError::Malformed)?
            .to_string();
        Ok(path)
    }

    pub fn delete(&mut self, paths: &[&str]) -> Result<Vec<String>, UspError> {
        let resp = self.call(DELETE, |r| {
            r.msg(6, |d| {
                d.bool(1, false);
                for p in paths {
                    d.str_item(2, p);
                }
            });
        })?;
        let mut gone = Vec::new();
        for ok in outcomes(&resp, 6)? {
            gone.extend(pb::all(&pb::fields(&ok)?, 1).map(|v| v.str().to_string()));
        }
        Ok(gone)
    }

    /// Runs a command with a unique `command_key`. For async commands, waits up to
    /// `wait_timeout` for a matching `Notify(OperationComplete)` on this connection,
    /// ignoring any interleaved notifications.
    pub fn operate(
        &mut self,
        command: &str,
        args: &[(&str, &str)],
        wait_timeout: Duration,
    ) -> Result<OperateOutcome, UspError> {
        let command_key = random_key("ui-op", self.next_id);
        let msg_id = self.next_msg_id();
        let rec = wrap_record(&self.endpoint, &self.broker, &msg_id, OPERATE, |b| {
            b.msg(1, |r| {
                r.msg(7, |o| {
                    o.str(1, command).str(2, &command_key).bool(3, true);
                    for (k, v) in args {
                        o.entry(4, k, v);
                    }
                });
            });
        });
        uds::send(&mut self.stream, &[(uds::RECORD, &rec)])?;

        let deadline = Instant::now() + wait_timeout;
        let mut req_obj_path: Option<String> = None;

        loop {
            let now = Instant::now();
            if now >= deadline {
                return match req_obj_path {
                    Some(path) => Ok(OperateOutcome::Pending { request_path: path }),
                    None => Err(UspError::Timeout),
                };
            }
            let remaining = deadline.saturating_duration_since(now);
            let _ = self
                .stream
                .set_read_timeout(Some(remaining.min(Duration::from_secs(5))));
            let frame = match uds::recv(&mut self.stream) {
                Ok(f) => f,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(e) => return Err(UspError::Io(e)),
            };

            for (t, v) in frame {
                if t == uds::ERROR {
                    return Err(UspError::Io(io::Error::other(
                        String::from_utf8_lossy(&v).into_owned(),
                    )));
                }
                if t != uds::RECORD {
                    continue;
                }
                let r = pb::fields(&v)?;
                let Some(nsc) = pb::get(&r, 7) else { continue };
                let nsc = pb::fields(nsc.bytes())?;
                let msg = pb::fields(pb::get(&nsc, 2).map(Value::bytes).unwrap_or(&[]))?;
                let header = pb::fields(pb::get(&msg, 1).map(Value::bytes).unwrap_or(&[]))?;
                let hdr_id = pb::get(&header, 1).map(Value::str).unwrap_or("");
                let hdr_ty = pb::get(&header, 2).map(Value::uint).unwrap_or(ERROR);
                let body = pb::fields(pb::get(&msg, 2).map(Value::bytes).unwrap_or(&[]))?;

                // Match OperateResp or top-level Error for our message id.
                if hdr_id == msg_id {
                    if hdr_ty == ERROR {
                        let e = pb::fields(pb::get(&body, 3).map(Value::bytes).unwrap_or(&[]))?;
                        return Err(parse_failure(&e));
                    }
                    if hdr_ty != OPERATE + 1 {
                        return Err(UspError::Malformed);
                    }
                    let resp = pb::fields(pb::get(&body, 2).ok_or(UspError::Malformed)?.bytes())?;
                    let op_resp =
                        pb::fields(pb::get(&resp, 7).ok_or(UspError::Malformed)?.bytes())?;
                    let res = pb::fields(pb::get(&op_resp, 1).ok_or(UspError::Malformed)?.bytes())?;
                    if let Some(fail) = pb::get(&res, 4) {
                        let fs = pb::fields(fail.bytes())?;
                        return Ok(OperateOutcome::Failed {
                            code: pb::get(&fs, 1).map(Value::uint).unwrap_or(7022) as u32,
                            message: pb::get(&fs, 2).map(Value::str).unwrap_or("").to_string(),
                        });
                    }
                    if let Some(out) = pb::get(&res, 3) {
                        let outputs = pb::map(&pb::fields(out.bytes())?, 1)
                            .into_iter()
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                            .collect();
                        return Ok(OperateOutcome::Completed { outputs });
                    }
                    let rp = pb::get(&res, 2).map(Value::str).unwrap_or("").to_string();
                    req_obj_path = Some(rp);
                    continue;
                }

                // Match Notify(OperationComplete) by unique command_key.
                if hdr_ty == NOTIFY
                    && let Some(req) = pb::get(&body, 1).and_then(|v| pb::fields(v.bytes()).ok())
                    && let Some(notify) = pb::get(&req, 8).and_then(|v| pb::fields(v.bytes()).ok())
                    && let Some(oc) = pb::get(&notify, 7).and_then(|v| pb::fields(v.bytes()).ok())
                    && pb::get(&oc, 3).map(Value::str) == Some(command_key.as_str())
                {
                    if let Some(fail) = pb::get(&oc, 5) {
                        let fs = pb::fields(fail.bytes())?;
                        return Ok(OperateOutcome::Failed {
                            code: pb::get(&fs, 1).map(Value::uint).unwrap_or(7022) as u32,
                            message: pb::get(&fs, 2).map(Value::str).unwrap_or("").to_string(),
                        });
                    }
                    let outputs = pb::get(&oc, 4)
                        .and_then(|v| pb::fields(v.bytes()).ok())
                        .map(|o| {
                            pb::map(&o, 1)
                                .into_iter()
                                .map(|(k, v)| (k.to_string(), v.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    return Ok(OperateOutcome::Completed { outputs });
                }
            }
        }
    }
}
