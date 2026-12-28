"use strict";

const panelGroupNames = ["Active", "Ready", "Waiting", "Unknown"];
const panelDash = "—";
const panelFont = {
  0: [14, 17, 19, 21, 25, 17, 14],
  1: [4, 12, 4, 4, 4, 4, 14],
  2: [14, 17, 1, 2, 4, 8, 31],
  3: [30, 1, 1, 14, 1, 1, 30],
  4: [2, 6, 10, 18, 31, 2, 2],
  5: [31, 16, 16, 30, 1, 1, 30],
  6: [6, 8, 16, 30, 17, 17, 14],
  7: [31, 1, 2, 4, 8, 8, 8],
  8: [14, 17, 17, 14, 17, 17, 14],
  9: [14, 17, 17, 15, 1, 2, 12],
  K: [17, 18, 20, 24, 20, 18, 17],
  M: [17, 27, 21, 21, 17, 17, 17],
  B: [30, 17, 17, 30, 17, 17, 30],
  ".": [0, 0, 0, 0, 0, 0, 1],
  "—": [0, 0, 0, 31, 0, 0, 0],
};

const panelNow = () => Math.floor(Date.now() / 1000);
const panelNumber = (v) => (Number.isFinite(v) ? v : panelDash);
const panelTime = (t, showDate = false) => {
  if (!Number.isFinite(t)) return panelDash;
  const d = new Date(t * 1000);
  return `${showDate ? `${pad(d.getMonth() + 1)}/${pad(d.getDate())} ` : ""}${pad(d.getHours())}:${pad(d.getMinutes())}`;
};
const panelAge = (seconds) => {
  const min = Math.floor(seconds / 60);
  const hr = Math.floor(min / 60);
  return hr ? `${hr}h ${min % 60}m` : min ? `${min}m` : `${seconds}s`;
};
const panelReset = (t, now) =>
  !Number.isFinite(t) ? panelDash : t <= now ? "Due" : panelAge(t - now);
const panelFreshness = () =>
  !state.observed
    ? state.updated_at
      ? "Last known data"
      : "Unavailable"
    : !state.connected || state.stale
      ? "Last known data"
      : "";
const panelGroup = (a) =>
  a.active ? 0 : a.blocked ? 2 : a.fault || !Number.isFinite(a.percent) ? 3 : a.ready ? 1 : 2;

function groups() {
  const pools = [[], [], [], []];
  for (const a of state.accounts) pools[panelGroup(a)].push(a);
  return pools;
}

function panelCompact(v) {
  if (!Number.isFinite(v)) return panelDash;
  if (v < 1000) return String(Math.floor(v));
  let i = v >= 1e9 ? 3 : v >= 1e6 ? 2 : 1;
  if (i < 3 && v / 1000 ** i >= 999.95) i++;
  return `${(v / 1000 ** i).toFixed(1).replace(/\.0$/, "")}${" KMB"[i]}`;
}

function matrix(v = state.tokens) {
  let x = 2,
    glyphs = "";
  for (const digit of panelCompact(v)) {
    const w = digit === "." ? 1 : 5;
    let lit = "", unlit = "";
    for (let y = 0; y < 7; y++) {
      for (let i = 0; i < w; i++) {
        const dot = `M${x + i * 5} ${2 + y * 5}m-1.87 0a1.87 1.87 0 1 0 3.74 0a1.87 1.87 0 1 0-3.74 0z`;
        if (panelFont[digit][y] & (1 << (w - i - 1))) lit += dot;
        else unlit += dot;
      }
    }
    glyphs += `<g><path fill="#303237" d="${unlit}"/><path fill="#f6f5f2" d="${lit}"/></g>`;
    x += (w + 1) * 5;
  }
  return `<svg class="matrix" viewBox="0 0 ${x - 7} 34" role="img" aria-label="${Number.isFinite(v) ? `${v.toLocaleString()} tokens` : "Tokens unavailable"}">${glyphs}</svg>`;
}

function panelPattern(id, rows, h = 8, color = "var(--fire)") {
  let d = "";
  Array.from(rows, (row, y) => {
    const bits = parseInt(row, 16);
    for (let x = 0; x < 4; x++) if (bits & (1 << x)) d += `M${x} ${y}h1v1h-1z`;
  });
  return `<pattern id="${id}" width="8" height="${h}" patternUnits="userSpaceOnUse" shape-rendering="crispEdges"><path d="${d}" transform="scale(2)" style="fill:${color}"/></pattern>`;
}

// Isolate the patterned glow in reusable images rather than compositing live SVG layers.
function setupPanelGlow(style) {
  const layers = [
    [
      "",
      214,
      ["0000", "0000", "1000", "1000", "1040", "5040", "5050", "5250", "5258"],
    ],
    [
      "-boost",
      278.2,
      ["0000", "0000", "1000", "1000", "1040", "5040", "5250", "5258", "7a5a"],
    ],
    [
      "-rim",
      406.6,
      ["0000", "1000", "1040", "5040", "5050", "5258", "7a5a", "fafa", "ffff"],
    ],
  ];
  function image(active) {
    let defs = "",
      body = "";
    for (const [suffix, radius, masks] of layers) {
      if (suffix === "-boost" && !active) continue;
      body += suffix === "-rim" ? '<g mask="url(#rim)">' : "<g>";
      masks.forEach((rows, i) => {
        if (rows === "0000") return;
        const id = `glow${suffix}-${i}`;
        const r = radius * (1 - (i * 0.92) / 9);
        defs += panelPattern(id, rows, 8, "#ff6026");
        body += `<ellipse cx="100%" cy="0%" rx="${r}" ry="${r}" fill="url(#${id})"/>`;
      });
      body += "</g>";
    }
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" shape-rendering="crispEdges"><defs>${defs}<mask id="rim"><rect width="100%" height="100%" rx="18" fill="none" stroke="white" stroke-width="4"/></mask></defs>${body}</svg>`;
    return `url(data:image/svg+xml,${encodeURIComponent(svg).replaceAll("(", "%28").replaceAll(")", "%29")})`;
  }
  style.setProperty("--glow-idle", image(false));
  style.setProperty("--glow-active", image(true));
}
const panelGlow = () => '<span class="dcn-glow" aria-hidden="true"></span>';

const panelTabs = (items, selected, key) =>
  `<div class="views">${items.map((label, i) => `<button data-go="${key}${i}" aria-pressed="${selected === i}">${label}</button>`).join("")}</div>`;
const panelQuota = (a) =>
  Number.isFinite(a.percent) ? Math.min(100, Math.max(0, a.percent)) : null;
const panelPct = (v) => (v == null ? panelDash : `${v}%`);
const panelLow = (v) => v != null && v < 25;
const panelEmpty = (text) => `<p class="hint">${text}</p>`;
const panelCount = (n) => (state.observed ? n : panelDash);
const panelPending = () =>
  state.pending == null ? "Pending unavailable" : `${state.pending} pending`;

function forecastLabel(a,now) {
  if (!a.active || !a.eta || state.stale || !state.observed) return '';
  const left = Math.ceil((a.eta - now) / 60);
  if (left <= 0) return '';
  return '~' + (left >= 60 ? Math.floor(left/60)+'h ' : '') + left%60 + 'm left';
}
const safeText = value => String(value ?? '').replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;');
function panelStat(a, now, short = false) {
  const v = panelQuota(a),
    t = panelReset(a.reset_at, now);
  return `<button class="line" data-go="id${a.id}" aria-label="Account ${a.id}, ${v == null ? "quota unavailable" : `${v}% remaining`}, ${t === panelDash ? "reset time unavailable" : t === "Due" ? "reset due" : `reset in ${t}`}"><b>${short ? "A" : "Account "}${pad(a.id)}</b><span class="track">${v == null ? "" : `<i style="width:${v}%;background:${panelLow(v) ? "var(--amber)" : "#d8dbe2"}"></i>`}</span><span class="pct ${panelLow(v) ? "warn" : ""}">${panelPct(v)}</span><time>${t}${!short && forecastLabel(a,now) ? `<small class="estimate">${forecastLabel(a,now)}</small>` : ""}</time></button>`;
}

function panelTicks(n, w, filled, slots = false) {
  return `<svg width="${w}" viewBox="0 0 156 156" aria-hidden="true">${Array.from({ length: n }, (_, j) => `<path d="M78 6V${slots ? 33 : j % 4 === 0 ? 23 : 19}" transform="rotate(${(j * 360) / n} 78 78)" stroke="${j < filled ? (slots ? "#dddfe3" : "#ff7036") : "#42464d"}" stroke-width="${slots ? 24 : 4}"/>`).join("")}</svg>`;
}

function panelRing(id, v) {
  return `<svg width="42" viewBox="0 0 44 44" aria-hidden="true"><circle cx="22" cy="22" r="19" stroke="#36393f" stroke-width="3" fill="none"/>${v > 0 ? `<circle cx="22" cy="22" r="19" pathLength="100" stroke="${panelLow(v) ? "#ffc068" : "#ff7542"}" stroke-width="3" fill="none" stroke-dasharray="${v} 100" transform="rotate(-90 22 22)" stroke-linecap="round"/>` : ""}<text x="22" y="26" text-anchor="middle" fill="#eee" font-size="13" font-family="Consolas,monospace">${pad(id)}</text></svg>`;
}

const panelChartPatterns = {
  ember: "fffefbfafafafada7a5a5a5852585250504050401",
  embers: "fffefbfafbfafafafada7a5a7a5a5a585a5852505250504050401",
  smoke: "fbfafbfafafafada7ada7a5a5a5a5a58525852505050504050401",
};

function panelHistory(full, now) {
  const day = full && range === 1,
    duration = day ? 86400 : 3600;
  const start = now - duration,
    step = day ? 3600 : 60;
  const values = new Array(duration / step).fill(null);
  let peak = null;
  for (const sample of chartHistory?.samples ?? []) {
    const [t, v] = sample;
    if (t < start || t > now || !Number.isFinite(v)) continue;
    const i = Math.min(values.length - 1, Math.floor((t - start) / step));
    if (
      values[i] == null ||
      v > values[i][1] ||
      (v === values[i][1] && t > values[i][0])
    )
      values[i] = sample;
    peak = Math.max(peak ?? 0, v);
  }
  return { start, step, values, peak, duration };
}

function panelDrawing(full, history, limit) {
  const { values, peak, duration, start } = history;
  const h = full ? 110 : 82,
    w = 364,
    dx = w / values.length;
  const top = Math.max(
    50,
    Math.ceil((Math.max(limit ?? 0, peak ?? 0) * 1.1) / 10) * 10,
  );
  const y = (v) => h - (v * h) / top;
  const pattern = (name, height, color) =>
    panelPattern(
      `panel-chart-${name}`,
      panelChartPatterns[name],
      height,
      color,
    );
  let s = `<defs>${full ? pattern("embers", 112) + pattern("smoke", 112, "#c1c5cb") : pattern("ember", 88) + '<linearGradient id="panel-chart-warm" x2="0" y2="1"><stop stop-color="#ff5b22" stop-opacity=".36"/><stop offset="1" stop-color="#ff5b22" stop-opacity="0"/></linearGradient>'}</defs>`;
  const grid = top * 0.3;
  for (const k of [0, grid, grid * 2, grid * 3])
    s += `<path d="M0 ${y(k)}H364" stroke="#ffffff20" stroke-dasharray="3 4"/>`;
  if (full && limit != null)
    s += `<path d="M0 ${y(limit)}H364" stroke="#ffbc76" stroke-dasharray="3 4"/>`;
  if (full) {
    values.forEach((sample, i) => {
      if (!sample) return;
      const [, v] = sample,
        x = i * dx,
        bw = dx * 0.72,
        hot = limit != null && v > limit;
      s += `<g class="column" style="transform-origin:${x}px ${h}px"><rect x="${x}" y="${y(v)}" width="${bw}" height="${h - y(v)}" fill="url(#panel-chart-${hot ? "embers" : "smoke"})"/><path d="M${x} ${y(v)}h${bw}" stroke="${hot ? "#ff7a3c" : "#d2d4da"}" stroke-width="2"/></g>`;
    });
  } else {
    let d = "",
      areas = "",
      first = 0,
      last = 0;
    const flush = () => {
      if (!d) return;
      const area = `${d}V${h}H${first}Z`;
      areas += `<path class="mass" d="${area}" fill="url(#panel-chart-ember)"/><path d="${area}" fill="url(#panel-chart-warm)"/><path class="stroke" d="${d}" fill="none" stroke="#ff763d" stroke-width="1.75" stroke-linejoin="round" pathLength="1"/>`;
      d = "";
    };
    let tip = "",
      isolated = "";
    values.forEach((sample, i) => {
      if (!sample) {
        flush();
        return;
      }
      areas += isolated;
      isolated = "";
      last = ((sample[0] - start) * w) / duration;
      const height = y(sample[1]);
      if (!d) first = last;
      d += `${d ? "L" : "M"}${last} ${height}`;
      if (!values[i - 1] && !values[i + 1])
        isolated = `<circle cx="${last}" cy="${height}" r="2" fill="#ff763d"/>`;
      tip = `<circle class="tip" cx="${last}" cy="${height}" r="3" fill="#ffb28b"/>`;
    });
    flush();
    s += areas + tip;
  }
  return { html: s, top };
}

const chartLabel = ({duration, peak}) => `Codex RPM over ${duration === 3600 ? "60 minutes" : "24 hours"}${peak == null ? ": no samples available" : ""}`;
const scrubMarkup = '<span class="scrub" hidden><i class="hair"></i><span class="cursorLabel"></span></span>';

function overviewChart(history) {
  const { html, top } = panelDrawing(false, history, null);
  return `<span class="reveal" data-scrub='${JSON.stringify(history.values)}' data-start="${history.start}" data-step="${history.step}" data-top="${top}"><svg role="img" aria-label="${chartLabel(history)}" class="chart" viewBox="0 0 364 83">${html}</svg>${scrubMarkup}</span>`;
}

// Use the visible chart's data and keep the hover marker current through a poll.
function chartScrub(event) {
  const box = event.target.closest("[data-scrub]");
  if (!box) return;
  const { left, width } = box.getBoundingClientRect();
  if (width <= 0) return;
  scrubAt(box, Math.min(1, Math.max(0, (event.clientX - left) / width)));
  if (!box.onpointerleave)
    box.onpointerleave = () => {
      box.scrubRatio = null;
      box.querySelector(".scrub").hidden = true;
    };
}

function scrubAt(box, ratio) {
  const values = (box.samples ??= JSON.parse(box.dataset.scrub));
  box.scrubRatio = ratio;
  const i = Math.min(values.length - 1, Math.floor(ratio * values.length));
  const start = Number(box.dataset.start),
    step = Number(box.dataset.step);
  const sample = values[i],
    columns = box.dataset.columns === "true";
  const pos = columns
    ? (i + 0.36) / values.length
    : sample
      ? (sample[0] - start) / (step * values.length)
      : ratio;
  const marker = box.querySelector(".scrub");
  const { firstElementChild: hair, lastElementChild: label } = marker;
  marker.hidden = false;
  hair.style.left = `${pos * 100}%`;
  hair.toggleAttribute("data-unavailable", sample == null);
  hair.style.setProperty(
    "--y",
    sample ? `${(1 - sample[1] / Number(box.dataset.top)) * 100}%` : "-100%",
  );
  label.style.left = `clamp(0px, calc(${pos * 100}% - 53px), 100% - 108px)`;
  label.textContent = `${panelTime(sample?.[0] ?? start + i * step, step === 3600)} · ${sample ? `${sample[1]} RPM` : "No sample"}`;
}

function overview() {
  const [active, ready, waiting, unknown] = groups(),
    now = panelNow();
  const history = panelHistory(false, now);
  const max = state.config.auto ? state.config.max_slots : state.config.target,
    standby = ready.length + waiting.length + unknown.length;
  const freshness = panelFreshness();
  return `<div data-slot="card" data-glow="top-right" class="numbers dcn-card" style="border-radius:18px">${panelGlow()}<div class="split"><div><div class="tlabel">Codex tokens today</div>${matrix()}</div><div class="rate"><b>${panelNumber(state.rpm)} <small>RPM</small></b><div class="sub">${freshness || panelPending()}</div></div></div><button class="graphButton" data-go="page2" aria-label="Open Pulse">${overviewChart(history)}<span class="axis"><span>${panelTime(history.start)}</span><span class="flex">Last hour · ${history.peak == null ? "No samples" : `Peak ${history.peak} RPM`} ${icon("next", 12)}</span></span></button></div><div class="summary"><button data-go="page1">${panelTicks(8, 39, active.length, true)}<span><b>${panelCount(active.length)} active</b><small>${max} ${state.config.auto ? "max slots" : "target"}</small></span>${icon("next", 14)}</button><div class="divider"></div><button data-go="page3">${panelTicks(60, 39, standby ? Math.round((60 * ready.length) / standby) : 0)}<span><b>${panelCount(ready.length)} ready</b><small>${panelCount(waiting.length)} waiting</small></span>${icon("next", 14)}</button></div><div class="surface"><div class="sectionTop"><h2>Session quota</h2><button data-go="page1">All accounts ${icon("next", 13)}</button></div>${active.length ? active.map((a) => panelStat(a, now)).join("") : panelEmpty(state.observed ? "No active accounts" : "Account data unavailable")}</div>`;
}

function pocket() {
  const [active, ready] = groups(),
    now = panelNow();
  const freshness = panelFreshness();
  return `<div data-slot="card" data-glow="top-right" class="surface dcn-card" style="border-radius:18px">${panelGlow()}<div class="split top"><button data-go="page0">${matrix()}<small>Codex today${freshness ? ` · ${freshness}` : ""}</small></button><button class="mono" data-go="page2">${panelNumber(state.rpm)} RPM</button></div><div class="split modes"><div class="flex"><button data-go="page1">${panelCount(active.length)} active</button><button data-go="page3" class="accent">${panelCount(ready.length)} ready</button></div><small>Reset in</small></div>${active.length ? active.map((a) => panelStat(a, now, true)).join("") : panelEmpty(state.observed ? "No active accounts" : "Account data unavailable")}</div>`;
}

function quotaHistoryView(data, days, account) {
  const tabs = [[1, "24h"], [7, "7 days"], [30, "30 days"]].map(([value, label]) =>
    `<button data-go="quota-days:${value}" aria-pressed="${days === value}">${label}</button>`).join("");
  const chart = (label, points, lastSample) => {
    if (!points.length) return `<figure><figcaption>${label}</figcaption><p class="hint">No samples in this range</p></figure>`;
    let path = "", dots = "";
    const x = at => (5 + (at - data.start) / Math.max(1, data.end - data.start) * 286).toFixed(2);
    const y = percent => (5 + (100 - percent) * .6).toFixed(2);
    for (const [index, [at, percent, gap]] of points.entries()) {
      path += `${gap || index === 0 ? "M" : "L"}${x(at)} ${y(percent)}`;
      if ((gap || index === 0) && (points[index+1]?.[2] ?? true)) dots += `<circle cx="${x(at)}" cy="${y(percent)}" r="2"/>`;
    }
    const last = lastSample ?? points.at(-1);
    const markers = (data.markers ?? []).filter(([at]) => at >= data.start && at <= data.end).map(([at,kind]) => `<path d="M${x(at)} 5V65" stroke="#ffad71" stroke-dasharray="2 3"><title>${safeText(kind)} · ${panelTime(at, true)}</title></path>`).join('');
    return `<figure><figcaption>${label}<span>${panelPct(last[1])} last recorded</span></figcaption><div class="quotaPlot"><div aria-hidden="true"><span>100%</span><span>0%</span></div><svg viewBox="0 0 296 70" role="img" aria-label="${label} remaining, 0 to 100 percent; last recorded ${panelPct(last[1])}"><path class="quotaGrid" d="M5 5H291M5 35H291M5 65H291"/>${markers}<path class="quotaLine" d="${path}"/>${dots}</svg></div></figure>`;
  };
  const format = at => new Date(at * 1000).toLocaleDateString(undefined, { month: "short", day: "numeric", ...(days === 1 && {hour: "numeric", minute: "2-digit"}) });
  return `<section class="quotaHistory" id="quota-history-${account}" aria-label="Quota history for account ${pad(account)}"><div class="views" role="group" aria-label="Quota history range">${tabs}</div>${data === undefined ? '<p role="status">Loading quota history…</p>' : data === null ? '<p role="status">Quota history unavailable</p>' : `${chart("5h", data.session, data.last_session)}${chart("Weekly", data.weekly, data.last_weekly)}<div class="axis"><span>${format(data.start)}</span><span>${format(data.end)}</span></div>${data.truncated ? '<p class="hint">Older markers omitted</p>' : ''}<div class="historyNotes">${(data.markers ?? []).map(([at,kind,reason]) => `<p><time>${format(at)}</time> · ${safeText(kind)} · ${safeText(reason)}</p>`).join('')}${(data.gaps ?? []).map(([at,window,reason]) => `<p><time>${format(at)}</time> · ${safeText(window)} gap · ${safeText(reason)}</p>`).join('')}</div>`}</section>`;
}

function roster() {
  const pools = groups(),
    now = panelNow(),
    selected = pools[group] ? group : 0;
  const hints = [
    `${pools[0].length} active accounts · ${panelPending()}`,
    `${pools[1].length} eligible accounts`,
    `${pools[2].length} waiting accounts`,
    `${pools[3].length} accounts without verified quota`,
  ];
  const descriptions = [
    "Active",
    "Standby · Verify again before activation",
    "Waiting · Recheck after reset",
    "Quota unavailable",
  ];
  const query = rosterSearch.trim().toLowerCase().replace(/^account\s*|^a/, "").replace(/^0+/, "");
  const filtered = pools[selected].filter(a => (!query || String(a.id).includes(query)) && (rosterFilter === "all" || (rosterFilter === "manual" ? a.blocked : rosterFilter === "active" ? a.active : !a.active)));
  const field = rosterSort === "weekly" ? "weekly_percent" : rosterSort === "session-reset" ? "reset_at" : "weekly_reset_at";
  if (rosterSort !== "default") filtered.sort((a,b) => {
    const x = a[field], y = b[field];
    if (!Number.isFinite(x)) return Number.isFinite(y) ? 1 : 0;
    if (!Number.isFinite(y)) return -1;
    return rosterSort === "weekly" ? y-x : x-y;
  });
  const rows = filtered
    .map((a) => {
      const v = panelQuota(a),
        t = panelReset(a.reset_at, now);
      const threshold =
        a.threshold == null ? "" : ` · ${a.threshold}% rotation threshold`;
      const checked =
        a.checked_at == null
          ? "Last check unavailable"
          : `Last checked ${panelAge(Math.max(0, now - a.checked_at))} ago`;
      const busy = state.switching || state.checking || !state.observed || !state.connected || state.stale;
      const control = `<button class="accountSwitch" role="switch" aria-label="Account ${pad(a.id)}" aria-checked="${a.active}" data-go="${a.active ? 'off' : 'on'}:${a.id}" ${busy ? 'disabled' : ''}></button>`;
      const weeklyEta = Number.isFinite(a.weekly_eta) && a.weekly_eta > now ? ` · estimated depletion ${panelTime(a.weekly_eta, true)} (${safeText(a.confidence || "unknown")} confidence)` : "";
      return `<div class="accountRow" data-row="${a.id}">${control}<details data-id="${a.id}"${focusAccount === a.id ? " open" : ""}><summary>${panelRing(a.id, v)}<div><b>Account ${pad(a.id)}</b><small>${a.blocked ? (a.active ? "Off not confirmed" : "Off · manual") : t === panelDash ? "Reset time unavailable" : t === "Due" ? "Reset due" : `Resets in ${t}`}</small></div><strong class="${panelLow(v) ? "warn" : ""}">${panelPct(v)}</strong>${icon("next", 14)}</summary><p>${safeText(a.eligibility || (a.blocked ? "Excluded from automatic rotation" : a.fault ? "Last quota check failed" : descriptions[selected]))}${threshold}<br>${checked}${forecastLabel(a,now) ? `<br>${forecastLabel(a,now)}` : ""}<br>Weekly ${panelPct(a.weekly_percent)} · reset ${panelReset(a.weekly_reset_at, now)}${weeklyEta}</p><label class="setting">Priority<select name="priority:${a.id}" ${busy ? "disabled":""}>${[[1,"High"],[0,"Normal"],[-1,"Reserve"]].map(([rank,label])=>`<option value="${rank}" ${rank===(a.rank??0)?"selected":""}>${label}</option>`).join("")}</select></label><button class="link quotaToggle" data-go="quota:${a.id}" aria-expanded="false">Quota history</button></details></div>`;
    })
    .join("");
  const freshness = panelFreshness();
  return `<div class="surface"><div class="sheetHead"><h2>Accounts</h2><button class="link" data-go="page3">Reset schedule ${icon("next", 13)}</button></div><span class="visuallyHidden" role="status" data-roster-status></span>${panelTabs(
    panelGroupNames.map(
      (name, i) => `${name}<b>${panelCount(pools[i].length)}</b>`,
    ),
    selected,
    "group",
  )}<div class="rosterFilters"><label>Search <input type="search" name="roster-search" value="${safeText(rosterSearch)}" placeholder="Account 01"></label><label>Status <select name="roster-filter">${[["all","All"],["active","Active"],["standby","Standby"],["manual","Manual off"]].map(([v,l])=>`<option value="${v}" ${rosterFilter===v?'selected':''}>${l}</option>`).join('')}</select></label><label>Sort <select name="roster-sort">${[["default","Default"],["weekly","Weekly remaining"],["session-reset","5h reset"],["weekly-reset","Weekly reset"]].map(([v,l])=>`<option value="${v}" ${rosterSort===v?'selected':''}>${l}</option>`).join('')}</select></label></div><div class="roster">${rows || panelEmpty(state.observed ? "No matching accounts" : "Account data unavailable")}</div><div role="status">${panelEmpty(state.notice || freshness || hints[selected])}</div></div>`;
 }

function updateRoster(html) {
  const template = document.createElement("template");
  template.innerHTML = html;
  const current = $(".roster"), fresh = template.content.querySelector(".roster");
  const existing = new Map([...current.querySelectorAll(":scope > [data-row]")].map(row => [row.dataset.row, row]));
  const active = document.activeElement;
  const selected = active instanceof HTMLInputElement ? [active.selectionStart, active.selectionEnd] : null;
  for (const child of [...current.children]) if (!child.dataset.row) child.remove();
  for (const node of [...fresh.children]) {
    const old = existing.get(node.dataset.row);
    let row = node;
    if (old) {
      existing.delete(node.dataset.row);
      const open = old.querySelector("details")?.open;
      if (open) node.querySelector("details").open = true;
      if (old.contains(active) || open || old.outerHTML === node.outerHTML) {
        row = old;
        if (focusAccount === Number(old.dataset.row)) old.querySelector('details').open = true;
        for (const selector of ['.accountSwitch', 'summary', 'details > p']) {
          const currentPart = old.querySelector(selector), nextPart = node.querySelector(selector);
          if (!currentPart || !nextPart || currentPart.outerHTML === nextPart.outerHTML) continue;
          if (currentPart === active) {
            for (const attr of [...currentPart.attributes]) if (!nextPart.hasAttribute(attr.name)) currentPart.removeAttribute(attr.name);
            for (const attr of nextPart.attributes) currentPart.setAttribute(attr.name, attr.value);
            if (selector === 'summary') currentPart.innerHTML = nextPart.innerHTML;
          } else currentPart.replaceWith(nextPart);
        }
        const priority = old.querySelector('select[name^="priority:"]');
        const nextPriority = node.querySelector('select[name^="priority:"]');
        priority.disabled = nextPriority.disabled;
        for (const [i, option] of [...priority.options].entries()) option.defaultSelected = nextPriority.options[i].defaultSelected;
        priority.value = nextPriority.value;
      } else old.remove();
    }
    if (row.parentNode === current && current.moveBefore) current.moveBefore(row, null);
    else current.append(row);
  }
  for (const row of existing.values()) row.remove();
  const surface = current.closest(".surface"), next = template.content.querySelector(".surface");
  if (focusAccount) {
    surface.querySelector('[name="roster-search"]').value = rosterSearch;
    surface.querySelector('[name="roster-filter"]').value = rosterFilter;
  }
  for (const [i, tab] of [...surface.querySelectorAll(':scope > .views > button')].entries()) {
    const newer = next.querySelectorAll(':scope > .views > button')[i];
    tab.innerHTML = newer.innerHTML;
    tab.setAttribute('aria-pressed', newer.getAttribute('aria-pressed'));
  }
  surface.querySelector(":scope > div[role=status]").innerHTML = next.querySelector(":scope > div[role=status]").innerHTML;
  if (active.isConnected && document.activeElement !== active) {
    active.focus({preventScroll:true});
    if (selected && selected[0] != null) active.setSelectionRange(...selected);
  }
}

const pulseMarkup = `<div class="surface" data-pulse><div class="sheetHead"><h2>Codex activity</h2>${panelTabs(["1h", "24h"], 0, "range")}</div>
  <div class="split"><div><b class="big"></b> RPM</div><div class="warn"></div></div>
  <div class="plot" style="margin-top:14px"><span class="reveal" data-scrub data-columns="true"><svg role="img" class="chart" viewBox="0 0 364 111"></svg>${scrubMarkup}</span></div>
  <div class="axis"><span></span><span></span><span></span></div>
  <div class="trio"><div><small>Peak RPM</small><b></b></div><div><small>Pending</small><b></b></div><div><small>Tokens today</small><b></b></div></div>
  <p class="hint" data-freshness hidden></p><div class="events"><div class="split"><b>Rotation · 7 days</b><small></small></div><div class="pulseFilters"><label>Type <select name="pulse-type"><option value="all">All types</option></select></label><label>Account <select name="pulse-account"><option value="all">All accounts</option></select></label><label>Time <select name="pulse-time"><option value="all">7 days</option><option value="3600">1 hour</option><option value="86400">24 hours</option></select></label></div><div data-timeline></div></div></div>`;

function updatePulse(panel) {
  const now = panelNow(), history = panelHistory(true, now);
  let active = 0;
  for (const account of state.accounts) if (account.active) active++;
  const limit = state.observed ? active * state.config.rpm_per_slot : null;
  const time = t => panelTime(t, range === 1);
  const text = (node, value) => {
    const next = String(value);
    if (node.textContent !== next) node.textContent = next;
  };
  for (const button of panel.querySelectorAll(".views button")) {
    const pressed = String(button.dataset.go === `range${range}`);
    if (button.getAttribute("aria-pressed") !== pressed) button.setAttribute("aria-pressed", pressed);
  }
  text(panel.querySelector(".big"), panelNumber(state.rpm));
  text(panel.querySelector(".warn"), limit == null ? "Capacity unavailable" : `${limit} RPM · ${active} × ${state.config.rpm_per_slot}`);
  panel.querySelectorAll(".axis span").forEach((node, i) => text(node, time(history.start + i * history.duration / 2)));
  const totals = [panelNumber(history.peak), panelNumber(state.pending), panelCompact(state.tokens)];
  panel.querySelectorAll(".trio b").forEach((node, i) => text(node, totals[i]));
  const freshness = panelFreshness();
  const hint = panel.querySelector("[data-freshness]");
  hint.hidden = !freshness;
  text(hint, freshness);
  text(panel.querySelector(".events small"), state.config.enabled ? state.config.auto ? state.scale || "Waiting for RPM" : "Manual target" : "Paused");

  const box = panel.querySelector("[data-scrub]"), prior = box.samples;
  if (!prior || box.limit !== limit || history.values.length !== prior.length ||
      history.values.some((sample, i) => sample?.[1] !== prior[i]?.[1])) {
    const { html, top } = panelDrawing(true, history, limit);
    const svg = box.querySelector("svg");
    svg.innerHTML = html;
    svg.setAttribute("aria-label", chartLabel(history));
    box.dataset.top = top;
    box.limit = limit;
  }
  box.samples = history.values;
  box.dataset.start = history.start;
  box.dataset.step = history.step;
  if (box.scrubRatio != null) scrubAt(box, box.scrubRatio);

  const timelineData = chartHistory?.timeline ?? [];
  const typeSelect = panel.querySelector('[name="pulse-type"]'), accountSelect = panel.querySelector('[name="pulse-account"]');
  const types = [...new Set(timelineData.map(row => row[1]))].sort();
  const accounts = [...new Set(state.accounts.map(a => a.id))].sort((a,b) => a-b);
  const options = (select, values, chosen, label) => {
    const html = `<option value="all">${label}</option>` + values.map(([v,l]) => `<option value="${safeText(v)}">${safeText(l)}</option>`).join('');
    if (select.optionsMarkup !== html) { select.innerHTML = html; select.optionsMarkup = html; }
    select.value = chosen;
  };
  options(typeSelect, types.map(x => [x,x]), pulseType, 'All types');
  options(accountSelect, accounts.map(x => [x,`Account ${pad(x)}`]), pulseAccount, 'All accounts');
  panel.querySelector('[name="pulse-time"]').value = pulseTime;
  const filtered = timelineData.filter(([at,kind,id]) => (pulseType === 'all' || kind === pulseType) && (pulseAccount === 'all' || String(id) === pulseAccount) && (pulseTime === 'all' || at >= now - Number(pulseTime)));
  const timeline = filtered.map(([at, kind, id, why]) =>
    `<div class="split"><time>${panelTime(at, true)}</time><span>${id ? 'A'+pad(id)+' · ' : ''}${safeText(kind)}</span><small>${safeText(why)}</small></div>`).join('');
  const filtersActive = pulseType !== 'all' || pulseAccount !== 'all' || pulseTime !== 'all';
  const events = !timelineData.length && !filtersActive && (chartHistory?.changes ?? [])
    .filter(([t]) => t >= history.start && t <= now)
    .sort((a, b) => b[0] - a[0])
    .map(([t, from, to]) => `<div class="split"><span class="flex"><time>${time(t)}</time><i class="dot accent"></i>${to > from ? "Scaled up" : to < from ? "Scaled down" : "Rotated"}</span><b>${from} to ${to}</b></div>`).join('');
  const rows = panel.querySelector("[data-timeline]");
  const html = (state.history_error ? panelEmpty("Activity storage unavailable") : "") +
    (timeline || events || panelEmpty(filtersActive ? "No matching events" : "No recent changes"));
  if (rows.markup !== html) {
    rows.innerHTML = html;
    rows.markup = html;
  }
}

function orbit() {
  const pools = groups(),
    [active, ready, waiting, unknown] = pools;
  const standby = ready.length + waiting.length + unknown.length,
    max = state.config.auto ? state.config.max_slots : state.config.target,
    now = panelNow();
  const resets = state.accounts.flatMap(a => [[a.reset_at, '5h'], [a.weekly_reset_at, 'Weekly']].filter(([at]) => Number.isFinite(at)).map(([at, window]) => ({...a, at, window})))
    .sort((a,b) => a.at - b.at || a.id - b.id);
  const freshness = panelFreshness();
  return `<div class="surface"><div class="sheetHead"><h2>Standby pool</h2><small>${panelCount(standby)} accounts</small></div><div class="flex"><div class="dial">${panelTicks(60, "100%", standby ? Math.round((60 * ready.length) / standby) : 0)}<div class="center"><b>${panelCount(state.ready_count ?? ready.length)}</b><small>ready now</small></div></div><div class="orbitList">${[1, 2].map((j) => `<button class="split" data-go="group${j}"><span class="flex"><i class="dot ${j === 1 ? "accent" : "muted"}"></i>${panelGroupNames[j]}</span><b class="flex">${panelCount(pools[j].length)} ${icon("next", 13)}</b></button>`).join("")}<button class="split muted" data-go="group3" style="padding:9px 26px 9px 5px">Unknown <b>${panelCount(unknown.length)}</b></button></div></div><div class="split" style="margin-top:19px"><b>${panelCount(active.length)} active · ${panelNumber(state.healthy)} healthy / ${max} ${state.config.auto ? "max" : "target"}</b><small>${panelNumber(state.rpm)} RPM</small></div><div class="rail">${Array.from({ length: max }, (_, i) => `<i class="${i < active.length ? "on" : ""}"></i>`).join("")}</div>${freshness ? panelEmpty(freshness) : ""}<p class="hint">${safeText(state.preview)}${state.handoff ? ` · ${safeText(state.handoff)}` : ''}</p><div class="events"><b>Reset calendar · local time</b>${resets.length ? resets.map((a, i) => `<button class="countdown" style="width:100%" data-go="id${a.id}"><i class="dot ${i === 0 ? "accent" : "muted"}"></i>Account ${pad(a.id)} <small>${a.window}${a.blocked ? ' · manual off' : ''} · ${panelTime(a.at, true)}</small><time>${panelReset(a.at, now)}</time>${icon("next", 14)}</button>`).join("") : panelEmpty(state.observed ? "Reset times unknown" : "Reset schedule unavailable")}</div></div>`;
}
