//! Shared USP Broker bridge with auto-reconnect and bounded TTL read cache.
//!
//! Keeps at most two concurrent UDS connections (well under typical Broker limits):
//! one persistent connection for `Get`, `GetSupportedDM`, `GetInstances`, `Set`,
//! `Add`, and `Delete`, and one short-lived connection per `Operate` command so
//! slow diagnostics never block read requests.

pub mod client;
pub mod pb;
pub mod uds;

pub use client::{
    FoundPath, InstanceEntry, InstancesResult, OperateOutcome, SupportedCommand, SupportedDmResult,
    SupportedEvent, SupportedObject, SupportedParam, UspClient, UspError,
};

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_CACHE_ENTRIES: usize = 12;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

struct CacheEntry {
    at: Instant,
    data: Vec<FoundPath>,
}

pub struct UspBridge {
    socket_override: Option<String>,
    endpoint_id: String,
    cache_ttl: Duration,
    operate_timeout: Duration,
    client: Mutex<Option<UspClient>>,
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
        f: impl Fn(&mut UspClient) -> Result<T, UspError>,
    ) -> Result<T, UspError> {
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(UspClient::connect(
                self.socket_override.as_deref(),
                &self.endpoint_id,
                IO_TIMEOUT,
            )?);
        }
        let first = f(guard.as_mut().expect("client initialized"));
        match first {
            Err(UspError::Io(_)) => {
                // Reconnect once if the Broker restarted or closed an idle socket.
                *guard = Some(UspClient::connect(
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
        self.with_client(|c| c.get(paths))
    }

    pub fn get(&self, paths: &[&str]) -> Result<Vec<FoundPath>, UspError> {
        if self.cache_ttl.is_zero() {
            return self.with_client(|c| c.get(paths));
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
        let res = self.with_client(|c| c.get(paths))?;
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
        paths: &[&str],
        first_level_only: bool,
        return_commands: bool,
        return_events: bool,
        return_params: bool,
    ) -> Result<Vec<SupportedDmResult>, UspError> {
        self.with_client(|c| {
            c.get_supported_dm(
                paths,
                first_level_only,
                return_commands,
                return_events,
                return_params,
            )
        })
    }

    pub fn get_instances(
        &self,
        paths: &[&str],
        first_level_only: bool,
    ) -> Result<Vec<InstancesResult>, UspError> {
        self.with_client(|c| c.get_instances(paths, first_level_only))
    }

    pub fn set(&self, objects: &[(&str, &[(&str, &str)])]) -> Result<(), UspError> {
        let res = self.with_client(|c| c.set(objects));
        self.invalidate_cache();
        res
    }

    pub fn add(&self, table: &str, params: &[(&str, &str)]) -> Result<String, UspError> {
        let res = self.with_client(|c| c.add(table, params));
        self.invalidate_cache();
        res
    }

    pub fn delete(&self, paths: &[&str]) -> Result<Vec<String>, UspError> {
        let res = self.with_client(|c| c.delete(paths));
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
            UspClient::connect(self.socket_override.as_deref(), &ep, self.operate_timeout)?;
        let res = client.operate(command, args, self.operate_timeout);
        self.invalidate_cache();
        res
    }
}
