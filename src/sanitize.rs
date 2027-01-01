//! Input sanitization, bounding, and secret redaction for untrusted network and gateway data.

pub const MAX_TABLE_ROWS: usize = 256;
pub const MAX_FIELD_CHARS: usize = 128;
pub const MAX_LOG_CHARS: usize = 16_384;

/// Removes ASCII control characters and collapses whitespace newlines, clamping to `max_chars`.
pub fn clean_text(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars));
    let mut count = 0usize;
    for ch in input.chars() {
        if count >= max_chars {
            break;
        }
        let mapped = match ch {
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        out.push(mapped);
        count += 1;
    }
    out.trim().to_string()
}

/// Strips ANSI escape sequences and control characters from log output while keeping newlines and tabs.
pub fn clean_log(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars));
    let mut chars = input.chars().peekable();
    let mut count = 0usize;
    while let Some(ch) = chars.next() {
        if count >= max_chars {
            break;
        }
        if ch == '\x1b' {
            // Skip CSI escape sequence (ESC [ ... <final byte 0x40..=0x7e>).
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
            count += 1;
        }
    }
    out
}

/// True when a TR-181 parameter path may hold a credential or secret value.
pub fn is_secret_param(path: &str) -> bool {
    let p = path;
    p.ends_with(".Password")
        || p.ends_with(".KeyPassphrase")
        || p.ends_with(".SAEPassphrase")
        || p.ends_with(".PreSharedKey")
        || p.ends_with(".Key")
        || p.contains(".EnvVariable.")
        || p.contains(".X_ISPX-CO_ImageKey.")
}

/// Returns true for a safe single-label or dotted hostname or IPv4/IPv6 literal.
pub fn is_safe_host(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.len() > 253 {
        return false;
    }
    if s.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    s.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Validates a concrete TR-181 object path ending in `.` (no wildcards or search brackets).
pub fn is_safe_dm_path(path: &str) -> bool {
    if !path.starts_with("Device.") || !path.ends_with('.') || path.len() > 256 {
        return false;
    }
    if path.contains("..") {
        return false;
    }
    path.trim_end_matches('.').split('.').all(|seg| {
        seg == "{i}"
            || (!seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    })
}

/// Validates a concrete table row path matching `<prefix><digits>.`.
pub fn is_row_path(path: &str, table_prefix: &str) -> bool {
    let Some(rest) = path.strip_prefix(table_prefix) else {
        return false;
    };
    let Some(num) = rest.strip_suffix('.') else {
        return false;
    };
    !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
}

/// Validates a `#RRGGBB` CSS hex color literal.
pub fn is_hex_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

/// Validates an HTTP or HTTPS URL for support links (rejects `javascript:` and similar schemes).
pub fn is_safe_url(s: &str) -> bool {
    let s = s.trim();
    if s.len() > 256 || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    s.starts_with("https://") || s.starts_with("http://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_control_chars_and_ansi_escapes() {
        assert_eq!(clean_text("My\x00Home\nWiFi\x7f", 128), "MyHome WiFi");
        assert_eq!(clean_text("abcdefgh", 4), "abcd");
        assert_eq!(
            clean_log("ok\n\x1b[31merror\x1b[0m\tline\x07", 128),
            "ok\nerror\tline"
        );
    }

    #[test]
    fn identifies_secret_paths_and_validates_inputs() {
        assert!(is_secret_param("Device.MQTT.Client.1.Password"));
        assert!(is_secret_param(
            "Device.WiFi.AccessPoint.1.Security.KeyPassphrase"
        ));
        assert!(is_secret_param(
            "Device.SoftwareModules.ExecutionUnit.1.EnvVariable.1.Value"
        ));
        assert!(!is_secret_param("Device.DeviceInfo.ModelName"));

        assert!(is_safe_host("example.com"));
        assert!(is_safe_host("192.0.2.1"));
        assert!(is_safe_host("2001:db8::1"));
        assert!(!is_safe_host("bad;rm -rf /"));
        assert!(!is_safe_host(""));

        assert!(is_safe_dm_path("Device."));
        assert!(is_safe_dm_path("Device.WiFi.Radio.{i}."));
        assert!(!is_safe_dm_path("Device.WiFi.*.SSID"));
        assert!(!is_safe_dm_path("Device.WiFi.[Alias==\"a\"]."));
        assert!(is_row_path(
            "Device.SoftwareModules.ExecutionUnit.2.",
            "Device.SoftwareModules.ExecutionUnit."
        ));
        assert!(!is_row_path(
            "Device.SoftwareModules.ExecutionUnit.*.",
            "Device.SoftwareModules.ExecutionUnit."
        ));
        assert!(is_hex_color("#E53935"));
        assert!(!is_hex_color("red;background:url(x)"));
        assert!(is_safe_url("https://support.example.com/help"));
        assert!(!is_safe_url("javascript:alert(1)"));
    }
}
