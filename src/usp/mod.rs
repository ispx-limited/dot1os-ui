//! Shared USP Broker bridge backed by `dot1os-usp` with auto-reconnect and a
//! bounded TTL read cache.
//!
//! Keeps at most two concurrent UDS connections (well under typical Broker limits):
//! one persistent connection for `Get`, `GetSupportedDM`, `GetInstances`, `Set`,
//! `Add`, and `Delete`, and one short-lived connection per `Operate` command so
//! slow diagnostics never block read requests.

pub use dot1os_usp::{
    SupportedCommand, SupportedEvent, SupportedObject, SupportedParam, ValueType, pb, uds,
};

use dot1os_usp::{BROKER_AGENT_SOCKET, Client, Error as CoreError, FALLBACK_BROKER_AGENT_SOCKET};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_CACHE_ENTRIES: usize = 12;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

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

impl From<CoreError> for UspError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::Io(e) => UspError::Io(e),
            CoreError::Usp { code, message } => UspError::Usp { code, message },
            CoreError::Protocol(_) => UspError::Malformed,
            CoreError::Timeout(_) | CoreError::Pending { .. } => UspError::Timeout,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPath {
    pub requested: String,
    pub error: Option<(u32, String)>,
    pub params: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperateOutcome {
    Completed { outputs: Vec<(String, String)> },
    Failed { code: u32, message: String },
    Pending { request_path: String },
}

fn connect_client(
    socket_override: Option<&str>,
    endpoint_id: &str,
    timeout: Duration,
) -> Result<Client, UspError> {
    let mut client = if let Some(path) = socket_override {
        match Client::connect_with_endpoint(path, endpoint_id) {
            Ok(c) => c,
            Err(CoreError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                return Err(UspError::NoSocket);
            }
            Err(e) => return Err(UspError::from(e)),
        }
    } else {
        match Client::connect_with_endpoint(BROKER_AGENT_SOCKET, endpoint_id) {
            Ok(c) => c,
            Err(CoreError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                match Client::connect_with_endpoint(FALLBACK_BROKER_AGENT_SOCKET, endpoint_id) {
                    Ok(c) => c,
                    Err(CoreError::Io(e2)) if e2.kind() == io::ErrorKind::NotFound => {
                        return Err(UspError::NoSocket);
                    }
                    Err(e2) => return Err(UspError::from(e2)),
                }
            }
            Err(e) => return Err(UspError::from(e)),
        }
    };
    client.set_timeout(timeout)?;
    Ok(client)
}

fn map_get_results(results: Vec<dot1os_usp::GetResult>) -> Vec<FoundPath> {
    results
        .into_iter()
        .map(|res| {
            let mut params = Vec::new();
            for (obj, kvs) in res.objects {
                for (k, v) in kvs {
                    params.push((format!("{obj}{k}"), v));
                }
            }
            FoundPath {
                requested: res.requested_path,
                error: res.error,
                params,
            }
        })
        .collect()
}

struct CacheEntry {
    at: Instant,
    data: Vec<FoundPath>,
}

pub struct UspBridge {
    socket_override: Option<String>,
    endpoint_id: String,
    cache_ttl: Duration,
    operate_timeout: Duration,
    client: Mutex<Option<Client>>,
    cache: Mutex<HashMap<String, CacheEntry>>,
}

impl UspBridge {
    pub fn new(
        socket_override: Option<String>,
        endpoint_id: String,
        cache_ttl: Duration,
        operate_timeout: Duration,
    ) -> Self {
        Self {
            socket_override,
            endpoint_id,
            cache_ttl,
            operate_timeout,
            client: Mutex::new(None),
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn invalidate_cache(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn with_client<T>(
        &self,
        f: impl Fn(&mut Client) -> Result<T, UspError>,
    ) -> Result<T, UspError> {
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(connect_client(
                self.socket_override.as_deref(),
                &self.endpoint_id,
                IO_TIMEOUT,
            )?);
        }
        let first = f(guard.as_mut().expect("client initialized"));
        match first {
            Err(UspError::Io(_)) => {
                // Reconnect once if the Broker restarted or closed an idle socket.
                *guard = Some(connect_client(
                    self.socket_override.as_deref(),
                    &self.endpoint_id,
                    IO_TIMEOUT,
                )?);
                f(guard.as_mut().expect("client reinitialized"))
            }
            other => other,
        }
    }

    /// Fetches paths directly from the Broker, bypassing the short read cache.
    /// Used by counter samplers where stale cached readings would produce false zero deltas.
    pub fn get_uncached(&self, paths: &[&str]) -> Result<Vec<FoundPath>, UspError> {
        self.with_client(|c| {
            let results = c.get_results(paths)?;
            Ok(map_get_results(results))
        })
    }

    pub fn get(&self, paths: &[&str]) -> Result<Vec<FoundPath>, UspError> {
        if self.cache_ttl.is_zero() {
            return self.get_uncached(paths);
        }
        let mut key_parts = paths.to_vec();
        key_parts.sort_unstable();
        let key = key_parts.join("\0");
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get(&key)
                && entry.at.elapsed() < self.cache_ttl
            {
                return Ok(entry.data.clone());
            }
        }
        let res = self.get_uncached(paths)?;
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, e| e.at.elapsed() < self.cache_ttl);
        if cache.len() >= MAX_CACHE_ENTRIES
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, e)| e.at)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(
            key,
            CacheEntry {
                at: Instant::now(),
                data: res.clone(),
            },
        );
        Ok(res)
    }

    pub fn get_supported_dm(
        &self,
        path: &str,
        first_level_only: bool,
    ) -> Result<BTreeMap<String, SupportedObject>, UspError> {
        self.with_client(|c| Ok(c.get_supported_dm(&[path], first_level_only)?))
    }

    pub fn get_instances(
        &self,
        path: &str,
        first_level_only: bool,
    ) -> Result<BTreeMap<String, BTreeMap<String, String>>, UspError> {
        self.with_client(|c| Ok(c.get_instances(&[path], first_level_only)?))
    }

    pub fn set(&self, objects: &[(&str, &[(&str, &str)])]) -> Result<(), UspError> {
        let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for &(obj, params) in objects {
            let entry = groups.entry(obj.to_string()).or_default();
            entry.extend(params.iter().map(|&(k, v)| (k.to_string(), v.to_string())));
        }
        let res = self.with_client(|c| c.set_grouped(&groups).map(|_| ()).map_err(UspError::from));
        self.invalidate_cache();
        res
    }

    pub fn add(&self, table: &str, params: &[(&str, &str)]) -> Result<String, UspError> {
        let res = self.with_client(|c| Ok(c.add(table, params)?));
        self.invalidate_cache();
        res
    }

    pub fn delete(&self, paths: &[&str]) -> Result<Vec<String>, UspError> {
        let res = self.with_client(|c| Ok(c.delete(paths)?));
        self.invalidate_cache();
        res
    }

    /// Uses a dedicated short-lived connection so async diagnostic commands never block UI reads.
    pub fn operate(
        &self,
        command: &str,
        args: &[(&str, &str)],
    ) -> Result<OperateOutcome, UspError> {
        let ep = format!("{}-op", self.endpoint_id);
        let mut client =
            connect_client(self.socket_override.as_deref(), &ep, self.operate_timeout)?;
        let res = match client.operate(command, args) {
            Ok(outputs) => Ok(OperateOutcome::Completed {
                outputs: outputs.into_iter().collect(),
            }),
            Err(CoreError::Pending { request_path, .. }) => {
                Ok(OperateOutcome::Pending { request_path })
            }
            Err(e) => Err(UspError::from(e)),
        };
        self.invalidate_cache();
        res
    }
}
