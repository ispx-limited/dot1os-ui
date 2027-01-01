# dot1os-ui

Official local gateway web UI for broadband gateways running dot1os, packaged as a standalone, sandboxed OCI container app that speaks standard TR-369 (USP) over the gateway Broker Unix domain socket.

It gives subscribers a clean, white-labelable home router interface and gives operators a live, read-only TR-181 Data Model Explorer driven dynamically by `GetSupportedDM`, `GetInstances`, and `Get`.

## What it does

- **Overview:** Device identity, uptime, memory usage, WAN IPv4/IPv6/PPP status, time synchronization, firmware slots, LEDs (when exposed), and installed apps (including marked-app visibility and subscriber enable/disable toggle).
- **Network and Clients:** LAN and Ethernet interfaces with traffic counters, DHCPv4/DHCPv6 server pools and leases, connected clients (`Device.Hosts.Host.` with fallback synthesis from DHCP leases and Wi-Fi stations), DNS relay and rebind protection, and IPv4 port forwarding / IPv6 pinhole management.
- **Wi-Fi and EasyMesh:** Radios, SSIDs, channel/bandwidth/security settings, guest network toggle, connected stations with RSSI and PHY rates, and `Device.WiFi.DataElements.Network.` topology and steering history.
- **Diagnostics:** `IPPing()`, `TraceRoute()`, `NSLookupDiagnostics()`, `NeighboringWiFiDiagnostic()`, and redacted in-memory `VendorLogFile` viewer.
- **TR-181 Data Model Explorer:** Read-only lazy tree explorer using `GetSupportedDM(first_level_only=true)`, `GetInstances`, and scoped `Get` calls so responses stay within Broker size limits and newly added TR-181 objects appear immediately.

## What it does not do

- Does not require `Privileged`, `HostObject`, or `ShareParentNetwork`.
- Does not expose a generic HTTP-to-USP write proxy. Only explicit, typed API endpoints perform mutations or run diagnostics.
- Does not store session databases, logs, or caches on flash. Idle operation performs zero disk writes.
- Does not fall back to a default hardcoded password. If no password is configured, login stays locked.
- Does not ship plain HTTP by default. TLS 1.3 is enabled unless explicitly opted out.

## Security model

- **Rust static musl binary** with `#![forbid(unsafe_code)]`, pure-Rust TLS 1.3 (`rustls` with hybrid post-quantum `X25519MLKEM768` and `secp384r1MLKEM1024`, interim `secp384r1` fallback, `TLS_AES_256_GCM_SHA384` / `TLS_CHACHA20_POLY1305_SHA256`, and ECDSA P-384 certificates), and zero external runtime inside a `FROM scratch` OCI image.
- **TR-369 UDS MTP only:** connects to `/run/usp/broker_agent_path` (fallback `/var/run/usp/broker_agent_path`) using `_USP` framing and protobuf records.
- **Broker-aware limits:** keeps a bounded read cache, batches form saves into a single `Set` commit, avoids creating `Device.LocalAgent.Subscription.` rows for diagnostics, matches async `OperationComplete` by unique `command_key`, and handles USP errors `7003` (size/rate limit), `7005` (flash budget exceeded), `7006` (permission denied), and `7026` (unsupported path) cleanly.
- **Auth and sessions:** PBKDF2-HMAC-SHA256 password verification (210,000 iterations, low memory for constrained containers), bounded in-memory sessions (max 16), `HttpOnly; SameSite=Strict; Secure` cookies, per-session `X-CSRF-Token`, Origin checks, and per-IP brute-force backoff.
- **Strict browser containment:** strict `Content-Security-Policy`, `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and DOM text-only rendering for all network-derived strings (SSIDs, hostnames, DNS results, logs).
- **Secrets redacted:** passphrases, passwords, and `EnvVariable` secrets are never returned by API endpoints or the Data Model Explorer.

## Configuration

All settings are passed via `InstallDU()` `EnvVariable` entries.

| Variable | Default | Description |
|---|---|---|
| `UI_LISTEN_ADDR` | `0.0.0.0:8443` | Address and port to bind |
| `UI_ALLOW_INSECURE_HTTP` | `false` | Set `true` only for local lab testing or behind a TLS-terminating proxy |
| `UI_USP_SOCKET` | auto | Override socket path (default `/run/usp/broker_agent_path`, then `/var/run/usp/broker_agent_path`) |
| `UI_ENDPOINT_ID` | `os::dot1os-ui` | USP endpoint ID sent in the UDS handshake |
| `UI_USERNAME` | `admin` | Local login username |
| `UI_PASSWORD_HASH` | none | Preferred credential: `pbkdf2$sha256$<iters>$<salt_hex>$<hash_hex>` |
| `UI_PASSWORD` | none | Plaintext initial password hashed into memory at startup and dropped |
| `UI_ALLOW_PASSWORD_CHANGE` | `false` | Allow saving a new password hash to `$UI_DATA_DIR/auth.json` |
| `UI_DATA_DIR` | `/data` | Optional `ApplicationData` mount for explicit password and TLS cert persistence |
| `UI_TLS_CERT` | none | Path to PEM certificate chain |
| `UI_TLS_KEY` | none | Path to PEM private key (ECDSA P-384) |
| `UI_TLS_SAN_IPS` | none | Comma-separated extra IPs or DNS names for the auto-generated self-signed certificate |
| `UI_BRAND_NAME` | `ispx` | Display brand name (white-label override) |
| `UI_BRAND_SUBTITLE` | `Gateway` | Subtitle shown beside the brand name |
| `UI_PRIMARY_COLOR` | `#E53935` | Primary brand hex color (`#RRGGBB`) |
| `UI_PRIMARY_HOVER` | `#C62828` | Primary hover hex color (`#RRGGBB`) |
| `UI_PRIMARY_DARK` | `#9B1C1C` | Primary pressed/dark hex color (`#RRGGBB`) |
| `UI_LOGO_PATH` | none | Optional PNG or SVG logo file inside `UI_DATA_DIR` (max 64 KiB) |
| `UI_SUPPORT_URL` | none | Optional `https://` or `http://` support link |
| `UI_SUPPORT_TEXT` | none | Label for the support link |
| `UI_CACHE_TTL_SECS` | `3` | Short read cache TTL in seconds (`0` to `60`) |
| `UI_OPERATE_TIMEOUT_SECS` | `30` | Timeout waiting for async `OperationComplete` (`5` to `120`) |

## Roles

See [`docs/roles.json`](docs/roles.json) for ready-to-use `subscriber-ui` and `subscriber-ui-readonly` `ControllerTrust.Role` definitions. Both explicitly deny `Device.LocalAgent.Controller.`, `Device.LocalAgent.ControllerTrust.`, `Device.MQTT.`, `Device.SSH.`, `Device.DeviceInfo.X_ISPX-CO_ImageKey.`, `Device.SoftwareModules.ExecEnv.*.X_ISPX-CO_Allowed`, `Device.SoftwareModules.DeploymentUnit.*.URL`, and `Device.SoftwareModules.ExecutionUnit.*.EnvVariable.`.

## Install on dot1os

Install by image digest using standard `Device.SoftwareModules.InstallDU()` with the `subscriber-ui` role and a LAN `PortMapping` (example):

```text
Device.SoftwareModules.InstallDU(
  URL="docker://<registry>/dot1os-ui@sha256:<digest>",
  ExecutionEnvRef="default",
  RequiredRoles="subscriber-ui",
  Resources.AllocatedMemory=16384,
  NetworkConfig.PortMapping.1.Interface="Device.IP.Interface.1",
  NetworkConfig.PortMapping.1.ExternalPort=8443,
  NetworkConfig.PortMapping.1.InternalPort=8443,
  NetworkConfig.PortMapping.1.Protocol="TCP",
  EnvVariable.1.Key="UI_PASSWORD_HASH",
  EnvVariable.1.Value="pbkdf2$sha256$210000$<salt_hex>$<hash_hex>"
)
```

## Architectures

Multi-architecture OCI builds target the CPU architectures deployed in broadband CPE fleets and lab environments:

- `linux/arm64`
- `linux/arm/v7`
- `linux/amd64`
- `linux/mips`
- `linux/mipsle`

## Build and test

```sh
./scripts/bootstrap.sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
docker build --platform linux/amd64 -t dot1os-ui:local .
```

To run the end-to-end verification harness against a local `dot1os-router` image:

```sh
./scripts/verify-dot1os.sh
```

## Current limitations

- Asynchronous `Operate` commands (`IPPing()`, `TraceRoute()`, `NSLookupDiagnostics()`, `NeighboringWiFiDiagnostic()`, and `SetRequestedState()`) rely on the gateway Broker forwarding `OperationComplete` notifications back to the originating UDS connection. On dot1os releases where the app Broker does not yet wire `Operate` completion routing, the UI reports the command as pending with its `Request` path instead of failing.
- Auto-generated TLS certificates are self-signed until an ISP provides a trusted certificate via `UI_TLS_CERT` and `UI_TLS_KEY`.
- English UI copy only.
- One-off `VendorLogFile` viewing is limited to the redacted content exposed by the gateway (max 16 KiB).

## Third-party licenses

- Code is licensed under [Apache-2.0](LICENSE) (copyright ISPX LIMITED).
- Bundled unmodified Inter Latin font files (`third_party/inter/`) are licensed under the SIL Open Font License 1.1; see [`third_party/inter/OFL.txt`](third_party/inter/OFL.txt) and the `/licenses` endpoint at runtime.
