//! Authentication, PBKDF2-HMAC-SHA256 hashing, bounded in-memory sessions, CSRF, and throttling.

use crate::config::Config;
use crate::sanitize::clean_text;
use hmac::Hmac;
use pbkdf2::pbkdf2_hmac;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

pub const DEFAULT_PBKDF2_ITERS: u32 = 210_000;
const MIN_PBKDF2_ITERS: u32 = 10_000;
const MAX_PBKDF2_ITERS: u32 = 2_000_000;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
const MAX_SESSIONS: usize = 16;
const SESSION_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
const SESSION_ABS_TTL: Duration = Duration::from_secs(8 * 60 * 60);
const MAX_RATE_ENTRIES: usize = 64;
const LOCKOUT_THRESHOLD: u32 = 5;
const LOCKOUT_BASE_SECS: u64 = 30;
const LOCKOUT_MAX_SECS: u64 = 900;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAuth {
    username: String,
    password_hash: String,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub csrf: String,
    pub username: String,
    pub created_at: Instant,
    pub last_seen: Instant,
}

struct RateEntry {
    failures: u32,
    locked_until: Option<Instant>,
    last_attempt: Instant,
}

pub struct AuthState {
    username: String,
    password_hash: Option<String>,
    allow_password_change: bool,
    auth_file: PathBuf,
    sessions: Vec<Session>,
    limiter: HashMap<IpAddr, RateEntry>,
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(input: &str) -> Option<Vec<u8>> {
    if !input.len().is_multiple_of(2) {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn random_hex(len: usize) -> String {
    let mut buf = vec![0u8; len];
    OsRng.fill_bytes(&mut buf);
    hex_encode(&buf)
}

/// Computes a PHC-style PBKDF2-HMAC-SHA256 string (`pbkdf2$sha256$<iters>$<salt>$<hash>`).
pub fn hash_password(password: &str, iters: u32) -> String {
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let mut out = [0u8; HASH_LEN];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iters, &mut out);
    format!(
        "pbkdf2$sha256${iters}${}${}",
        hex_encode(&salt),
        hex_encode(&out)
    )
}

/// Validates format of a stored `pbkdf2$sha256$<iters>$<salt>$<hash>` string.
pub fn parse_password_hash(stored: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 5 || parts[0] != "pbkdf2" || parts[1] != "sha256" {
        return None;
    }
    let iters: u32 = parts[2].parse().ok()?;
    if !(MIN_PBKDF2_ITERS..=MAX_PBKDF2_ITERS).contains(&iters) {
        return None;
    }
    let salt = hex_decode(parts[3])?;
    let expected = hex_decode(parts[4])?;
    if salt.len() < 8 || expected.len() != HASH_LEN {
        return None;
    }
    Some((iters, salt, expected))
}

/// Verifies a plaintext password against a stored PBKDF2-HMAC-SHA256 hash in constant time.
pub fn verify_password(password: &str, stored: &str) -> bool {
    let Some((iters, salt, expected)) = parse_password_hash(stored) else {
        return false;
    };
    let mut derived = [0u8; HASH_LEN];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iters, &mut derived);
    derived.ct_eq(&expected[..]).into()
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    ab.ct_eq(bb).into()
}

/// Writes a single-line structured audit event to stderr (captured by the gateway in-memory log).
pub fn audit_log(event: &str, client_ip: IpAddr, detail: &str) {
    let safe_event = clean_text(event, 48);
    let safe_detail = clean_text(detail, 160);
    eprintln!("audit event={safe_event} client={client_ip} detail=\"{safe_detail}\"");
}

pub enum LoginResult {
    Ok(Session),
    InvalidCredentials,
    NotConfigured,
    LockedOut { retry_after_secs: u64 },
}

pub struct AuthManager {
    inner: Mutex<AuthState>,
}

impl AuthManager {
    pub fn from_config(cfg: &Config) -> Result<Self, String> {
        let auth_file = cfg.data_dir.join("auth.json");
        let mut username = cfg.username.clone();
        let mut password_hash: Option<String> = None;

        if auth_file.exists()
            && let Ok(text) = fs::read_to_string(&auth_file)
            && let Ok(stored) = serde_json::from_str::<StoredAuth>(&text)
            && parse_password_hash(&stored.password_hash).is_some()
        {
            username = clean_text(&stored.username, 64);
            password_hash = Some(stored.password_hash);
        }

        if password_hash.is_none() {
            if let Some(ref hash) = cfg.password_hash {
                if parse_password_hash(hash).is_none() {
                    return Err("UI_PASSWORD_HASH is not a valid pbkdf2$sha256 hash".into());
                }
                password_hash = Some(hash.clone());
            } else if let Some(ref plain) = cfg.password_plain {
                password_hash = Some(hash_password(plain, DEFAULT_PBKDF2_ITERS));
            }
        }

        // Prevent unused warning on hmac import when pbkdf2 feature re-exports it.
        let _ = std::marker::PhantomData::<Hmac<Sha256>>;

        Ok(Self {
            inner: Mutex::new(AuthState {
                username,
                password_hash,
                allow_password_change: cfg.allow_password_change,
                auth_file,
                sessions: Vec::new(),
                limiter: HashMap::new(),
            }),
        })
    }

    pub fn is_configured(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .password_hash
            .is_some()
    }

    pub fn allow_password_change(&self) -> bool {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.allow_password_change && st.password_hash.is_some()
    }

    pub fn login(&self, client_ip: IpAddr, username: &str, password: &str) -> LoginResult {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();

        let Some(ref stored_hash) = st.password_hash.clone() else {
            return LoginResult::NotConfigured;
        };

        if let Some(entry) = st.limiter.get(&client_ip)
            && let Some(until) = entry.locked_until
            && until > now
        {
            let secs = until.duration_since(now).as_secs().max(1);
            return LoginResult::LockedOut {
                retry_after_secs: secs,
            };
        }

        let user_ok = constant_time_eq(username, &st.username);
        let pass_ok = verify_password(password, stored_hash);
        if !(user_ok && pass_ok) {
            if !st.limiter.contains_key(&client_ip)
                && st.limiter.len() >= MAX_RATE_ENTRIES
                && let Some(oldest_ip) = st
                    .limiter
                    .iter()
                    .min_by_key(|(_, e)| e.last_attempt)
                    .map(|(ip, _)| *ip)
            {
                st.limiter.remove(&oldest_ip);
            }
            let entry = st.limiter.entry(client_ip).or_insert(RateEntry {
                failures: 0,
                locked_until: None,
                last_attempt: now,
            });
            entry.failures = entry.failures.saturating_add(1);
            entry.last_attempt = now;
            if entry.failures >= LOCKOUT_THRESHOLD {
                let shift = (entry.failures - LOCKOUT_THRESHOLD).min(6);
                let secs = (LOCKOUT_BASE_SECS.saturating_mul(1u64 << shift)).min(LOCKOUT_MAX_SECS);
                entry.locked_until = Some(now + Duration::from_secs(secs));
                return LoginResult::LockedOut {
                    retry_after_secs: secs,
                };
            }
            return LoginResult::InvalidCredentials;
        }

        st.limiter.remove(&client_ip);
        prune_sessions(&mut st.sessions, now);
        if st.sessions.len() >= MAX_SESSIONS
            && let Some((idx, _)) = st
                .sessions
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.last_seen)
        {
            st.sessions.remove(idx);
        }
        let session = Session {
            id: random_hex(32),
            csrf: random_hex(32),
            username: st.username.clone(),
            created_at: now,
            last_seen: now,
        };
        st.sessions.push(session.clone());
        LoginResult::Ok(session)
    }

    pub fn validate_session(&self, session_id: &str) -> Option<Session> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        prune_sessions(&mut st.sessions, now);
        for s in &mut st.sessions {
            if constant_time_eq(&s.id, session_id) {
                s.last_seen = now;
                return Some(s.clone());
            }
        }
        None
    }

    pub fn logout(&self, session_id: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.sessions.retain(|s| !constant_time_eq(&s.id, session_id));
    }

    /// Changes the local password and writes `$UI_DATA_DIR/auth.json` once atomically.
    pub fn change_password(
        &self,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), String> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.allow_password_change {
            return Err("password changes are disabled".into());
        }
        if new_password.len() < 10 || new_password.len() > 128 {
            return Err("new password must be between 10 and 128 characters".into());
        }
        let Some(ref stored_hash) = st.password_hash else {
            return Err("authentication is not configured".into());
        };
        if !verify_password(current_password, stored_hash) {
            return Err("current password is incorrect".into());
        }
        let new_hash = hash_password(new_password, DEFAULT_PBKDF2_ITERS);
        if let Some(parent) = st.auth_file.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("cannot create data directory: {e}"))?;
        }
        let payload = serde_json::to_string(&StoredAuth {
            username: st.username.clone(),
            password_hash: new_hash.clone(),
        })
        .map_err(|e| format!("serialize auth file: {e}"))?;
        let tmp = st.auth_file.with_extension("json.tmp");
        fs::write(&tmp, payload.as_bytes()).map_err(|e| format!("write auth file: {e}"))?;
        fs::rename(&tmp, &st.auth_file).map_err(|e| format!("commit auth file: {e}"))?;
        st.password_hash = Some(new_hash);
        st.sessions.clear();
        Ok(())
    }
}

fn prune_sessions(sessions: &mut Vec<Session>, now: Instant) {
    sessions.retain(|s| {
        now.saturating_duration_since(s.last_seen) < SESSION_IDLE_TTL
            && now.saturating_duration_since(s.created_at) < SESSION_ABS_TTL
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn test_auth(password: Option<&str>, allow_change: bool, data_dir: PathBuf) -> AuthManager {
        let cfg = Config {
            password_plain: password.map(str::to_string),
            allow_password_change: allow_change,
            data_dir,
            ..Config::default()
        };
        AuthManager::from_config(&cfg).unwrap()
    }

    #[test]
    fn fail_closed_when_unconfigured() {
        let dir = std::env::temp_dir().join(format!("dot1os-ui-auth-none-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let auth = test_auth(None, false, dir);
        assert!(!auth.is_configured());
        assert!(matches!(
            auth.login(IpAddr::V4(Ipv4Addr::LOCALHOST), "admin", "admin"),
            LoginResult::NotConfigured
        ));
    }

    #[test]
    fn pbkdf2_login_sessions_and_lockout() {
        let dir = std::env::temp_dir().join(format!("dot1os-ui-auth-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let auth = test_auth(Some("correct-horse-battery"), false, dir.clone());
        let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));

        assert!(matches!(
            auth.login(ip, "admin", "wrong"),
            LoginResult::InvalidCredentials
        ));
        let session = match auth.login(ip, "admin", "correct-horse-battery") {
            LoginResult::Ok(s) => s,
            _ => panic!("expected login ok"),
        };
        assert!(auth.validate_session(&session.id).is_some());
        auth.logout(&session.id);
        assert!(auth.validate_session(&session.id).is_none());

        for _ in 0..4 {
            assert!(matches!(
                auth.login(ip, "admin", "wrong"),
                LoginResult::InvalidCredentials
            ));
        }
        assert!(matches!(
            auth.login(ip, "admin", "wrong"),
            LoginResult::LockedOut { .. }
        ));
        assert!(matches!(
            auth.login(ip, "admin", "correct-horse-battery"),
            LoginResult::LockedOut { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn password_change_writes_once_atomically() {
        let dir = std::env::temp_dir().join(format!("dot1os-ui-auth-chg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let auth = test_auth(Some("initial-pass-1234"), true, dir.clone());
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);

        assert!(
            auth.change_password("bad-current", "new-password-1234")
                .is_err()
        );
        auth.change_password("initial-pass-1234", "new-password-1234")
            .unwrap();
        assert!(dir.join("auth.json").exists());
        assert!(matches!(
            auth.login(ip, "admin", "initial-pass-1234"),
            LoginResult::InvalidCredentials
        ));
        assert!(matches!(
            auth.login(ip, "admin", "new-password-1234"),
            LoginResult::Ok(_)
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
