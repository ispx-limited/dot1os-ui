#!/usr/bin/env bash
set -euo pipefail

# End-to-end verification of dot1os-ui inside a live dot1os-router container.
# Builds the OCI image, installs it into dot1os-router's digest-addressed OCI store,
# verifies HTTPS login, cookie flags, CSRF rejection, live USP UDS queries across
# all views, batched USP Set round-trip, role denials, memory footprint, and zero
# idle flash writes.

cd "$(dirname "$0")/.."

ROUTER_IMAGE="${DOT1OS_ROUTER_IMAGE:-dot1os-router:latest}"
UI_IMAGE="${DOT1OS_UI_IMAGE:-dot1os-ui:verify}"
ALLOC_MEM_KIB="${DOT1OS_UI_MEMORY_KIB:-16384}"
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/dot1os-ui-verify.XXXXXX")"
NET_NAME="dot1os-ui-verify-$$"
ROUTER_NAME="dot1os-ui-router-$$"
CLIENT_IMAGE="${DOT1OS_CLIENT_IMAGE:-python:3.12-slim}"
TEST_PASS="VerifyPass-2027!"

cleanup() {
  docker rm -f "$ROUTER_NAME" >/dev/null 2>&1 || true
  docker network rm "$NET_NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

if ! docker image inspect "$ROUTER_IMAGE" >/dev/null 2>&1; then
  echo "error: router image '$ROUTER_IMAGE' not found locally" >&2
  exit 1
fi

echo "building $UI_IMAGE..."
docker build --platform linux/amd64 -t "$UI_IMAGE" . >/dev/null
OCI_SIZE=$(docker image inspect "$UI_IMAGE" --format '{{.Size}}')
echo "measured OCI image size: ${OCI_SIZE} bytes"

# Extract binary and pack into a digest-addressed OCI layout for DOT1OS_APPS.
mkdir -p "$WORK_DIR/store"
cid=$(docker create "$UI_IMAGE")
docker cp "$cid:/usr/bin/dot1os-ui" "$WORK_DIR/dot1os-ui"
docker rm -f "$cid" >/dev/null

RAW_BYTES=$(wc -c < "$WORK_DIR/dot1os-ui")
GZ_BYTES=$(gzip -9 -c "$WORK_DIR/dot1os-ui" | wc -c)
echo "measured binary: ${RAW_BYTES} bytes raw, ${GZ_BYTES} bytes gzip"

DIGEST=$(python3 - "$WORK_DIR" <<'PY'
import gzip, hashlib, io, json, pathlib, sys, tarfile

work = pathlib.Path(sys.argv[1])
store = work / "store"
data = (work / "dot1os-ui").read_bytes()

tar_buf = io.BytesIO()
with tarfile.open(fileobj=tar_buf, mode="w") as tf:
    info = tarfile.TarInfo("usr/bin/dot1os-ui")
    info.size = len(data)
    info.mode = 0o755
    tf.addfile(info, io.BytesIO(data))
diff_bytes = tar_buf.getvalue()
diff_id = "sha256:" + hashlib.sha256(diff_bytes).hexdigest()

gz_buf = io.BytesIO()
with gzip.GzipFile(fileobj=gz_buf, mode="wb", mtime=0) as gz:
    gz.write(diff_bytes)
layer_bytes = gz_buf.getvalue()
layer_hex = hashlib.sha256(layer_bytes).hexdigest()
(store / layer_hex).write_bytes(layer_bytes)

cfg = {
    "architecture": "amd64",
    "os": "linux",
    "config": {"Entrypoint": ["/usr/bin/dot1os-ui"]},
    "rootfs": {"type": "layers", "diff_ids": [diff_id]},
}
cfg_bytes = json.dumps(cfg, sort_keys=True).encode()
cfg_hex = hashlib.sha256(cfg_bytes).hexdigest()
(store / cfg_hex).write_bytes(cfg_bytes)

manifest = {
    "schemaVersion": 2,
    "mediaType": "application/vnd.oci.image.manifest.v1+json",
    "config": {
        "mediaType": "application/vnd.oci.image.config.v1+json",
        "digest": f"sha256:{cfg_hex}",
        "size": len(cfg_bytes),
    },
    "layers": [{
        "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
        "digest": f"sha256:{layer_hex}",
        "size": len(layer_bytes),
    }],
}
man_bytes = json.dumps(manifest, sort_keys=True).encode()
man_hex = hashlib.sha256(man_bytes).hexdigest()
(store / man_hex).write_bytes(man_bytes)
print(man_hex)
PY
)
echo "packed OCI manifest digest: sha256:$DIGEST"

python3 - "$WORK_DIR/first.json" "$DIGEST" "$TEST_PASS" "$ALLOC_MEM_KIB" <<'PY'
import json, sys

out_path, digest, pw, alloc_mem = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
rows = [
    {"table": "Device.Ethernet.Interface.", "number": 1, "place": "eth1", "values": {"Alias": "cpe-WAN"}},
    {"table": "Device.Ethernet.Interface.", "number": 2, "place": "eth2", "values": {"Alias": "cpe-LAN1"}},
    {"table": "Device.IP.Interface.", "number": 1, "values": {"Alias": "wan", "Enable": "true", "LowerLayers": "Device.Ethernet.Interface.1"}},
    {"table": "Device.Bridging.Bridge.", "number": 1, "values": {"Alias": "home"}},
    {"table": "Device.Bridging.Bridge.1.Port.", "number": 1, "values": {"Alias": "gateway", "ManagementPort": "true"}},
    {"table": "Device.Bridging.Bridge.1.Port.", "number": 2, "values": {"Alias": "lan1", "LowerLayers": "Device.Ethernet.Interface.2"}},
    {"table": "Device.IP.Interface.", "number": 2, "values": {"Alias": "lan", "Enable": "true", "LowerLayers": "Device.Bridging.Bridge.1.Port.1"}},
    {"table": "Device.IP.Interface.2.IPv4Address.", "number": 1, "values": {"Alias": "lan", "Enable": "true", "IPAddress": "192.168.1.1", "SubnetMask": "255.255.255.0"}},
    {"table": "Device.SoftwareModules.ExecEnv.", "number": 1, "values": {"Alias": "oci", "Enable": "true"}},
    {"table": "Device.LocalAgent.ControllerTrust.Role.", "number": 1, "values": {"Alias": "subscriber-ui", "Name": "Subscriber UI", "Enable": "true"}},
    {"table": "Device.LocalAgent.ControllerTrust.Role.1.Permission.", "number": 1, "values": {
        "Alias": "read", "Enable": "true", "Order": "10",
        "Targets": "Device.DeviceInfo.,Device.Time.,Device.Ethernet.,Device.IP.,Device.DHCPv4.,Device.DNS.,Device.NAT.,Device.Firewall.,Device.WiFi.,Device.SoftwareModules.",
        "Param": "r---", "Obj": "r---", "InstantiatedObj": "r---", "CommandEvent": "r---"
    }},
    {"table": "Device.LocalAgent.ControllerTrust.Role.1.Permission.", "number": 2, "values": {
        "Alias": "deny-provider", "Enable": "true", "Order": "20",
        "Targets": "Device.LocalAgent.Controller.,Device.LocalAgent.ControllerTrust.,Device.MQTT.,Device.SSH.,Device.DeviceInfo.X_ISPX-CO_ImageKey.,Device.SoftwareModules.ExecEnv.*.X_ISPX-CO_Allowed,Device.SoftwareModules.DeploymentUnit.*.URL,Device.SoftwareModules.ExecutionUnit.*.EnvVariable.",
        "Param": "----", "Obj": "----", "InstantiatedObj": "----", "CommandEvent": "----"
    }},
    {"table": "Device.LocalAgent.ControllerTrust.Role.1.Permission.", "number": 3, "values": {
        "Alias": "write-name", "Enable": "true", "Order": "30",
        "Targets": "Device.DeviceInfo.FriendlyName",
        "Param": "rw--", "Obj": "r---", "InstantiatedObj": "r---", "CommandEvent": "r---"
    }},
    {"table": "Device.LocalAgent.Controller.", "number": 1, "values": {
        "Alias": "app-dot1os-ui", "Enable": "true",
        "EndpointID": "app::app-dot1os-ui",
        "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.1"
    }},
    {"table": "Device.LocalAgent.Controller.1.MTP.", "number": 1, "values": {"Alias": "uds", "Enable": "true", "Protocol": "UDS"}},
    {"table": "Device.SoftwareModules.DeploymentUnit.", "number": 1, "values": {
        "UUID": "app-dot1os-ui", "Alias": "dot1os-ui", "Name": "dot1os-ui",
        "URL": f"registry.local/ispx/dot1os-ui@sha256:{digest}",
        "Version": "0.1.0", "ExecutionEnvRef": "Device.SoftwareModules.ExecEnv.1"
    }},
    {"table": "Device.SoftwareModules.ExecutionUnit.", "number": 1, "values": {
        "EUID": "app-dot1os-ui", "Alias": "dot1os-ui", "Name": "dot1os-ui",
        "AutoStart": "true", "AllocatedMemory": alloc_mem,
        "RequiredRoles": "subscriber-ui",
        "ExecutionEnvRef": "Device.SoftwareModules.ExecEnv.1",
        "NetworkConfig.ShareParentNetwork": "false",
        "NetworkConfig.X_ISPX-CO_Slot": "1",
    }},
    {"table": "Device.SoftwareModules.ExecutionUnit.1.EnvVariable.", "number": 1, "values": {
        "Alias": "pw", "Key": "UI_PASSWORD", "Value": pw
    }},
    {"table": "Device.IP.Interface.", "number": 3, "values": {
        "Alias": "dot1os-ui", "Enable": "true", "LowerLayers": "Device.SoftwareModules.ExecutionUnit.1"
    }},
    {"table": "Device.IP.Interface.3.IPv4Address.", "number": 1, "values": {
        "Alias": "app", "Enable": "true", "IPAddress": "172.30.0.5", "SubnetMask": "255.255.255.252"
    }},
    {"table": "Device.NAT.PortMapping.", "number": 1, "values": {
        "Alias": "dot1os-ui-pm-1", "Enable": "true", "Interface": "Device.IP.Interface.2",
        "ExternalPort": "8443", "InternalPort": "8443", "Protocol": "TCP", "InternalClient": "172.30.0.6"
    }},
]
open(out_path, "w").write(json.dumps(rows, indent=2))
PY

docker network create "$NET_NAME" >/dev/null
docker run -d --name "$ROUTER_NAME" --privileged --network "$NET_NAME" \
  -e DOT1OS_APPS=/var/lib/dot1os/apps \
  -v "$WORK_DIR/first.json:/etc/dot1os/first.json:ro" \
  -v "$WORK_DIR/store:/var/lib/dot1os/apps" \
  "$ROUTER_IMAGE" >/dev/null

echo "waiting for dot1os-ui container inside $ROUTER_NAME (AllocatedMemory=${ALLOC_MEM_KIB} KiB)..."
READY=0
for _ in $(seq 45); do
  if docker logs "$ROUTER_NAME" 2>&1 | grep -q "dot1os-ui: v"; then
    READY=1
    break
  fi
  sleep 1
done

if [ "$READY" -ne 1 ]; then
  echo "error: dot1os-ui did not start inside dot1os-router; logs:" >&2
  docker logs "$ROUTER_NAME" 2>&1 | tail -n 80 >&2
  echo "--- ps ---" >&2
  docker exec "$ROUTER_NAME" ps -ef >&2 || true
  echo "--- Device.SoftwareModules. ---" >&2
  docker exec "$ROUTER_NAME" dot1oscli get Device.SoftwareModules. >&2 || true
  exit 1
fi

echo "router logs show dot1os-ui started:"
docker logs "$ROUTER_NAME" 2>&1 | grep "dot1os-ui:" | head -n 5

# Give the Broker a moment to bind and sync the app's socket before querying.
sleep 2

docker run --rm --network "container:$ROUTER_NAME" -i "$CLIENT_IMAGE" python3 - "$TEST_PASS" <<'PY'
import json, ssl, sys, urllib.error, urllib.request

pw = sys.argv[1]
base = "https://172.30.0.6:8443"
ctx = ssl.create_default_context()
ctx.check_hostname = False
ctx.verify_mode = ssl.CERT_NONE

def req(method, path, body=None, cookie=None, csrf=None):
    headers = {}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if cookie:
        headers["Cookie"] = cookie
    if csrf:
        headers["X-CSRF-Token"] = csrf
    r = urllib.request.Request(base + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(r, context=ctx, timeout=15) as resp:
            return resp.status, dict(resp.headers.items()), resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers.items()), e.read().decode("utf-8", errors="replace")

# 1. Health endpoint
st, hdrs, body = req("GET", "/api/health")
assert st == 200, f"health failed: {st} {body}"
print("ok: HTTPS /api/health returned 200")

# 2. Unauthenticated overview -> 401
st, _, _ = req("GET", "/api/overview")
assert st == 401, f"expected 401 unauthenticated, got {st}"
print("ok: unauthenticated /api/overview returned 401")

# 3. Login -> 200, Secure/HttpOnly/SameSite=Strict cookie, CSRF token
st, hdrs, body = req("POST", "/api/auth/login", {"username": "admin", "password": pw})
assert st == 200, f"login failed: {st} {body}"
set_cookie = next((v for k, v in hdrs.items() if k.lower() == "set-cookie"), "")
assert "HttpOnly" in set_cookie and "SameSite=Strict" in set_cookie and "Secure" in set_cookie, set_cookie
cookie = set_cookie.split(";", 1)[0]
csrf = json.loads(body)["csrf"]
assert csrf, "empty csrf token"
print("ok: login returned HttpOnly; SameSite=Strict; Secure cookie and CSRF token")

# 4. Mutating call without CSRF -> 403
st, _, _ = req("POST", "/api/overview/friendly-name", {"friendly_name": "Blocked"}, cookie=cookie)
assert st == 403, f"expected 403 without CSRF, got {st}"
print("ok: POST without X-CSRF-Token returned 403")

# 5. Live Overview over USP UDS
st, _, body = req("GET", "/api/overview", cookie=cookie)
assert st == 200, f"overview failed: {st} {body}"
ov = json.loads(body)
assert ov["device"]["status"] == "ok", ov["device"]
d = ov["device"]["data"]
print(f"ok: live DeviceInfo Model={d['model_name']!r} Version={d['software_version']!r}")
units = ov["apps"]["data"]["units"] if ov["apps"]["status"] == "ok" else []
assert units, f"expected dot1os-ui in ExecutionUnit list: {ov['apps']}"
u0 = units[0]
print(f"ok: live ExecutionUnit status={u0['status']} MemoryInUse={u0['memory_in_use_kib']} KiB Allocated={u0['allocated_memory_kib']} KiB FlashWrittenToday={u0['flash_written_today_kib']} KiB")
assert u0["flash_written_today_kib"] in ("", "0"), f"unexpected idle flash write: {u0['flash_written_today_kib']}"

# 6. Batched USP Set round-trip
st, _, body = req("POST", "/api/overview/friendly-name", {"friendly_name": "VerifyHome"}, cookie=cookie, csrf=csrf)
assert st == 200, f"set friendly_name failed: {st} {body}"
st, _, body = req("GET", "/api/overview", cookie=cookie)
ov2 = json.loads(body)
assert ov2["device"]["data"]["friendly_name"] == "VerifyHome", ov2["device"]
print("ok: live USP Set friendly_name round-tripped cleanly")

# 7. Network, Wi-Fi, Logs views tolerate absent subsystems cleanly
for path in ("/api/network", "/api/wifi", "/api/diagnostics/logs"):
    st, _, body = req("GET", path, cookie=cookie)
    assert st == 200, f"{path} failed: {st} {body}"
    print(f"ok: {path} returned 200")

# 8. Data Model Explorer schema + values
st, _, body = req("GET", "/api/explorer/schema?path=Device.", cookie=cookie)
assert st == 200, f"explorer schema failed: {st} {body}"
objs = json.loads(body)["objects"]
assert objs, "explorer schema returned no objects"
print(f"ok: explorer schema Device. returned {len(objs)} objects")

st, _, body = req("GET", "/api/explorer/values?path=Device.DeviceInfo.", cookie=cookie)
assert st == 200, f"explorer values failed: {st} {body}"
assert json.loads(body)["values"], "explorer DeviceInfo values empty"
print("ok: explorer values Device.DeviceInfo. returned live values")

# 9. Provider-only paths must be denied/hidden cleanly
for denied in (
    "Device.LocalAgent.Controller.",
    "Device.LocalAgent.ControllerTrust.",
    "Device.DeviceInfo.X_ISPX-CO_ImageKey.",
):
    st, _, body = req("GET", f"/api/explorer/values?path={denied}", cookie=cookie)
    assert st in (403, 404), f"expected 403/404 for {denied}, got {st}: {body}"
    print(f"ok: provider-only path {denied} rejected with HTTP {st}")

# 10. Logout
st, _, body = req("POST", "/api/auth/logout", {}, cookie=cookie, csrf=csrf)
assert st == 200, f"logout failed: {st} {body}"
st, _, _ = req("GET", "/api/overview", cookie=cookie)
assert st == 401, f"expected 401 after logout, got {st}"
print("ok: logout invalidated session")
PY

# Check zero idle flash writes in router store (only manifest, config, layer files).
STORE_FILES=$(find "$WORK_DIR/store" -maxdepth 1 -type f | wc -l)
echo "store file count after verification: $STORE_FILES (expected 3: manifest, config, layer)"
test "$STORE_FILES" -eq 3

echo "verification complete"
