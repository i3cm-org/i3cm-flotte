// SPDX-License-Identifier: Apache-2.0
// Fleet web view. All agent output is shown as text (textContent or the
// terminal), never as HTML. Writing needs a preview and an explicit confirm.
"use strict";

const KEYS = ["Enter", "Escape", "Tab", "BSpace", "Up", "Down", "Left", "Right", "Space", "C-c", "C-d"];
const $ = (id) => document.getElementById(id);
let csrf = null;
let selected = null;
let term = null;
let pending = null; // {session, text, keys, secret, ticket}
let busyList = false;
let busyScreen = false;

// Show invisible and direction-changing characters as \u escapes in the confirmation.
function visible(text) {
  return JSON.stringify(text).replace(/[\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g,
    (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
}

async function api(method, path, body) {
  const opts = { method, headers: {}, credentials: "same-origin" };
  if (method !== "GET") opts.headers["X-CSRF-Token"] = csrf || "";
  if (body !== undefined) {
    opts.headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  let data = null;
  try { data = await res.json(); } catch (_) { /* empty */ }
  if (res.status === 401 && path !== "/api/login") showLogin();
  if (!res.ok) {
    const msg = data ? `${data.description}${data.hint ? " — " + data.hint : ""}` : res.statusText;
    throw new Error(msg);
  }
  return data;
}

function showLogin() {
  csrf = null;
  $("login").hidden = false;
  $("app").hidden = true;
  $("audit-wrap").hidden = true;
  $("logout").hidden = true;
  $("who").textContent = "";
}

function showApp(user) {
  $("login").hidden = true;
  $("app").hidden = false;
  $("audit-wrap").hidden = false;
  $("logout").hidden = false;
  $("who").textContent = `Signed in as ${user}`;
  loadProfiles();
  refresh();
}

async function boot() {
  const keys = $("keys");
  for (const k of KEYS) {
    const label = document.createElement("label");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.value = k;
    if (k === "Enter") box.checked = true;
    label.append(box, document.createTextNode(k));
    keys.append(label);
  }
  try {
    const me = await api("GET", "/api/me");
    csrf = me.csrf;
    showApp(me.user);
  } catch (_) {
    showLogin();
  }
  setInterval(refresh, 2000);
  setInterval(refreshScreen, 700);
}

$("login-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  $("login-msg").textContent = "";
  try {
    const r = await api("POST", "/api/login", { user: f.user.value, password: f.password.value });
    csrf = r.csrf;
    f.password.value = "";
    showApp(r.user);
  } catch (e) {
    $("login-msg").textContent = e.message;
  }
});

$("logout").addEventListener("click", async () => {
  try { await api("POST", "/api/logout"); } catch (_) { /* ignore */ }
  showLogin();
});

let hosts = [];
let hostsLoaded = 0;
let busyHosts = false;

async function loadProfiles() {
  if (busyHosts) return;
  busyHosts = true;
  hostsLoaded = Date.now();
  let fresh;
  try { fresh = await api("GET", "/api/hosts"); } finally { busyHosts = false; }
  const changed = JSON.stringify(fresh) !== JSON.stringify(hosts);
  hosts = fresh;
  if (!changed) return;
  const sel = $("hosts");
  const keep = sel.value;
  sel.replaceChildren();
  for (const h of hosts) {
    const o = document.createElement("option");
    o.value = h.name;
    o.textContent = h.reachable ? h.name : `${h.name} (unreachable)`;
    o.disabled = !h.reachable;
    sel.append(o);
  }
  if (hosts.some((h) => h.name === keep && h.reachable)) sel.value = keep;
  else {
    const first = hosts.find((h) => h.reachable);
    if (first) sel.value = first.name;
  }
  const down = hosts.filter((h) => !h.reachable).map((h) => `${h.name} (${h.state})`);
  $("hosts-msg").textContent = down.length ? `Not reachable: ${down.join(", ")}` : "";
  fillProfiles();
}

function fillProfiles() {
  const h = hosts.find((x) => x.name === $("hosts").value);
  const sel = $("profiles");
  const keep = sel.value;
  sel.replaceChildren();
  for (const [name, desc] of Object.entries(h ? h.profiles : {})) {
    const o = document.createElement("option");
    o.value = name;
    o.textContent = `${name} — ${desc}`;
    sel.append(o);
  }
  if (h && keep in h.profiles) sel.value = keep;
}

$("hosts").addEventListener("change", fillProfiles);

// A session is identified by its pane host and its name.
const key = (h, n) => `${h}/${n}`;
const sessionPath = (h, n) => `/api/hosts/${encodeURIComponent(h)}/sessions/${encodeURIComponent(n)}`;

async function refresh() {
  if (!csrf || busyList) return;
  busyList = true;
  let sessions, hostStates;
  try {
    const r = await api("GET", "/api/sessions");
    sessions = r.sessions;
    hostStates = r.hosts;
  } catch (_) { return; } finally { busyList = false; }
  const ul = $("sessions");
  ul.replaceChildren();
  for (const s of sessions) {
    const li = document.createElement("li");
    if (selected && key(s.host, s.name) === key(selected.host, selected.name)) li.className = "active";
    const head = document.createElement("div");
    const name = document.createElement("strong");
    name.textContent = s.name;
    const where = document.createElement("span");
    where.className = "host";
    where.textContent = ` @ ${s.host}`;
    const badge = document.createElement("span");
    badge.className = `badge state-${s.state}`;
    badge.textContent = s.state;
    head.append(name, where, document.createTextNode(" "), badge);
    const pre = document.createElement("pre");
    pre.textContent = s.preview;
    li.append(head, pre);
    li.addEventListener("click", () => select({ host: s.host, name: s.name }));
    ul.append(li);
  }
  // Deselect only if the pane host answered and the session is gone; a slow or failing
  // pane host does not end the selection or an open confirmation.
  if (selected && hostStates[selected.host] === "ok"
      && !sessions.some((s) => s.host === selected.host && s.name === selected.name)) select(null);
  const quiet = Object.entries(hostStates).filter(([, st]) => st !== "ok").map(([h, st]) => `${h} (${st})`);
  $("hosts-msg").textContent = quiet.length ? `Not answering: ${quiet.join(", ")}` : "";
  if (Date.now() - hostsLoaded > 10000) loadProfiles().catch(() => {});
  loadAudit();
}

async function loadAudit() {
  let rows;
  try { rows = await api("GET", "/api/audit"); } catch (_) { return; }
  const tb = $("audit");
  tb.replaceChildren();
  for (const r of rows.slice().reverse().slice(0, 30)) {
    const tr = document.createElement("tr");
    const shown = r.secret ? `(secret, ${r.text_len} chars)` : JSON.stringify(r.text);
    const detail = r.event.startsWith("input.") && r.keys
      ? `text=${shown} keys=${r.keys.join(",")}${r.error ? " error=" + r.error : ""}`
      : (r.profile || r.reason || r.error || "");
    const target = r.session ? (r.host ? `${r.session} @ ${r.host}` : r.session) : "";
    for (const v of [r.ts, r.event, r.user || "", target, detail]) {
      const td = document.createElement("td");
      td.textContent = v;
      tr.append(td);
    }
    tb.append(tr);
  }
}

function select(target) {
  selected = target;
  const name = target ? target.name : null;
  cancelPending();
  // Text typed for one session must not be ready to go to another.
  $("input-form").text.value = "";
  $("input-form").secret.checked = false;
  $("input-form").text.type = "text";
  $("input-msg").textContent = "";
  $("detail-name").textContent = target ? `${target.name} @ ${target.host}` : "No session selected";
  $("detail-state").textContent = "";
  $("kill").hidden = !name;
  $("input-form").hidden = !name;
  if (term) { term.dispose(); term = null; }
  if (name) {
    // disableStdin: keystrokes in the terminal never leave the browser.
    term = new Terminal({ disableStdin: true, cursorBlink: false, convertEol: false, scrollback: 0,
                          fontSize: 13, allowProposedApi: false,
                          linkHandler: { activate() {}, allowNonHttpProtocols: false } });
    term.open($("term"));
    refreshScreen();
  }
  refresh();
}

async function refreshScreen() {
  if (!selected || !term || document.hidden) return;
  const want = selected;
  // The guard is per target: a slow pane host does not keep another session's view empty.
  if (busyScreen === key(want.host, want.name)) return;
  busyScreen = key(want.host, want.name);
  let s;
  try { s = await api("GET", `${sessionPath(want.host, want.name)}/screen`); }
  catch (_) { return; } finally { if (busyScreen === key(want.host, want.name)) busyScreen = false; }
  if (!term || selected !== want || s.name !== want.name || s.host !== want.host) return;
  if (term.cols !== s.width || term.rows !== s.height) term.resize(s.width, s.height);
  const body = s.content.replace(/\n$/, "").split("\n").join("\r\n");
  term.write("\x1b[0m\x1b[H\x1b[2J" + body);
  const st = $("detail-state");
  st.textContent = s.state;
  st.className = `badge state-${s.state}`;
}

$("create-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  $("create-msg").textContent = "";
  try {
    const r = await api("POST", "/api/sessions", { host: f.host.value, name: f.name.value, profile: f.profile.value });
    f.name.value = "";
    select({ host: r.host, name: r.name });
  } catch (e) {
    $("create-msg").textContent = e.message;
  }
});

$("kill").addEventListener("click", async () => {
  const target = selected;
  if (!target || !confirm(`End session ${target.name} on ${target.host}? Its process is killed.`)) return;
  try {
    await api("DELETE", sessionPath(target.host, target.name));
    if (selected === target) select(null);
  } catch (e) {
    $("input-msg").textContent = e.message;
  }
});

$("input-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  $("input-msg").textContent = "";
  const text = ev.target.text.value;
  const secret = ev.target.secret.checked;
  const keys = [...$("keys").querySelectorAll("input:checked")].map((b) => b.value);
  try {
    const target = selected;
    const r = await api("POST", `${sessionPath(target.host, target.name)}/input/prepare`, { text, keys, secret });
    if (selected !== target) return; // the selection changed meanwhile; do not show an old confirmation
    pending = { host: r.host, session: r.session, text: r.text, keys: r.keys, secret: r.secret, ticket: r.ticket };
    $("confirm-target").textContent = `${r.session} on pane host ${r.host} (pane ${r.pane})`;
    $("confirm-text").textContent = r.secret ? `(${r.text.length} characters, hidden)` : visible(r.text);
    $("confirm-secret").hidden = !r.secret;
    $("confirm-keys").textContent = r.keys.join(" ") || "(none)";
    $("confirm").hidden = false;
  } catch (e) {
    $("input-msg").textContent = e.message;
  }
});

function cancelPending() {
  pending = null;
  $("confirm").hidden = true;
}

$("confirm-cancel").addEventListener("click", cancelPending);

$("confirm-send").addEventListener("click", async () => {
  if (!pending) return;
  const p = pending;
  cancelPending();
  try {
    await api("POST", `${sessionPath(p.host, p.session)}/input/confirm`,
              { ticket: p.ticket, text: p.text, keys: p.keys, secret: p.secret });
    if (selected && selected.host === p.host && selected.name === p.session) {
      $("input-form").text.value = "";
      $("input-form").secret.checked = false;
      $("input-form").text.type = "text";
      $("input-msg").textContent = "";
    }
    refreshScreen();
    loadAudit();
  } catch (e) {
    $("input-msg").textContent = e.message;
  }
});

// A text marked as secret is masked while typing.
$("input-form").secret.addEventListener("change", (ev) => {
  $("input-form").text.type = ev.target.checked ? "password" : "text";
});

boot();
