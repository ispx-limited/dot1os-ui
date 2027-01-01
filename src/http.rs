//! Bounded synchronous HTTP/1.1 server supporting `rustls` HTTPS (default) and
//! explicit opt-in plain HTTP, with strict security headers, CSRF, and Origin checks.

use crate::api::{self, ApiResponse};
use crate::auth::{AuthManager, LoginResult, Session, audit_log, constant_time_eq};
use crate::config::Config;
use crate::metrics::MetricsCollector;
use crate::sanitize::clean_text;
use crate::usp::UspBridge;
use flate2::read::GzDecoder;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_WORKERS: usize = 3;
const QUEUE_CAP: usize = 8;
#[cfg(debug_assertions)]
const WORKER_STACK_BYTES: usize = 512 * 1024;
#[cfg(not(debug_assertions))]
const WORKER_STACK_BYTES: usize = 192 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_COOKIE: &str = "dot1os_session";

const INDEX_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.html.gz"));
const STYLE_CSS_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/style.css.gz"));
const APP_JS_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app.js.gz"));
const OFL_TXT_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/OFL.txt.gz"));
const ASSET_ETAG: &str = concat!("\"", env!("UI_ASSET_HASH"), "\"");

const ISPX_ICON_PNG: &[u8] = include_bytes!("../web/assets/ispx-icon.png");
const FAVICON_PNG: &[u8] = include_bytes!("../web/assets/favicon.png");
const INTER_400: &[u8] = include_bytes!("../third_party/inter/inter-latin-400-normal.woff2");
const INTER_500: &[u8] = include_bytes!("../third_party/inter/inter-latin-500-normal.woff2");
const INTER_600: &[u8] = include_bytes!("../third_party/inter/inter-latin-600-normal.woff2");
const INTER_700: &[u8] = include_bytes!("../third_party/inter/inter-latin-700-normal.woff2");

pub struct AppState {
    pub config: Config,
    pub auth: AuthManager,
    pub usp: Arc<UspBridge>,
    pub metrics: Arc<MetricsCollector>,
    pub tls: Option<Arc<ServerConfig>>,
}

impl AppState {
    pub fn new(config: Config, tls: Option<Arc<ServerConfig>>) -> Result<Self, String> {
        let auth = AuthManager::from_config(&config)?;
        let usp = Arc::new(UspBridge::new(
            config.usp_socket.clone(),
            config.endpoint_id.clone(),
            config.cache_ttl,
            config.operate_timeout,
        ));
        let metrics = Arc::new(MetricsCollector::new(config.metrics_interval));
        Ok(Self {
            config,
            auth,
            usp,
            metrics,
            tls,
        })
    }

    pub fn is_tls(&self) -> bool {
        self.tls.is_some()
    }
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn read_request(stream: &mut (impl Read + Write)) -> Option<Request> {
    let mut reader = BufReader::with_capacity(2048, stream);
    let mut first_line = String::new();
    let mut total = 0usize;
    let n = reader.read_line(&mut first_line).ok()?;
    if n == 0 || n > MAX_HEADER_BYTES {
        return None;
    }
    total += n;
    let mut parts = first_line.trim_end().split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let version = parts.next()?;
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return None;
    }
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        total += n;
        if n == 0 || total > MAX_HEADER_BYTES {
            return None;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY_BYTES {
        return None;
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(Request {
        method,
        path: raw_path.to_string(),
        query: parse_query(raw_query),
        headers,
        body,
    })
}

fn cookie_value(req: &Request, name: &str) -> Option<String> {
    let hdr = req.headers.get("cookie")?;
    for part in hdr.split(';') {
        if let Some((k, v)) = part.trim().split_once('=')
            && k == name
        {
            return Some(v.to_string());
        }
    }
    None
}

fn accept_gzip(req: &Request) -> bool {
    req.headers
        .get("accept-encoding")
        .is_some_and(|v| v.contains("gzip"))
}

fn origin_ok(req: &Request) -> bool {
    let host = req.headers.get("host").map(String::as_str).unwrap_or("");
    let origin = req
        .headers
        .get("origin")
        .or_else(|| req.headers.get("referer"));
    let Some(raw) = origin else {
        // Non-browser API clients (curl, test harnesses) may omit Origin; CSRF token still applies.
        return true;
    };
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .unwrap_or(raw);
    let origin_host = rest.split('/').next().unwrap_or("");
    !host.is_empty() && origin_host.eq_ignore_ascii_case(host)
}

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
}

fn write_response(
    stream: &mut impl Write,
    status: u16,
    content_type: &str,
    extra_headers: &str,
    body: &[u8],
    is_tls: bool,
    cache_control: &str,
) {
    let hsts = if is_tls {
        "Strict-Transport-Security: max-age=31536000\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\n\
Content-Type: {content_type}\r\n\
Content-Length: {}\r\n\
Connection: close\r\n\
Cache-Control: {cache_control}\r\n\
X-Content-Type-Options: nosniff\r\n\
X-Frame-Options: DENY\r\n\
Referrer-Policy: no-referrer\r\n\
Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'\r\n\
{hsts}{extra_headers}\r\n",
        status_text(status),
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json(stream: &mut impl Write, resp: &ApiResponse, extra_headers: &str, is_tls: bool) {
    let body = serde_json::to_vec(&resp.body).unwrap_or_else(|_| b"{}".to_vec());
    write_response(
        stream,
        resp.status,
        "application/json; charset=utf-8",
        extra_headers,
        &body,
        is_tls,
        "no-store",
    );
}

fn session_cookie_header(value: &str, is_tls: bool, clear: bool) -> String {
    let secure = if is_tls { "; Secure" } else { "" };
    if clear {
        format!(
            "Set-Cookie: {SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{secure}\r\n"
        )
    } else {
        format!(
            "Set-Cookie: {SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/{secure}\r\n"
        )
    }
}

fn require_auth(state: &AppState, req: &Request, mutating: bool) -> Result<Session, ApiResponse> {
    let Some(sid) = cookie_value(req, SESSION_COOKIE) else {
        return Err(ApiResponse::err(401, "unauthorized", "Sign in required."));
    };
    let Some(session) = state.auth.validate_session(&sid) else {
        return Err(ApiResponse::err(401, "unauthorized", "Session expired."));
    };
    if mutating {
        if !origin_ok(req) {
            return Err(ApiResponse::err(
                403,
                "origin_mismatch",
                "Cross-origin request rejected.",
            ));
        }
        let provided = req
            .headers
            .get("x-csrf-token")
            .map(String::as_str)
            .unwrap_or("");
        if !constant_time_eq(provided, &session.csrf) {
            return Err(ApiResponse::err(
                403,
                "csrf_invalid",
                "Missing or invalid CSRF token.",
            ));
        }
    }
    Ok(session)
}

fn branding_json(cfg: &Config) -> Value {
    let has_custom_logo = cfg.branding.logo_path.as_ref().is_some_and(|p| p.is_file());
    json!({
        "name": cfg.branding.name,
        "subtitle": cfg.branding.subtitle,
        "logo_url": if has_custom_logo { "/assets/brand-logo" } else { "/assets/ispx-icon.png" },
        "support_url": cfg.branding.support_url,
        "support_text": cfg.branding.support_text,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

struct Asset<'a> {
    content_type: &'a str,
    gz: &'a [u8],
    cache: &'a str,
    etag: Option<&'a str>,
}

fn serve_asset(stream: &mut impl Write, req: &Request, is_tls: bool, asset: Asset<'_>) {
    if let Some(tag) = asset.etag
        && req
            .headers
            .get("if-none-match")
            .is_some_and(|v| v.trim() == tag)
    {
        let extra = format!("ETag: {tag}\r\nVary: Accept-Encoding\r\n");
        return write_response(
            stream,
            304,
            asset.content_type,
            &extra,
            b"",
            is_tls,
            asset.cache,
        );
    }
    let etag_hdr = asset
        .etag
        .map(|t| format!("ETag: {t}\r\n"))
        .unwrap_or_default();
    let head_only = req.method == "HEAD";
    if accept_gzip(req) {
        let extra = format!("{etag_hdr}Content-Encoding: gzip\r\nVary: Accept-Encoding\r\n");
        let body = if head_only { b"".as_slice() } else { asset.gz };
        write_response(
            stream,
            200,
            asset.content_type,
            &extra,
            body,
            is_tls,
            asset.cache,
        );
    } else {
        let extra = format!("{etag_hdr}Vary: Accept-Encoding\r\n");
        if head_only {
            return write_response(
                stream,
                200,
                asset.content_type,
                &extra,
                b"",
                is_tls,
                asset.cache,
            );
        }
        let mut raw = Vec::new();
        if GzDecoder::new(asset.gz).read_to_end(&mut raw).is_err() {
            let resp = ApiResponse::err(500, "asset_error", "Failed to read embedded asset.");
            return write_json(stream, &resp, "", is_tls);
        }
        write_response(
            stream,
            200,
            asset.content_type,
            &extra,
            &raw,
            is_tls,
            asset.cache,
        );
    }
}

fn handle_connection(state: &AppState, stream: &mut (impl Read + Write), client_ip: IpAddr) {
    let is_tls = state.is_tls();
    let Some(req) = read_request(stream) else {
        let resp = ApiResponse::err(400, "bad_request", "Invalid or oversized HTTP request.");
        write_json(stream, &resp, "", is_tls);
        return;
    };

    // Static public assets (GET and HEAD).
    if req.method == "GET" || req.method == "HEAD" {
        match req.path.as_str() {
            "/" => {
                return serve_asset(
                    stream,
                    &req,
                    is_tls,
                    Asset {
                        content_type: "text/html; charset=utf-8",
                        gz: INDEX_HTML_GZ,
                        cache: "no-cache",
                        etag: Some(ASSET_ETAG),
                    },
                );
            }
            "/style.css" => {
                return serve_asset(
                    stream,
                    &req,
                    is_tls,
                    Asset {
                        content_type: "text/css; charset=utf-8",
                        gz: STYLE_CSS_GZ,
                        cache: "no-cache",
                        etag: Some(ASSET_ETAG),
                    },
                );
            }
            "/app.js" => {
                return serve_asset(
                    stream,
                    &req,
                    is_tls,
                    Asset {
                        content_type: "application/javascript; charset=utf-8",
                        gz: APP_JS_GZ,
                        cache: "no-cache",
                        etag: Some(ASSET_ETAG),
                    },
                );
            }
            "/theme.css" => {
                let css = state.config.theme_css();
                let extra = format!("ETag: {ASSET_ETAG}\r\n");
                let body = if req.method == "HEAD" {
                    b"".as_slice()
                } else {
                    css.as_bytes()
                };
                return write_response(
                    stream,
                    200,
                    "text/css; charset=utf-8",
                    &extra,
                    body,
                    is_tls,
                    "no-cache",
                );
            }
            "/licenses" => {
                return serve_asset(
                    stream,
                    &req,
                    is_tls,
                    Asset {
                        content_type: "text/plain; charset=utf-8",
                        gz: OFL_TXT_GZ,
                        cache: "public, max-age=3600",
                        etag: None,
                    },
                );
            }
            "/assets/ispx-icon.png" => {
                return write_response(
                    stream,
                    200,
                    "image/png",
                    "",
                    ISPX_ICON_PNG,
                    is_tls,
                    "public, max-age=86400",
                );
            }
            "/assets/favicon.png" => {
                return write_response(
                    stream,
                    200,
                    "image/png",
                    "",
                    FAVICON_PNG,
                    is_tls,
                    "public, max-age=86400",
                );
            }
            "/assets/brand-logo" => {
                if let Some(ref p) = state.config.branding.logo_path
                    && let Ok(meta) = fs::metadata(p)
                    && meta.len() <= 64 * 1024
                    && let Ok(bytes) = fs::read(p)
                {
                    let ctype = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
                        "image/svg+xml"
                    } else {
                        "image/png"
                    };
                    return write_response(
                        stream,
                        200,
                        ctype,
                        "",
                        &bytes,
                        is_tls,
                        "public, max-age=3600",
                    );
                }
                return write_response(
                    stream,
                    200,
                    "image/png",
                    "",
                    ISPX_ICON_PNG,
                    is_tls,
                    "public, max-age=3600",
                );
            }
            "/fonts/inter-400.woff2" => {
                return write_response(
                    stream,
                    200,
                    "font/woff2",
                    "",
                    INTER_400,
                    is_tls,
                    "public, max-age=86400",
                );
            }
            "/fonts/inter-500.woff2" => {
                return write_response(
                    stream,
                    200,
                    "font/woff2",
                    "",
                    INTER_500,
                    is_tls,
                    "public, max-age=86400",
                );
            }
            "/fonts/inter-600.woff2" => {
                return write_response(
                    stream,
                    200,
                    "font/woff2",
                    "",
                    INTER_600,
                    is_tls,
                    "public, max-age=86400",
                );
            }
            "/fonts/inter-700.woff2" => {
                return write_response(
                    stream,
                    200,
                    "font/woff2",
                    "",
                    INTER_700,
                    is_tls,
                    "public, max-age=86400",
                );
            }
            "/api/health" => {
                return write_json(
                    stream,
                    &ApiResponse::ok(json!({ "status": "ok" })),
                    "",
                    is_tls,
                );
            }
            "/api/auth/me" => {
                let session = cookie_value(&req, SESSION_COOKIE)
                    .and_then(|sid| state.auth.validate_session(&sid));
                let body = match session {
                    Some(s) => json!({
                        "configured": state.auth.is_configured(),
                        "authenticated": true,
                        "username": s.username,
                        "csrf": s.csrf,
                        "allow_password_change": state.auth.allow_password_change(),
                        "branding": branding_json(&state.config),
                    }),
                    None => json!({
                        "configured": state.auth.is_configured(),
                        "authenticated": false,
                        "allow_password_change": state.auth.allow_password_change(),
                        "branding": branding_json(&state.config),
                    }),
                };
                return write_json(stream, &ApiResponse::ok(body), "", is_tls);
            }
            _ => {}
        }
    }

    // Auth endpoints.
    if req.path == "/api/auth/login" {
        if req.method != "POST" {
            let r = ApiResponse::err(405, "method_not_allowed", "Use POST.");
            return write_json(stream, &r, "Allow: POST\r\n", is_tls);
        }
        if !origin_ok(&req) {
            let r = ApiResponse::err(403, "origin_mismatch", "Cross-origin request rejected.");
            return write_json(stream, &r, "", is_tls);
        }
        let payload = match api::parse_json_body(&req.body) {
            Ok(v) => v,
            Err(r) => return write_json(stream, &r, "", is_tls),
        };
        let username = api::get_str(&payload, "username").unwrap_or("");
        let password = api::get_str(&payload, "password").unwrap_or("");
        return match state.auth.login(client_ip, username, password) {
            LoginResult::Ok(s) => {
                audit_log(
                    "login_ok",
                    client_ip,
                    &format!("user={}", clean_text(&s.username, 32)),
                );
                let cookie = session_cookie_header(&s.id, is_tls, false);
                let resp = ApiResponse::ok(json!({
                    "authenticated": true,
                    "username": s.username,
                    "csrf": s.csrf,
                }));
                write_json(stream, &resp, &cookie, is_tls);
            }
            LoginResult::InvalidCredentials => {
                audit_log("login_failed", client_ip, "invalid credentials");
                let r =
                    ApiResponse::err(401, "invalid_credentials", "Invalid username or password.");
                write_json(stream, &r, "", is_tls);
            }
            LoginResult::NotConfigured => {
                let r = ApiResponse::err(
                    503,
                    "not_configured",
                    "No password configured. Set UI_PASSWORD_HASH or UI_PASSWORD.",
                );
                write_json(stream, &r, "", is_tls);
            }
            LoginResult::LockedOut { retry_after_secs } => {
                audit_log(
                    "login_locked",
                    client_ip,
                    &format!("retry_after={retry_after_secs}"),
                );
                let extra = format!("Retry-After: {retry_after_secs}\r\n");
                let r = ApiResponse::err(
                    429,
                    "locked_out",
                    format!("Too many failed attempts. Retry in {retry_after_secs} seconds."),
                );
                write_json(stream, &r, &extra, is_tls);
            }
        };
    }

    if req.path == "/api/auth/logout" {
        if req.method != "POST" {
            let r = ApiResponse::err(405, "method_not_allowed", "Use POST.");
            return write_json(stream, &r, "Allow: POST\r\n", is_tls);
        }
        if !origin_ok(&req) {
            let r = ApiResponse::err(403, "origin_mismatch", "Cross-origin request rejected.");
            return write_json(stream, &r, "", is_tls);
        }
        if let Some(sid) = cookie_value(&req, SESSION_COOKIE) {
            state.auth.logout(&sid);
        }
        audit_log("logout", client_ip, "session ended");
        let clear = session_cookie_header("", is_tls, true);
        return write_json(
            stream,
            &ApiResponse::ok(json!({ "ok": true })),
            &clear,
            is_tls,
        );
    }

    // Protected API routes.
    let mutating = matches!(req.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    let _session = match require_auth(state, &req, mutating) {
        Ok(s) => s,
        Err(r) => return write_json(stream, &r, "", is_tls),
    };

    let resp = match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api/auth/password") => {
            let payload = match api::parse_json_body(&req.body) {
                Ok(v) => v,
                Err(r) => return write_json(stream, &r, "", is_tls),
            };
            let cur = api::get_str(&payload, "current_password").unwrap_or("");
            let next = api::get_str(&payload, "new_password").unwrap_or("");
            match state.auth.change_password(cur, next) {
                Ok(()) => {
                    audit_log("password_changed", client_ip, "persisted to auth.json");
                    let clear = session_cookie_header("", is_tls, true);
                    return write_json(
                        stream,
                        &ApiResponse::ok(json!({ "ok": true, "reauth": true })),
                        &clear,
                        is_tls,
                    );
                }
                Err(msg) => ApiResponse::err(400, "password_change_failed", msg),
            }
        }
        ("GET", "/api/overview") => api::overview::get_overview(&state.usp),
        ("GET", "/api/metrics") => ApiResponse::ok(state.metrics.snapshot()),
        ("GET", "/api/metrics/clients") => ApiResponse::ok(
            state
                .metrics
                .clients_snapshot(req.query.get("mac").map(String::as_str)),
        ),
        ("GET", "/api/topology") => api::topology::get_topology(&state.usp, &state.metrics),
        ("POST", "/api/overview/friendly-name") => {
            audit_log(
                "set_friendly_name",
                client_ip,
                "Device.DeviceInfo.FriendlyName",
            );
            api::overview::set_friendly_name(&state.usp, &req.body)
        }
        ("POST", "/api/overview/apps/state") => {
            audit_log(
                "set_app_state",
                client_ip,
                "ExecutionUnit.SetRequestedState",
            );
            api::overview::set_app_state(&state.usp, &req.body)
        }
        ("GET", "/api/network") => api::network::get_network(&state.usp),
        ("POST", "/api/network/dhcp") => {
            audit_log("update_dhcp", client_ip, "Device.DHCPv4.Server.Pool");
            api::network::update_dhcp_pool(&state.usp, &req.body)
        }
        ("POST", "/api/network/port-mapping") => {
            audit_log("add_port_mapping", client_ip, "Device.NAT.PortMapping");
            api::network::add_port_mapping(&state.usp, &req.body)
        }
        ("DELETE", "/api/network/port-mapping") => {
            let path = req.query.get("path").map(String::as_str).unwrap_or("");
            audit_log("del_port_mapping", client_ip, path);
            api::network::delete_port_mapping(&state.usp, path)
        }
        ("POST", "/api/network/pinhole") => {
            audit_log("add_pinhole", client_ip, "Device.Firewall.Pinhole");
            api::network::add_pinhole(&state.usp, &req.body)
        }
        ("DELETE", "/api/network/pinhole") => {
            let path = req.query.get("path").map(String::as_str).unwrap_or("");
            audit_log("del_pinhole", client_ip, path);
            api::network::delete_pinhole(&state.usp, path)
        }
        ("GET", "/api/wifi") => api::wifi::get_wifi(&state.usp),
        ("POST", "/api/wifi/radio") => {
            audit_log("update_wifi_radio", client_ip, "Device.WiFi.Radio");
            api::wifi::update_radio(&state.usp, &req.body)
        }
        ("POST", "/api/wifi/network") => {
            audit_log(
                "update_wifi_network",
                client_ip,
                "Device.WiFi.SSID/AccessPoint",
            );
            api::wifi::update_network(&state.usp, &req.body)
        }
        ("POST", "/api/diagnostics/ping") => {
            audit_log("diag_ping", client_ip, "IPPing");
            api::diagnostics::run_ping(&state.usp, &req.body)
        }
        ("POST", "/api/diagnostics/traceroute") => {
            audit_log("diag_traceroute", client_ip, "TraceRoute");
            api::diagnostics::run_traceroute(&state.usp, &req.body)
        }
        ("POST", "/api/diagnostics/nslookup") => {
            audit_log("diag_nslookup", client_ip, "NSLookupDiagnostics");
            api::diagnostics::run_nslookup(&state.usp, &req.body)
        }
        ("POST", "/api/diagnostics/neighbor-scan") => {
            audit_log("diag_neighbor_scan", client_ip, "NeighboringWiFiDiagnostic");
            api::diagnostics::run_neighbor_scan(&state.usp)
        }
        ("GET", "/api/diagnostics/logs") => api::diagnostics::get_logs(&state.usp),
        ("GET", "/api/explorer/schema") => {
            let path = req
                .query
                .get("path")
                .map(String::as_str)
                .unwrap_or("Device.");
            api::explorer::get_schema(&state.usp, path)
        }
        ("GET", "/api/explorer/values") => {
            let path = req.query.get("path").map(String::as_str).unwrap_or("");
            api::explorer::get_values(&state.usp, path)
        }
        _ => ApiResponse::err(404, "not_found", "Endpoint not found."),
    };

    write_json(stream, &resp, "", is_tls);
}

pub fn serve(listener: TcpListener, state: Arc<AppState>) -> io::Result<()> {
    MetricsCollector::start_background(Arc::clone(&state.metrics), Arc::clone(&state.usp));
    let (tx, rx) = mpsc::sync_channel::<(TcpStream, IpAddr)>(QUEUE_CAP);
    let rx = Arc::new(Mutex::new(rx));

    // Fixed worker pool prevents per-request thread stacks and allocator arena growth.
    for i in 0..MAX_WORKERS {
        let rx_c = Arc::clone(&rx);
        let state_c = Arc::clone(&state);
        std::thread::Builder::new()
            .name(format!("http-{i}"))
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                loop {
                    let job = {
                        let guard = rx_c.lock().unwrap_or_else(|e| e.into_inner());
                        guard.recv()
                    };
                    let Ok((stream, client_ip)) = job else { break };
                    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    if let Some(ref tls_cfg) = state_c.tls {
                        if let Ok(conn) = ServerConnection::new(Arc::clone(tls_cfg)) {
                            let mut tls_stream = StreamOwned::new(conn, stream);
                            handle_connection(&state_c, &mut tls_stream, client_ip);
                        }
                    } else {
                        let mut plain = stream;
                        handle_connection(&state_c, &mut plain, client_ip);
                    }
                }
            })?;
    }

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let client_ip = stream
            .peer_addr()
            .map(|a| a.ip())
            .unwrap_or_else(|_| IpAddr::from([0, 0, 0, 0]));
        let _ = tx.try_send((stream, client_ip));
    }
    Ok(())
}
