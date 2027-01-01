const SVG_NS = "http://www.w3.org/2000/svg";

const state = {
  csrf: "",
  view: "dashboard",
  branding: null,
  selectedIfaceId: "",
  liveTimer: null,
  topoFilter: "all",
  topoShowOffline: false,
  clientFilter: "all",
  clientSearch: "",
  settingsSection: "wifi",
  wifiTab: "networks",
  netTab: "dhcp",
  fwTab: "ipv4",
  diagTab: "ping",
  diagResults: {},
  selectedLogIndex: 0,
  selectedPath: "Device.",
  expandedPaths: new Set(["Device."]),
  schemaCache: new Map(),
};

const VIEW_TITLES = {
  dashboard: "Dashboard",
  topology: "Topology",
  devices: "Gateway and Mesh",
  clients: "Client Devices",
  traffic: "Traffic and Errors",
  apps: "Apps and Privacy",
  settings: "Settings",
};

function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k === "class") node.className = v;
    else if (k === "text") node.textContent = String(v);
    else if (k.startsWith("on") && typeof v === "function") node.addEventListener(k.slice(2).toLowerCase(), v);
    else if (v === true) node.setAttribute(k, "");
    else node.setAttribute(k, String(v));
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child === null || child === undefined || child === false) continue;
    node.appendChild(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

function svgEl(tag, attrs = {}, children = []) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== null && v !== undefined) node.setAttribute(k, String(v));
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child) node.appendChild(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

function clear(node) {
  while (node.firstChild) node.removeChild(node.firstChild);
}

function valOrDash(v) {
  if (v === null || v === undefined || String(v).trim() === "") return "-";
  return String(v);
}

function formatUptime(secsRaw) {
  const secs = Number(secsRaw);
  if (!Number.isFinite(secs) || secs < 0) return "-";
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

function formatBytes(raw) {
  const n = Number(raw);
  if (!Number.isFinite(n) || n < 0) return "-";
  if (n >= 1073741824) return `${(n / 1073741824).toFixed(2)} GB`;
  if (n >= 1048576) return `${(n / 1048576).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

function formatRate(bpsRaw) {
  const n = Number(bpsRaw);
  if (!Number.isFinite(n) || n < 0) return "0 bps";
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)} Gbps`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)} Mbps`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)} Kbps`;
  return `${Math.round(n)} bps`;
}

function formatClock(ts) {
  const d = new Date(ts * 1000);
  return Number.isNaN(d.getTime()) ? "-" : d.toTimeString().slice(0, 8);
}

function deviceKind(name = "") {
  const low = name.toLowerCase();
  if (low.includes("phone") || low.includes("pixel") || low.includes("iphone")) return "phone";
  if (low.includes("tv") || low.includes("roku") || low.includes("appletv")) return "tv";
  if (low.includes("plug") || low.includes("iot") || low.includes("cam")) return "iot";
  if (low.includes("console") || low.includes("ps5") || low.includes("xbox")) return "console";
  return "laptop";
}

function vectorIcon(kind, color = "currentColor", size = 18) {
  const base = { viewBox: "0 0 24 24", width: size, height: size, fill: "none", stroke: color, "stroke-width": 1.8, "stroke-linecap": "round", "stroke-linejoin": "round" };
  if (kind === "globe") return svgEl("svg", base, [svgEl("circle", { cx: 12, cy: 12, r: 9 }), svgEl("path", { d: "M3 12h18" }), svgEl("path", { d: "M12 3a14 14 0 0 1 0 18" }), svgEl("path", { d: "M12 3a14 14 0 0 0 0 18" })]);
  if (kind === "router") return svgEl("svg", base, [svgEl("rect", { x: 3, y: 12, width: 18, height: 7, rx: 2 }), svgEl("circle", { cx: 7, cy: 15.5, r: 0.7 }), svgEl("circle", { cx: 10.5, cy: 15.5, r: 0.7 }), svgEl("path", { d: "M7 12V7" }), svgEl("path", { d: "M17 12V7" }), svgEl("path", { d: "M9.5 4.8a4 4 0 0 1 5 0" })]);
  if (kind === "mesh") return svgEl("svg", base, [svgEl("circle", { cx: 12, cy: 12, r: 3 }), svgEl("path", { d: "M7.8 16.2a6 6 0 0 1 0-8.4" }), svgEl("path", { d: "M16.2 7.8a6 6 0 0 1 0 8.4" }), svgEl("path", { d: "M4.9 19.1a10 10 0 0 1 0-14.2" }), svgEl("path", { d: "M19.1 4.9a10 10 0 0 1 0 14.2" })]);
  if (kind === "ethernet") return svgEl("svg", base, [svgEl("rect", { x: 4, y: 6, width: 16, height: 12, rx: 2 }), svgEl("path", { d: "M8 10v3" }), svgEl("path", { d: "M12 10v3" }), svgEl("path", { d: "M16 10v3" })]);
  if (kind === "wifi") return svgEl("svg", base, [svgEl("path", { d: "M5 12.55a11 11 0 0 1 14 0" }), svgEl("path", { d: "M8.5 16a6 6 0 0 1 7 0" }), svgEl("circle", { cx: 12, cy: 19, r: 1 })]);
  if (kind === "phone") return svgEl("svg", base, [svgEl("rect", { x: 7, y: 3, width: 10, height: 18, rx: 2 }), svgEl("line", { x1: 12, y1: 17, x2: 12, y2: 17.01 })]);
  if (kind === "tv") return svgEl("svg", base, [svgEl("rect", { x: 3, y: 5, width: 18, height: 12, rx: 1.5 }), svgEl("path", { d: "M8 21h8" }), svgEl("path", { d: "M12 17v4" })]);
  if (kind === "iot") return svgEl("svg", base, [svgEl("circle", { cx: 12, cy: 12, r: 6 }), svgEl("circle", { cx: 12, cy: 12, r: 1.8 })]);
  if (kind === "console") return svgEl("svg", base, [svgEl("rect", { x: 3, y: 7, width: 18, height: 10, rx: 4 }), svgEl("path", { d: "M8 10v4" }), svgEl("path", { d: "M6 12h4" }), svgEl("circle", { cx: 16, cy: 11, r: 0.7 }), svgEl("circle", { cx: 18, cy: 13, r: 0.7 })]);
  return svgEl("svg", base, [svgEl("rect", { x: 4, y: 5, width: 16, height: 11, rx: 1.5 }), svgEl("path", { d: "M2 19h20" })]);
}

function statusPill(text) {
  const s = valOrDash(text);
  const low = s.toLowerCase();
  let cls = "pill";
  if (["up", "enabled", "active", "bound", "connected", "synchronized", "available", "completed", "complete", "success", "online", "true"].includes(low)) cls = "pill pill-ok";
  else if (["error", "failed", "down", "offline", "exceeded", "failureonstart"].includes(low)) cls = "pill pill-err";
  else if (["warning", "marked", "pending", "unsynchronized", "starting", "restarting"].includes(low)) cls = "pill pill-warn";
  else if (["info", "dhcpv4", "dhcpv6", "ppp", "wi-fi", "ethernet", "5ghz", "2.4ghz"].includes(low)) cls = "pill pill-info";
  return el("span", { class: cls, text: s });
}

function signalWidget(rssiRaw) {
  const rssi = Number(rssiRaw);
  if (!Number.isFinite(rssi) || rssiRaw === "" || rssi === 0) return el("span", { text: "-" });
  const level = rssi >= -58 ? 4 : rssi >= -67 ? 3 : rssi >= -75 ? 2 : 1;
  const cls = level >= 3 ? "good" : level === 2 ? "fair" : "weak";
  const bars = el("span", { class: "signal-bars" }, [4, 7, 10, 12].map((h, i) => el("span", {
    class: `signal-bar${i < level ? ` lit ${cls}` : ""}`,
    style: `height:${h}px`,
  })));
  return el("span", {}, [bars, `${rssi} dBm`]);
}

let toastTimer = null;
function toast(message, kind = "ok") {
  const node = document.getElementById("global-toast");
  node.textContent = message;
  node.className = `toast ${kind === "err" ? "toast-err" : "toast-ok"}`;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => node.classList.add("hidden"), 4500);
}

async function apiFetch(url, options = {}) {
  const headers = Object.assign({}, options.headers || {});
  if (options.method && options.method !== "GET" && state.csrf) {
    headers["X-CSRF-Token"] = state.csrf;
  }
  if (options.body && typeof options.body === "object") {
    headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(options.body);
  }
  const resp = await fetch(url, Object.assign({ credentials: "same-origin" }, options, { headers }));
  let data = null;
  try { data = await resp.json(); } catch { data = null; }
  if (resp.status === 401 && !url.startsWith("/api/auth/")) {
    stopLiveTimer();
    closeDrawer();
    showAuthScreen(true);
    throw new Error("Session expired.");
  }
  if (!resp.ok) throw new Error((data && data.message) || `Request failed (${resp.status})`);
  return data;
}

function makeCard(title, headerRight, content) {
  return el("section", { class: "card" }, [
    el("div", { class: "card-header" }, [el("h2", { text: title }), headerRight || null]),
    content,
  ]);
}

function sectionBanner(section) {
  if (!section || section.status === "ok") return null;
  const cls = section.status === "denied" ? "banner-warning" : section.status === "unsupported" ? "banner-info" : "banner-error";
  return el("div", { class: `banner ${cls}`, text: section.message || "Unavailable." });
}

function makeTable(headers, rows, emptyText = "No entries.", rowClick = null) {
  if (!rows.length) return el("div", { class: "muted", text: emptyText });
  const thead = el("thead", {}, el("tr", {}, headers.map((h) => el("th", { text: h }))));
  const tbody = el("tbody", {}, rows.map((cells, idx) => {
    const tr = el("tr", { class: rowClick ? "clickable" : "" }, cells.map((c) => el("td", {}, c instanceof Node ? c : valOrDash(c))));
    if (rowClick) tr.addEventListener("click", () => rowClick(idx));
    return tr;
  }));
  return el("div", { class: "table-wrap" }, el("table", {}, [thead, tbody]));
}

function openDrawer(subtitle, title, nodes) {
  document.getElementById("drawer-subtitle").textContent = subtitle;
  document.getElementById("drawer-title").textContent = title;
  const body = document.getElementById("drawer-body");
  clear(body);
  for (const n of Array.isArray(nodes) ? nodes : [nodes]) {
    if (n) body.appendChild(n);
  }
  document.getElementById("drawer").classList.remove("hidden");
}

function closeDrawer() {
  document.getElementById("drawer").classList.add("hidden");
}

function kvList(pairs) {
  return el("div", {}, pairs.map(([k, v]) => el("div", { class: "kv-row" }, [
    el("span", { class: "kv-key", text: k }),
    el("span", { class: "mono", text: valOrDash(v) }),
  ])));
}

function portStrip(ports, onPick) {
  if (!ports || !ports.length) return el("div", { class: "muted", text: "No ports reported." });
  return el("div", { class: "port-strip" }, ports.map((p, idx) => {
    const up = String(p.status).toLowerCase() === "up";
    const label = (p.alias || p.name || `P${idx + 1}`).toUpperCase();
    const tile = el("button", { class: `port-tile${up ? " up" : ""}`, type: "button", title: `${p.name} (${p.status})` }, [
      el("span", { class: "port-jack" }),
      el("span", { class: "port-name", text: label }),
      el("span", { class: "port-state", text: up ? "Up" : "Down" }),
    ]);
    tile.addEventListener("click", () => onPick && onPick(p, idx));
    return tile;
  }));
}

function radialGauge(label, centerText, valueText, subText, segments, onClick) {
  const r = 34;
  const circ = 2 * Math.PI * r;
  const total = segments.reduce((a, s) => a + s.value, 0) || 1;
  let offset = 0;
  const svg = svgEl("svg", { class: "gauge-svg", viewBox: "0 0 84 84" });
  svg.appendChild(svgEl("circle", { cx: 42, cy: 42, r, fill: "none", stroke: "var(--chart-grid)", "stroke-width": 8 }));
  for (const seg of segments) {
    if (seg.value <= 0) continue;
    const len = (seg.value / total) * circ;
    svg.appendChild(svgEl("circle", {
      cx: 42,
      cy: 42,
      r,
      fill: "none",
      stroke: seg.color,
      "stroke-width": 8,
      "stroke-linecap": "butt",
      "stroke-dasharray": `${len.toFixed(2)} ${circ.toFixed(2)}`,
      "stroke-dashoffset": (-offset).toFixed(2),
      transform: "rotate(-90 42 42)",
    }));
    offset += len;
  }
  svg.appendChild(svgEl("text", { x: 42, y: 47, "text-anchor": "middle", "font-size": 15, "font-weight": 700, fill: "var(--neutral-900)" }, [centerText]));
  const card = el("button", { class: "gauge-card", type: "button" }, [
    svg,
    el("div", {}, [
      el("div", { class: "gauge-label", text: label }),
      el("div", { class: "gauge-value", text: valueText }),
      el("div", { class: "gauge-sub", text: subText }),
    ]),
  ]);
  if (onClick) card.addEventListener("click", onClick);
  return card;
}

let chartSeq = 0;

function niceCeil(val, minFloor = 1000) {
  const safe = Math.max(minFloor, Number(val) || 0);
  const exp = Math.floor(Math.log10(safe));
  const base = Math.pow(10, exp);
  const frac = safe / base;
  const step = frac <= 1 ? 1 : frac <= 2 ? 2 : frac <= 2.5 ? 2.5 : frac <= 5 ? 5 : 10;
  return step * base;
}

function clampVal(v, lo, hi) {
  return Math.min(hi, Math.max(lo, v));
}

function monotoneSpline(coords, minY, maxY) {
  const n = coords.length;
  if (n < 2) return "";
  if (n === 2) {
    return `M${coords[0].x.toFixed(1)},${coords[0].y.toFixed(1)} L${coords[1].x.toFixed(1)},${coords[1].y.toFixed(1)}`;
  }
  const d = new Array(n - 1);
  for (let i = 0; i < n - 1; i++) {
    const dx = coords[i + 1].x - coords[i].x;
    d[i] = dx === 0 ? 0 : (coords[i + 1].y - coords[i].y) / dx;
  }
  const m = new Array(n);
  m[0] = d[0];
  m[n - 1] = d[n - 2];
  for (let i = 1; i < n - 1; i++) {
    if (d[i - 1] * d[i] <= 0) m[i] = 0;
    else m[i] = (d[i - 1] + d[i]) / 2;
  }
  for (let i = 0; i < n - 1; i++) {
    if (d[i] === 0) {
      m[i] = 0;
      m[i + 1] = 0;
    } else {
      const a = m[i] / d[i];
      const b = m[i + 1] / d[i];
      const h2 = a * a + b * b;
      if (h2 > 9) {
        const tau = 3 / Math.sqrt(h2);
        m[i] = tau * a * d[i];
        m[i + 1] = tau * b * d[i];
      }
    }
  }
  let path = `M${coords[0].x.toFixed(1)},${coords[0].y.toFixed(1)}`;
  for (let i = 0; i < n - 1; i++) {
    const p0 = coords[i];
    const p1 = coords[i + 1];
    const dx = p1.x - p0.x;
    const cp1x = p0.x + dx / 3;
    const cp1y = clampVal(p0.y + (m[i] * dx) / 3, minY, maxY);
    const cp2x = p1.x - dx / 3;
    const cp2y = clampVal(p1.y - (m[i + 1] * dx) / 3, minY, maxY);
    path += ` C${cp1x.toFixed(1)},${cp1y.toFixed(1)} ${cp2x.toFixed(1)},${cp2y.toFixed(1)} ${p1.x.toFixed(1)},${p1.y.toFixed(1)}`;
  }
  return path;
}

function chartTickIndices(count, target) {
  if (count <= 0) return [];
  if (count === 1) return [0];
  if (count <= target) {
    return Array.from({ length: count }, (_, i) => i);
  }
  const seen = new Set();
  const out = [];
  for (let i = 0; i < target; i++) {
    const idx = Math.round((i * (count - 1)) / (target - 1));
    if (!seen.has(idx)) {
      seen.add(idx);
      out.push(idx);
    }
  }
  return out;
}

function populateChartTooltip(tip, timeLabel, rows) {
  clear(tip);
  tip.appendChild(el("div", { class: "chart-tip-time", text: timeLabel }));
  for (const row of rows) {
    tip.appendChild(el("div", { class: "chart-tip-row" }, [
      el("span", { class: "chart-tip-label" }, [
        el("span", { class: `mini-dot ${row.dot}` }),
        row.label,
      ]),
      el("span", { class: "chart-tip-val", text: row.value }),
    ]));
  }
}

function buildThroughputChart(points, height = 210, compact = false) {
  const wrap = el("div", { class: "chart-box" });
  const id = ++chartSeq;
  const W = 760;
  const H = height;
  const padL = compact ? 52 : 68;
  const padR = 14;
  const padT = 14;
  const padB = compact ? 22 : 28;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;
  const baseY = padT + plotH;
  const rawMax = Math.max(1000, ...points.map((p) => Math.max(Number(p.rx_bps) || 0, Number(p.tx_bps) || 0)));
  const maxVal = niceCeil(rawMax * 1.12, 1000);

  const svg = svgEl("svg", { class: "chart-svg", viewBox: `0 0 ${W} ${H}` });
  const defs = svgEl("defs", {});
  const makeGrad = (gid, color, topOpacity, midOpacity) => {
    const g = svgEl("linearGradient", { id: gid, x1: "0", y1: "0", x2: "0", y2: "1" });
    g.appendChild(svgEl("stop", { offset: "0%", "stop-color": color, "stop-opacity": String(topOpacity) }));
    g.appendChild(svgEl("stop", { offset: "65%", "stop-color": color, "stop-opacity": String(midOpacity) }));
    g.appendChild(svgEl("stop", { offset: "100%", "stop-color": color, "stop-opacity": "0" }));
    return g;
  };
  defs.appendChild(makeGrad(`grad-rx-${id}`, "#2563EB", 0.24, 0.06));
  defs.appendChild(makeGrad(`grad-tx-${id}`, "#E53935", 0.20, 0.05));
  svg.appendChild(defs);

  const ticks = compact ? 2 : 4;
  for (let i = 0; i <= ticks; i++) {
    const ratio = i / ticks;
    const y = padT + plotH * (1 - ratio);
    svg.appendChild(svgEl("line", {
      x1: padL,
      y1: y,
      x2: W - padR,
      y2: y,
      stroke: "var(--chart-grid)",
      "stroke-width": 1,
      "stroke-dasharray": i === 0 ? null : "3 4",
      "stroke-opacity": i === 0 ? "1" : "0.8",
    }));
    svg.appendChild(svgEl("text", {
      x: padL - 8,
      y: y + 3.5,
      "text-anchor": "end",
      "font-size": compact ? 10 : 11,
      fill: "var(--chart-axis)",
    }, [formatRate(maxVal * ratio)]));
  }

  if (points.length >= 2) {
    const stepX = plotW / (points.length - 1);
    const xAt = (i) => padL + i * stepX;
    const yAt = (v) => padT + plotH - (Math.min(v, maxVal) / maxVal) * plotH;
    const rxCoords = points.map((p, i) => ({ x: xAt(i), y: yAt(Number(p.rx_bps) || 0) }));
    const txCoords = points.map((p, i) => ({ x: xAt(i), y: yAt(Number(p.tx_bps) || 0) }));
    const rxLine = monotoneSpline(rxCoords, padT, baseY);
    const txLine = monotoneSpline(txCoords, padT, baseY);
    const firstX = xAt(0).toFixed(1);
    const lastX = xAt(points.length - 1).toFixed(1);
    const baseStr = baseY.toFixed(1);

    svg.appendChild(svgEl("path", { d: `${rxLine} L${lastX},${baseStr} L${firstX},${baseStr} Z`, fill: `url(#grad-rx-${id})` }));
    svg.appendChild(svgEl("path", { d: `${txLine} L${lastX},${baseStr} L${firstX},${baseStr} Z`, fill: `url(#grad-tx-${id})` }));
    svg.appendChild(svgEl("path", {
      d: rxLine,
      fill: "none",
      stroke: "#2563EB",
      "stroke-width": compact ? 2 : 2.25,
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
    }));
    svg.appendChild(svgEl("path", {
      d: txLine,
      fill: "none",
      stroke: "#E53935",
      "stroke-width": compact ? 2 : 2.25,
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
    }));

    const xTicks = compact
      ? (points.length >= 3 ? [0, Math.floor((points.length - 1) / 2), points.length - 1] : [0, points.length - 1])
      : (points.length >= 5 ? chartTickIndices(points.length, 5) : [0, points.length - 1]);
    xTicks.forEach((idx, pos) => {
      const anchor = pos === 0 ? "start" : pos === xTicks.length - 1 ? "end" : "middle";
      svg.appendChild(svgEl("text", {
        x: xAt(idx),
        y: H - 5,
        "text-anchor": anchor,
        "font-size": compact ? 10 : 11,
        fill: "var(--chart-axis)",
      }, [formatClock(points[idx].ts)]));
    });

    const line = svgEl("line", { x1: 0, y1: padT, x2: 0, y2: baseY, stroke: "var(--topo-edge)", "stroke-width": 1, "stroke-dasharray": "3 3", visibility: "hidden" });
    const rxDot = svgEl("circle", { cx: 0, cy: 0, r: 4, fill: "var(--surface-card)", stroke: "#2563EB", "stroke-width": 2.25, visibility: "hidden" });
    const txDot = svgEl("circle", { cx: 0, cy: 0, r: 4, fill: "var(--surface-card)", stroke: "#E53935", "stroke-width": 2.25, visibility: "hidden" });
    svg.appendChild(line);
    svg.appendChild(rxDot);
    svg.appendChild(txDot);

    const tip = el("div", { class: "chart-tooltip hidden" });
    wrap.appendChild(tip);
    svg.addEventListener("mousemove", (evt) => {
      const rect = svg.getBoundingClientRect();
      const relX = ((evt.clientX - rect.left) / rect.width) * W;
      const idx = Math.max(0, Math.min(points.length - 1, Math.round((relX - padL) / stepX)));
      const p = points[idx];
      const cx = xAt(idx);
      const ry = yAt(Number(p.rx_bps) || 0);
      const ty = yAt(Number(p.tx_bps) || 0);
      line.setAttribute("x1", cx);
      line.setAttribute("x2", cx);
      line.setAttribute("visibility", "visible");
      rxDot.setAttribute("cx", cx);
      rxDot.setAttribute("cy", ry);
      rxDot.setAttribute("visibility", "visible");
      txDot.setAttribute("cx", cx);
      txDot.setAttribute("cy", ty);
      txDot.setAttribute("visibility", "visible");
      populateChartTooltip(tip, formatClock(p.ts), [
        { dot: "rx", label: "Down", value: formatRate(p.rx_bps) },
        { dot: "tx", label: "Up", value: formatRate(p.tx_bps) },
      ]);
      tip.classList.remove("hidden");
      const pct = (cx / W) * 100;
      tip.style.left = `${clampVal(pct > 62 ? pct - 24 : pct + 2.5, 2, 76)}%`;
      tip.style.top = "8px";
    });
    svg.addEventListener("mouseleave", () => {
      line.setAttribute("visibility", "hidden");
      rxDot.setAttribute("visibility", "hidden");
      txDot.setAttribute("visibility", "hidden");
      tip.classList.add("hidden");
    });
  } else {
    svg.appendChild(svgEl("text", { x: padL + plotW / 2, y: padT + plotH / 2 + 4, "text-anchor": "middle", "font-size": 12.5, fill: "var(--chart-axis)" }, ["Collecting throughput samples..."]));
  }
  wrap.appendChild(svg);
  return wrap;
}

function buildErrorsChart(points, height = 165) {
  const wrap = el("div", { class: "chart-box" });
  const W = 760;
  const H = height;
  const padL = 48;
  const padR = 14;
  const padT = 14;
  const padB = 28;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;
  const rawMax = Math.max(0, ...points.map((p) => (Number(p.err_rx) || 0) + (Number(p.err_tx) || 0)));
  const maxVal = niceCeil(rawMax, 4);

  const svg = svgEl("svg", { class: "chart-svg", viewBox: `0 0 ${W} ${H}` });
  for (let i = 0; i <= 2; i++) {
    const ratio = i / 2;
    const y = padT + plotH * (1 - ratio);
    svg.appendChild(svgEl("line", {
      x1: padL,
      y1: y,
      x2: W - padR,
      y2: y,
      stroke: "var(--chart-grid)",
      "stroke-width": 1,
      "stroke-dasharray": i === 0 ? null : "3 4",
      "stroke-opacity": i === 0 ? "1" : "0.8",
    }));
    svg.appendChild(svgEl("text", { x: padL - 8, y: y + 3.5, "text-anchor": "end", "font-size": 11, fill: "var(--chart-axis)" }, [String(Math.round(maxVal * ratio))]));
  }
  if (points.length >= 1) {
    const slotW = plotW / points.length;
    const barW = Math.max(3, Math.min(14, slotW * 0.58));
    const tip = el("div", { class: "chart-tooltip hidden" });
    wrap.appendChild(tip);

    if (points.length >= 2 && rawMax === 0) {
      svg.appendChild(svgEl("text", {
        x: padL + plotW / 2,
        y: padT + plotH / 2 + 4,
        "text-anchor": "middle",
        "font-size": 12,
        fill: "var(--chart-axis)",
      }, ["No interface errors in this window"]));
    }

    points.forEach((p, i) => {
      const erx = Number(p.err_rx) || 0;
      const etx = Number(p.err_tx) || 0;
      const slotX = padL + i * slotW;
      const x = slotX + (slotW - barW) / 2;
      const rxH = (erx / maxVal) * plotH;
      const txH = (etx / maxVal) * plotH;

      const hoverBand = svgEl("rect", {
        x: slotX,
        y: padT,
        width: slotW,
        height: plotH,
        rx: 3,
        fill: "var(--chart-hover-band)",
        visibility: "hidden",
      });
      svg.appendChild(hoverBand);

      if (erx > 0) svg.appendChild(svgEl("rect", { x, y: padT + plotH - rxH, width: barW, height: rxH, rx: 3, ry: 3, fill: "#F59E0B" }));
      if (etx > 0) svg.appendChild(svgEl("rect", { x, y: padT + plotH - rxH - txH, width: barW, height: txH, rx: 3, ry: 3, fill: "#C62828" }));

      const hit = svgEl("rect", { x: slotX, y: padT, width: slotW, height: plotH, fill: "transparent" });
      hit.addEventListener("mouseenter", () => {
        hoverBand.setAttribute("visibility", "visible");
        populateChartTooltip(tip, formatClock(p.ts), [
          { dot: "erx", label: "RX errors", value: String(erx) },
          { dot: "etx", label: "TX errors", value: String(etx) },
        ]);
        tip.classList.remove("hidden");
        const pct = ((x + barW / 2) / W) * 100;
        tip.style.left = `${clampVal(pct > 62 ? pct - 24 : pct + 2.5, 2, 76)}%`;
        tip.style.top = "8px";
      });
      hit.addEventListener("mouseleave", () => {
        hoverBand.setAttribute("visibility", "hidden");
        tip.classList.add("hidden");
      });
      svg.appendChild(hit);
    });

    const xTicks = points.length >= 5 ? chartTickIndices(points.length, 5) : (points.length >= 2 ? [0, points.length - 1] : [0]);
    xTicks.forEach((idx, pos) => {
      const cx = padL + idx * slotW + slotW / 2;
      const anchor = pos === 0 ? "start" : pos === xTicks.length - 1 ? "end" : "middle";
      const tx = pos === 0 ? padL : pos === xTicks.length - 1 ? W - padR : cx;
      svg.appendChild(svgEl("text", { x: tx, y: H - 5, "text-anchor": anchor, "font-size": 11, fill: "var(--chart-axis)" }, [formatClock(points[idx].ts)]));
    });
  } else {
    svg.appendChild(svgEl("text", { x: padL + plotW / 2, y: padT + plotH / 2 + 4, "text-anchor": "middle", "font-size": 12.5, fill: "var(--chart-axis)" }, ["Collecting error samples..."]));
  }
  wrap.appendChild(svg);
  return wrap;
}

function stopLiveTimer() {
  if (state.liveTimer) {
    clearInterval(state.liveTimer);
    state.liveTimer = null;
  }
}

function pickPrimaryUplink(metrics) {
  const list = (metrics && metrics.interfaces) || [];
  const isUp = (i) => String(i.status || "").toLowerCase() === "up";
  return (
    list.find((i) => isUp(i) && i.kind === "ethernet" && String(i.alias || "").toLowerCase().includes("wan")) ||
    list.find((i) => isUp(i) && i.upstream) ||
    list.find((i) => isUp(i) && i.kind === "ethernet") ||
    list.find(isUp) ||
    list[0] ||
    null
  );
}

function updateTopbarWan(topo) {
  const label = topo.wan.label || "WAN";
  const online = ["connected", "up", "bound"].includes(String(topo.wan.status || "").toLowerCase());
  document.getElementById("topbar-wan-dot").className = `mini-dot ${online ? "up" : "down"}`;
  document.getElementById("topbar-wan-text").textContent = online ? `${label} ${topo.wan.ipv4 || "Online"}` : `${label} ${topo.wan.status || "Down"}`;
}

function openClientDrawer(c) {
  openDrawer("Client Device", c.name || c.mac || "Device", [
    el("div", { class: "row-inline" }, [statusPill(c.active ? "Online" : "Offline"), statusPill(c.connection), c.band ? statusPill(c.band) : null]),
    kvList([
      ["IP address", c.ip],
      ["MAC address", c.mac],
      ["SSID", c.ssid],
      ["Band", c.band],
      ["Signal", c.signal_dbm ? `${c.signal_dbm} dBm` : "-"],
      ["Downlink PHY", c.downlink_rate],
      ["Uplink PHY", c.uplink_rate],
    ]),
  ]);
}

function applyBranding(b) {
  if (!b) return;
  state.branding = b;
  document.title = `${b.name} ${b.subtitle}`;
  document.getElementById("auth-brand").textContent = b.name;
  document.getElementById("auth-subtitle").textContent = b.subtitle;
  document.getElementById("nav-brand").textContent = b.name;
  document.getElementById("auth-logo").src = b.logo_url || "/assets/ispx-icon.png";
  document.getElementById("nav-logo").src = b.logo_url || "/assets/ispx-icon.png";
}

function showAuthScreen(configured) {
  stopLiveTimer();
  closeDrawer();
  document.getElementById("app-shell").classList.add("hidden");
  document.getElementById("auth-screen").classList.remove("hidden");
  document.getElementById("locked-banner").classList.toggle("hidden", configured);
  document.getElementById("login-form").classList.toggle("hidden", !configured);
}

function showAppShell(allowPwChange) {
  document.getElementById("auth-screen").classList.add("hidden");
  document.getElementById("app-shell").classList.remove("hidden");
  document.getElementById("password-btn").classList.toggle("hidden", !allowPwChange);
  navigate(state.view);
}

async function navigate(view) {
  stopLiveTimer();
  closeDrawer();
  state.view = view;
  document.getElementById("page-title").textContent = VIEW_TITLES[view] || "Dashboard";
  for (const btn of document.querySelectorAll(".rail-btn[data-nav]")) {
    btn.classList.toggle("active", btn.dataset.nav === view);
  }
  const root = document.getElementById("view-root");
  root.classList.toggle("full-bleed", view === "topology" || view === "settings");
  clear(root);
  root.appendChild(el("div", { class: view === "topology" || view === "settings" ? "muted" : "muted", style: view === "topology" || view === "settings" ? "padding:24px" : "", text: "Loading..." }));
  try {
    if (view === "dashboard") await renderDashboard(root);
    else if (view === "topology") await renderTopology(root);
    else if (view === "devices") await renderDevices(root);
    else if (view === "clients") await renderClients(root);
    else if (view === "traffic") await renderTraffic(root);
    else if (view === "apps") await renderApps(root);
    else if (view === "settings") await renderSettings(root);
  } catch (err) {
    clear(root);
    root.appendChild(el("div", { class: "banner banner-error", style: view === "topology" || view === "settings" ? "margin:24px" : "", text: err.message }));
  }
}

/* ---------- 1. Dashboard (UniFi home screen) ---------- */

async function renderDashboard(root) {
  const [ov, topo, metrics] = await Promise.all([
    apiFetch("/api/overview"),
    apiFetch("/api/topology"),
    apiFetch("/api/metrics"),
  ]);
  updateTopbarWan(topo);
  clear(root);

  const d = ov.device.status === "ok" ? ov.device.data : {};
  const isExtender = topo.wan.mode === "extender";
  const uplinkLabel = topo.wan.label || "WAN";
  const wanOnline = ["connected", "up", "bound"].includes(String(topo.wan.status || "").toLowerCase());
  const wanIface = pickPrimaryUplink(metrics);
  const ports = topo.ethernet_ports || [];

  const gwCard = el("section", { class: "card" }, [
    el("div", { class: "gw-hero" }, [
      el("div", { class: "gw-art" }, vectorIcon(isExtender ? "mesh" : "router", "var(--neutral-900)", 44)),
      el("div", {}, [
        el("div", { class: "row-inline" }, [
          el("div", { class: "gw-model", text: d.model_name || "dot1os Gateway" }),
          statusPill(wanOnline ? "Online" : topo.wan.status),
          isExtender ? statusPill("Extender") : null,
        ]),
        el("div", { class: "gw-sub", text: `${d.friendly_name || "Home"} | ${d.software_version || "-"} | Up ${formatUptime(d.uptime_secs)}` }),
      ]),
    ]),
    el("div", { class: "stat-label", text: "Physical ports (click a port for traffic)" }),
    portStrip(ports, (p, idx) => {
      state.selectedIfaceId = `eth-${idx + 1}`;
      navigate("traffic");
    }),
  ]);

  const wanSub = isExtender
    ? `${valOrDash(topo.wan.name)}${topo.wan.phy_rate_mbps ? `, ${topo.wan.phy_rate_mbps} Mbps` : ""}${topo.wan.ipv4 ? `, ${topo.wan.ipv4}` : ""}`
    : `${valOrDash(topo.wan.ipv4)}${topo.wan.ipv6 ? ` | ${topo.wan.ipv6}` : ""}`;
  const wanCard = el("section", { class: "card" }, [
    el("div", { class: "card-header" }, [
      el("div", {}, [
        el("h2", { text: isExtender ? "Backhaul throughput" : "Internet and WAN throughput" }),
        el("div", { class: "muted", text: wanSub }),
      ]),
      el("button", { class: "btn-link", type: "button", text: "Full graphs", onClick: () => navigate("traffic") }),
    ]),
    el("div", { class: "chart-legend", style: "margin-bottom:8px" }, [
      el("span", { class: "legend-item" }, [el("span", { class: "mini-dot rx" }), `${uplinkLabel === "Backhaul" ? "RX" : "Down"} ${formatRate(wanIface ? wanIface.current_rx_bps : 0)}`]),
      el("span", { class: "legend-item" }, [el("span", { class: "mini-dot tx" }), `${uplinkLabel === "Backhaul" ? "TX" : "Up"} ${formatRate(wanIface ? wanIface.current_tx_bps : 0)}`]),
      wanIface ? el("span", { class: "muted", text: `(${wanIface.name})` }) : null,
    ]),
    buildThroughputChart(wanIface ? wanIface.points : [], 148, true),
  ]);

  root.appendChild(el("div", { class: "dash-top" }, [gwCard, wanCard]));

  // Radial gauges row.
  const clients = topo.clients || [];
  const online = clients.filter((c) => c.active);
  const wiredCount = online.filter((c) => c.connection === "Ethernet").length;
  const wifi5Count = online.filter((c) => c.connection === "Wi-Fi" && String(c.band).includes("5")).length;
  const wifi2Count = online.filter((c) => c.connection === "Wi-Fi" && !String(c.band).includes("5")).length;

  const rssiList = online.map((c) => Number(c.signal_dbm)).filter((n) => Number.isFinite(n) && n < 0);
  const expScore = rssiList.length
    ? Math.round(rssiList.reduce((sum, r) => sum + (r >= -65 ? 98 : r >= -75 ? 78 : 52), 0) / rssiList.length)
    : 0;
  const expColor = expScore >= 85 ? "#22C55E" : expScore >= 65 ? "#F59E0B" : "#E53935";

  const totalMem = Number(d.mem_total_kib) || 0;
  const freeMem = Number(d.mem_free_kib) || 0;
  const memPct = totalMem > 0 ? Math.min(100, Math.round(((totalMem - freeMem) / totalMem) * 100)) : 0;
  const env = ov.apps.status === "ok" ? (ov.apps.data.exec_envs || [])[0] : null;
  const appUnits = ov.apps.status === "ok" ? ov.apps.data.units || [] : [];
  const markedActive = appUnits.filter((u) => u.marked && u.status === "Active");

  root.appendChild(el("div", { class: "dash-gauges" }, [
    radialGauge(
      "Wi-Fi Experience",
      rssiList.length ? `${expScore}%` : "-",
      rssiList.length ? (expScore >= 85 ? "Excellent" : "Fair") : "No stations",
      `${rssiList.length} active wireless clients`,
      [{ value: expScore || 0, color: expColor }, { value: Math.max(0, 100 - expScore), color: "var(--chart-grid)" }],
      () => navigate("clients"),
    ),
    radialGauge(
      "Client Devices",
      String(online.length),
      `${online.length} online`,
      `${wiredCount} wired, ${wifi5Count} 5 GHz, ${wifi2Count} 2.4 GHz`,
      [
        { value: wiredCount, color: "#2563EB" },
        { value: wifi5Count, color: "#7C3AED" },
        { value: wifi2Count, color: "#22C55E" },
      ],
      () => navigate("clients"),
    ),
    radialGauge(
      "Gateway Memory",
      totalMem > 0 ? `${memPct}%` : "-",
      totalMem > 0 ? `${Math.round((totalMem - freeMem) / 1024)} MB used` : "-",
      env ? `Flash today ${env.flash_written_today_kib || 0} KiB` : valOrDash(d.model_name),
      [{ value: memPct, color: memPct > 85 ? "#E53935" : "#2563EB" }, { value: Math.max(0, 100 - memPct), color: "var(--chart-grid)" }],
      () => navigate("apps"),
    ),
  ]));

  const topClients = online.slice(0, 5);
  root.appendChild(el("div", { class: "two-col" }, [
    makeCard(
      "Active clients",
      el("button", { class: "btn-link", type: "button", text: "View all", onClick: () => navigate("clients") }),
      makeTable(
        ["Device", "Link", "Signal", "IP"],
        topClients.map((c) => [
          el("div", { class: "entity-cell" }, [
            el("span", { class: "entity-icon" }, vectorIcon(deviceKind(c.name))),
            el("div", {}, [el("div", { class: "entity-name", text: c.name || c.mac }), el("div", { class: "entity-sub mono", text: c.mac })]),
          ]),
          statusPill(c.band || c.connection),
          c.connection === "Wi-Fi" ? signalWidget(c.signal_dbm) : "-",
          el("span", { class: "mono", text: valOrDash(c.ip) }),
        ]),
        "No online clients.",
        (idx) => openClientDrawer(topClients[idx]),
      ),
    ),
    makeCard(
      "Apps and privacy",
      el("button", { class: "btn-link", type: "button", text: "Manage apps", onClick: () => navigate("apps") }),
      el("div", { class: "stack" }, [
        markedActive.length
          ? el("div", { class: "banner banner-warning", text: `${markedActive.length} active app(s) declare traffic or DNS inspection rights.` })
          : el("div", { class: "banner banner-ok", text: "No active apps declare traffic inspection." }),
        makeTable(
          ["App", "Status", "Memory", "Privacy"],
          appUnits.map((u) => [
            u.name || u.alias,
            statusPill(u.status),
            u.memory_in_use_kib ? `${u.memory_in_use_kib} KiB` : "-",
            u.marked ? el("span", { class: "pill pill-warn", text: u.marked_reasons || "Marked" }) : el("span", { class: "pill", text: "Standard" }),
          ]),
          "No apps installed.",
        ),
      ]),
    ),
  ]));
}

/* ---------- 2. Topology (UniFi dot-grid canvas) ---------- */

async function renderTopology(root) {
  const topo = await apiFetch("/api/topology");
  updateTopbarWan(topo);
  clear(root);

  const wrap = el("div", { class: "topo-wrap" });
  const filters = el("div", { class: "pill-bar" }, [
    ["all", "All"],
    ["wired", "Wired"],
    ["wifi", "Wi-Fi"],
    ["mesh", "Mesh"],
  ].map(([id, label]) => el("button", {
    class: `filter-pill${state.topoFilter === id ? " active" : ""}`,
    type: "button",
    text: label,
    onClick: () => { state.topoFilter = id; renderTopology(root); },
  })));
  const offCheck = el("input", { type: "checkbox", checked: state.topoShowOffline });
  offCheck.addEventListener("change", () => { state.topoShowOffline = offCheck.checked; renderTopology(root); });
  wrap.appendChild(el("div", { class: "topo-toolbar" }, [filters, el("label", { class: "check-row" }, [offCheck, "Show offline"])]));

  const allClients = (topo.clients || []).filter((c) => state.topoShowOffline || c.active);
  const hubs = [];
  if (state.topoFilter === "all" || state.topoFilter === "wired") {
    const upPorts = (topo.ethernet_ports || []).filter((p) => String(p.status).toLowerCase() === "up").length;
    hubs.push({
      label: "Ethernet LAN",
      sub: `${upPorts} ports up`,
      icon: "ethernet",
      color: "#2563EB",
      clients: allClients.filter((c) => c.connection === "Ethernet"),
      open: () => openDrawer("Link Hub", "Ethernet LAN", [
        kvList([["Active ports", String(upPorts)], ["LAN IPv4", topo.gateway.lan_ipv4]]),
        el("button", { class: "btn btn-secondary btn-sm", type: "button", text: "Open traffic graphs", onClick: () => navigate("traffic") }),
      ]),
    });
  }
  if (state.topoFilter === "all" || state.topoFilter === "wifi") {
    for (const band of topo.wifi_bands || []) {
      const bc = allClients.filter((c) => c.connection === "Wi-Fi" && (c.band === band.band || (!c.band && band === topo.wifi_bands[0])));
      hubs.push({
        label: `Wi-Fi ${band.band}`,
        sub: `ch ${band.channel || "-"}, ${band.bandwidth || "-"}`,
        icon: "wifi",
        color: band.band.includes("5") ? "#7C3AED" : "#22C55E",
        clients: bc,
        open: () => openDrawer("Wireless Band", `Wi-Fi ${band.band}`, [
          kvList([["Status", band.status], ["Channel", band.channel], ["Bandwidth", band.bandwidth], ["SSIDs", band.ssids.join(", ")]]),
          el("button", { class: "btn btn-secondary btn-sm", type: "button", text: "Configure Wi-Fi", onClick: () => { state.settingsSection = "wifi"; navigate("settings"); } }),
        ]),
      });
    }
  }
  if (state.topoFilter === "all" || state.topoFilter === "mesh") {
    for (const mn of (topo.mesh_nodes || []).filter((n) => !n.is_gateway)) {
      hubs.push({
        label: "Mesh Extender",
        sub: `${mn.sta_total} clients`,
        icon: "mesh",
        color: "#0EA5E9",
        clients: [],
        open: () => openDrawer("Mesh Node", "Mesh Extender", [
          kvList([["Node ID", mn.id], ["Radios", String(mn.radio_count)], ["Clients", String(mn.sta_total)], ["SSIDs", mn.ssids.join(", ")]]),
          el("button", { class: "btn btn-secondary btn-sm", type: "button", text: "Open Gateway and Mesh", onClick: () => navigate("devices") }),
        ]),
      });
    }
  }

  const leafCount = hubs.reduce((a, h) => a + Math.max(1, h.clients.length), 0);
  const rowGap = 76;
  const W = 980;
  const H = Math.max(500, leafCount * rowGap + 120);
  const midY = H / 2;
  const svg = svgEl("svg", { class: "topo-svg", viewBox: `0 0 ${W} ${H}` });

  const curve = (x1, y1, x2, y2, color, dash = false) => {
    const cx = (x1 + x2) / 2;
    svg.appendChild(svgEl("path", {
      d: `M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}`,
      fill: "none",
      stroke: color,
      "stroke-width": 2,
      "stroke-dasharray": dash ? "4 4" : null,
    }));
  };

  const circleNode = (x, y, radius, icon, accent, title, sub, onClick) => {
    const g = svgEl("g", { class: "topo-node" });
    g.appendChild(svgEl("circle", { class: "topo-ring", cx: x, cy: y, r: radius, fill: "var(--surface-card)", stroke: accent, "stroke-width": 2 }));
    const inner = vectorIcon(icon, accent, radius * 1.05);
    inner.setAttribute("x", x - radius * 0.525);
    inner.setAttribute("y", y - radius * 0.525);
    g.appendChild(inner);
    g.appendChild(svgEl("text", { x, y: y + radius + 16, "text-anchor": "middle", "font-size": 12, "font-weight": 700, fill: "var(--neutral-900)" }, [title.length > 20 ? title.slice(0, 19) + "..." : title]));
    g.appendChild(svgEl("text", { x, y: y + radius + 31, "text-anchor": "middle", "font-size": 10.5, fill: "var(--neutral-500)" }, [sub.length > 24 ? sub.slice(0, 23) + "..." : sub]));
    g.addEventListener("click", onClick);
    svg.appendChild(g);
  };

  const wanOnline = ["connected", "up", "bound"].includes(String(topo.wan.status || "").toLowerCase());
  const xNet = 100;
  const xGw = 310;
  const xHub = 560;
  const xLeaf = 835;

  let cursor = 65;
  const layout = hubs.map((h) => {
    const span = Math.max(1, h.clients.length) * rowGap;
    const cy = cursor + span / 2 - rowGap / 2;
    const cNodes = h.clients.map((c, idx) => ({ c, y: cursor + idx * rowGap }));
    cursor += span;
    return { h, cy, cNodes };
  });
  const offsetY = (H - (cursor - 65)) / 2 - 40;

  curve(xNet + 28, midY, xGw - 34, midY, wanOnline ? "#22C55E" : "#E53935");
  for (const item of layout) {
    const hy = item.cy + offsetY;
    curve(xGw + 34, midY, xHub - 26, hy, item.h.color);
    for (const cn of item.cNodes) {
      curve(xHub + 26, hy, xLeaf - 22, cn.y + offsetY, cn.c.active ? "var(--topo-edge)" : "var(--neutral-200)", !cn.c.active);
    }
  }

  const netLabel = topo.wan.label === "Backhaul" ? "Mesh Controller" : "Internet";
  circleNode(xNet, midY, 28, topo.wan.label === "Backhaul" ? "mesh" : "globe", wanOnline ? "#22C55E" : "#E53935", netLabel, topo.wan.ipv4 || topo.wan.status, () => {
    openDrawer(topo.wan.label || "WAN", netLabel, [
      kvList([["Status", topo.wan.status], ["Link", topo.wan.name], ["IPv4", topo.wan.ipv4], ["IPv6", topo.wan.ipv6], ["PHY rate", topo.wan.phy_rate_mbps ? `${topo.wan.phy_rate_mbps} Mbps` : "-"], ["Download", formatRate(topo.wan.rx_bps)], ["Upload", formatRate(topo.wan.tx_bps)]]),
      el("button", { class: "btn btn-secondary btn-sm", type: "button", text: "Open Diagnostics", onClick: () => { state.settingsSection = "diagnostics"; navigate("settings"); } }),
    ]);
  });

  circleNode(xGw, midY, 34, topo.gateway.role === "Extender" ? "mesh" : "router", "#E53935", topo.gateway.model || "Gateway", topo.gateway.lan_ipv4 || "-", () => {
    openDrawer(topo.gateway.role || "Gateway", topo.gateway.model || "dot1os Gateway", [
      kvList([["Name", topo.gateway.friendly_name], ["Version", topo.gateway.software_version], ["Serial", topo.gateway.serial_number], ["Uptime", formatUptime(topo.gateway.uptime_secs)], ["LAN IPv4", topo.gateway.lan_ipv4]]),
      portStrip(topo.ethernet_ports || [], (_, idx) => { state.selectedIfaceId = `eth-${idx + 1}`; navigate("traffic"); }),
    ]);
  });

  for (const item of layout) {
    const hy = item.cy + offsetY;
    circleNode(xHub, hy, 26, item.h.icon, item.h.color, item.h.label, item.h.sub, item.h.open);
    for (const cn of item.cNodes) {
      const c = cn.c;
      const accent = !c.active ? "#9CA3AF" : c.connection === "Wi-Fi" ? item.h.color : "#2563EB";
      const sub = c.connection === "Wi-Fi" && c.signal_dbm ? `${c.signal_dbm} dBm` : (c.ip || c.mac);
      circleNode(xLeaf, cn.y + offsetY, 22, deviceKind(c.name), accent, c.name || c.mac || "Device", sub, () => openClientDrawer(c));
    }
  }

  wrap.appendChild(svg);
  root.appendChild(wrap);
}

/* ---------- 3. Gateway and Mesh ---------- */

async function renderDevices(root) {
  const [ov, topo, wifi] = await Promise.all([
    apiFetch("/api/overview"),
    apiFetch("/api/topology"),
    apiFetch("/api/wifi"),
  ]);
  updateTopbarWan(topo);
  clear(root);

  const d = ov.device.status === "ok" ? ov.device.data : {};
  const list = [
    {
      name: d.model_name || "dot1os Gateway",
      role: topo.gateway.role || "Gateway",
      ip: topo.gateway.lan_ipv4,
      version: d.software_version,
      uptime: formatUptime(d.uptime_secs),
      clients: (topo.clients || []).filter((c) => c.active).length,
      status: "Online",
      open: () => openDrawer(topo.gateway.role || "Gateway", d.model_name || "Gateway", [
        kvList([["Friendly name", d.friendly_name], ["Role", topo.gateway.role || "Gateway"], ["Serial", d.serial_number], ["Hardware", d.hardware_version], ["Software", d.software_version], ["Uptime", formatUptime(d.uptime_secs)], ["Time", d.time_status]]),
        el("div", { class: "stat-label", text: "Physical ports" }),
        portStrip(topo.ethernet_ports || [], (_, idx) => { state.selectedIfaceId = `eth-${idx + 1}`; navigate("traffic"); }),
      ]),
    },
    ...(topo.mesh_nodes || []).filter((n) => !n.is_gateway).map((mn) => ({
      name: mn.id,
      role: "Mesh Extender",
      ip: "-",
      version: "-",
      uptime: "-",
      clients: mn.sta_total,
      status: "Online",
      open: () => openDrawer("Mesh Extender", mn.id, [
        kvList([["Radios", String(mn.radio_count)], ["Connected clients", String(mn.sta_total)], ["SSIDs", mn.ssids.join(", ")]]),
      ]),
    })),
  ];

  root.appendChild(makeCard("Infrastructure devices", el("span", { class: "muted", text: `${list.length} device(s)` }), makeTable(
    ["Device", "Role", "Status", "IP address", "Version", "Uptime", "Clients"],
    list.map((row) => [
      el("div", { class: "entity-cell" }, [
        el("span", { class: "entity-icon" }, vectorIcon(row.role === "Gateway" ? "router" : "mesh")),
        el("span", { class: "entity-name", text: row.name }),
      ]),
      row.role,
      statusPill(row.status),
      el("span", { class: "mono", text: valOrDash(row.ip) }),
      row.version,
      row.uptime,
      String(row.clients),
    ]),
    "No devices.",
    (idx) => list[idx].open(),
  )));

  if (wifi.mesh.status === "ok") {
    const md = wifi.mesh.data;
    const local = (md.devices || [])[0] || null;
    const ep = (md.endpoints || [])[0] || null;
    if (md.role || local || ep) {
      const dlRate = ep && ep.downlink_rate ? `${Math.round(Number(ep.downlink_rate) / 1000)} Mbps` : (local && local.backhaul_phy_mbps ? `${local.backhaul_phy_mbps} Mbps` : "-");
      const ulRate = ep && ep.uplink_rate ? `${Math.round(Number(ep.uplink_rate) / 1000)} Mbps` : "-";
      const sig = ep && ep.signal_dbm
        ? `${ep.signal_dbm} dBm${local && local.backhaul_signal_rcpi ? ` (RCPI ${local.backhaul_signal_rcpi})` : ""}`
        : (local && local.backhaul_signal_rcpi ? `RCPI ${local.backhaul_signal_rcpi}` : "-");
      root.appendChild(makeCard("EasyMesh link and backhaul", md.role ? statusPill(md.role) : null, el("div", { class: "diag-kv" }, [
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Mesh state" }), el("div", { class: "stat-value", text: valOrDash(local && local.mesh_state) })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Join state" }), el("div", { class: "stat-value", text: valOrDash(local && local.join_state) })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Backhaul media" }), el("div", { class: "stat-value", text: valOrDash(local && local.backhaul_media) })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Signal strength" }), el("div", { class: "stat-value", text: sig })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "PHY rate (DL / UL)" }), el("div", { class: "stat-value", text: `${dlRate} / ${ulRate}` })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Backhaul traffic (TX / RX)" }), el("div", { class: "stat-value", text: local && (local.backhaul_bytes_sent || local.backhaul_bytes_recv) ? `${formatBytes(local.backhaul_bytes_sent)} / ${formatBytes(local.backhaul_bytes_recv)}` : "-" })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Controller ID" }), el("div", { class: "mono", text: valOrDash(md.controller_id) })]),
        el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Backhaul BSSID" }), el("div", { class: "mono", text: valOrDash(local && local.backhaul_mac) })]),
      ])));
    }

    const st = md.stats;
    const attempts = Number(st.btm_attempts) || 0;
    const ok = Number(st.btm_successes) || 0;
    root.appendChild(makeCard("EasyMesh steering summary", null, el("div", { class: "diag-kv" }, [
      el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "BTM success rate" }), el("div", { class: "stat-value", text: attempts ? `${Math.round((ok / attempts) * 100)}%` : "-" })]),
      el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "BTM attempts" }), el("div", { class: "stat-value", text: `${ok} / ${attempts}` })]),
      el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: "Blacklist steers" }), el("div", { class: "stat-value", text: `${st.blacklist_successes || 0} / ${st.blacklist_attempts || 0}` })]),
    ])));
  }
}

/* ---------- 4. Client Devices ---------- */

async function renderClients(root) {
  const topo = await apiFetch("/api/topology");
  updateTopbarWan(topo);
  clear(root);

  const search = el("input", { class: "search-input", type: "search", placeholder: "Search name, IP, or MAC", value: state.clientSearch });
  const slot = el("div", {});
  let visible = [];

  const draw = () => {
    const q = state.clientSearch.trim().toLowerCase();
    visible = (topo.clients || []).filter((c) => {
      if (state.clientFilter === "online" && !c.active) return false;
      if (state.clientFilter === "wifi" && c.connection !== "Wi-Fi") return false;
      if (state.clientFilter === "wired" && c.connection !== "Ethernet") return false;
      if (state.clientFilter === "5g" && !String(c.band).includes("5")) return false;
      if (state.clientFilter === "2g" && !String(c.band).includes("2.4")) return false;
      if (q && !`${c.name} ${c.ip} ${c.mac} ${c.ssid}`.toLowerCase().includes(q)) return false;
      return true;
    });
    clear(slot);
    slot.appendChild(makeTable(
      ["Device", "Status", "IP address", "Connection", "Signal", "PHY Rate (DL / UL)", "MAC"],
      visible.map((c) => [
        el("div", { class: "entity-cell" }, [
          el("span", { class: "entity-icon" }, vectorIcon(deviceKind(c.name))),
          el("div", {}, [el("div", { class: "entity-name", text: c.name || c.mac }), el("div", { class: "entity-sub", text: c.ssid || c.connection })]),
        ]),
        statusPill(c.active ? "Online" : "Offline"),
        el("span", { class: "mono", text: valOrDash(c.ip) }),
        statusPill(c.band || c.connection),
        c.connection === "Wi-Fi" ? signalWidget(c.signal_dbm) : "-",
        c.connection === "Wi-Fi" && (c.downlink_rate || c.uplink_rate) ? `${valOrDash(c.downlink_rate)} / ${valOrDash(c.uplink_rate)}` : "-",
        el("span", { class: "mono", text: valOrDash(c.mac) }),
      ]),
      "No matching clients.",
      (idx) => openClientDrawer(visible[idx]),
    ));
  };

  search.addEventListener("input", () => { state.clientSearch = search.value; draw(); });
  const filters = el("div", { class: "pill-bar" }, [
    ["all", "All"],
    ["online", "Online"],
    ["wifi", "Wi-Fi"],
    ["wired", "Wired"],
    ["5g", "5 GHz"],
    ["2g", "2.4 GHz"],
  ].map(([id, label]) => el("button", {
    class: `filter-pill${state.clientFilter === id ? " active" : ""}`,
    type: "button",
    text: label,
    onClick: () => { state.clientFilter = id; renderClients(root); },
  })));

  draw();
  root.appendChild(makeCard("Client devices", el("div", { class: "row-inline" }, [filters, search]), slot));
}

/* ---------- 5. Traffic and Errors (15-min live charts) ---------- */

async function renderTraffic(root) {
  async function draw() {
    const [metrics, net] = await Promise.all([apiFetch("/api/metrics"), apiFetch("/api/network")]);
    if (state.view !== "traffic") return;
    clear(root);

    const ifaces = metrics.interfaces || [];
    if (!state.selectedIfaceId && ifaces.length) {
      const preferred = pickPrimaryUplink(metrics);
      state.selectedIfaceId = preferred ? preferred.id : ifaces[0].id;
    }
    const sel = ifaces.find((i) => i.id === state.selectedIfaceId) || ifaces[0];

    root.appendChild(el("div", { class: "row-between" }, [
      el("div", { class: "pill-bar" }, ifaces.map((i) => el("button", {
        class: `filter-pill${sel && sel.id === i.id ? " active" : ""}`,
        type: "button",
        onClick: () => { state.selectedIfaceId = i.id; draw(); },
      }, [el("span", { class: `mini-dot ${String(i.status).toLowerCase() === "up" ? "up" : "down"}` }), `${i.name}${i.alias ? ` (${i.alias})` : ""}`]))),
      el("span", { class: "muted", text: `Live 15m window, ${metrics.sample_count || 0} samples (every ${metrics.interval_secs || 10}s)` }),
    ]));

    if (sel) {
      root.appendChild(makeCard(
        `Throughput: ${sel.name} (past 15 minutes)`,
        el("div", { class: "chart-legend" }, [
          el("span", { class: "legend-item" }, [el("span", { class: "mini-dot rx" }), `RX ${formatRate(sel.current_rx_bps)} (peak ${formatRate(sel.peak_rx_bps)})`]),
          el("span", { class: "legend-item" }, [el("span", { class: "mini-dot tx" }), `TX ${formatRate(sel.current_tx_bps)} (peak ${formatRate(sel.peak_tx_bps)})`]),
        ]),
        buildThroughputChart(sel.points || [], 225, false),
      ));
      root.appendChild(makeCard(
        `Errors: ${sel.name} (past 15 minutes)`,
        el("div", { class: "chart-legend" }, [
          el("span", { class: "legend-item" }, [el("span", { class: "mini-dot erx" }), `RX errors ${sel.total_err_rx_15m}`]),
          el("span", { class: "legend-item" }, [el("span", { class: "mini-dot etx" }), `TX errors ${sel.total_err_tx_15m}`]),
        ]),
        buildErrorsChart(sel.points || [], 165),
      ));
    }

    if (net.interfaces.status === "ok") {
      root.appendChild(makeCard("Physical ports", null, portStrip(net.interfaces.data, (_, idx) => { state.selectedIfaceId = `eth-${idx + 1}`; draw(); })));
    }
  }
  await draw();
  state.liveTimer = setInterval(() => { if (state.view === "traffic") draw().catch(() => {}); }, 4000);
}

/* ---------- 6. Apps and Privacy ---------- */

async function renderApps(root) {
  const ov = await apiFetch("/api/overview");
  clear(root);
  if (ov.apps.status !== "ok") {
    root.appendChild(makeCard("Apps and privacy", null, sectionBanner(ov.apps)));
    return;
  }
  const env = (ov.apps.data.exec_envs || [])[0];
  if (env) {
    const budget = Number(env.flash_daily_budget_kib) || 0;
    const written = Number(env.flash_written_today_kib) || 0;
    const pct = budget > 0 ? Math.min(100, Math.round((written / budget) * 100)) : 0;
    root.appendChild(el("div", { class: "dash-gauges" }, [
      el("div", { class: "card" }, [el("div", { class: "stat-label", text: "Runtime environment" }), el("div", { class: "stat-value", text: env.name || "dot1os-oci" }), el("div", { class: "muted", text: `Status: ${env.status}` })]),
      el("div", { class: "card" }, [el("div", { class: "stat-label", text: "Daily flash writes" }), el("div", { class: "stat-value", text: `${written} KiB` }), el("div", { class: "muted", text: budget > 0 ? `Budget ${budget} KiB` : "-" }), el("div", { class: "meter" }, el("div", { class: "meter-fill", style: `width:${pct}%` }))]),
      el("div", { class: "card" }, [el("div", { class: "stat-label", text: "Flash wear" }), el("div", { class: "stat-value", text: `${env.flash_wear_percent || 0}%` }), el("div", { class: "muted", text: `Memory pool ${env.allocated_memory_kib || "-"} KiB` })]),
    ]));
  }
  const units = ov.apps.data.units || [];
  root.appendChild(el("div", { class: "app-cards" }, units.map((u) => {
    const active = u.status === "Active";
    const sw = el("input", { type: "checkbox", checked: active });
    sw.addEventListener("change", async () => {
      const target = sw.checked ? "Active" : "Idle";
      try {
        const res = await apiFetch("/api/overview/apps/state", { method: "POST", body: { path: u.path, state: target } });
        toast(res.status === "pending" ? `Request submitted (${res.request_path}).` : `App set to ${target}.`);
        renderApps(root);
      } catch (err) {
        sw.checked = !sw.checked;
        toast(err.message, "err");
      }
    });
    return el("div", { class: "app-card" }, [
      el("div", { class: "row-between" }, [
        el("div", {}, [el("div", { class: "entity-name", style: "font-size:16px", text: u.name || u.alias || u.euid }), el("div", { class: "muted", text: `Version ${valOrDash(u.version)}` })]),
        el("label", { class: "switch", title: active ? "Stop app" : "Start app" }, [sw]),
      ]),
      el("div", { class: "row-inline" }, [
        statusPill(u.status),
        u.marked ? el("span", { class: "pill pill-warn", text: `Marked: ${u.marked_reasons || "inspects traffic"}` }) : el("span", { class: "pill", text: "Standard sandbox" }),
      ]),
      kvList([
        ["Memory", u.memory_in_use_kib ? `${u.memory_in_use_kib} / ${u.allocated_memory_kib} KiB` : "-"],
        ["Flash today", u.flash_budget_exceeded ? "Exceeded" : `${u.flash_written_today_kib || 0} KiB`],
        ["Fault", u.fault_code && u.fault_code !== "NoFault" ? u.fault_code : "None"],
      ]),
    ]);
  })));
}

/* ---------- 7. Settings (UniFi two-column layout) ---------- */

const SETTINGS_SECTIONS = [
  ["wifi", "Wi-Fi"],
  ["networks", "Networks"],
  ["forwarding", "Port Forwarding"],
  ["diagnostics", "Diagnostics"],
  ["logs", "System Logs"],
  ["system", "System"],
  ["explorer", "Data Model Explorer"],
];

async function renderSettings(root) {
  clear(root);
  const nav = el("div", { class: "settings-nav" }, [
    el("div", { class: "settings-heading", text: "Settings" }),
    ...SETTINGS_SECTIONS.map(([id, label]) => el("button", {
      class: `settings-nav-btn${state.settingsSection === id ? " active" : ""}`,
      type: "button",
      text: label,
      onClick: () => { state.settingsSection = id; renderSettings(root); },
    })),
  ]);
  const pane = el("div", { class: "settings-pane" });
  root.appendChild(el("div", { class: "settings-shell" }, [nav, pane]));

  const sec = state.settingsSection;
  if (sec === "wifi") await renderSettingsWifi(pane);
  else if (sec === "networks") await renderSettingsNetworks(pane);
  else if (sec === "forwarding") await renderSettingsForwarding(pane);
  else if (sec === "diagnostics") renderSettingsDiagnostics(pane);
  else if (sec === "logs") await renderSettingsLogs(pane);
  else if (sec === "system") await renderSettingsSystem(pane);
  else if (sec === "explorer") await renderSettingsExplorer(pane);
}

async function renderSettingsWifi(pane) {
  const data = await apiFetch("/api/wifi");
  pane.appendChild(el("div", { class: "tab-bar" }, [
    ["networks", "Wireless Networks"],
    ["radios", "Radios and Channels"],
  ].map(([id, label]) => el("button", { class: `tab-btn${state.wifiTab === id ? " active" : ""}`, type: "button", text: label, onClick: () => { state.wifiTab = id; clear(pane); renderSettingsWifi(pane); } }))));

  if (state.wifiTab === "networks") {
    if (data.networks.status !== "ok") { pane.appendChild(sectionBanner(data.networks)); return; }
    for (const n of data.networks.data) {
      const sw = el("input", { type: "checkbox", checked: n.enable });
      sw.addEventListener("change", async () => {
        try {
          await apiFetch("/api/wifi/network", { method: "POST", body: { ssid_path: n.path, ap_path: n.ap_path, enable: sw.checked } });
          toast(`${n.ssid} ${sw.checked ? "enabled" : "disabled"}.`);
          clear(pane); renderSettingsWifi(pane);
        } catch (err) { sw.checked = !sw.checked; toast(err.message, "err"); }
      });
      const ssidIn = el("input", { type: "text", maxlength: "32", value: n.ssid });
      const passIn = el("input", { type: "password", placeholder: "Leave blank to keep unchanged", minlength: "8", maxlength: "63" });
      const modeIn = el("select", {}, ["WPA3-Personal-Transition", "WPA3-Personal", "WPA2-Personal"].map((m) => el("option", { value: m, text: m, selected: n.security_mode === m })));
      const isoIn = el("input", { type: "checkbox", checked: n.isolation });
      const form = el("form", {
        class: "form-grid hidden",
        style: "border-top:1px solid #E5E7EB;padding-top:12px",
        onSubmit: async (e) => {
          e.preventDefault();
          try {
            await apiFetch("/api/wifi/network", { method: "POST", body: { ssid_path: n.path, ap_path: n.ap_path, ssid: ssidIn.value, isolation: isoIn.checked, security_mode: modeIn.value, passphrase: passIn.value } });
            passIn.value = "";
            toast("Network saved.");
            clear(pane); renderSettingsWifi(pane);
          } catch (err) { toast(err.message, "err"); }
        },
      }, [
        el("label", { class: "field" }, [el("span", { text: "SSID name" }), ssidIn]),
        el("label", { class: "field" }, [el("span", { text: "Security" }), modeIn]),
        el("label", { class: "field" }, [el("span", { text: "Passphrase" }), passIn]),
        el("label", { class: "check-row" }, [isoIn, "Client isolation"]),
        el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Save" }),
      ]);
      const editBtn = el("button", { class: "btn btn-secondary btn-sm", type: "button", text: "Edit", onClick: () => { form.classList.toggle("hidden"); editBtn.textContent = form.classList.contains("hidden") ? "Edit" : "Close"; } });
      pane.appendChild(el("div", { class: "card stack" }, [
        el("div", { class: "row-between" }, [
          el("div", {}, [el("div", { class: "entity-name", style: "font-size:15px", text: n.ssid }), el("div", { class: "muted", text: `${n.security_mode || "-"}, ${n.station_count} clients` })]),
          el("div", { class: "row-inline" }, [statusPill(n.status), el("label", { class: "switch" }, [sw]), editBtn]),
        ]),
        form,
      ]));
    }
  } else {
    if (data.radios.status !== "ok") { pane.appendChild(sectionBanner(data.radios)); return; }
    for (const r of data.radios.data) {
      const enIn = el("input", { type: "checkbox", checked: r.enable });
      const autoIn = el("input", { type: "checkbox", checked: r.auto_channel });
      const chIn = el("input", { type: "number", min: "0", max: "255", value: r.channel || "0" });
      const bwIn = el("input", { type: "text", value: r.bandwidth || "Auto" });
      pane.appendChild(makeCard(`${r.band || r.name} (${r.alias})`, statusPill(r.status), el("form", {
        class: "form-grid",
        onSubmit: async (e) => {
          e.preventDefault();
          try {
            await apiFetch("/api/wifi/radio", { method: "POST", body: { path: r.path, enable: enIn.checked, auto_channel: autoIn.checked, channel: Number(chIn.value), bandwidth: bwIn.value } });
            toast("Radio saved.");
          } catch (err) { toast(err.message, "err"); }
        },
      }, [
        el("label", { class: "check-row" }, [enIn, "Enabled"]),
        el("label", { class: "check-row" }, [autoIn, "Auto channel"]),
        el("label", { class: "field" }, [el("span", { text: "Channel" }), chIn]),
        el("label", { class: "field" }, [el("span", { text: "Bandwidth" }), bwIn]),
        el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Save" }),
      ])));
    }
  }
}

async function renderSettingsNetworks(pane) {
  const data = await apiFetch("/api/network");
  pane.appendChild(el("div", { class: "tab-bar" }, [
    ["dhcp", "LAN and DHCP"],
    ["dns", "DNS Relay"],
  ].map(([id, label]) => el("button", { class: `tab-btn${state.netTab === id ? " active" : ""}`, type: "button", text: label, onClick: () => { state.netTab = id; clear(pane); renderSettingsNetworks(pane); } }))));

  if (state.netTab === "dhcp") {
    if (data.dhcp_pools.status !== "ok") { pane.appendChild(sectionBanner(data.dhcp_pools)); return; }
    for (const pool of data.dhcp_pools.data) {
      const minIn = el("input", { type: "text", value: pool.min_address });
      const maxIn = el("input", { type: "text", value: pool.max_address });
      const leaseIn = el("input", { type: "number", min: "60", max: "31536000", value: pool.lease_time });
      const dnsIn = el("input", { type: "text", value: pool.dns_servers });
      pane.appendChild(makeCard(`DHCPv4 Pool (${pool.alias || pool.path})`, statusPill(pool.status), el("form", {
        class: "form-grid",
        onSubmit: async (e) => {
          e.preventDefault();
          try {
            await apiFetch("/api/network/dhcp", { method: "POST", body: { path: pool.path, min_address: minIn.value, max_address: maxIn.value, lease_time: String(leaseIn.value), dns_servers: dnsIn.value } });
            toast("DHCP pool saved.");
          } catch (err) { toast(err.message, "err"); }
        },
      }, [
        el("label", { class: "field" }, [el("span", { text: "Start IP" }), minIn]),
        el("label", { class: "field" }, [el("span", { text: "End IP" }), maxIn]),
        el("label", { class: "field" }, [el("span", { text: "Lease seconds" }), leaseIn]),
        el("label", { class: "field" }, [el("span", { text: "DNS servers" }), dnsIn]),
        el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Save pool" }),
      ])));
      pane.appendChild(makeCard("Active leases", null, makeTable(["MAC", "Leased IP"], pool.clients.map((c) => [el("span", { class: "mono", text: c.mac }), el("span", { class: "mono", text: c.ip })]), "No active leases.")));
    }
  } else {
    pane.appendChild(makeCard("DNS Relay", null, data.dns.status === "ok"
      ? el("div", { class: "stack" }, [
        el("div", { class: "row-inline" }, [el("span", { text: "Relay:" }), statusPill(data.dns.data.relay_status || (data.dns.data.relay_enable ? "Enabled" : "Disabled")), el("span", { text: "Rebind protection:" }), statusPill(data.dns.data.rebind_enable ? "Enabled" : "Disabled")]),
        makeTable(["Alias", "DNS server", "Type", "Status"], data.dns.data.forwarders.map((f) => [f.alias, el("span", { class: "mono", text: f.dns_server }), f.kind, statusPill(f.status)]), "No DNS forwarders."),
      ])
      : sectionBanner(data.dns)));
  }
}

async function renderSettingsForwarding(pane) {
  const data = await apiFetch("/api/network");
  pane.appendChild(el("div", { class: "tab-bar" }, [
    ["ipv4", "IPv4 Port Forwarding"],
    ["ipv6", "IPv6 Firewall Pinholes"],
  ].map(([id, label]) => el("button", { class: `tab-btn${state.fwTab === id ? " active" : ""}`, type: "button", text: label, onClick: () => { state.fwTab = id; clear(pane); renderSettingsForwarding(pane); } }))));

  if (state.fwTab === "ipv4") {
    if (data.port_mappings.status !== "ok") { pane.appendChild(sectionBanner(data.port_mappings)); return; }
    const descIn = el("input", { type: "text", placeholder: "Web server", required: true });
    const protoIn = el("select", {}, [el("option", { value: "TCP", text: "TCP" }), el("option", { value: "UDP", text: "UDP" })]);
    const extIn = el("input", { type: "number", min: "1", max: "65535", required: true });
    const ipIn = el("input", { type: "text", placeholder: "192.168.1.50", required: true });
    const intIn = el("input", { type: "number", min: "1", max: "65535", required: true });
    const isAppOwned = (p) => String(p.internal_client || "").startsWith("172.30.") || String(p.alias || "").includes("-pm-");
    pane.appendChild(makeCard("Active rules", null, makeTable(
      ["Description", "Protocol", "External", "Internal", "Status", "Action"],
      data.port_mappings.data.map((p) => [
        p.description || p.alias,
        p.protocol,
        p.external_port,
        el("span", { class: "mono", text: `${p.internal_client}:${p.internal_port}` }),
        statusPill(p.status),
        isAppOwned(p)
          ? el("span", { class: "pill", text: "System" })
          : el("button", { class: "btn btn-danger btn-sm", type: "button", text: "Delete", onClick: async () => { try { await apiFetch(`/api/network/port-mapping?path=${encodeURIComponent(p.path)}`, { method: "DELETE" }); toast("Rule deleted."); clear(pane); renderSettingsForwarding(pane); } catch (err) { toast(err.message, "err"); } } }),
      ]),
      "No IPv4 port forwarding rules.",
    )));
    pane.appendChild(makeCard("Add IPv4 rule", null, el("form", {
      class: "form-grid",
      onSubmit: async (e) => { e.preventDefault(); try { await apiFetch("/api/network/port-mapping", { method: "POST", body: { description: descIn.value, protocol: protoIn.value, external_port: Number(extIn.value), internal_client: ipIn.value, internal_port: Number(intIn.value) } }); toast("Rule added."); clear(pane); renderSettingsForwarding(pane); } catch (err) { toast(err.message, "err"); } },
    }, [
      el("label", { class: "field" }, [el("span", { text: "Description" }), descIn]),
      el("label", { class: "field" }, [el("span", { text: "Protocol" }), protoIn]),
      el("label", { class: "field" }, [el("span", { text: "External port" }), extIn]),
      el("label", { class: "field" }, [el("span", { text: "Internal IPv4" }), ipIn]),
      el("label", { class: "field" }, [el("span", { text: "Internal port" }), intIn]),
      el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Add rule" }),
    ])));
  } else {
    if (data.pinholes.status !== "ok") { pane.appendChild(sectionBanner(data.pinholes)); return; }
    const descIn = el("input", { type: "text", placeholder: "SSH", required: true });
    const protoIn = el("select", {}, [el("option", { value: "TCP", text: "TCP" }), el("option", { value: "UDP", text: "UDP" })]);
    const ipIn = el("input", { type: "text", placeholder: "2001:db8::50", required: true });
    const portIn = el("input", { type: "number", min: "1", max: "65535", required: true });
    pane.appendChild(makeCard("Active IPv6 pinholes", null, makeTable(
      ["Description", "Protocol", "Destination", "Port", "Status", "Action"],
      data.pinholes.data.map((p) => [p.description || p.alias, p.protocol, el("span", { class: "mono", text: valOrDash(p.dest_ip || p.dest_mac) }), p.dest_port, statusPill(p.status), el("button", { class: "btn btn-danger btn-sm", type: "button", text: "Delete", onClick: async () => { try { await apiFetch(`/api/network/pinhole?path=${encodeURIComponent(p.path)}`, { method: "DELETE" }); toast("Pinhole deleted."); clear(pane); renderSettingsForwarding(pane); } catch (err) { toast(err.message, "err"); } } })]),
      "No IPv6 pinholes.",
    )));
    pane.appendChild(makeCard("Add IPv6 pinhole", null, el("form", {
      class: "form-grid",
      onSubmit: async (e) => { e.preventDefault(); try { await apiFetch("/api/network/pinhole", { method: "POST", body: { description: descIn.value, protocol: protoIn.value, dest_ip: ipIn.value, dest_port: Number(portIn.value) } }); toast("Pinhole added."); clear(pane); renderSettingsForwarding(pane); } catch (err) { toast(err.message, "err"); } },
    }, [
      el("label", { class: "field" }, [el("span", { text: "Description" }), descIn]),
      el("label", { class: "field" }, [el("span", { text: "Protocol" }), protoIn]),
      el("label", { class: "field" }, [el("span", { text: "Destination IPv6" }), ipIn]),
      el("label", { class: "field" }, [el("span", { text: "Port" }), portIn]),
      el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Add pinhole" }),
    ])));
  }
}

function renderSettingsDiagnostics(pane) {
  pane.appendChild(el("div", { class: "tab-bar" }, [
    ["ping", "Ping"],
    ["traceroute", "Traceroute"],
    ["nslookup", "DNS Lookup"],
    ["scan", "Wi-Fi Scan"],
  ].map(([id, label]) => el("button", { class: `tab-btn${state.diagTab === id ? " active" : ""}`, type: "button", text: label, onClick: () => { state.diagTab = id; clear(pane); renderSettingsDiagnostics(pane); } }))));

  const showResult = (k) => {
    const res = state.diagResults[k];
    if (!res) return null;
    if (res.status === "pending") return el("div", { class: "banner banner-warning", text: `${res.message} (${res.request_path})` });
    const entries = Object.entries(res.outputs || {});
    if (!entries.length) return el("div", { class: "banner banner-ok", text: "Command completed with no output." });
    return makeCard("Result", statusPill("Completed"), el("div", { class: "diag-kv" }, entries.map(([kk, vv]) => el("div", { class: "diag-kv-item" }, [el("div", { class: "stat-label", text: kk }), el("div", { class: "mono", text: valOrDash(vv) })]))));
  };

  if (state.diagTab === "ping") {
    const host = el("input", { type: "text", value: "1.1.1.1", required: true });
    const count = el("input", { type: "number", min: "1", max: "10", value: "4" });
    pane.appendChild(makeCard("IP Ping", null, el("form", { class: "form-grid", onSubmit: async (e) => { e.preventDefault(); try { toast("Running ping..."); state.diagResults.ping = await apiFetch("/api/diagnostics/ping", { method: "POST", body: { host: host.value, count: Number(count.value) } }); clear(pane); renderSettingsDiagnostics(pane); } catch (err) { toast(err.message, "err"); } } }, [el("label", { class: "field" }, [el("span", { text: "Host" }), host]), el("label", { class: "field" }, [el("span", { text: "Count" }), count]), el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Run ping" })])));
  } else if (state.diagTab === "traceroute") {
    const host = el("input", { type: "text", value: "example.com", required: true });
    const hops = el("input", { type: "number", min: "1", max: "30", value: "15" });
    pane.appendChild(makeCard("Traceroute", null, el("form", { class: "form-grid", onSubmit: async (e) => { e.preventDefault(); try { toast("Running traceroute..."); state.diagResults.traceroute = await apiFetch("/api/diagnostics/traceroute", { method: "POST", body: { host: host.value, max_hops: Number(hops.value) } }); clear(pane); renderSettingsDiagnostics(pane); } catch (err) { toast(err.message, "err"); } } }, [el("label", { class: "field" }, [el("span", { text: "Host" }), host]), el("label", { class: "field" }, [el("span", { text: "Max hops" }), hops]), el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Run traceroute" })])));
  } else if (state.diagTab === "nslookup") {
    const host = el("input", { type: "text", value: "example.com", required: true });
    const srv = el("input", { type: "text", placeholder: "Default resolver" });
    pane.appendChild(makeCard("DNS Lookup", null, el("form", { class: "form-grid", onSubmit: async (e) => { e.preventDefault(); try { toast("Running lookup..."); state.diagResults.nslookup = await apiFetch("/api/diagnostics/nslookup", { method: "POST", body: { host: host.value, dns_server: srv.value } }); clear(pane); renderSettingsDiagnostics(pane); } catch (err) { toast(err.message, "err"); } } }, [el("label", { class: "field" }, [el("span", { text: "Hostname" }), host]), el("label", { class: "field" }, [el("span", { text: "DNS server" }), srv]), el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Run lookup" })])));
  } else {
    pane.appendChild(makeCard("Neighboring Wi-Fi Scan", null, el("div", { class: "row-between" }, [el("div", { class: "muted", text: "Scans nearby access points visible to the gateway." }), el("button", { class: "btn btn-primary btn-sm", type: "button", text: "Start scan", onClick: async () => { try { toast("Scanning..."); state.diagResults.scan = await apiFetch("/api/diagnostics/neighbor-scan", { method: "POST" }); clear(pane); renderSettingsDiagnostics(pane); } catch (err) { toast(err.message, "err"); } } })])));
  }
  const r = showResult(state.diagTab);
  if (r) pane.appendChild(r);
}

async function renderSettingsLogs(pane) {
  const resp = await apiFetch("/api/diagnostics/logs");
  if (resp.logs.status !== "ok") { pane.appendChild(sectionBanner(resp.logs)); return; }
  const files = resp.logs.data || [];
  if (!files.length) { pane.appendChild(makeCard("System logs", null, el("div", { class: "muted", text: "No log files exposed." }))); return; }
  const file = files[Math.min(state.selectedLogIndex, files.length - 1)];
  const filterIn = el("input", { class: "search-input", type: "search", placeholder: "Filter lines" });
  const pre = el("pre", { class: "log-box", text: file.content || "No log output." });
  filterIn.addEventListener("input", () => {
    const q = filterIn.value.trim().toLowerCase();
    const lines = (file.content || "").split("\n").filter((l) => !q || l.toLowerCase().includes(q));
    pre.textContent = lines.length ? lines.join("\n") : "No matching lines.";
  });
  const copyBtn = el("button", { class: "btn btn-secondary btn-sm", type: "button", text: "Copy", onClick: async () => { try { await navigator.clipboard.writeText(pre.textContent || ""); toast("Copied."); } catch { toast("Copy failed.", "err"); } } });
  pane.appendChild(makeCard(file.name || file.alias, el("div", { class: "row-inline" }, [filterIn, copyBtn]), pre));
}

async function renderSettingsSystem(pane) {
  const ov = await apiFetch("/api/overview");
  if (ov.device.status === "ok") {
    const d = ov.device.data;
    const nameIn = el("input", { type: "text", maxlength: "32", value: d.friendly_name || "" });
    pane.appendChild(makeCard("Gateway name", null, el("form", { class: "row-inline", onSubmit: async (e) => { e.preventDefault(); try { await apiFetch("/api/overview/friendly-name", { method: "POST", body: { friendly_name: nameIn.value } }); toast("Saved."); } catch (err) { toast(err.message, "err"); } } }, [nameIn, el("button", { class: "btn btn-primary btn-sm", type: "submit", text: "Save" })])));
    pane.appendChild(makeCard("Device identity", null, kvList([["Manufacturer", d.manufacturer], ["Model", d.model_name], ["Serial", d.serial_number], ["Hardware", d.hardware_version], ["Software", d.software_version], ["Time", `${valOrDash(d.time_status)} (${valOrDash(d.ntp_server)})`]])));
  }
  pane.appendChild(makeCard("Firmware slots", null, ov.firmware_slots.status === "ok" ? makeTable(["Alias", "Version", "Status", "Available"], ov.firmware_slots.data.map((f) => [f.alias, f.version, statusPill(f.status), f.available ? "Yes" : "No"])) : sectionBanner(ov.firmware_slots)));
  if (ov.leds.status === "ok" && ov.leds.data.length) {
    pane.appendChild(makeCard("LEDs", null, makeTable(["LED", "Status", "Brightness cap", "State"], ov.leds.data.map((l) => {
      const color = String(l.color || "").trim().replace(/^#/, "");
      const isOff = !color || /^0+$/.test(color);
      const stateCell = isOff
        ? el("span", { class: "muted", text: `Off (${color || "000000"})` })
        : el("span", {}, [el("span", { class: "led-swatch", style: `background:#${color}` }), `#${color}`]);
      return [
        l.name || l.peripheral || l.alias,
        statusPill(l.status || (l.enable ? "Enabled" : "Disabled")),
        l.brightness ? `${l.brightness}%` : "-",
        stateCell,
      ];
    }))));
  }
}

async function fetchSchema(path) {
  if (state.schemaCache.has(path)) return state.schemaCache.get(path);
  const data = await apiFetch(`/api/explorer/schema?path=${encodeURIComponent(path)}`);
  state.schemaCache.set(path, data);
  return data;
}

async function renderSettingsExplorer(pane) {
  const treePanel = el("div", { class: "tree-panel" });
  const detailPanel = el("div", { class: "stack" });

  async function selectPath(path) {
    state.selectedPath = path;
    drawTree();
    clear(detailPanel);
    detailPanel.appendChild(el("div", { class: "muted", text: "Loading..." }));
    try {
      const schema = await fetchSchema(path);
      let values = null;
      if (path !== "Device." && !path.includes("{i}")) {
        try { values = await apiFetch(`/api/explorer/values?path=${encodeURIComponent(path)}`); } catch { values = null; }
      }
      clear(detailPanel);
      const valMap = new Map();
      if (values && values.values) for (const item of values.values) valMap.set(item.path, item);
      const obj = (schema.objects || []).find((o) => o.path === path) || (schema.objects || [])[0];
      if (!obj) { detailPanel.appendChild(el("div", { class: "muted", text: "No details returned." })); return; }
      detailPanel.appendChild(el("div", { class: "row-inline" }, [el("span", { class: "mono", text: path }), el("span", { class: "pill pill-info", text: "Read-only" })]));
      if (obj.params && obj.params.length) {
        detailPanel.appendChild(makeTable(["Parameter", "Type", "Access", "Value"], obj.params.map((p) => { const v = valMap.get(`${path}${p.name}`); return [el("span", { class: "mono", text: p.name }), p.value_type, p.writable ? "R/W" : "RO", el("span", { class: "mono", text: v ? (v.redacted ? "[redacted]" : valOrDash(v.value)) : "-" })]; })));
      }
      if (obj.commands && obj.commands.length) detailPanel.appendChild(makeCard("Commands", null, makeTable(["Name", "Inputs", "Outputs"], obj.commands.map((c) => [el("span", { class: "mono", text: c.name }), c.inputs.join(", ") || "-", c.outputs.join(", ") || "-"]))));
      if (obj.events && obj.events.length) detailPanel.appendChild(makeCard("Events", null, makeTable(["Name", "Arguments"], obj.events.map((ev) => [el("span", { class: "mono", text: ev.name }), ev.args.join(", ") || "-"]))));
      if (obj.instances && obj.instances.length) detailPanel.appendChild(makeCard("Instances", null, makeTable(["Path", "Keys"], obj.instances.map((i) => [el("button", { class: "tree-label", type: "button", text: i.path, onClick: () => selectPath(i.path) }), (i.keys || []).map(([k, v]) => `${k}=${v}`).join(", ") || "-"]))));
    } catch (err) { clear(detailPanel); detailPanel.appendChild(el("div", { class: "banner banner-error", text: err.message })); }
  }

  function renderNode(path, depth) {
    const expanded = state.expandedPaths.has(path);
    const wrap = el("div", {});
    wrap.appendChild(el("div", { class: "tree-row", style: `padding-left:${depth * 14}px` }, [
      el("button", { class: "tree-toggle", type: "button", text: expanded ? "-" : "+", onClick: async () => { if (state.expandedPaths.has(path)) state.expandedPaths.delete(path); else { state.expandedPaths.add(path); try { await fetchSchema(path); } catch (err) { toast(err.message, "err"); } } drawTree(); } }),
      el("button", { class: `tree-label${state.selectedPath === path ? " selected" : ""}`, type: "button", text: path === "Device." ? "Device." : path.split(".").filter(Boolean).slice(-1)[0] + ".", onClick: () => selectPath(path) }),
    ]));
    if (expanded && state.schemaCache.has(path)) {
      for (const child of state.schemaCache.get(path).objects || []) if (child.path !== path) wrap.appendChild(renderNode(child.path, depth + 1));
    }
    return wrap;
  }

  function drawTree() { clear(treePanel); treePanel.appendChild(renderNode("Device.", 0)); }
  pane.appendChild(el("div", { class: "explorer-grid" }, [makeCard("TR-181 tree", null, treePanel), makeCard("Object details", el("span", { class: "pill pill-info", text: "Read-only" }), detailPanel)]));
  await selectPath(state.selectedPath);
}

const THEME_KEY = "dot1os-ui-theme";
const THEME_MODES = ["system", "dark", "light"];

function applyTheme(mode) {
  const valid = THEME_MODES.includes(mode) ? mode : "system";
  if (valid === "system") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.setAttribute("data-theme", valid);
  const label = `Theme: ${valid.charAt(0).toUpperCase()}${valid.slice(1)}`;
  const t1 = document.getElementById("theme-btn");
  const t2 = document.getElementById("auth-theme-btn");
  if (t1) t1.textContent = label;
  if (t2) t2.textContent = label;
}

function initTheme() {
  let saved = "system";
  try { saved = localStorage.getItem(THEME_KEY) || "system"; } catch {}
  applyTheme(saved);
  const cycle = () => {
    const cur = document.documentElement.getAttribute("data-theme") || "system";
    const next = THEME_MODES[(THEME_MODES.indexOf(cur) + 1) % THEME_MODES.length];
    try { localStorage.setItem(THEME_KEY, next); } catch {}
    applyTheme(next);
  };
  const t1 = document.getElementById("theme-btn");
  const t2 = document.getElementById("auth-theme-btn");
  if (t1) t1.addEventListener("click", cycle);
  if (t2) t2.addEventListener("click", cycle);
}

async function boot() {
  initTheme();
  for (const btn of document.querySelectorAll("[data-nav]")) {
    btn.addEventListener("click", () => navigate(btn.dataset.nav));
  }
  document.getElementById("drawer-close").addEventListener("click", closeDrawer);
  document.getElementById("refresh-btn").addEventListener("click", () => { state.schemaCache.clear(); navigate(state.view); });
  document.getElementById("logout-btn").addEventListener("click", async () => { try { await apiFetch("/api/auth/logout", { method: "POST" }); } catch {} state.csrf = ""; showAuthScreen(true); });
  document.getElementById("password-btn").addEventListener("click", () => document.getElementById("password-modal").classList.remove("hidden"));
  document.getElementById("pw-close").addEventListener("click", () => document.getElementById("password-modal").classList.add("hidden"));
  document.getElementById("pw-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const errNode = document.getElementById("pw-error");
    errNode.classList.add("hidden");
    try {
      await apiFetch("/api/auth/password", { method: "POST", body: { current_password: document.getElementById("pw-current").value, new_password: document.getElementById("pw-new").value } });
      document.getElementById("password-modal").classList.add("hidden");
      state.csrf = "";
      showAuthScreen(true);
      toast("Password updated. Sign in again.");
    } catch (err) { errNode.textContent = err.message; errNode.classList.remove("hidden"); }
  });
  document.getElementById("login-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const errNode = document.getElementById("login-error");
    errNode.classList.add("hidden");
    try {
      const res = await apiFetch("/api/auth/login", { method: "POST", body: { username: document.getElementById("login-username").value, password: document.getElementById("login-password").value } });
      state.csrf = res.csrf || "";
      document.getElementById("login-password").value = "";
      const me = await apiFetch("/api/auth/me");
      showAppShell(Boolean(me.allow_password_change));
    } catch (err) { errNode.textContent = err.message; errNode.classList.remove("hidden"); }
  });

  try {
    const me = await apiFetch("/api/auth/me");
    applyBranding(me.branding);
    if (!me.configured) showAuthScreen(false);
    else if (me.authenticated) { state.csrf = me.csrf || ""; showAppShell(Boolean(me.allow_password_change)); }
    else showAuthScreen(true);
  } catch {
    showAuthScreen(true);
  }
}

boot();
