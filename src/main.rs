#![forbid(unsafe_code)]

use dot1os_ui::config::Config;
use dot1os_ui::http::{AppState, serve};
use dot1os_ui::tls;
use std::net::TcpListener;
use std::sync::Arc;

fn main() {
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dot1os-ui: config error: {e}");
            std::process::exit(2);
        }
    };

    let tls_cfg = if cfg.allow_insecure_http {
        eprintln!("dot1os-ui: warning: plain HTTP enabled via UI_ALLOW_INSECURE_HTTP=true");
        None
    } else {
        match tls::build_server_config(&cfg) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("dot1os-ui: TLS error: {e}");
                std::process::exit(2);
            }
        }
    };

    let addr = cfg.listen_addr.clone();
    let state = match AppState::new(cfg, tls_cfg) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("dot1os-ui: startup error: {e}");
            std::process::exit(2);
        }
    };

    if !state.auth.is_configured() {
        eprintln!("dot1os-ui: no password configured; login endpoint stays locked");
    }

    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dot1os-ui: bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    let scheme = if state.is_tls() { "https" } else { "http" };
    eprintln!(
        "dot1os-ui: v{} listening on {scheme}://{addr}",
        env!("CARGO_PKG_VERSION")
    );
    if let Err(e) = serve(listener, state) {
        eprintln!("dot1os-ui: server error: {e}");
        std::process::exit(1);
    }
}
