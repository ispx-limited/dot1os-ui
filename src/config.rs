//! Runtime configuration loaded from `UI_*` environment variables.

use crate::sanitize::{clean_text, is_hex_color, is_safe_url};
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_PRIMARY_COLOR: &str = "#E53935";
pub const DEFAULT_PRIMARY_HOVER: &str = "#C62828";
pub const DEFAULT_PRIMARY_DARK: &str = "#9B1C1C";

#[derive(Debug, Clone)]
pub struct Branding {
    pub name: String,
    pub subtitle: String,
    pub primary_color: String,
    pub primary_hover: String,
    pub primary_dark: String,
    pub logo_path: Option<PathBuf>,
    pub support_url: Option<String>,
    pub support_text: String,
}

impl Default for Branding {
    fn default() -> Self {
        Self {
            name: "ispx".into(),
            subtitle: "Gateway".into(),
            primary_color: DEFAULT_PRIMARY_COLOR.into(),
            primary_hover: DEFAULT_PRIMARY_HOVER.into(),
            primary_dark: DEFAULT_PRIMARY_DARK.into(),
            logo_path: None,
            support_url: None,
            support_text: "Support".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub listen_addr: String,
    pub allow_insecure_http: bool,
    pub usp_socket: Option<String>,
    pub endpoint_id: String,
    pub username: String,
    pub password_hash: Option<String>,
    pub password_plain: Option<String>,
    pub allow_password_change: bool,
    pub data_dir: PathBuf,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub tls_san_ips: Vec<String>,
    pub branding: Branding,
    pub cache_ttl: Duration,
    pub operate_timeout: Duration,
    pub metrics_interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:8443".into(),
            allow_insecure_http: false,
            usp_socket: None,
            endpoint_id: "os::dot1os-ui".into(),
            username: "admin".into(),
            password_hash: None,
            password_plain: None,
            allow_password_change: false,
            data_dir: PathBuf::from("/data"),
            tls_cert: None,
            tls_key: None,
            tls_san_ips: Vec::new(),
            branding: Branding::default(),
            cache_ttl: Duration::from_secs(3),
            operate_timeout: Duration::from_secs(30),
            metrics_interval: Duration::from_secs(10),
        }
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_bool(name: &str, default: bool) -> Result<bool, String> {
    match env_nonempty(name).as_deref() {
        None => Ok(default),
        Some("true" | "1" | "yes") => Ok(true),
        Some("false" | "0" | "no") => Ok(false),
        Some(other) => Err(format!("{name} must be true or false, got '{other}'")),
    }
}

fn parse_range(name: &str, default: u64, min: u64, max: u64) -> Result<u64, String> {
    match env_nonempty(name) {
        None => Ok(default),
        Some(raw) => {
            let n: u64 = raw
                .parse()
                .map_err(|_| format!("{name} must be an integer between {min} and {max}"))?;
            if !(min..=max).contains(&n) {
                return Err(format!("{name} must be between {min} and {max}"));
            }
            Ok(n)
        }
    }
}

fn parse_color(name: &str, default: &str) -> Result<String, String> {
    match env_nonempty(name) {
        None => Ok(default.into()),
        Some(val) if is_hex_color(&val) => Ok(val),
        Some(other) => Err(format!("{name} must be #RRGGBB hex, got '{other}'")),
    }
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let data_dir = env_nonempty("UI_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data"));

        let logo_path = match env_nonempty("UI_LOGO_PATH") {
            None => None,
            Some(raw) => {
                let p = PathBuf::from(&raw);
                let resolved = if p.is_absolute() { p } else { data_dir.join(p) };
                if raw.contains("..") {
                    return Err("UI_LOGO_PATH must not contain '..'".into());
                }
                Some(resolved)
            }
        };

        let support_url = match env_nonempty("UI_SUPPORT_URL") {
            None => None,
            Some(u) if is_safe_url(&u) => Some(u),
            Some(_) => return Err("UI_SUPPORT_URL must start with https:// or http://".into()),
        };

        let tls_cert = env_nonempty("UI_TLS_CERT").map(PathBuf::from);
        let tls_key = env_nonempty("UI_TLS_KEY").map(PathBuf::from);
        if tls_cert.is_some() != tls_key.is_some() {
            return Err("UI_TLS_CERT and UI_TLS_KEY must both be set or both omitted".into());
        }

        let tls_san_ips = env_nonempty("UI_TLS_SAN_IPS")
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let username = env_nonempty("UI_USERNAME")
            .map(|u| clean_text(&u, 64))
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| "admin".into());

        let endpoint_id = env_nonempty("UI_ENDPOINT_ID").unwrap_or_else(|| "os::dot1os-ui".into());
        if endpoint_id.matches(':').count() != 2 || endpoint_id.len() > 64 {
            return Err(
                "UI_ENDPOINT_ID must be a valid USP endpoint ID (e.g. os::dot1os-ui)".into(),
            );
        }

        let branding = Branding {
            name: env_nonempty("UI_BRAND_NAME")
                .map(|v| clean_text(&v, 48))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "ispx".into()),
            subtitle: env_nonempty("UI_BRAND_SUBTITLE")
                .map(|v| clean_text(&v, 64))
                .unwrap_or_else(|| "Gateway".into()),
            primary_color: parse_color("UI_PRIMARY_COLOR", DEFAULT_PRIMARY_COLOR)?,
            primary_hover: parse_color("UI_PRIMARY_HOVER", DEFAULT_PRIMARY_HOVER)?,
            primary_dark: parse_color("UI_PRIMARY_DARK", DEFAULT_PRIMARY_DARK)?,
            logo_path,
            support_url,
            support_text: env_nonempty("UI_SUPPORT_TEXT")
                .map(|v| clean_text(&v, 64))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "Support".into()),
        };

        Ok(Self {
            listen_addr: env_nonempty("UI_LISTEN_ADDR").unwrap_or_else(|| "0.0.0.0:8443".into()),
            allow_insecure_http: parse_bool("UI_ALLOW_INSECURE_HTTP", false)?,
            usp_socket: env_nonempty("UI_USP_SOCKET"),
            endpoint_id,
            username,
            password_hash: env_nonempty("UI_PASSWORD_HASH"),
            password_plain: std::env::var("UI_PASSWORD").ok().filter(|v| !v.is_empty()),
            allow_password_change: parse_bool("UI_ALLOW_PASSWORD_CHANGE", false)?,
            data_dir,
            tls_cert,
            tls_key,
            tls_san_ips,
            branding,
            cache_ttl: Duration::from_secs(parse_range("UI_CACHE_TTL_SECS", 3, 0, 60)?),
            operate_timeout: Duration::from_secs(parse_range(
                "UI_OPERATE_TIMEOUT_SECS",
                30,
                5,
                120,
            )?),
            metrics_interval: Duration::from_secs(parse_range(
                "UI_METRICS_SAMPLE_SECS",
                10,
                1,
                60,
            )?),
        })
    }

    pub fn theme_css(&self) -> String {
        format!(
            ":root {{\n  --brand-primary: {};\n  --brand-primary-hover: {};\n  --brand-primary-dark: {};\n}}\n",
            self.branding.primary_color, self.branding.primary_hover, self.branding.primary_dark
        )
    }
}
