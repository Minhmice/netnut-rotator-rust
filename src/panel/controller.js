const logo = `<svg viewBox="20 20 216 216" aria-hidden="true" fill="#ff5b22"><path d="M32 152V88l56-56h112l-32 32h-64l-40 40v16h72l-32 32Z"/><path transform="rotate(180 128 128)" d="M32 152V88l56-56h112l-32 32h-64l-40 40v16h72l-32 32Z"/></svg>`;
const glyphs = {
  settings:
    "M4 7h5m4 0h7M4 17h10m4 0h2M13 7a2 2 0 1 1-4 0a2 2 0 1 1 4 0M18 17a2 2 0 1 1-4 0a2 2 0 1 1 4 0",
  back: "M15 6l-6 6 6 6",
  pin: "M9 3h6m-5 0-1 8-3 3v1h12v-1l-3-3-1-8m-2 12v6",
  next: "M9 6l6 6-6 6",
  refresh: "M20 12a8 8 0 1 1-2.4-5.7L20 9m0-6v6h-6",
  expand: "M4 10V4h6M14 4h6v6M20 14v6h-6M10 20H4v-6",
  auto: "M4 8h15l-4-4M20 16H5l4 4",
  pause: "M8 5v14m8-14v14",
  play: "M6 4l13 8-13 8Z",
};
const icon = (id, n = 17) =>
  `<svg width="${n}" height="${n}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${glyphs[id]}"/></svg>`;
const $ = (s) => document.querySelector(s),
  pad = (i) => String(i).padStart(2, "0");
Object.assign(glyphs, {
  home: "M3 4h7v6H3zM14 4h7v6h-7zM3 14h7v6H3zM14 14h7v6h-7z",
  team: "M14 20v-2a5 5 0 0 0-5-5H7a5 5 0 0 0-5 5v2M8 10a3.5 3.5 0 1 0 0-7 3.5 3.5 0 1 0 0 7M16 4a3 3 0 0 1 0 6M18 14q4 1 4 6",
  pulse: "M2 13h5l3-9 4 16 3-10 2 3h3",
  orbit: "M12 2a10 10 0 1 0 10 10M12 6a6 6 0 1 0 6 6M15 9l6-6M17 3h4v4",
  shrink: "M3 9h6V3m12 6h-6V3M3 15h6v6m12-6h-6v6",
});
const pages = ["Overview", "Roster", "Pulse", "Orbit"];
const pageIcons = ["home", "team", "pulse", "orbit"];
const btn = (key, title, img = key) =>
  `<button class="action" data-go="${key}" title="${title}" aria-label="${title}">${icon(img)}</button>`;
let state,
  win,
  compact,
  pinned = false,
  settings = false,
  page = 0,
  group = 0,
  range = 0,
  focusAccount = 0;
const send = (command) => window.ipc.postMessage(command);
const slots = [2, 3, 4, 5, 6, 7, 8];
const duration = (n) =>
  n % 3600 === 0 ? `${n / 3600} h` : n % 60 === 0 ? `${n / 60} min` : `${n} s`;

function prefs() {
  const c = state.config;
  const select = (name, label, value, choices, format = String) => {
    // The engine accepts more values than the native menu can set.
    const current = choices.includes(value)
      ? ""
      : `<option value="${value}" selected disabled>${format(value)}</option>`;
    return `<label class="setting">${label}<select name="${name}">${current}${choices.map((n) => `<option value="${n}" ${n === value ? "selected" : ""}>${format(n)}</option>`).join("")}</select></label>`;
  };
  const cadence = [15, 30, 60, 120, 180, 300, 600, 900, 1800, 3600];
  return `<div class="surface"><div class="sheetHead"><h2>Rotation settings</h2><small>Applies immediately</small></div>
    ${select("auto", "Scaling", +c.auto, [1, 0], (v) => (v ? "Auto" : "Manual"))}
    ${
      c.auto
        ? select(
            "minimum",
            "Minimum slots",
            c.min_slots,
            slots.filter((n) => n <= c.max_slots),
          ) +
          select(
            "maximum",
            "Maximum slots",
            c.max_slots,
            slots.filter((n) => n >= c.min_slots),
          ) +
          select(
            "rpm",
            "RPM per slot",
            c.rpm_per_slot,
            [5, 10, 15, 20, 30, 40, 60],
          )
        : select("target", "Manual slots", c.target, slots)
    }
    ${select("interval", "Active checks", c.interval, cadence, duration)}
    ${select("standby", "Standby checks", c.standby_interval, cadence.slice(5), duration)}
    <label class="setting">Open at sign-in<input type="checkbox" name="login" ${c.autostart ? "checked" : ""}></label>
    <h2>Notifications</h2>
    ${['No ready standby','9Router offline','Authentication issue','Over capacity'].map((name,i)=>`<label class="setting">${name}<input type="checkbox" name="alert:${1<<i}" ${state.mask & (1<<i) ? 'checked':''}></label>`).join('')}
    <p class="help" id="reason"></p><button class="done" data-go="settings">Done</button></div>`;
}

function lastCheck() {
  if (state.checking) return "Checking…";
  if (!state.updated_at) return "Not checked";
  const elapsed = Math.max(0, panelNow() - state.updated_at);
  return elapsed < 5 ? "Just now" : panelAge(elapsed) + " ago";
}
function render(focus = "") {
  const c = state.config;
  const narrow = compact && !settings;
  const stale = !state.observed || state.stale;
  const label = !state.connected
    ? "Offline"
    : stale
      ? state.updated_at
        ? "Stale"
        : "Waiting"
      : !c.enabled
        ? "Paused"
        : "Online";
  $("#unit").className = narrow ? "pocket" : "";
  $(".app").innerHTML =
    `<div class="chrome"><div class="brand">${logo}Netnut Rotator</div>
    <div class="controls"><span class="linkState ${label === "Online" ? "good" : "warn"}"><i class="dot"></i>${label}</span>
    <button class="action" data-go="pin" title="Always on top" aria-label="Always on top" aria-pressed="${pinned}">${icon("pin")}</button>
    ${settings ? btn("settings", "Back", "back") : btn("compact", compact ? "Expand" : "Pocket", compact ? "expand" : "shrink") + btn("settings", "Settings")}</div></div>
    <div class="panelBody">${settings ? prefs() : compact ? pocket() : [overview, roster, pulse, orbit][page]()}</div>
    ${
      settings
        ? ""
        : `<div class="bottom split">
    <button class="flex accent" data-go="settings">${icon("auto", 15)}${c.auto ? `Auto · ${c.min_slots}–${c.max_slots}` : `Manual · ${c.target}`}</button>
    <div class="check"><button data-go="refresh" aria-label="Refresh quota" title="Refresh quota" ${state.checking ? "disabled" : ""}>${icon("refresh", 14)}</button><span aria-live="polite">${lastCheck()}</span></div>
    <button class="flex icon" data-go="pause" ${!state.connected && !c.enabled ? "disabled" : ""}>${icon(c.enabled ? "pause" : "play", 15)}${c.enabled ? "Pause" : "Resume"}</button></div>
    ${compact ? "" : `<nav aria-label="Control center"><span aria-hidden="true" class="railmark" style="transform:translateX(${page * 100}%)"></span>${pages.map((p, i) => `<button data-go="page${i}" ${page === i ? 'aria-current="page"' : ""}>${icon(pageIcons[i], 15)}${p}</button>`).join("")}</nav>`}`
    }`;
  $(".linkState").title = state.reason;
  if (settings)
    $("#reason").textContent =
      state.reason +
      (state.history_error ? " · Activity storage unavailable" : "");
  if (focusAccount && page === 1 && !settings && !compact) {
    const row = $(`details[data-id="${focusAccount}"]`);
    row?.scrollIntoView({ block: "nearest" });
    row?.querySelector("summary").focus({ preventScroll: true });
  } else if (focus) $(`[data-go="${focus}"]`)?.focus({ preventScroll: true });
  focusAccount = 0;
}

function setPinned(value) {
  pinned = value;
  $('[data-go="pin"]').setAttribute('aria-pressed', String(value));
}

function receive(next, initialCompact, windows, initialPin = false) {
  const first = !state,
    prior = state;
  state = next;
  if (first) {
    win = windows;
    pinned = initialPin;
    compact = initialCompact;
    render();
    arrive("open", { page, group, range, compact });
    return;
  }
  const body = $(".panelBody"),
    scroll = body.scrollTop,
    rosterTop = $(".roster")?.scrollTop;
  const expanded = $all("details[open]").map((d) => d.dataset.id);
  const active = document.activeElement;
  // Multiple controls can share an action (e.g. Pulse in the chart and nav).
  const action = active.dataset.go && `[data-go="${active.dataset.go}"]`;
  const index = action && $all(action).indexOf(active);
  const name = active.name,
    summary = active.closest("details")?.dataset.id;
  render();
  expanded.forEach((id) => {
    const row = $(`details[data-id="${id}"]`);
    if (row) row.open = true;
  });
  if (action) $all(action)[index]?.focus({ preventScroll: true });
  if (name) $(`[name="${name}"]`)?.focus({ preventScroll: true });
  if (summary && !name) {
    const target = $(`details[data-id="${summary}"] summary`) ?? $(`[data-go="group${group}"]`);
    target?.focus({ preventScroll: true });
  }
  $(".panelBody").scrollTop = scroll;
  if (rosterTop && $(".roster")) $(".roster").scrollTop = rosterTop;
  if (prior.config.enabled !== next.config.enabled)
    arrive("pause", { page, group, range, compact });
  if (prior.tokens !== next.tokens) rollDigits();
}

function move(k) {
  if (/^(on|off):\d+$/.test(k)) {
    for (const button of $all('.accountSwitch')) button.disabled = true;
    $('.surface [role="status"]').textContent = 'Updating account…';
    send(k);
    return;
  }
  if (k === "close" || k === "pin") {
    send(k);
    return;
  }
  if (k === "pause" || k === "refresh") {
    if (k === "refresh")
      animate(
        $(".check svg"),
        [
          { transform: "rotate(0)" },
          { filter: "url(#blurx1)", offset: 0.45 },
          { transform: "rotate(360deg)" },
        ],
        500,
        0,
        quart,
      );
    send(k === "pause" ? "rotation" : "refresh");
    return;
  }
  stopMotion();
  const old = {
    page,
    group,
    range,
    compact,
    rect: $(".shell").getBoundingClientRect(),
  };
  const narrow = compact && !settings;
  if (k === "settings") settings = !settings;
  else if (k === "compact") {
    compact = !compact;
    settings = false;
  } else {
    settings = false;
    compact = false;
    if (k.startsWith("page")) {
      page = +k.slice(4);
      if (page === 1) group = 0;
    } else if (k.startsWith("group")) {
      group = +k.slice(5);
      page = 1;
    } else if (k.startsWith("range")) range = +k.slice(5);
    else if (k.startsWith("id")) {
      focusAccount = +k.slice(2);
      group = groups().findIndex((rows) =>
        rows.some((a) => a.id === focusAccount),
      );
      page = 1;
    }
  }
  if (narrow !== (compact && !settings)) {
    // Wait for the host resize before measuring the destination of a Pocket morph.
    send(compact && !settings ? "compact" : "expand");
    render(k);
    requestAnimationFrame(() => arrive(k, old));
  } else {
    render(k);
    arrive(k, old);
  }
}

document.addEventListener("pointerdown", (e) => {
  if (e.button !== 0 || !e.isPrimary || !e.target.closest(".chrome") || e.target.closest("button")) return;
  e.preventDefault();
  send("drag");
});
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-go]");
  if (b) {
    keyboard = e.detail === 0;
    move(b.dataset.go);
  }
});
document.addEventListener("change", (e) => {
  const input = e.target;
  if (!input.name) return;
  const cmd = input.name.startsWith('alert:') ? input.name + ':' + Number(input.checked) : ["auto", "login"].includes(input.name)
    ? input.name
    : `${input.name}:${input.value}`;
  // The engine is authoritative, including cancelled reductions and rejected changes.
  if (input.type === "checkbox") input.checked = input.defaultChecked;
  else
    input.selectedIndex = [...input.options].findIndex(
      (o) => o.defaultSelected,
    );
  send(cmd);
});
document.addEventListener("keydown", (e) => {
  if (e.altKey || e.ctrlKey || e.metaKey || e.target.matches("select")) return;
  keyboard = true;
  if (e.key === "Escape")
    move(
      settings ? "settings" : compact ? "compact" : page ? "page0" : "close",
    );
  else if (/^[1-4]$/.test(e.key)) move("page" + (+e.key - 1));
  else if (e.key.toLowerCase() === "p") move("compact");
});
document.addEventListener(
  "toggle",
  (e) => {
    if (e.target.matches("details[open]"))
      sweep(e.target.querySelector("p"), "y", -7, 0, 185);
  },
  true,
);
document.addEventListener("pointermove", chartScrub);
document.addEventListener("contextmenu", (e) => e.preventDefault());
reduce.addEventListener("change", stopMotion);
// WebView2 briefly blurs while focus moves from the host HWND to its child.
window.addEventListener("blur", () => {
  if (win && !pinned) setTimeout(() => {
    if (!pinned && !document.hasFocus()) send("blur");
  }, 100);
});
setInterval(() => {
  const age = $(".check span");
  if (age) age.textContent = lastCheck();
}, 5000);
send("ready");
