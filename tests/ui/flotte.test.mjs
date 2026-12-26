// Component tests of the pages, against a fake api (no browser). Imports only flotte.js, the one file
// the frame loads: whatever else a page needs, it must bring itself.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle } from "@i3cm/testing";

installDom();
// what the pages ask of the browser's tab, which the kernel's small DOM lacks
const tab = new EventTarget();
let listening = 0;
Object.assign(document, {
  visibilityState: "visible",
  addEventListener: (...a) => { listening++; tab.addEventListener(...a); },
  removeEventListener: (...a) => { listening--; tab.removeEventListener(...a); },
});
const { visible, signal, commands, accountCommands, tokenEndsSoon, FlotteMain, seal, SealError, MAX_CODE_BYTES, MAX_SEALED, canDeliverAgain } = await import("./flotte.js");

const ACC = "00000000-0000-4000-8000-00000000acc1";
const A1 = "00000000-0000-4000-8000-0000000000a1";

test("the page brings every element it makes", async () => {
  assert.ok(customElements.get("flotte-screen"), "the page loads screen.js itself");
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "the pane's text", ageSeconds: 3 } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.equal(p.querySelector("flotte-screen").querySelector("pre").textContent, "the pane's text");
  assert.doesNotMatch(p.textContent, /flotte-ui-error/);
});

test("special characters of an input are made visible", () => {
  assert.equal(visible("a b\t\u0007\u200b"), "a·b⇥<07><U+200B>");
  assert.equal(visible("\u2060\u00ad\u{e0041}x"), "<U+2060><U+AD><U+E0041>x");
  assert.equal(signal("trust_prompt"), "attention");
  assert.equal(signal("running"), "ok");
});

const overview = (agent) => ({
  fleets: [{ id: "00000000-0000-4000-8000-0000000000f1", name: "alpha", state: "running", maxAgents: 4, profiles: ["shell"], drone: "00000000-0000-4000-8000-0000000000d1", sealKey: "", droneVersion: "0.4.0", agents: [agent] }],
  canAdmin: false, now: "2026-12-07T10:00:00.000Z",
});

const agent = (extra) => ({
  id: "00000000-0000-4000-8000-0000000000a1", name: "alpha", slot: 0, profile: "shell", state: "active", account: "00000000-0000-4000-8000-00000000acc1",
  session: { id: "00000000-0000-4000-8000-0000000000e1", state: "running", stateSince: "2026-12-07T09:58:00.000Z", mailSince: null, startedBy: "00000000-0000-4000-8000-0000000000b1", droneSilent: false, holders: null },
  canStart: true, canStop: true, canShare: false, canWrite: false, canScreen: false, ...extra,
});

function page(routes) {
  const p = document.connect(document.createElement("flotte-main"));
  const api = fakeApi(routes);
  Object.assign(p, { api, t: (k) => k, lang: "en", theme: "light" });
  return { p, api };
}

const click = (e) => e.dispatchEvent({ type: "click" });
const find = (root, attr, value) => {
  const walk = (e) => {
    for (const c of e.children ?? []) {
      if (typeof c === "object") {
        if (c.getAttribute?.(attr) === value) return c;
        const f = walk(c);
        if (f) return f;
      }
    }
    return null;
  };
  return walk(root);
};

test("Start and Stop each show by their own field", async () => {
  for (const [state, can, shown] of [
    ["stopped", { canStart: true, canStop: false }, "start"], ["stopped", { canStart: false, canStop: true }, null],
    ["running", { canStart: false, canStop: true }, "stop"], ["running", { canStart: true, canStop: false }, null],
  ]) {
    const { p } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(withSession(state, can)) } });
    await settle();
    click(find(p, "data-agent", A1));
    for (const b of ["start", "stop"]) assert.equal(!!find(p, "data-do", b), b === shown, `${b} while ${state}, ${JSON.stringify(can)}`);
  }
});

test("without a pane profile the detail says so and offers only start and stop", async () => {
  const { p, api } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({})) }, "POST /v1/modules/flotte/ops/stopSession": { body: {} } });
  await settle(); await settle();
  assert.match(p.textContent, /flotte-Session-state-running/);
  click(find(p, "data-agent", A1));
  assert.match(p.textContent, /flotte-ui-screen-no-right/, "a missing right is not a missing snapshot");
  assert.doesNotMatch(p.textContent, /flotte-ui-screen-none/);
  assert.equal(find(p, "data-do", "show"), null);
  click(find(p, "data-do", "stop"));
  await settle(); await settle();
  assert.ok(api.calls.some((c) => c.path === "/v1/modules/flotte/ops/stopSession" && c.body.agent === A1 && c.headers["Idempotency-Key"]));
});

const TOKENISH = /token|bearer|authorization|mock-/i;

test("the page does not type: whoever may write gets the command lines with the account id", async () => {
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: true })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "hello", ageSeconds: 3 } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /hello/);
  assert.equal(p.querySelector("textarea"), null, "no input field");
  assert.equal(p.querySelector("input"), null, "no input field");
  assert.equal(find(p, "data-do", "send"), null);
  assert.equal(find(p, "data-do", "preview"), null);
  const line = (name) => find(p, "data-command", name).querySelector("code").textContent;
  assert.equal(line("input"), `i3cm sendkeys ${ACC} --enter -`);
  assert.equal(line("wake"), `i3cm sendkeys ${ACC} --enter -- "Check your a2a inbox."`);
  assert.equal(line("show"), `i3cm showpane ${ACC}`);
  assert.doesNotMatch(find(p, "data-command", "input").parentNode.textContent, TOKENISH);
  assert.match(p.textContent, /flotte-ui-input-warning/);
  assert.match(p.textContent, /flotte-ui-input-limit/);
  click(find(p, "data-copy", "input"));
  click(find(p, "data-do", "show"));
  await settle(); await settle();
  assert.ok(!api.calls.some((c) => c.path.endsWith("/pane/keys")), "the page never sends input");
  assert.ok(api.calls.every((c) => c.method === "GET" || c.path.startsWith("/v1/modules/flotte/ops/")));
});

test("without write there are no command lines", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: false })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "hello", ageSeconds: 3 } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /hello/);
  assert.equal(find(p, "data-command", "input"), null);
  assert.doesNotMatch(p.textContent, /i3cm sendkeys/);
});

test("command lines only for account ids", () => {
  assert.equal(commands(ACC).show, `i3cm showpane ${ACC}`);
  assert.equal(commands("x; rm -rf ~"), null);
  assert.equal(commands("$(id)"), null);
  assert.equal(commands(""), null);
});

test("errors of the pane route are told in the page's words", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true })) },
    [`GET /v1/agents/${ACC}/pane`]: { status: 404, body: { error_id: "pane.no_provider", description: "no pane" } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-error-pane-no_provider/);
});

const wait = (ms) => new Promise((done) => setTimeout(done, ms));
const paneCalls = (api) => api.calls.filter((c) => c.path === `/v1/agents/${ACC}/pane`).length;

test("rendering again does not fetch the pane again", async () => {
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: true })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "hello", ageSeconds: 3 } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.equal(paneCalls(api), 1);
  await p.reload();
  await settle(); await settle();
  assert.equal(paneCalls(api), 1, "the regular reading renders without fetching the pane");
  click(find(p, "data-do", "show"));
  await settle(); await settle();
  assert.equal(paneCalls(api), 2);
  click(find(p, "data-agent", A1));
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.equal(paneCalls(api), 3);
});

test("without a linked account the detail says so and calls nothing for the pane", async () => {
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ account: null, canScreen: true, canWrite: true, canShare: true })) },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.textContent, /flotte-ui-no-account/);
  assert.equal(p.querySelector("textarea"), null);
  assert.ok(!api.calls.some((c) => c.path.includes("/pane") || /showPane|sendKeys/.test(c.path)));
  // sharing offers read and write
  assert.ok(find(p, "value", "read"));
  assert.equal(find(p, "value", "view"), null);
});

test("a snapshot on its way is followed to its end", async () => {
  let shown = 0;
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: true, job: { kind: "keys", state: "done", seq: 3, requestedAt: "2026-12-07T10:00:00.000Z", closedAt: "2026-12-07T10:00:01.000Z", error: null, inputLength: 2 } })) },
    [`GET /v1/agents/${ACC}/pane`]: () => (++shown === 1 ? { body: { text: "old", ageSeconds: 30, job: "s1" } } : { body: { text: `new${shown}`, ageSeconds: 0 } }),
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /old/);
  await wait(2200);
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /new2/);
  assert.equal(paneCalls(api), 2, "no more fetching once the snapshot is fresh");
  // the session's last job with its outcome; an input by its length, never its text
  const job = p.querySelector(".flotte-job").textContent;
  assert.match(job, /flotte-Job-kind-keys → flotte-Job-state-done/);
  assert.match(job, /flotte-ui-input-length/);
  assert.equal(api.calls.filter((c) => c.path.endsWith("/ops/jobs")).length, 0, "no list of inputs is read");
});

test("only an input is said to be possibly not typed", async () => {
  for (const [kind, error, key] of [
    ["keys", "not_delivered", "flotte-ui-possibly-not-typed"],
    ["start", "not_delivered", "flotte-Job-error-not_delivered"],
    ["enroll", "not_delivered", "flotte-Job-error-not_delivered"],
    ["keys", "host_down", "flotte-Job-error-host_down"],
  ]) {
    const { p } = page({
      "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: true, job: { kind, state: "failed", seq: 3, requestedAt: "2026-12-07T10:00:00.000Z", closedAt: "2026-12-07T10:00:01.000Z", error, inputLength: null } })) },
      [`GET /v1/agents/${ACC}/pane`]: { body: { text: "x", ageSeconds: 0 } },
    });
    await settle(); await settle();
    click(find(p, "data-agent", A1));
    await settle(); await settle();
    assert.match(p.querySelector(".flotte-job").textContent, new RegExp(`flotte-Job-kind-${kind} → flotte-Job-state-failed \\(${key}\\)`), `${kind} ${error}`);
  }
});

test("an open task of the module shows as a mark at the tile, the detail and the fleet", async () => {
  const ov = overview(agent({ task: { subject: "alpha/alpha: trust prompt since 2026-12-07T10:00Z", status: "open" } }));
  ov.fleets[0].task = { subject: "alpha: drone silent since 2026-12-07T09:00Z", status: "in_progress" };
  const { p } = page({ "POST /v1/modules/flotte/ops/overview": { body: ov } });
  await settle(); await settle();
  const tile = find(p, "data-agent", A1);
  assert.match(tile.textContent, /flotte-ui-task alpha\/alpha: trust prompt/);
  assert.match(p.querySelector(".flotte-fleet").textContent, /drone silent since/);
  click(tile);
  await settle();
  assert.match(p.querySelector(".flotte-detail").textContent, /flotte-ui-task/);
  // no mark without a task, or for one that is done
  const { p: q } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ task: { subject: "x: y", status: "done" } })) } });
  await settle(); await settle();
  assert.equal(q.querySelector(".flotte-task"), null);
});

test("without a drone that reports the page does not say that a session exited", async () => {
  for (const [fleetState, state, text, sign] of [
    ["requested", "exited", "flotte-ui-session-untold", "idle"],
    ["requested", "stopped", "flotte-Session-state-stopped", "idle"],
    ["running", "exited", "flotte-Session-state-exited", "warning"],
  ]) {
    const ov = overview(agent({ session: { ...agent({}).session, state } }));
    ov.fleets[0].state = fleetState;
    const { p } = page({ "POST /v1/modules/flotte/ops/overview": { body: ov } });
    await settle(); await settle();
    const tile = find(p, "data-agent", A1);
    assert.equal(find(tile, "class", `flotte-state flotte-signal-${sign}`)?.textContent, text);
    assert.equal(tile.getAttribute("class"), `flotte-tile flotte-signal-${sign}`);
  }
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) assert.match(fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8"), /^flotte-ui-session-untold = /m);
});

test("who may not type gets no command lines, and no part of the session is blamed", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: false, writeBlockedBy: ["tasks:Task"] })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "x", ageSeconds: 1 } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.equal(p.querySelector(".flotte-commands"), null, "no command lines");
  assert.doesNotMatch(p.querySelector(".flotte-detail").textContent, /tasks:Task|write-blocked/);
});

test("sessions shared outside the visible fleets come in a list of their own", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: { fleets: [], shared: [agent({ canStart: false, canStop: false, canScreen: true })], canAdmin: false, now: "2026-12-07T10:00:00.000Z" } },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "shared screen", ageSeconds: 1 } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  assert.match(p.textContent, /flotte-ui-shared/);
  assert.doesNotMatch(p.textContent, /flotte-ui-no-fleets/);
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /shared screen/);
});

test("account lines: i3cm op with the caller's own token, code and enrolment with an account, never a token", () => {
  const none = accountCommands(A1, "builder", null);
  assert.deepEqual(Object.keys(none), ["create"]);
  assert.equal(none.create, `i3cm op flotte createAccount --param agent=${A1}`);
  const some = accountCommands(A1, "builder", ACC);
  assert.equal(some.code, `i3cm op flotte issueCode --param agent=${A1}`);
  assert.equal(some.codeForce, `i3cm op flotte issueCode --param agent=${A1} --param force=true`);
  assert.equal(some.enroll, `docker exec -it -u <agent-uid> <container> i3cm-flotte-enroll --agent builder --account ${ACC}`,
    "typed without echo, under the uid that owns the agent's home");
  assert.equal(some.enrollFile,
    `docker exec -i -u <agent-uid> <container> i3cm-flotte-enroll --agent builder --account ${ACC} < <code-file>`);
  for (const line of [...Object.values(none), ...Object.values(some)]) {
    assert.doesNotMatch(line, /curl|https?:|\/v1\/|Bearer|token/i, `no raw HTTP call and no token: ${line}`);
    assert.doesNotMatch(line, /\n/, "one line");
  }
  assert.equal(accountCommands("not-a-uuid", "builder", ACC), null, "ids as the enrolment tool takes them");
  assert.equal(accountCommands(A1, "x; rm -rf ~", ACC), null);
  assert.equal(accountCommands("$(id)", "builder", ACC), null);
  assert.equal(accountCommands(A1, "builder", "$(id)"), null);
});

const fleetsPage = (routes) => {
  const p = document.connect(document.createElement("flotte-fleets"));
  const api = fakeApi(routes);
  Object.assign(p, { api, t: (k) => k, lang: "en", theme: "light" });
  return { p, api };
};

const OVERVIEW = "POST /v1/modules/flotte/ops/overview";
/** The browser's tab goes out of sight, or comes back. */
const turn = (state) => { document.visibilityState = state; tab.dispatchEvent(new Event("visibilitychange")); };
/** The page goes out of the document, and ends its clock and its listener at the next event. */
const leave = (p) => { p.isConnected = false; turn("visible"); };

/** Both pages, each with the clock of its regular reading and the number of overviews it read. */
async function onBothPages(t, routes, run) {
  t.mock.timers.enable({ apis: ["setInterval", "Date"] });
  t.after(() => { document.visibilityState = "visible"; });
  for (const make of [page, fleetsPage]) {
    const others = listening;
    const { p, api } = make(routes);
    await settle(); await settle();
    const reads = () => api.calls.filter((c) => c.path.endsWith("/ops/overview")).length;
    assert.equal(reads(), 1, "the first reading");
    await run(p, reads, async (ms) => { t.mock.timers.tick(ms); await settle(); await settle(); });
    // gone from the document: its clock and its listener end
    p.isConnected = false;
    const before = reads();
    turn("visible"); await settle();
    t.mock.timers.tick(60_000); await settle();
    assert.equal(reads(), before, "a page that is gone reads nothing");
    assert.equal(listening, others, "and listens to nothing");
  }
}

test("a page in a hidden browser tab reads nothing, and reads at once when it is shown again", async (t) => {
  await onBothPages(t, { [OVERVIEW]: { body: overview(agent({})) } }, async (p, reads, pass) => {
    await pass(15_000);
    assert.equal(reads(), 2, "shown, it reads every 15 seconds");
    turn("hidden");
    await pass(60_000);
    assert.equal(reads(), 2, "hidden, it does not");
    turn("visible");
    await settle(); await settle();
    assert.equal(reads(), 3, "at once, without waiting for the next turn");
    await pass(15_000);
    assert.equal(reads(), 4, "and then as before");
  });
});

test("shown again while a reading is under way, a page starts no second one", async (t) => {
  let answer = null;
  const body = overview(agent({}));
  await onBothPages(t, { [OVERVIEW]: () => (answer === null ? { body } : new Promise((done) => { answer = () => done({ body }); })) }, async (p, reads, pass) => {
    answer = () => {};
    await pass(15_000);
    assert.equal(reads(), 2);
    turn("hidden"); turn("visible");
    await pass(15_000);
    assert.equal(reads(), 2, "the reading under way is enough");
    const done = answer;
    answer = null;
    done();
    await settle(); await settle();
    await pass(15_000);
    assert.equal(reads(), 3, "once it is there, the next turn reads");
  });
});

test("manage fleets: shown again, the page takes away neither what someone types nor an open question", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  t.after(() => { document.visibilityState = "visible"; });
  let wait = null;
  const body = { ...overview(agent({ accountOrigin: "module:flotte" })), canAdmin: true };
  const { p, api } = fleetsPage({ [OVERVIEW]: () => (wait ? new Promise((done) => { wait = (r) => done(r ?? { body }); }) : { body }) });
  await settle(); await settle();
  const reads = () => api.calls.filter((c) => c.path.endsWith("/ops/overview")).length;
  const back = async () => { turn("hidden"); turn("visible"); await settle(); await settle(); };
  const field = () => p.querySelectorAll("input").find((f) => f.getAttribute("aria-label") === "flotte-ui-agent-name");

  const typed = field();
  typed.value = "new-one";
  await back();
  assert.equal(reads(), 1, "someone is typing");
  assert.equal(field(), typed);
  typed.value = "";
  click(find(p, "data-do", "remove"));
  assert.ok(find(p, "data-question", "remove"));
  await back();
  assert.equal(reads(), 1, "a question is open");
  assert.ok(find(p, "data-question", "remove"));
  click(find(p, "data-do", "remove-cancel"));

  // the reading has begun, and only then somebody types: its answer is dropped, and so is an error
  for (const answer of [undefined, { status: 503, body: { error_id: "server.busy", description: "busy", hint: "" } }]) {
    wait = () => {};
    const n = reads();
    await back();
    assert.equal(reads(), n + 1);
    const f = field();
    f.value = "typed";
    wait(answer);
    wait = null;
    await settle(); await settle();
    assert.equal(field(), f, "the field is the same, with its text");
    f.value = "";
  }
  const before = field();
  t.mock.timers.tick(15_000); await settle(); await settle();
  assert.notEqual(field(), before, "left alone, the page shows the next reading");
  leave(p);
});

/** A page whose overviews the test answers itself, one by one, with the clock of its regular reading. */
async function answered(t, make, routes = {}) {
  t.mock.timers.enable({ apis: ["setInterval", "Date"] });
  const open = [];
  const { p, api } = make({ [OVERVIEW]: () => new Promise((done) => open.push(done)), ...routes });
  t.after(() => leave(p));
  await settle(); await settle();
  const answer = async (n, r) => { open[n](r); await settle(); await settle(); };
  const pass = async (ms) => { t.mock.timers.tick(ms); await settle(); await settle(); };
  return { p, api, open, answer, pass };
}
const session = (state) => ({ body: { ...overview(withSession(state, { canStart: true, canStop: true, canScreen: true, canShare: true })), canAdmin: true } });
const noted = (p) => p.querySelector(".flotte-note").textContent;
const labelled = (p, tag, label) => p.querySelectorAll(tag).find((f) => f.getAttribute("aria-label") === label);

test("fleets: the page takes away neither an account someone types at \"Share\" nor the mode chosen there", async (t) => {
  const { p, open, answer, pass } = await answered(t, page, { [`GET /v1/agents/${ACC}/pane`]: { body: { text: "hello", ageSeconds: 3 } } });
  await answer(0, session("running"));
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  for (const [tag, label, value] of [["input", "flotte-ui-share-account", ACC], ["select", "flotte-ui-share-mode", "write"]]) {
    const field = () => labelled(p, tag, label);
    const f = field();
    const drawn = f.value;
    const n = open.length;
    // the reading at the return into the tab has begun already when the id is pasted
    turn("hidden"); turn("visible"); await settle();
    assert.equal(open.length, n + 1);
    f.value = value;
    await answer(n, session("running"));
    assert.equal(field(), f, "the field is the same, with what was typed");
    turn("hidden"); turn("visible"); await settle();
    await pass(15_000);
    assert.equal(open.length, n + 1, "and nothing is read while it stands there");
    f.value = drawn;
    await pass(15_000);
    await answer(n + 1, session("running"));
    assert.notEqual(field(), f, "left alone, the page shows the next reading");
  }
});

test("manage fleets: the regular reading leaves a changed number and a chosen profile alone", async (t) => {
  const { p, open, answer, pass } = await answered(t, fleetsPage);
  await answer(0, session("running"));
  for (const [tag, label, value] of [["input", "flotte-ui-max-agents", "4"], ["select", "flotte-ui-profile", "claude"]]) {
    const n = open.length;
    const f = labelled(p, tag, label);
    const drawn = f.value;
    f.value = value;
    await pass(15_000);
    assert.equal(open.length, n, label);
    assert.equal(labelled(p, tag, label), f);
    f.value = drawn;
    await pass(15_000);
    assert.equal(open.length, n + 1);
    await answer(n, session("running"));
  }
});

test("a reading that never ends holds the regular one up for a minute only, and its late answer is not shown", async (t) => {
  const { p, open, answer, pass } = await answered(t, page);
  await answer(0, session("running"));
  await pass(15_000);
  assert.equal(open.length, 2);
  await pass(45_000);
  assert.equal(open.length, 2, "one at a time");
  await pass(15_000);
  assert.equal(open.length, 3, "after a minute the page reads anew");
  await answer(2, session("exited"));
  assert.match(p.textContent, /flotte-Session-state-exited/);
  await answer(1, session("running"));
  assert.match(p.textContent, /flotte-Session-state-exited/, "the older answer comes too late");
  await pass(15_000);
  assert.equal(open.length, 4);
});

test("an answer older than an action does not take back what the action changed", async (t) => {
  const { p, open, answer, pass } = await answered(t, page, { "POST /v1/modules/flotte/ops/stopSession": { body: {} } });
  await answer(0, session("running"));
  click(find(p, "data-agent", A1));
  await pass(15_000);
  assert.equal(open.length, 2, "the regular reading is under way");
  click(find(p, "data-do", "stop"));
  await settle(); await settle();
  assert.equal(open.length, 3, "the action reads too");
  await answer(2, session("stopped"));
  await answer(1, session("running"));
  assert.match(p.textContent, /flotte-Session-state-stopped/);
  assert.doesNotMatch(p.textContent, /flotte-Session-state-running/);
});

test("the error of a reading goes with the next one that works, the message of an action stays", async (t) => {
  const failed = { status: 503, body: { error_id: "server.busy", description: "not there", hint: "" } };
  const { p, open, answer, pass } = await answered(t, fleetsPage, {
    "POST /v1/modules/flotte/ops/bindDrone": { status: 409, body: { error_id: "other.refused", description: "no drone today", hint: "" } },
    "POST /v1/modules/flotte/ops/addAgent": { body: {} },
  });
  await answer(0, session("running"));
  await pass(15_000);
  await answer(1, failed);
  assert.match(noted(p), /not there/);
  await pass(15_000);
  await answer(2, session("running"));
  assert.doesNotMatch(noted(p), /not there/, "it works again");
  labelled(p, "input", "flotte-ui-drone-account").value = ACC;
  click(find(p, "data-do", "bind"));
  await settle(); await settle();
  assert.match(noted(p), /no drone today/);
  labelled(p, "input", "flotte-ui-drone-account").value = "";
  await pass(15_000);
  await answer(3, session("running"));
  assert.match(noted(p), /no drone today/, "what an action said stays");
  // the reading after an action fails while another field holds text: the fields are gone, so the page reads on
  labelled(p, "input", "flotte-ui-fleet-name").value = "typed";
  labelled(p, "input", "flotte-ui-agent-name").value = "beta";
  click(find(p, "data-do", "add"));
  await settle(); await settle();
  await answer(4, failed);
  assert.match(noted(p), /not there/);
  await pass(15_000);
  assert.equal(open.length, 6);
  await answer(5, session("running"));
  assert.doesNotMatch(noted(p), /not there/);
});

test("a page that waits with its reading says from when it is once that is a minute ago, and redraws nothing", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval", "Date"], now: new Date(2026, 11, 7, 9, 5).getTime() });
  const failed = { status: 503, body: { error_id: "server.busy", description: "not there", hint: "" } };
  for (const [make, tag, label, value] of [
    [page, "input", "flotte-ui-share-account", ACC], [page, "select", "flotte-ui-share-mode", "write"],
    [fleetsPage, "input", "flotte-ui-agent-name", "beta"], [fleetsPage, null, "remove"],
  ]) {
    const start = new Date();
    const clock = (d) => [d.getHours(), d.getMinutes()].map((n) => String(n).padStart(2, "0")).join(":");
    const open = [];
    const { p } = make({ [OVERVIEW]: () => new Promise((done) => open.push(done)), [`GET /v1/agents/${ACC}/pane`]: { body: { text: "hello", ageSeconds: 3 } } });
    p.t = (k, args) => (args?.at ? `${k} [${args.at}]` : k);
    const answer = async (n, r) => { open[n](r); await settle(); await settle(); };
    const pass = async (ms) => { t.mock.timers.tick(ms); await settle(); await settle(); };
    await settle(); await settle();
    await answer(0, session("running"));
    if (make === page) { click(find(p, "data-agent", A1)); await settle(); await settle(); }
    const line = p.querySelector(".flotte-waits");
    assert.equal(line.getAttribute("role"), "status");
    assert.equal(line.parentNode, p.querySelector(".flotte-note").parentNode, "it stays in sight beside the note");
    let set = 0;
    const replace = line.replaceChildren;
    line.replaceChildren = function (...a) { if (a.length) set++; return replace.apply(this, a); };

    // ordinary running: nothing is said, however long it goes on
    for (let n = 1; n <= 6; n++) { await pass(15_000); await answer(n, session("running")); assert.equal(line.textContent, ""); }
    const read = new Date();
    assert.equal(read - start, 90_000);

    const kept = tag ? labelled(p, tag, label) : null;
    const drawn = kept?.value;
    if (kept) kept.value = value;
    else click(find(p, "data-do", label));
    const all = [...p.children];
    await pass(45_000);
    assert.equal(line.textContent, "", "not a minute yet");
    await pass(15_000);
    assert.equal(line.textContent, `flotte-ui-waits [${clock(read)}]`, label);
    await pass(600_000);
    assert.equal(line.textContent, `flotte-ui-waits [${clock(read)}]`);
    assert.equal(set, 1, "said once, not at every turn");
    assert.equal(open.length, 7, "and nothing is read");
    assert.deepEqual(p.children.map((c, i) => c === all[i]), all.map(() => true), "nothing is drawn anew");
    if (kept) assert.equal(labelled(p, tag, label), kept);
    assert.equal(p.querySelector(".flotte-waits"), line);

    // left overnight in a hidden tab: at once when it is shown again, with the day
    turn("hidden");
    await pass(86_400_000);
    turn("visible"); await settle();
    assert.match(line.textContent, new RegExp(`\\[.*${String(read.getDate()).padStart(2, "0")}.*${clock(read)}\\]`));
    assert.equal(set, 2);

    if (kept) kept.value = drawn;
    else click(find(p, "data-do", "remove-cancel"));
    await pass(15_000);
    await answer(7, session("running"));
    assert.equal(line.textContent, "", "the next reading takes it away");

    // and so does one that fails: the page shows no state then
    const again = tag ? labelled(p, tag, label) : null;
    if (again) again.value = value;
    else click(find(p, "data-do", label));
    await pass(60_000);
    assert.notEqual(line.textContent, "");
    void p.reload();
    await settle();
    await answer(8, failed);
    assert.equal(line.textContent, "");
    assert.match(noted(p), /not there/);
    leave(p);
    await pass(15_000);
  }
});

test("the age of a snapshot goes on with time, without fetching the pane again", async (t) => {
  const { p, api, answer, pass } = await answered(t, page, { [`GET /v1/agents/${ACC}/pane`]: { body: { text: "hello", ageSeconds: 3 } } });
  await answer(0, session("running"));
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  const shown = () => p.querySelector(".flotte-screen-age").textContent;
  assert.match(shown(), /flotte-ui-screen-at: 3 s/);
  await pass(15_000);
  assert.match(shown(), /flotte-ui-screen-at: 18 s/, "while the overview is still being read");
  turn("hidden");
  await pass(3_600_000);
  turn("visible"); await settle(); await settle();
  assert.match(shown(), /flotte-ui-screen-at: 60 min/, "at once when the page is shown again");
  assert.equal(paneCalls(api), 1);
});

test("the token's end is announced 14 days ahead", () => {
  const now = "2026-12-07T10:00:00.000Z";
  assert.equal(tokenEndsSoon("2027-03-01T00:00:00.000Z", now), false);
  assert.equal(tokenEndsSoon("2026-12-20T10:00:00.000Z", now), true);
  assert.equal(tokenEndsSoon("2026-12-01T00:00:00.000Z", now), true, "an ended token too");
  assert.equal(tokenEndsSoon(null, now), false);
});

test("manage fleets: state of account, token and registration per agent, never a code or a token", async () => {
  const info = { active: true, tokens: 1, tokenExpires: "2026-12-15T00:00:00.000Z", redeemedAt: "2026-09-16T08:00:00.000Z", attemptsAfterUse: 2, lastUsed: null };
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ registered: false, accountInfo: info })), canAdmin: true } },
  });
  await settle(); await settle();
  const state = (name) => find(p, "data-state", name);
  assert.match(state("token-expires").textContent, /flotte-ui-token-expires 2026-12-15/);
  assert.match(state("token-warning").getAttribute("class"), /flotte-warning/, "ends within 14 days");
  assert.match(state("redeemed-at").textContent, /2026-09-16T08:00/);
  assert.match(state("attempts").textContent, /flotte-ui-attempts-after-use 2/);
  assert.match(state("attempts").getAttribute("class"), /flotte-warning/, "attempts after use stand out");
  assert.ok(state("not-registered"));
  assert.equal(state("account-disabled"), null);
  const enroll = find(p, "data-command", "enroll").querySelector("code").textContent;
  assert.match(enroll, /^docker exec -it -u <agent-uid> /);
  assert.ok(find(p, "data-command", "enroll-file"));
  assert.match(p.textContent, /flotte-ui-command-enroll-exits/);
  assert.match(p.textContent, /flotte-ui-command-code-note/);
  assert.match(p.textContent, /flotte-ui-command-code-ends-token/, "a new code ends the current token");
  const force = find(p, "data-command", "code-force");
  assert.match(force.textContent, /flotte-ui-command-issue-code-force/);
  assert.match(force.querySelector("code").textContent, /--param force=true$/);
  assert.match(find(p, "data-command", "code").querySelector("code").textContent, /^i3cm op flotte issueCode /);
  assert.doesNotMatch(p.textContent, /curl/, "no line with curl anywhere");
  assert.doesNotMatch(p.textContent, /\/v1\/modules/, "no raw HTTP call");
});

test("manage fleets: without an account the page shows the line that makes it, with i3cm op", async () => {
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ account: null })), canAdmin: true } },
  });
  await settle(); await settle();
  assert.equal(find(p, "data-command", "create").querySelector("code").textContent, `i3cm op flotte createAccount --param agent=${A1}`);
  assert.equal(find(p, "data-command", "code"), null);
  assert.doesNotMatch(p.textContent, /curl/);
});

test("manage fleets: removing asks first, and a refused deletion of the account shows the way out", async () => {
  const asked = [];
  globalThis.confirm = (text) => { asked.push(text); return true; };
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({})), canAdmin: true } },
    "POST /v1/modules/flotte/ops/removeAgent": { status: 409, body: { error_id: "flotte.account_not_deleted", description: "could not be deleted", hint: "raw hint", params: { kernelError: "rights.denied" } } },
  });
  await settle(); await settle();
  click(find(p, "data-do", "remove"));
  await settle(); await settle();
  assert.deepEqual(asked, [], "the choice is asked on the page");
  assert.match(find(p, "data-question", "remove").textContent, /flotte-ui-remove-confirm flotte-ui-remove-confirm-maybe-deleted flotte-ui-remove-confirm-unbound/,
    "without the account's state the page says both, each with its condition");
  assert.ok(!api.calls.some((c) => c.path.endsWith("/removeAgent")), "no call before the answer");
  click(find(p, "data-do", "remove-delete"));
  await settle(); await settle();
  assert.deepEqual(opCalls(api, "removeAgent").map((c) => c.body), [{ agent: A1, account: "delete" }]);
  const note = p.querySelector(".flotte-note");
  assert.match(note.querySelector(".flotte-way-out").textContent, /flotte-ui-delete-account-failed/, "the way out");
  assert.doesNotMatch(note.textContent, /flotte-ui-error-rights-denied/, "not the text of the pane route");
  // the texts say what the question and the way out promise
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) {
    const ftl = fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8");
    for (const key of ["flotte-ui-remove-confirm", "flotte-ui-remove-confirm-deleted", "flotte-ui-remove-confirm-maybe-deleted", "flotte-ui-remove-confirm-unbound", "flotte-ui-delete-account-failed", "flotte-ui-command-code-ends-token", "flotte-ui-command-issue-code-force"]) {
      assert.match(ftl, new RegExp(`^${key} = `, "m"), `${key} in ${lang}.ftl`);
    }
  }
  const en = fs.readFileSync("i3cm/i18n/en.ftl", "utf8");
  assert.match(en, /^flotte-ui-remove-confirm-deleted = .*deleted.*cannot be undone/m);
  assert.match(en, /^flotte-ui-remove-confirm-unbound = .*only unbound and stays active, with its token\.$/m);
  assert.match(fs.readFileSync("i3cm/i18n/de.ftl", "utf8"), /^flotte-ui-remove-confirm-unbound = .*nur entbunden und bleibt mit seinem Token aktiv\.$/m);
  assert.match(en, /^flotte-ui-keep-hint = .* takes it out of there, or is refused\./m);
  assert.match(fs.readFileSync("i3cm/i18n/de.ftl", "utf8"), /^flotte-ui-keep-hint = .* nimmt es dort heraus oder wird abgelehnt\./m);
  assert.match(en, /^flotte-ui-remove-confirm-maybe-deleted = If this module made .*deleted.*cannot be undone/m);
  assert.match(en, /^flotte-ui-command-code-note = .*answer gets lost, the old token has ended/m);
  assert.doesNotMatch(en, /curl/);
});

test("manage fleets: where a removal stands, and who can try a failed one again", async () => {
  const shown = async (extra) => {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ state: "removing", account: null, ...extra })) } });
    await settle(); await settle();
    const row = find(p, "data-agent", A1);
    assert.equal(find(row, "data-do", "remove"), null);
    return row;
  };
  const wipe = { requestedAt: "2026-12-07T09:58:00.000Z", waiting: false, failed: null };
  let row = await shown({ wipe });
  assert.match(find(row, "data-removal", "running").textContent, /flotte-ui-removal-since 2 min/);
  row = await shown({ wipe: { ...wipe, requestedAt: "2026-12-07T09:20:00.000Z", waiting: true } });
  assert.match(find(row, "data-removal", "waiting").textContent, /flotte-ui-removal-since 40 min.*flotte-ui-removal-stuck/);
  row = await shown({ wipe: { ...wipe, failed: { failedAt: "2026-12-07T09:59:00.000Z", attempts: 5, message: "pane host unreachable" } } });
  const box = find(row, "data-removal", "failed");
  assert.match(box.textContent, /flotte-ui-removal-failed pane host unreachable/);
  assert.match(box.textContent, /flotte-ui-removal-retry/);
  assert.equal(box.querySelector("button"), null, "resolved in the kernel's failure list only");
  assert.equal(find(box, "data-notice", "referenced"), null);
  row = await shown({ wipe: { ...wipe, failed: { failedAt: "2026-12-07T09:59:00.000Z", attempts: 5, message: "module refused the report (object.referenced): more" } } });
  assert.match(find(row, "data-notice", "referenced").textContent, /flotte-ui-removal-referenced/);
  assert.equal(find(row, "data-notice", "part-reserved"), null);
  row = await shown({ wipe: { ...wipe, failed: { failedAt: "2026-12-07T09:59:00.000Z", attempts: 5, message: "module refused the report (tasks.part_reserved)" } } });
  assert.match(find(row, "data-notice", "part-reserved").textContent, /flotte-ui-removal-part-reserved/);
  for (const none of [{ wipe: null }, {}]) {
    row = await shown(none);
    assert.match(find(row, "data-removal", "missing").textContent, /flotte-ui-removal-missing/);
  }
});

test("manage fleets: a missing right or any other refusal shows no way out", async () => {
  globalThis.confirm = () => true;
  for (const [op, status, body] of [
    ["removeAgent", 404, { error_id: "rights.denied", description: "no right for this", hint: "Ask for the profile." }],
    ["removeAgent", 409, { error_id: "tenant.busy", description: "too much at once", hint: "" }],
    ["linkAccount", 404, { error_id: "rights.denied", description: "no right for this", hint: "" }],
    ["linkAccount", 422, { error_id: "flotte.bad_account", description: "cannot be the agent's account", hint: "" }],
  ]) {
    // the page offers `link` only to an agent without an account
    const { p } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent(op === "linkAccount" ? { account: null } : {})), canAdmin: true } },
      [`POST /v1/modules/flotte/ops/${op}`]: { status, body },
    });
    await settle(); await settle();
    if (op === "linkAccount") find(p, "data-agent", A1).querySelector("input").value = ACC;
    click(find(p, "data-do", op === "linkAccount" ? "link" : "remove"));
    if (op === "removeAgent") click(find(p, "data-do", "remove-delete"));
    await settle(); await settle();
    const note = p.querySelector(".flotte-note");
    const own = { "rights.denied": "flotte-ui-error-no-right", "flotte.bad_account": "flotte-ui-error-flotte-bad_account" }[body.error_id];
    assert.match(note.textContent, new RegExp(own ?? body.description), `${op} ${body.error_id}: the message`);
    if (own) assert.doesNotMatch(note.textContent, new RegExp(body.description), "no text of the server beside the page's own");
    assert.equal(note.querySelector(".flotte-way-out"), null, `${op} ${body.error_id}: no way out`);
    assert.doesNotMatch(note.textContent, /flotte-ui-delete-account-failed|flotte-ui-error-rights-denied/, `${op} ${body.error_id}`);
  }
});

test("manage fleets: a refusal by another module names its reason and the way out, where an account was to be deleted", async () => {
  const NEW = "00000000-0000-4000-8000-00000000acc2";
  const bound = { error_id: "other.account_bound", description: "still in a team", hint: "Release it there.", params: { accounts: [ACC.toUpperCase()] } };
  const short = { error_id: "cardinality.violated", object: "x", end: "account", reference: "other:Member.account", count: 0, min: 1, max: 1 };
  const integrity = (...violations) => ({ error_id: "integrity.violated", description: "the end state violates integrity rules", hint: "", params: { violations } });
  const note = async (op, answer, status, body, extra = {}) => {
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: "module:flotte", ...extra })) },
      [`POST /v1/modules/flotte/ops/${op}`]: { status, body },
    });
    await settle(); await settle();
    if (op === "linkAccount") find(p, "data-agent", A1).querySelector("input").value = NEW;
    click(find(p, "data-do", op === "linkAccount" ? "link" : "remove"));
    if (answer) click(find(p, "data-do", `${op === "linkAccount" ? "link" : "remove"}-${answer}`));
    await settle(); await settle();
    // the page calls a removal once more after `object.not_found`, and nothing else
    assert.equal(opCalls(api, op).length, op === "removeAgent" && body.error_id === "object.not_found" ? 2 : 1);
    return p.querySelector(".flotte-note");
  };
  for (const op of ["removeAgent", "linkAccount"]) {
    // caught by the module: its own error with the reason
    let n = await note(op, "delete", 409, { error_id: "flotte.account_not_deleted", description: "x", hint: "", params: { kernelError: "other.account_bound" } });
    assert.match(n.querySelector(".flotte-way-out").textContent, /flotte-ui-delete-account-failed flotte-ui-technicalother\.account_bound$/);
    // given at the end of the order: as it is, with the way out beside it
    for (const status of [400, 409, 422]) {
      n = await note(op, "delete", status, bound);
      assert.match(n.querySelector(".flotte-way-out").textContent, /still in a team\. Release it there\. flotte-ui-delete-account-refused flotte-ui-technicalother\.account_bound$/);
    }
    n = await note(op, "delete", 409, integrity(short, short));
    assert.match(n.querySelector(".flotte-way-out").textContent, /integrity rules\. flotte-ui-delete-account-refused flotte-ui-technicalintegrity\.violated, cardinality\.violated$/);
    // about something else: its text, its hint and its reason, and no way out
    for (const [body, ids] of [
      [{ ...bound, params: { hook: "other:check", module: "flotte", op, reason: "busy" } }, "other.account_bound"], [{ ...bound, params: undefined }, "other.account_bound"],
      [{ ...bound, params: { account: NEW } }, "other.account_bound"],
      ...[{ ...short, reference: "flotte:Agent.fleet" }, { ...short, count: 2 }, { error_id: "type.precondition", object: "x" }]
        .map((v) => [{ ...integrity(v), hint: "Release it there." }, `integrity.violated, ${v.error_id}`]),
      [{ ...bound, error_id: "integrity.violated", params: {} }, "integrity.violated"],
      [{ ...bound, params: { violations: [short] } }, "other.account_bound, cardinality.violated"],
    ]) {
      n = await note(op, "delete", 409, body);
      assert.ok(n.textContent.includes(`${body.description}. Release it there. flotte-ui-technical${ids}`), n.textContent);
      assert.equal(n.querySelector("details").querySelector("code").textContent, ids, "the ids stand folded away only");
      assert.equal(n.querySelector(".flotte-way-out"), null, JSON.stringify(body));
    }
    // the account was kept, or the refusal is of another kind
    for (const [answer, status, body] of [
      ["keep", 409, bound], ["delete", 404, { ...bound, error_id: "object.not_found" }], ["delete", 500, bound],
      ["delete", 409, { ...bound, error_id: "tenant.busy" }], ["delete", 409, { ...bound, error_id: "flotte.other" }],
    ]) {
      n = await note(op, answer, status, body);
      assert.match(n.textContent, /still in a team/, `${op} ${answer} ${body.error_id}`);
      assert.equal(n.querySelector(".flotte-way-out"), null, `${op} ${answer} ${body.error_id}`);
    }
  }
  // no account of the agent goes
  const n = await note("linkAccount", null, 409, bound, { account: null, accountOrigin: null });
  assert.equal(n.querySelector(".flotte-way-out"), null);
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) assert.match(fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8"), /^flotte-ui-delete-account-refused = /m);
});

/** Whether `a` stands before `b` in the way-out box of the note, going by the parts of the box. */
function inOrder(note, a, b) {
  const parts = [...note.querySelector(".flotte-way-out").children];
  const at = (x) => parts.findIndex((part) => { for (let n = x; n; n = n.parentNode) if (n === part) return true; return false; });
  assert.ok(at(a) >= 0 && at(b) >= 0, "both stand in the box");
  return at(a) < at(b);
}

test("manage fleets: what points to the account is named, and it can be kept instead", async () => {
  const NEW = "00000000-0000-4000-8000-00000000acc2";
  const [T1, T2] = ["00000000-0000-4000-8000-0000000000c1", "00000000-0000-4000-8000-0000000000c2"];
  const by = (object, more = {}) => ({ object, type: "tasks:Task", field: "assignees", target: ACC, ...more });
  const refused = (params) => ({ status: 409, body: { error_id: "object.referenced", description: "live references", hint: "raw hint", params } });
  const many = (n) => Array.from({ length: n }, (_, i) => by(`00000000-0000-4000-8000-${String(i).padStart(12, "0")}`));
  const ten = many(10).map((b) => b.object);
  for (const op of ["removeAgent", "linkAccount"]) {
    const [name, k, base] = op === "removeAgent" ? ["remove", "account", { agent: A1 }] : ["link", "oldAccount", { agent: A1, account: NEW }];
    for (const [params, listed, notices, keep, rest] of [
      [{ blockers: [by(T1), by(T2, { transaction: "t" })], total: 2, more_hidden: false }, [T1, T2], [], true],
      [{ blockers: [by(T1, { target: null })], total: 1, more_hidden: true }, [T1], ["more-blockers"], true],
      [{ blockers: [], total: 0, more_hidden: true, hidden_settings: true }, [], ["more-blockers", "settings"], true],
      // ten at most are listed, the others counted
      [{ blockers: many(10), total: 10, more_hidden: false }, ten, [], true],
      [{ blockers: many(11), total: 11, more_hidden: true }, ten, ["more-blockers"], true, "1"],
      [{ blockers: many(100), total: 250, more_hidden: false }, ten, [], true, "240"],
      [{ blockers: many(100), total: 1000, total_capped: true, more_hidden: false }, ten, [], true, "990+"],
      // more than it names, though none of these is the account, and nothing it can use
      [{ blockers: [by(T1, { target: T2 })], total: 101, more_hidden: false }, [T1], [], true, "100"],
      [undefined, [], ["more-blockers"], true],
      [{ blockers: ["x", null, { object: 1 }], total: 0 }, [], ["more-blockers"], true],
      // about something else that was to go
      [{ blockers: [by(T1, { target: T2 })], total: 1, more_hidden: false }, [T1], [], false],
    ]) {
      let calls = 0;
      const { p, api } = fleetsPage({
        "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: "module:flotte" })) },
        [`POST /v1/modules/flotte/ops/${op}`]: () => (calls++ === 0 ? refused(params) : { body: { agent: A1, accountKept: ACC, foreignAssignments: [], moreForeignAssignments: false } }),
      });
      p.t = (key, args) => (args?.count ? `${key}=${args.count};` : key);
      await settle(); await settle();
      if (op === "linkAccount") find(p, "data-agent", A1).querySelector("input").value = NEW;
      click(find(p, "data-do", name));
      click(find(p, "data-do", `${name}-delete`));
      await settle(); await settle();
      const note = p.querySelector(".flotte-note");
      assert.match(note.textContent, /flotte-ui-referenced/);
      assert.equal(find(note, "data-notice", "rest")?.textContent ?? null, rest ? `flotte-ui-referenced-rest=${rest};` : null);
      assert.doesNotMatch(note.textContent, /raw hint|delete-account/);
      assert.deepEqual([...note.querySelectorAll("li")].map((x) => x.getAttribute("data-blocker")), listed);
      for (const id of listed) assert.match(find(note, "data-blocker", id).textContent, /\(tasks:Task\.assignees\)/);
      assert.equal(/flotte-ui-referenced-pending/.test(note.textContent), !!params?.blockers?.[1]?.transaction);
      for (const n of ["more-blockers", "settings"]) assert.equal(!!find(note, "data-notice", n), notices.includes(n), n);
      const button = find(note, "data-do", "keep-instead");
      assert.equal(!!button, keep);
      if (keep) for (const n of notices) assert.ok(inOrder(note, find(note, "data-notice", n), button), `${n} comes before the way out`);
      if (!keep) continue;
      assert.equal(button.textContent, `flotte-ui-${name}-keep`);
      // what is in the way first, then the way out; the note stays at the top of the window, so both scroll
      const order = [...find(p, "data-do", "keep-instead").parentNode.parentNode.children];
      const list = order.findIndex((x) => x.querySelector?.("li"));
      assert.equal(list === -1, listed.length === 0);
      if (listed.length) {
        assert.ok(list < order.indexOf(button.parentNode), "the list comes first");
        assert.match(button.parentNode.parentNode.getAttribute("style"), /max-height:70vh;overflow:auto/);
        assert.match(order[list].getAttribute("style"), /max-height:30vh;overflow:auto/);
      }
      click(button);
      await settle(); await settle(); await settle();
      assert.deepEqual(opCalls(api, op).map((c) => c.body), [{ ...base, [k]: "delete" }, { ...base, [k]: "keep" }]);
      assert.ok(find(p.querySelector(".flotte-note"), "data-notice", "account-kept"));
      assert.equal(find(p, "data-do", "keep-instead"), null, "the offer is gone");
    }
  }
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) {
    const ftl = fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8");
    for (const key of ["", "-pending", "-rest", "-more", "-hidden", "-settings", "-keep"]) assert.match(ftl, new RegExp(`^flotte-ui-referenced${key} = `, "m"));
    assert.match(ftl, /^flotte-ui-removal-referenced = /m);
  }
});

test("manage fleets: something points to the agent: nothing is removed, and removing it anyway is a choice of its own", async () => {
  const T1 = "00000000-0000-4000-8000-0000000000c1";
  const blockers = [{ object: T1, type: "tasks:Task", field: "concerns", target: A1 }];
  for (const [params, listed, notices, reason] of [
    [{ agent: A1, blockers, total: 1, more_hidden: false }, [T1], []],
    [{ agent: A1, blockers: [], total: 0, more_hidden: true }, [], ["more-blockers"]],
    // another reason of the kernel, in place of a list
    [{ agent: A1, blockers: [], total: 0, more_hidden: true, kernelError: "room.not_empty" }, [], ["kernel-error"], "room"],
    [{ agent: A1, blockers: [], total: 0, more_hidden: true, kernelError: "object.frozen" }, [], ["kernel-error"], "frozen"],
    [{ agent: A1, blockers: [], total: 0, more_hidden: true, kernelError: "rights.denied" }, [], ["kernel-error"], "rights"],
    [{ agent: A1, blockers: [], total: 0, more_hidden: true, kernelError: "grant.beyond_own" }, [], ["kernel-error"], "rights"],
    [{ agent: A1, blockers: [], total: 0, more_hidden: true, kernelError: "integrity.violated" }, [], ["kernel-error"], "integrity"],
    [{ agent: A1, blockers: [], total: 0, more_hidden: true, kernelError: "some.thing_new" }, [], ["kernel-error"], "other"],
  ]) {
    let calls = 0;
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: "module:flotte" })) },
      "POST /v1/modules/flotte/ops/removeAgent": () => (calls++ === 0
        ? { status: 409, body: { error_id: "flotte.agent_referenced", description: "raw text", hint: "raw hint", params } } : { body: { agent: A1 } }),
    });
    await settle(); await settle();
    click(find(p, "data-do", "remove"));
    click(find(p, "data-do", "remove-keep"));
    await settle(); await settle();
    const note = p.querySelector(".flotte-note");
    assert.match(note.textContent, reason ? /flotte-ui-unchanged/ : /flotte-ui-agent-referenced/);
    assert.doesNotMatch(note.textContent, /raw|flotte-ui-referenced-keep/);
    assert.deepEqual([...note.querySelectorAll("li")].map((x) => x.getAttribute("data-blocker")), listed);
    for (const n of ["more-blockers", "kernel-error"]) assert.equal(!!find(note, "data-notice", n), notices.includes(n), n);
    assert.equal(find(note, "data-notice", "kernel-error")?.textContent, reason && `flotte-ui-reason-${reason}`, "in words");
    assert.equal(note.querySelector("details")?.querySelector("code").textContent, params.kernelError, "the id is folded away");
    assert.equal(opCalls(api, "removeAgent").length, 1, "never by itself");
    // the reason and the list, then the way out that speaks of them, then the id
    const offer = find(note, "data-do", "remove-anyway");
    for (const n of notices) assert.ok(inOrder(note, find(note, "data-notice", n), offer), `${n} comes before the way out`);
    if (listed.length) assert.ok(inOrder(note, note.querySelector("li"), offer), "the list comes before the way out");
    if (reason) assert.ok(inOrder(note, offer, note.querySelector("details")), "the id comes last");
    // a question of its own first, which can be left
    for (const answer of ["cancel", "yes"]) {
      click(find(note, "data-do", "remove-anyway"));
      await settle(); await settle();
      assert.match(find(note, "data-question", "anyway").textContent, /flotte-ui-anyway-question/);
      assert.equal(opCalls(api, "removeAgent").length, 1, "no call before the answer");
      click(find(note, "data-do", `anyway-${answer}`));
      await settle(); await settle(); await settle();
    }
    // the choice about the account stays
    assert.deepEqual(opCalls(api, "removeAgent").map((c) => c.body), [{ agent: A1, account: "keep" }, { agent: A1, account: "keep", probe: false }]);
    assert.equal(find(p, "data-do", "remove-anyway"), null);
  }
});

test("manage fleets: what cannot be checked right now is tried again first", async () => {
  const again = { status: 409, body: { error_id: "flotte.probe_unavailable", description: "raw text", hint: "raw hint", params: { agent: A1, kernelError: "blockers.unavailable" } } };
  const ofAccount = { ...again, body: { ...again.body, params: { ...again.body.params, account: ACC } } };
  for (const [refusal, second, last] of [[again, "remove-anyway", null], [ofAccount, "keep-instead", { agent: A1, account: "keep" }]]) {
    let calls = 0;
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: "module:flotte" })) },
      "POST /v1/modules/flotte/ops/removeAgent": () => (calls++ < 2 ? refusal : { body: { agent: A1 } }),
    });
    await settle(); await settle();
    click(find(p, "data-do", "remove"));
    click(find(p, "data-do", "remove-delete"));
    await settle(); await settle();
    const note = p.querySelector(".flotte-note");
    assert.match(note.textContent, /flotte-ui-untold/);
    assert.doesNotMatch(note.textContent, /raw|referenced/);
    assert.deepEqual([...note.querySelectorAll("button")].map((b) => b.getAttribute("data-do")), ["try-again", second]);
    assert.equal(note.querySelector("details").querySelector("code").textContent, "blockers.unavailable");
    click(find(note, "data-do", "try-again"));
    await settle(); await settle();
    const same = { agent: A1, account: "delete" };
    assert.deepEqual(opCalls(api, "removeAgent").map((c) => c.body), [same, same]);
    click(find(note, "data-do", last ? second : "try-again"));
    await settle(); await settle(); await settle();
    assert.deepEqual(opCalls(api, "removeAgent").map((c) => c.body), [same, same, last ?? same]);
    assert.equal(find(p, "data-do", "try-again"), null);
  }
});

test("manage fleets: unlinking an account asks what becomes of it, and keeps it when something points to it", async () => {
  for (const [origin, choices, text] of [
    ["module:flotte", ["delete", "keep"], "flotte-ui-unlink-question"], [undefined, ["delete", "keep"], "flotte-ui-unlink-question-maybe"],
    ["module:other", ["yes"], "flotte-ui-unlink-question-foreign"], ["tenant", ["yes"], "flotte-ui-unlink-question-foreign"],
  ]) {
    for (const what of choices) {
      let calls = 0;
      const refuse = what === "delete";
      const foreign = origin === "module:other" ? { account: ACC, origin, a2aAgent: null } : null;
      const { p, api } = fleetsPage({
        "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: origin })) },
        "POST /v1/modules/flotte/ops/unlinkAccount": () => (refuse && calls++ === 0
          ? { status: 409, body: { error_id: "flotte.account_referenced", description: "raw text", hint: "", params: { agent: A1, account: ACC, blockers: [], total: 0, more_hidden: true } } }
          : { body: { agent: A1, account: null, foreignAccount: foreign, accountKept: what === "yes" ? null : ACC, foreignAssignments: [], moreForeignAssignments: false } }),
      });
      await settle(); await settle();
      click(find(p, "data-do", "unlink"));
      assert.equal(find(p, "data-question", "unlink").querySelector("p").textContent, text);
      assert.deepEqual(["yes", "delete", "keep"].filter((c) => find(p, "data-do", `unlink-${c}`)), choices);
      assert.equal(opCalls(api, "unlinkAccount").length, 0, "no call before the answer");
      click(find(p, "data-do", `unlink-${what}`));
      await settle(); await settle(); await settle();
      const first = what === "yes" ? { agent: A1 } : { agent: A1, account: what };
      if (refuse) {
        assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-referenced/);
        click(find(p, "data-do", "keep-instead"));
        await settle(); await settle(); await settle();
      }
      assert.deepEqual(opCalls(api, "unlinkAccount").map((c) => c.body), refuse ? [first, { agent: A1, account: "keep" }] : [first]);
      const note = p.querySelector(".flotte-note");
      assert.equal(!!find(note, "data-notice", "account-kept"), what !== "yes");
      assert.equal(/flotte-ui-unlinked-foreign/.test(note.textContent), !!foreign);
    }
  }
  const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ account: null })) } });
  await settle(); await settle();
  assert.equal(find(p, "data-do", "unlink"), null, "nothing to unlink");
});

test("manage fleets: unbinding a drone names what goes on running", async () => {
  const F = "00000000-0000-4000-8000-0000000000f1", E = "00000000-0000-4000-8000-0000000000e1";
  for (const [state, yes, answer, notices] of [
    ["running", true, { fleet: F, sessionsExited: [E], passedOver: [A1] }, ["unbound-running", "unbound-passed"]],
    ["exited", true, { fleet: F, sessionsExited: [], passedOver: [] }, []],
    ["running", false, {}, []],
  ]) {
    const asked = [];
    globalThis.confirm = (text) => { asked.push(text); return yes; };
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession(state)) },
      "POST /v1/modules/flotte/ops/unbindDrone": { body: answer },
    });
    await settle(); await settle();
    click(find(p, "data-do", "unbind"));
    await settle(); await settle(); await settle();
    assert.deepEqual(asked, [state === "running" ? "flotte-ui-unbind-confirm flotte-ui-unbind-confirm-running" : "flotte-ui-unbind-confirm"]);
    assert.deepEqual(opCalls(api, "unbindDrone").map((c) => c.body), yes ? [{ fleet: F }] : []);
    for (const n of ["unbound-running", "unbound-passed"]) assert.equal(!!find(p, "data-notice", n), notices.includes(n), n);
  }
  globalThis.confirm = () => true;
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({}), { drone: null }) },
  });
  await settle(); await settle();
  assert.equal(find(p, "data-do", "unbind"), null, "no drone, no button");
  const { p: q } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({})) },
    "POST /v1/modules/flotte/ops/unbindDrone": { status: 409, body: { error_id: "flotte.agent_removed", description: "raw", hint: "", params: { fleet: F, agent: A1 } } },
  });
  await settle(); await settle();
  click(find(q, "data-do", "unbind"));
  await settle(); await settle();
  assert.match(q.querySelector(".flotte-note").textContent, /flotte-ui-unbind-removing/);
});

test("every text the pages name stands in both languages", async () => {
  const fs = await import("node:fs");
  const keys = (l) => [...fs.readFileSync(`i3cm/i18n/${l}.ftl`, "utf8").matchAll(/^([A-Za-z][\w-]*) = /gm)].map((m) => m[1]);
  const [en, de] = [keys("en"), keys("de")];
  assert.deepEqual([...en].sort(), [...de].sort());
  assert.equal(new Set(en).size, en.length, "no key twice");
  const used = [...fs.readFileSync("i3cm/ui/flotte.ts", "utf8").matchAll(/"(flotte-ui-[\w-]+)"/g)].map((m) => m[1]);
  assert.deepEqual([...new Set(used)].filter((k) => !en.includes(k)), []);
  for (const k of ["-yes", "-delete", "-keep", "-question", "-question-maybe", "-question-foreign"]) assert.ok(en.includes(`flotte-ui-unlink${k}`));
  for (const k of ["reason-room", "reason-frozen", "reason-rights", "reason-integrity", "reason-other", "anyway-yes"]) assert.ok(en.includes(`flotte-ui-${k}`));
});

test("a field for an account takes its id only: a login name calls nothing and says so", async () => {
  const calls = (api, op) => api.calls.filter((c) => c.path === `/v1/modules/flotte/ops/${op}`);
  const manage = () => fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ account: null })), canAdmin: true } },
    "POST /v1/modules/flotte/ops/linkAccount": { body: {} }, "POST /v1/modules/flotte/ops/bindDrone": { body: {} },
  });
  const share = () => page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canShare: true })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "x", ageSeconds: 1 } },
    "POST /v1/modules/flotte/ops/sharePane": { body: {} },
  });
  for (const [make, op, label, button, key] of [
    [manage, "linkAccount", "flotte-ui-agent-account", "link", "account"], [manage, "bindDrone", "flotte-ui-drone-account", "bind", "drone"],
    [share, "sharePane", "flotte-ui-share-account", "share", "to"],
  ]) {
    for (const text of ["", "someone", "drone:fleet-d"]) {
      const { p, api } = make();
      await settle(); await settle();
      if (make === share) { click(find(p, "data-agent", A1)); await settle(); await settle(); }
      find(p, "aria-label", label).value = text;
      click(find(p, "data-do", button));
      await settle(); await settle();
      assert.equal(calls(api, op).length, 0, `${op} with "${text}"`);
      assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-account-id/);
    }
    const { p, api } = make();
    await settle(); await settle();
    if (make === share) { click(find(p, "data-agent", A1)); await settle(); await settle(); }
    find(p, "aria-label", label).value = ` ${ACC.toUpperCase()} `;
    click(find(p, "data-do", button));
    await settle(); await settle();
    assert.equal(calls(api, op)[0].body[key], ACC, "in the form the kernel writes ids");
  }
});

test("manage fleets: a switched-off account, a registered pane, no warning far from the end", async () => {
  const info = { active: false, tokens: 0, tokenExpires: "2027-03-01T00:00:00.000Z", redeemedAt: null, attemptsAfterUse: 0, lastUsed: null };
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ registered: true, accountInfo: info })), canAdmin: true } },
  });
  await settle(); await settle();
  const state = (name) => find(p, "data-state", name);
  assert.match(state("account-disabled").getAttribute("class"), /flotte-warning/);
  assert.equal(state("token-warning"), null);
  assert.doesNotMatch(state("attempts").getAttribute("class"), /flotte-warning/);
  assert.match(state("redeemed-at").textContent, /–/);
  assert.ok(state("registered"));
});

test("manage fleets: an unexpected id gets a hint instead of a line", async () => {
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ id: "not-a-uuid" })), canAdmin: true } },
  });
  await settle(); await settle();
  assert.match(p.textContent, /flotte-ui-command-bad-id/);
  assert.equal(find(p, "data-command", "code"), null);
});

test("the tile marks a pane the agent has not registered", async () => {
  const { p } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ registered: false })) } });
  await settle(); await settle();
  assert.match(find(p, "data-agent", A1).textContent, /flotte-ui-not-registered-short/);
  const { p: q } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ registered: null })) } });
  await settle(); await settle();
  assert.doesNotMatch(find(q, "data-agent", A1).textContent, /flotte-ui-not-registered-short/);
});

test("whoever started the session keeps the right as long as it runs: no button to end it", async () => {
  const OWNER = "00000000-0000-4000-8000-0000000000b1", READER = "00000000-0000-4000-8000-0000000000b2";
  const holders = [{ mode: "owner", account: OWNER }, { mode: "read", account: READER }];
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canShare: true, session: { ...agent({}).session, holders } })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "x", ageSeconds: 1 } },
    "POST /v1/modules/flotte/ops/unsharePane": { body: {} },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(find(p, "data-holder", OWNER).textContent, /flotte-ui-mode-owner/);
  assert.equal(find(find(p, "data-holder", OWNER), "data-do", "unshare"), null);
  click(find(find(p, "data-holder", READER), "data-do", "unshare"));
  await settle(); await settle();
  assert.equal(api.calls.find((c) => c.path === "/v1/modules/flotte/ops/unsharePane").body.to, READER);
});

test("a right the session does not name is listed: the module's own with a button, one given by hand without", async () => {
  const [OWNER, LOST, OLD, HAND, COPY, GIVEN] = ["b1", "b2", "b3", "b4", "b5", "b6"].map((x) => `00000000-0000-4000-8000-0000000000${x}`);
  const holders = [
    { mode: "owner", account: OWNER },
    { mode: "write", account: LOST, recorded: false, byHand: false },
    { mode: "owner", account: OLD, recorded: false, byHand: false },
    { mode: "write", account: HAND, recorded: false, byHand: true },
    { mode: "read", account: COPY, recorded: false, byHand: false, origin: "agentCopy" },
    { mode: "owner", account: GIVEN, recorded: false, byHand: true },
  ];
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canShare: true, session: { ...agent({}).session, holders } })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { text: "x", ageSeconds: 1 } },
    "POST /v1/modules/flotte/ops/unsharePane": { body: {} },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  const row = (a) => find(p, "data-holder", a);
  for (const [a, button] of [[OWNER, false], [LOST, true], [OLD, true], [HAND, false], [COPY, false], [GIVEN, false]]) {
    assert.equal(!!find(row(a), "data-do", "unshare"), button, a);
    assert.equal(/flotte-ui-holder-by-hand/.test(row(a).textContent), a === HAND || a === GIVEN, a);
    assert.equal(/flotte-ui-holder-origin/.test(row(a).textContent), a === COPY, a);
  }
  assert.match(row(OLD).textContent, /flotte-ui-mode-owner-left/);
  assert.match(row(GIVEN).textContent, /flotte-ui-mode-owner-given/, "it is not said to have started a session");
  assert.doesNotMatch(row(GIVEN).textContent, /flotte-ui-mode-owner-left/);
  click(find(row(LOST), "data-do", "unshare"));
  await settle(); await settle();
  assert.equal(api.calls.find((c) => c.path === "/v1/modules/flotte/ops/unsharePane").body.to, LOST);
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) for (const k of ["mode-owner-left", "mode-owner-given", "holder-by-hand", "holder-origin"]) assert.match(fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8"), new RegExp(`^flotte-ui-${k} = `, "m"));
});

test("who may pass the pane on without seeing the screen gets the form; the hint shows only where it helps", async () => {
  for (const [state, canShare, hint] of [["running", false, true], ["stopped", false, false], ["exited", false, false], ["running", true, false]]) {
    const { p } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(withSession(state, { canShare })) } });
    await settle(); await settle();
    click(find(p, "data-agent", A1));
    const text = p.querySelector(".flotte-no-screen").textContent;
    assert.match(text, /^flotte-ui-screen-no-right/);
    assert.equal(/flotte-ui-screen-ask/.test(text), hint, `${state}, ${canShare}`);
    assert.equal(!!find(p, "data-do", "share"), canShare);
  }
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) assert.match(fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8"), /^flotte-ui-screen-ask = /m);
});

test("the texts of a tile stand apart", async () => {
  const { p } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({})) } });
  await settle(); await settle();
  assert.match(find(p, "data-agent", A1).textContent, /^alpha · flotte-Session-state-running · flotte-ui-since 2 min$/);
});

test("manage fleets: an agent being removed is offered no account", async () => {
  for (const [state, offered] of [["active", true], ["removing", false]]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ state, account: null })), canAdmin: true } } });
    await settle(); await settle();
    assert.equal(!!find(p, "data-do", "link"), offered, state);
  }
});

test("a stop refused to an invited agent says who can stop the session", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({})) },
    "POST /v1/modules/flotte/ops/stopSession": { status: 422, body: { error_id: "flotte.invited_agent", description: "raw", hint: "raw hint", params: { reason: "delegated", kernelError: "grant.reserved" } } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  click(find(p, "data-do", "stop"));
  await settle(); await settle();
  const note = p.querySelector(".flotte-note").textContent;
  assert.match(note, /flotte-ui-error-flotte-invited_agent/);
  assert.doesNotMatch(note, /raw/);
});

test("a message stays in sight, is read out, and names the parameter in the page's own words", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({})) },
    "POST /v1/modules/flotte/ops/stopSession": { status: 422, body: { error_id: "flotte.bad_parameters", description: "raw", hint: "raw hint", params: { parameter: "agent" } } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  click(find(p, "data-do", "stop"));
  await settle(); await settle();
  const note = p.querySelector(".flotte-note");
  const top = note.parentNode.getAttribute("style");
  assert.match(top, /position:sticky;top:0/);
  assert.match(top, /box-shadow:0 -16px 0 0 var\(--colorNeutralBackground1,Canvas\)/, "nothing shows through above it");
  assert.equal(note.getAttribute("role"), "status");
  assert.equal(note.getAttribute("aria-live"), "polite");
  assert.match(note.textContent, /flotte-ui-error-flotte-bad_parameters \(agent\)/);
  assert.doesNotMatch(note.textContent, /raw/);
});

test("every error id of the pane routes has its own text", async () => {
  // run.mjs runs the tests from the repository's root
  const en = (await import("node:fs")).readFileSync("i3cm/i18n/en.ftl", "utf8");
  for (const id of ["pane.no_provider", "pane.ambiguous", "pane.token_required", "pane.keys_too_long", "rights.denied",
    "operation.pane_only", "module.upgrade_pending", "module.no_runtime", "flotte.own_pane"]) {
    const { p } = page({
      "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true })) },
      [`GET /v1/agents/${ACC}/pane`]: { status: 409, body: { error_id: id, description: "raw" } },
      "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
    });
    await settle(); await settle();
    click(find(p, "data-agent", A1));
    await settle(); await settle();
    const key = `flotte-ui-error-${id.replace(".", "-")}`;
    assert.match(p.querySelector(".flotte-note").textContent, new RegExp(key), id);
    assert.match(en, new RegExp(`^${key} = `, "m"), `${key} in en.ftl`);
  }
});

test("manage fleets: for an account the module made, the question says only that it is deleted", async () => {
  const asked = [];
  globalThis.confirm = (text) => { asked.push(text); return false; };
  const info = { active: true, tokens: 1, tokenExpires: "2027-03-01T00:00:00.000Z", redeemedAt: null, attemptsAfterUse: 0, lastUsed: null };
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({ accountInfo: info })), canAdmin: true } },
  });
  await settle(); await settle();
  click(find(p, "data-do", "remove"));
  await settle();
  const question = find(p, "data-question", "remove");
  assert.match(question.textContent, /flotte-ui-remove-confirm flotte-ui-remove-confirm-deletedflotte-ui-keep-hint/);
  assert.doesNotMatch(question.textContent, /unbound|maybe/);
  assert.equal(p.quiet(), false, "the regular reading would take the question away");
  click(find(p, "data-do", "remove-cancel"));
  await settle();
  assert.equal(find(p, "data-question", "remove"), null, "the question is gone");
  assert.equal(p.quiet(), true);
  assert.deepEqual(asked, []);
  assert.ok(!api.calls.some((c) => c.path.endsWith("/removeAgent")), "no call without a yes");
});

test("manage fleets: removing can keep the module's account, and says what is left", async () => {
  const ASG = "00000000-0000-4000-8000-0000000000c1";
  const answers = [
    [{ foreignAssignments: [], moreForeignAssignments: false }, null],
    [{ foreignAssignments: [{ assignment: ASG, profile: "tasks:worker" }], moreForeignAssignments: false }, /flotte-ui-foreign-assignments tasks:worker$/],
    [{ foreignAssignments: [], moreForeignAssignments: true }, /flotte-ui-foreign-assignments flotte-ui-foreign-assignments-more$/],
  ];
  for (const [left, told] of answers) {
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: "module:flotte" })) },
      "POST /v1/modules/flotte/ops/removeAgent": { body: { agent: A1, foreignAccount: null, accountKept: ACC, ...left } },
    });
    await settle(); await settle();
    click(find(p, "data-do", "remove"));
    // asked twice, there is one question
    click(find(p, "data-do", "remove"));
    assert.equal(p.querySelectorAll(".flotte-question").length, 1);
    click(find(p, "data-do", "remove-keep"));
    await settle(); await settle(); await settle();
    assert.deepEqual(opCalls(api, "removeAgent").map((c) => c.body), [{ agent: A1, account: "keep" }]);
    const note = p.querySelector(".flotte-note");
    assert.match(find(note, "data-notice", "account-kept").textContent, new RegExp(`flotte-ui-account-kept ${ACC}`));
    const assignments = find(note, "data-notice", "foreign-assignments");
    if (told) assert.match(assignments.textContent, told);
    else assert.equal(assignments, null);
  }
  const fs = await import("node:fs");
  for (const lang of ["en", "de"]) {
    const ftl = fs.readFileSync(`i3cm/i18n/${lang}.ftl`, "utf8");
    for (const key of ["remove-delete", "remove-keep", "link-delete", "link-keep", "cancel", "keep-hint", "link-another", "link-question", "link-question-maybe", "link-question-foreign", "link-question-running", "link-question-running-own", "link-yes", "account-id", "account-kept", "foreign-assignments", "foreign-assignments-more"]) {
      assert.match(ftl, new RegExp(`^flotte-ui-${key} = `, "m"), `${key} in ${lang}.ftl`);
    }
  }
});

test("manage fleets: linking another account always asks, and says what becomes of the earlier one", async () => {
  const NEW = "00000000-0000-4000-8000-00000000acc2";
  const link = async (extra, answer) => {
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent(extra)) },
      "POST /v1/modules/flotte/ops/linkAccount": { body: { agent: A1, account: NEW, replaced: ACC, accountKept: answer === "keep" ? ACC : null } },
    });
    await settle(); await settle();
    find(p, "data-agent", A1).querySelector("input").value = NEW;
    click(find(p, "data-do", "link"));
    await settle(); await settle();
    const asked = find(p, "data-question", "link");
    const question = asked?.textContent ?? null;
    const labelled = asked ? find(asked, "id", asked.getAttribute("aria-labelledby"))?.textContent : null;
    if (question) {
      assert.equal(opCalls(api, "linkAccount").length, 0, "no call before the answer");
      click(find(p, "data-do", `link-${answer}`));
      await settle(); await settle();
    }
    const kept = find(p.querySelector(".flotte-note"), "data-notice", "account-kept");
    return { question, labelled, bodies: opCalls(api, "linkAccount").map((c) => c.body), kept };
  };
  const own = { accountOrigin: "module:flotte" };
  let r = await link(own, "keep");
  assert.match(r.question, /^flotte-ui-link-question flotte-ui-link-question-running-ownflotte-ui-keep-hint/);
  assert.equal(r.labelled, "flotte-ui-link-question flotte-ui-link-question-running-own", "the group is named by its paragraph");
  assert.deepEqual(r.bodies, [{ agent: A1, account: NEW, oldAccount: "keep" }]);
  assert.ok(r.kept);
  r = await link(own, "delete");
  assert.deepEqual(r.bodies, [{ agent: A1, account: NEW, oldAccount: "delete" }]);
  assert.equal(r.kept, null);
  r = await link(own, "cancel");
  assert.deepEqual(r.bodies, []);
  // the page cannot tell whose the account is
  r = await link({}, "keep");
  assert.match(r.question, /^flotte-ui-link-question-maybe/);
  assert.match(r.question, /flotte-ui-link-question-running(?!-own)/);
  // one the module did not make stays active: no choice, but a question
  for (const accountOrigin of ["tenant", "module:other"]) {
    r = await link({ accountOrigin }, "yes");
    assert.match(r.question, /^flotte-ui-link-question-foreign flotte-ui-link-question-running/);
    assert.doesNotMatch(r.question, /keep|delete/);
    assert.deepEqual(r.bodies, [{ agent: A1, account: NEW }]);
    r = await link({ accountOrigin }, "cancel");
    assert.deepEqual(r.bodies, []);
  }
  for (const state of ["stopped", "exited"]) {
    for (const accountOrigin of ["tenant", "module:flotte"]) {
      r = await link({ accountOrigin, session: { ...agent().session, state } }, "cancel");
      assert.doesNotMatch(r.question, /running/);
    }
  }
  // no account yet: nothing to ask
  r = await link({ account: null }, "yes");
  assert.equal(r.question, null);
  assert.deepEqual(r.bodies, [{ agent: A1, account: NEW }]);
});

test("manage fleets: an empty account is told by the page, without a call or a question", async () => {
  for (const extra of [{ account: null }, { accountOrigin: "module:flotte" }, { accountOrigin: "tenant" }]) {
    const { p, api } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent(extra)) } });
    await settle(); await settle();
    find(p, "data-agent", A1).querySelector("input").value = "  ";
    click(find(p, "data-do", "link"));
    await settle(); await settle();
    assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-account-id/);
    assert.equal(find(p, "data-question", "link"), null);
    assert.equal(opCalls(api, "linkAccount").length, 0);
  }
});

// ---------------------------------------------------------------------------------------------
// Delivering a code, the state of the enrolment, and the answers of the module

const subtle = globalThis.crypto.subtle;
const CURVE = { name: "ECDH", namedCurve: "P-256" };
const b64 = (bytes) => Buffer.from(bytes).toString("base64");
const unb64 = (text) => new Uint8Array(Buffer.from(text, "base64"));

/** A fleet's key pair as the drone holds it: the public key as Base64 of its raw form. */
async function fleetKey() {
  const pair = await subtle.generateKey(CURVE, true, ["deriveBits"]);
  return { privateKey: pair.privateKey, sealKey: b64(new Uint8Array(await subtle.exportKey("raw", pair.publicKey))) };
}

/** Opens a sealed code the way the drone does. */
async function openSealed(privateKey, sealed, agentId) {
  const bytes = unb64(sealed);
  const eph = await subtle.importKey("raw", bytes.slice(0, 65), CURVE, false, []);
  const shared = await subtle.deriveBits({ name: "ECDH", public: eph }, privateKey, 256);
  const hkdf = await subtle.importKey("raw", shared, "HKDF", false, ["deriveKey"]);
  const key = await subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt: new Uint8Array(0), info: new TextEncoder().encode("i3cm-flotte seal v1") },
    hkdf, { name: "AES-GCM", length: 256 }, false, ["decrypt"]);
  const plain = await subtle.decrypt({ name: "AES-GCM", iv: bytes.slice(65, 77), additionalData: new TextEncoder().encode(agentId) }, key, bytes.slice(77));
  return new TextDecoder().decode(plain);
}

const until = async (cond, what) => {
  for (let i = 0; i < 400; i++) {
    if (cond()) return;
    await wait(5);
  }
  assert.fail(`timed out: ${what}`);
};

const fleetWith = (a, fleet = {}) => ({
  fleets: [{ id: "00000000-0000-4000-8000-0000000000f1", name: "alpha", state: "running", maxAgents: 4, profiles: ["shell"], drone: "00000000-0000-4000-8000-0000000000d1", sealKey: "", droneVersion: "0.4.0", agents: [a], ...fleet }],
  canAdmin: true, now: "2026-12-07T10:00:00.000Z",
});

const withSession = (state, extra = {}) => agent({ session: { ...agent({}).session, state }, ...extra });

/** Imports a P-256 private key from its scalar in hex and its uncompressed public point. */
async function privateKeyOf(hex, point) {
  const url = (bytes) => Buffer.from(bytes).toString("base64url");
  const jwk = { kty: "EC", crv: "P-256", d: url(Buffer.from(hex, "hex")), x: url(point.slice(1, 33)), y: url(point.slice(33, 65)) };
  return subtle.importKey("jwk", jwk, CURVE, false, ["deriveBits"]);
}

test("sealing: the shared vector opens, and with its one-time key and nonce the page gives it exactly", async () => {
  // run.mjs runs the tests from the repository's root
  const v = JSON.parse((await import("node:fs")).readFileSync("tests/vectors/seal.json", "utf8"));
  const recipient = await privateKeyOf(v.recipientPrivateKey, unb64(v.sealKey));
  assert.equal(await openSealed(recipient, v.sealed, v.agent), v.code, "the vector opens with WebCrypto");
  assert.equal(await openSealed(recipient, await seal(v.sealKey, v.agent, v.code), v.agent), v.code,
    "the page's sealing opens with the vector's key");
  // the page's one-time key pair and nonce, replaced by the vector's for one call
  const point = unb64(v.sealed).slice(0, 65);
  const pair = {
    privateKey: await privateKeyOf(v.ephemeralPrivateKey, point),
    publicKey: await subtle.importKey("raw", point, CURVE, true, []),
  };
  const nonce = unb64(v.nonce);
  const { crypto } = globalThis;
  const generateKey = Object.getOwnPropertyDescriptor(subtle, "generateKey");
  const getRandomValues = Object.getOwnPropertyDescriptor(crypto, "getRandomValues");
  Object.defineProperty(subtle, "generateKey", { configurable: true, writable: true, value: async () => pair });
  Object.defineProperty(crypto, "getRandomValues", {
    configurable: true, writable: true,
    value: (array) => { assert.equal(array.length, 12); array.set(nonce); return array; },
  });
  let sealed;
  try {
    sealed = await seal(v.sealKey, v.agent, v.code);
  } finally {
    if (generateKey) Object.defineProperty(subtle, "generateKey", generateKey); else delete subtle.generateKey;
    if (getRandomValues) Object.defineProperty(crypto, "getRandomValues", getRandomValues); else delete crypto.getRandomValues;
  }
  assert.equal(sealed, v.sealed);
});

test("sealing: Base64 of one-time key, nonce, ciphertext and tag, opened with the fleet's key and the agent's id", async () => {
  const k = await fleetKey();
  const code = "redeem-code-0123456789";
  const sealed = await seal(k.sealKey, A1, code);
  assert.match(sealed, /^[A-Za-z0-9+/]+={0,2}$/, "standard Base64");
  assert.equal(sealed.length % 4, 0, "padded");
  const bytes = unb64(sealed);
  assert.equal(bytes.length, 65 + 12 + code.length + 16);
  assert.equal(bytes[0], 4, "uncompressed point");
  assert.equal(await openSealed(k.privateKey, sealed, A1), code);
  await assert.rejects(openSealed(k.privateKey, sealed, "00000000-0000-4000-8000-0000000000a2"), "bound to the agent's id");
  assert.notEqual(await seal(k.sealKey, A1, code), sealed, "a new one-time key and nonce each time");
  // the longest code that fits stays within 512 characters; one byte more is refused before sending
  assert.ok((await seal(k.sealKey, A1, "x".repeat(MAX_CODE_BYTES))).length <= MAX_SEALED);
  await assert.rejects(seal(k.sealKey, A1, "x".repeat(MAX_CODE_BYTES + 1)), (e) => e instanceof SealError && e.reason === "too_long");
  await assert.rejects(seal(k.sealKey, A1, ""), (e) => e instanceof SealError && e.reason === "empty");
  await assert.rejects(seal("not base64!", A1, code), (e) => e instanceof SealError && e.reason === "key");
  await assert.rejects(seal(b64(new Uint8Array(33)), A1, code), (e) => e instanceof SealError && e.reason === "key");
});

test("manage fleets: Deliver only while the session is stopped or exited and the fleet runs with a key", async () => {
  const k = await fleetKey();
  for (const state of ["stopped", "exited", "running", "starting", "trust_prompt", "auth_prompt"]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession(state), { sealKey: k.sealKey }) } });
    await settle(); await settle();
    const offered = state === "stopped" || state === "exited";
    assert.equal(!!find(p, "data-do", "deliver"), offered, `Deliver for ${state}`);
    if (!offered) assert.ok(find(p, "data-deliver-why", "flotte-ui-deliver-stop-first"), `the reason for ${state}`);
  }
  for (const [fleet, extra] of [[{ sealKey: "" }, {}], [{ sealKey: k.sealKey, state: "stopped" }, {}], [{ sealKey: k.sealKey }, { account: null }]]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession("stopped", extra), fleet) } });
    await settle(); await settle();
    assert.equal(find(p, "data-do", "deliver"), null, JSON.stringify({ fleet, extra }));
  }
});

test("manage fleets: a pasted code is sealed in the page, the field emptied, and only the sealed code sent", async () => {
  const k = await fleetKey();
  const code = "the-code-from-the-sponsor";
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession("stopped"), { sealKey: k.sealKey }) },
    "POST /v1/modules/flotte/ops/deliverCode": { body: { agent: A1, enroll: "delivered" } },
  });
  await settle(); await settle();
  const input = find(p, "data-delivery", A1).querySelector("input");
  assert.equal(input.getAttribute("type"), "password", "the code is not echoed");
  input.value = `  ${code}\n`;
  click(find(p, "data-do", "deliver"));
  assert.equal(input.value, "", "emptied at once");
  const sent = () => api.calls.find((c) => c.path === "/v1/modules/flotte/ops/deliverCode");
  await until(sent, "deliverCode");
  const call = sent();
  assert.deepEqual(Object.keys(call.body).sort(), ["agent", "sealed"]);
  assert.equal(call.body.agent, A1);
  assert.ok(call.headers["Idempotency-Key"]);
  assert.ok(call.body.sealed.length <= MAX_SEALED);
  assert.equal(await openSealed(k.privateKey, call.body.sealed, A1), code, "trimmed and sealed for the fleet's key");
  assert.ok(!api.calls.some((c) => JSON.stringify(c.body ?? {}).includes(code)), "the code never leaves in the clear");
});

test("manage fleets: a code that does not fit is refused before sending", async () => {
  const k = await fleetKey();
  const { p, api } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession("exited"), { sealKey: k.sealKey }) } });
  await settle(); await settle();
  find(p, "data-delivery", A1).querySelector("input").value = "x".repeat(MAX_CODE_BYTES + 1);
  click(find(p, "data-do", "deliver"));
  await until(() => /flotte-ui-seal-error-too-long/.test(p.querySelector(".flotte-note").textContent), "the refusal");
  assert.ok(!api.calls.some((c) => c.path.endsWith("/deliverCode")));
});

test("manage fleets: Deliver again with a kept code after host_down, without a code", async () => {
  const k = await fleetKey();
  const failed = (enrollError, codeWaiting) => withSession("stopped", { enroll: "failed", enrollError, codeWaiting });
  for (const [a, again] of [
    [failed("host_down", true), true], [failed("not_writable", true), true], [failed("rate_limited", true), true], [failed("rejected", true), true], [failed("not_delivered", true), true],
    [failed("host_down", false), false], [failed("code_expired", false), false], [failed("drone_timeout", false), false], [failed("outcome_unknown", false), false],
    [withSession("stopped", { enroll: "delivered", codeWaiting: true }), false],
  ]) {
    assert.equal(canDeliverAgain(a), again, `${a.enroll} ${a.enrollError} ${a.codeWaiting}`);
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(a, { sealKey: k.sealKey }) } });
    await settle(); await settle();
    assert.equal(!!find(p, "data-do", "deliver-again"), again, `${a.enrollError} ${a.codeWaiting}`);
  }
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(failed("host_down", true), { sealKey: k.sealKey }) },
    "POST /v1/modules/flotte/ops/deliverCode": { body: { agent: A1, enroll: "delivered" } },
  });
  await settle(); await settle();
  const state = find(p, "data-state", "enroll");
  assert.match(state.textContent, /flotte-ui-enroll-failed flotte-ui-enroll-error-host_down/);
  assert.ok(find(p, "data-state", "code-waiting"));
  click(find(p, "data-do", "deliver-again"));
  await settle(); await settle();
  const call = api.calls.find((c) => c.path === "/v1/modules/flotte/ops/deliverCode");
  assert.deepEqual(call.body, { agent: A1 }, "without sealed");
});

test("manage fleets: the field for an account to link has a visible label", async () => {
  for (const account of [null, ACC]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ account })) } });
    await settle(); await settle();
    const label = find(p, "data-agent", A1).querySelector("label");
    assert.match(label.textContent, /flotte-ui-agent-account/, String(account));
    assert.ok(label.querySelector("input"), "the field belongs to it");
    if (account) assert.ok(find(p, "data-agent", A1).textContent.includes(`${ACC} flotte-ui-agent-account`), "apart from the id");
  }
});

test("manage fleets: an agent being removed names the account that is left, and says when it is off", async () => {
  for (const [account, accountActive, named, off] of [[ACC, false, true, true], [ACC, true, true, false], [null, null, false, false]]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ state: "removing", account, accountActive })) } });
    await settle(); await settle();
    const row = find(p, "data-agent", A1);
    assert.equal(row.textContent.includes(ACC), named, String(account));
    assert.equal(/flotte-ui-account-disabled/.test(row.textContent), off, String(accountActive));
    assert.equal(find(p, "data-do", "link"), null);
  }
});

test("an agent or a fleet with a type of another module says so, and offers nothing that would be refused", async () => {
  const marked = agent({ account: ACC, foreignTypes: ["aaa:Twin", "zzz:Twin"], canStart: false, canStop: false });
  for (const [a, extra, at] of [[marked, {}, "agent"], [agent({ account: ACC }), { foreignTypes: ["aaa:Twin"] }, "fleet"], [agent({ account: ACC }), {}, null]]) {
    const body = fleetWith(a, extra);
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body } });
    await settle(); await settle();
    const row = find(p, "data-agent", A1);
    const note = find(p, "data-notice", "foreign-types");
    assert.equal(!!note, at !== null);
    assert.equal(!!find(row, "data-notice", "foreign-types"), at === "agent");
    if (note) assert.match(note.textContent, /flotte-ui-foreign-types/);
    for (const name of ["remove", "link", "deliver"]) if (at === "agent") assert.equal(find(row, "data-do", name), null, name);
    assert.equal(!!find(row, "data-do", "remove"), at !== "agent");
  }
});

test("manage fleets: the state of the account and the enrolment per agent", async () => {
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({
      accountOrigin: "module:flotte", assigned: false, accountActive: false, sponsorChanged: true, wakerStale: true,
      enroll: "failed", enrollError: "stale_key", codeWaiting: false,
    })) },
  });
  await settle(); await settle();
  const state = (name) => find(p, "data-state", name);
  for (const name of ["assignment-ended", "account-disabled", "sponsor-changed", "waker-stale", "enroll"]) {
    assert.match(state(name).getAttribute("class"), /flotte-warning/, name);
  }
  assert.match(state("assignment-ended").textContent, /flotte-ui-assignment-ended/);
  assert.match(state("enroll").textContent, /flotte-ui-enroll-error-stale_key/);
  assert.equal(state("code-waiting"), null);
  assert.equal(state("account-kind"), null, "no sentence for an account of this module");
  assert.ok(find(p, "data-command", "code"), "issueCode stays for an account of this module");
  // an unknown error is shown with its id
  const { p: q } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ enroll: "failed", enrollError: "odd_case" })) } });
  await settle(); await settle();
  assert.match(find(q, "data-state", "enroll").textContent, /flotte-ui-enroll-error-other \(odd_case\)/);
  // nothing for an assignment that holds and an account that is on
  const { p: r } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ assigned: true, accountActive: true, sponsorChanged: false, wakerStale: false, enroll: "none" })) } });
  await settle(); await settle();
  for (const name of ["assignment-ended", "account-disabled", "sponsor-changed", "waker-stale", "enroll"]) assert.equal(find(r, "data-state", name), null, name);
});

test("manage fleets: an account of a tenant administrator or of another module gets its sentence and no issueCode line", async () => {
  for (const [origin, key] of [[null, "flotte-ui-account-kind-admin"], ["", "flotte-ui-account-kind-admin"], ["tenant", "flotte-ui-account-kind-admin"], ["module:other", "flotte-ui-account-kind-module"]]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: origin, accountInfo: null })) } });
    await settle(); await settle();
    assert.match(find(p, "data-state", "account-kind").textContent, new RegExp(key), String(origin));
    if (origin === "module:other") assert.match(find(p, "data-state", "account-kind").textContent, /module:other/);
    assert.equal(find(p, "data-command", "code"), null, `no issueCode for ${origin}`);
    assert.equal(find(p, "data-command", "code-force"), null);
    assert.doesNotMatch(p.textContent, /issueCode --param/);
  }
});

test("manage fleets: removing an agent whose account another module made says to remove it there too", async () => {
  const asked = [];
  globalThis.confirm = (text) => { asked.push(text); return true; };
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ accountOrigin: "module:other" })) },
    "POST /v1/modules/flotte/ops/removeAgent": { body: { agent: A1, foreignAccount: { account: ACC, origin: "module:other", a2aAgent: null } } },
  });
  await settle(); await settle();
  click(find(p, "data-do", "remove"));
  await settle(); await settle(); await settle();
  assert.deepEqual(asked, ["flotte-ui-remove-confirm flotte-ui-remove-confirm-unbound"], "an account of another module is only unbound");
  const notice = find(p.querySelector(".flotte-note"), "data-notice", "foreign-account");
  assert.ok(notice, "the notice");
  assert.match(notice.textContent, /flotte-ui-foreign-account/);
  assert.match(notice.textContent, new RegExp(ACC));
  assert.doesNotMatch(p.textContent, /i3cm op a2a/, "no line for another module");
  // without a foreign account, no notice
  const { p: q } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({})) },
    "POST /v1/modules/flotte/ops/removeAgent": { body: { agent: A1, foreignAccount: null } },
  });
  await settle(); await settle();
  click(find(q, "data-do", "remove"));
  click(find(q, "data-do", "remove-delete"));
  await settle(); await settle(); await settle();
  assert.equal(find(q.querySelector(".flotte-note"), "data-notice", "foreign-account"), null);
});

test("manage fleets: binding a drone tells how many wakers point to another drone", async () => {
  for (const [stale, shown] of [[[A1, "00000000-0000-4000-8000-0000000000a2"], true], [[], false]]) {
    const { p } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({})) },
      "POST /v1/modules/flotte/ops/bindDrone": { body: { fleet: "00000000-0000-4000-8000-0000000000f1", staleWakers: stale } },
    });
    await settle(); await settle();
    find(p, "aria-label", "flotte-ui-drone-account").value = "00000000-0000-4000-8000-0000000000d2";
    click(find(p, "data-do", "bind"));
    await settle(); await settle(); await settle();
    const notice = find(p.querySelector(".flotte-note"), "data-notice", "stale-wakers");
    assert.equal(!!notice, shown);
    if (shown) assert.match(notice.textContent, /flotte-ui-stale-wakers 2/);
  }
});

const BAD_ACCOUNT = ["account", "notA2aAccount", "notSponsorRequest", "notSponsor", "profileGrants", "foreignRoom", "admin", "guardian", "reserved", "delegated"];

test("manage fleets: the refusals of linkAccount are told per reason", async () => {
  const fs = await import("node:fs");
  const ftl = Object.fromEntries(["en", "de"].map((l) => [l, fs.readFileSync(`i3cm/i18n/${l}.ftl`, "utf8")]));
  const cases = [
    ...BAD_ACCOUNT.map((reason) => [{ error_id: "flotte.bad_account", description: "raw", params: { reason } }, `flotte-ui-error-flotte-bad_account-${reason}`]),
    [{ error_id: "flotte.bad_account", description: "raw", params: { reason: "somethingNew" } }, "flotte-ui-error-flotte-bad_account flotte-ui-technicalsomethingNew"],
    [{ error_id: "flotte.bad_parameters", description: "raw", params: { reason: "memberTaken" } }, "flotte-ui-error-flotte-bad_parameters-memberTaken"],
  ];
  for (const [body, key] of cases) {
    const { p } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent({ account: null })) },
      "POST /v1/modules/flotte/ops/linkAccount": { status: 422, body },
    });
    await settle(); await settle();
    find(p, "data-agent", A1).querySelector("input").value = ACC;
    click(find(p, "data-do", "link"));
    await settle(); await settle();
    const note = p.querySelector(".flotte-note");
    assert.match(note.textContent, new RegExp(key), key);
    assert.equal(note.querySelector(".flotte-way-out"), null);
  }
  const keys = [
    ...BAD_ACCOUNT.map((r) => `flotte-ui-error-flotte-bad_account-${r}`), "flotte-ui-error-flotte-bad_account",
    "flotte-ui-error-flotte-bad_parameters", "flotte-ui-error-flotte-bad_parameters-memberTaken",
    ...["session_busy", "no_account", "fleet_not_running", "enroll_pending", "no_code", "bad_starter", "foreign_account", "invited_agent"].map((id) => `flotte-ui-error-flotte-${id}`),
    ...["stale_key", "code_expired", "host_down", "wrong_account", "not_writable", "token_lost", "rate_limited", "rejected", "drone_timeout", "not_joined", "outcome_unknown", "not_delivered"].map((id) => `flotte-ui-enroll-error-${id}`),
    "flotte-ui-foreign-account", "flotte-ui-stale-wakers", "flotte-ui-account-kind-admin", "flotte-ui-account-kind-module",
    "flotte-ui-seal-error-empty", "flotte-ui-seal-error-too-long", "flotte-ui-seal-error-key",
  ];
  for (const lang of ["en", "de"]) for (const key of keys) assert.match(ftl[lang], new RegExp(`^${key} = `, "m"), `${key} in ${lang}.ftl`);
  assert.match(ftl.en, /^flotte-ui-possibly-not-typed = Possibly not typed$/m);
  assert.match(ftl.de, /^flotte-ui-possibly-not-typed = Möglicherweise nicht getippt$/m);
  // the general text, which also a start shows, does not speak of typing
  assert.match(ftl.en, /^flotte-Job-error-not_delivered = The drone did not get the job$/m);
  assert.match(ftl.de, /^flotte-Job-error-not_delivered = Der Auftrag kam nicht bei der Drohne an$/m);
  // both languages carry the same keys
  const keySet = (text) => [...text.matchAll(/^([A-Za-z0-9_-]+) = /gm)].map((m) => m[1]).sort();
  assert.deepEqual(keySet(ftl.de), keySet(ftl.en));
  assert.equal(new Set(keySet(ftl.en)).size, keySet(ftl.en).length, "no key twice");
});

test("errors of deliverCode and startSession are told in the page's words", async () => {
  const k = await fleetKey();
  for (const id of ["flotte.session_busy", "flotte.no_account", "flotte.fleet_not_running", "flotte.enroll_pending", "flotte.no_code"]) {
    const { p } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession("stopped", { enroll: "failed", enrollError: "host_down", codeWaiting: true }), { sealKey: k.sealKey }) },
      "POST /v1/modules/flotte/ops/deliverCode": { status: 409, body: { error_id: id, description: "raw" } },
    });
    await settle(); await settle();
    click(find(p, "data-do", "deliver-again"));
    await settle(); await settle();
    assert.match(p.querySelector(".flotte-note").textContent, new RegExp(`flotte-ui-error-${id.replace(".", "-")}`), id);
  }
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(withSession("stopped")) },
    "POST /v1/modules/flotte/ops/startSession": { status: 422, body: { error_id: "flotte.bad_starter", description: "raw", params: { reason: "moduleAgent" } } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  click(find(p, "data-do", "start"));
  await settle(); await settle();
  assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-error-flotte-bad_starter/);
});

test("manage fleets: no command line with an id that is not one", async () => {
  for (const extra of [{ account: "x; rm -rf ~", accountOrigin: "tenant" }, { account: "$(id)", accountOrigin: "module:flotte" }, { id: "not-a-uuid", accountOrigin: "module:other" }]) {
    const { p } = fleetsPage({ "POST /v1/modules/flotte/ops/overview": { body: fleetWith(agent(extra)) } });
    await settle(); await settle();
    assert.match(p.textContent, /flotte-ui-command-bad-id/, JSON.stringify(extra));
    for (const name of ["create", "code", "code-force", "enroll", "enroll-file"]) assert.equal(find(p, "data-command", name), null, `${name} for ${JSON.stringify(extra)}`);
    assert.doesNotMatch(p.textContent, /i3cm op|docker exec/);
  }
});

test("manage fleets: a resting schedule and a tasks module that is too old are warned of", async () => {
  const health = { schedules: [
    { op: "syncTasks", id: "00000000-0000-4000-8000-0000000000g2", state: "resting", failures: 3 },
    { op: "tick", id: "00000000-0000-4000-8000-0000000000g1", state: "active", failures: 0 },
  ], tasksOutdated: true };
  const { p } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({})), canAdmin: true, health } },
  });
  await settle(); await settle();
  assert.match(find(p, "data-health", "resting-syncTasks").getAttribute("class"), /flotte-warning/);
  assert.equal(find(p, "data-health", "resting-tick"), null);
  assert.ok(find(p, "data-health", "tasks-outdated"));
  const { p: q } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent({})), canAdmin: true, health: null } },
  });
  await settle(); await settle();
  assert.equal(find(q, "data-health", "tasks-outdated"), null);
});

test("a fleet says which objects a schedule cannot write, after five minutes, and that it is behind", async () => {
  const session = "00000000-0000-4000-8000-0000000000e1";
  const slot = (since, more = 0) => ({ items: [{ object: session, error: "some.hook", since }], more });
  const told = async (make, scheduleErrors, scheduleOverdue) => {
    const body = { ...overview(agent({})), canAdmin: true };
    Object.assign(body.fleets[0], { scheduleErrors, scheduleOverdue });
    const { p } = make({ "POST /v1/modules/flotte/ops/overview": { body } });
    await settle(); await settle();
    return p;
  };
  for (const make of [page, fleetsPage]) {
    const p = await told(make, { tick: slot("2026-12-07T09:55:00.000Z", 3), syncTasks: slot("2026-12-07T09:55:01.000Z", 3) }, true);
    assert.match(find(p, "data-schedule", `tick-${session}`).getAttribute("class"), /flotte-warning/);
    assert.ok(find(p, "data-schedule", "tick-more"));
    assert.ok(find(p, "data-schedule", "overdue"));
    assert.equal(find(p, "data-schedule", `syncTasks-${session}`), null, "too young");
    assert.equal(find(p, "data-schedule", "syncTasks-more"), null);
    const q = await told(make, null, false);
    assert.equal(find(q, "data-schedule", "overdue"), null);
    assert.equal(find(q, "data-schedule", `tick-${session}`), null);
  }
});

test("the hint at the pane says where input stays", async () => {
  const en = (await import("node:fs")).readFileSync("i3cm/i18n/en.ftl", "utf8");
  assert.match(en, /^flotte-ui-input-warning = Do not type secrets: input is kept in earlier versions of the session\.$/m);
  const de = (await import("node:fs")).readFileSync("i3cm/i18n/de.ftl", "utf8");
  assert.match(de, /^flotte-ui-input-warning = Keine Geheimnisse tippen: Eingaben bleiben in früheren Versionen der Sitzung\.$/m);
  for (const key of ["flotte-ui-current-job", "flotte-ui-task", "flotte-ui-schedule-resting", "flotte-ui-tasks-outdated", "flotte-ui-schedule-error", "flotte-ui-schedule-more", "flotte-ui-schedule-overdue", "flotte-ui-input-length", "flotte-ScreenJob-name"]) {
    assert.match(en, new RegExp(`^${key} = `, "m"), key);
  }
});

const opCalls = (api, op) => api.calls.filter((c) => c.path === `/v1/modules/flotte/ops/${op}`);
const held = (error_id = "lock.held", status = 409) => ({ status, body: { error_id, description: "raw" } });

test("an operation that meets a held object is repeated with the same key, three times, a second apart", async () => {
  for (const id of ["lock.held", "order.retry", "version.changed"]) {
    let left = 3;
    const at = [];
    const { p, api } = page({
      "POST /v1/modules/flotte/ops/overview": { body: overview(withSession("stopped")) },
      "POST /v1/modules/flotte/ops/startSession": () => (at.push(Date.now()), left-- > 0 ? held(id) : { body: {} }),
    });
    await settle(); await settle();
    click(find(p, "data-agent", A1));
    click(find(p, "data-do", "start"));
    await wait(3400);
    const calls = opCalls(api, "startSession");
    assert.equal(calls.length, 4, id);
    assert.ok(calls[0].headers["Idempotency-Key"]);
    assert.equal(new Set(calls.map((c) => c.headers["Idempotency-Key"])).size, 1, "one key");
    assert.equal(new Set(calls.map((c) => JSON.stringify(c.body))).size, 1, "one body");
    for (let i = 1; i < at.length; i++) assert.ok(at[i] - at[i - 1] >= 950, "a second apart");
    assert.equal(p.querySelector(".flotte-note").textContent, "", "it went through");
    // the next press is a call of its own
    click(find(p, "data-do", "start"));
    await settle(); await settle();
    const next = opCalls(api, "startSession")[4];
    assert.notEqual(next.headers["Idempotency-Key"], calls[0].headers["Idempotency-Key"]);
  }
});

test("after three repeats the page says that the agent is being updated", async () => {
  const { readFileSync } = await import("node:fs");
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true })) },
    "POST /v1/modules/flotte/ops/stopSession": held(),
    [`GET /v1/agents/${ACC}/pane`]: held("order.retry"),
  });
  await settle(); await settle();
  // the snapshot too: a refused one asked nothing of the drone
  click(find(p, "data-agent", A1));
  await wait(3400);
  assert.equal(paneCalls(api), 4);
  assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-error-lock-held/);
  click(find(p, "data-do", "stop"));
  await wait(3400);
  assert.equal(opCalls(api, "stopSession").length, 4);
  assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-error-lock-held/);
  assert.match(readFileSync("i3cm/i18n/en.ftl", "utf8"), /^flotte-ui-error-lock-held = The agent is being updated right now\. Try again in a moment\.$/m);
});

test("a removal that meets a change in between is repeated, and shows no way out after the last repeat", async () => {
  globalThis.confirm = () => true;
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: { ...overview(agent()), canAdmin: true } },
    "POST /v1/modules/flotte/ops/removeAgent": held("version.changed"),
  });
  await settle(); await settle();
  click(find(p, "data-do", "remove"));
  click(find(p, "data-do", "remove-delete"));
  await wait(3400);
  assert.equal(opCalls(api, "removeAgent").length, 4);
  assert.match(p.querySelector(".flotte-note").textContent, /flotte-ui-error-lock-held/);
  assert.equal(p.querySelector(".flotte-way-out"), null);
});

test("a removal that misses something ended meanwhile is called once more, but only while the agent is there", async () => {
  const missing = { status: 404, body: { error_id: "object.not_found", description: "object not found" } };
  const there = (a) => ({ body: { ...overview(a), canAdmin: true } });
  const none = { body: { ...overview(agent()), fleets: [], canAdmin: true } };
  for (const [name, then, second, calls, error] of [
    ["there", there(agent()), { body: { agent: A1, foreignAccount: null, accountKept: null } }, 2, null],
    ["missing again", there(agent()), missing, 2, /object not found/],
    ["refused then", there(agent()), { status: 404, body: { error_id: "rights.denied" } }, 2, /flotte-ui-error-no-right/],
    ["gone", none, { body: {} }, 1, /object not found/],
    ["being removed by someone else", there(agent({ state: "removing" })), { body: {} }, 1, /object not found/],
    ["unknown", { status: 400, body: { error_id: "module.timeout" } }, { body: {} }, 1, /object not found/],
  ]) {
    let removals = 0;
    const { p, api } = fleetsPage({
      "POST /v1/modules/flotte/ops/overview": () => (removals === 0 ? there(agent()) : then),
      "POST /v1/modules/flotte/ops/removeAgent": () => (removals++ === 0 ? missing : second),
    });
    await settle(); await settle();
    click(find(p, "data-do", "remove"));
    click(find(p, "data-do", "remove-keep"));
    for (let i = 0; i < 6; i++) await settle();
    const made = opCalls(api, "removeAgent");
    assert.equal(made.length, calls, name);
    const reads = opCalls(api, "overview").map((c) => c.body);
    assert.deepEqual(reads[1], { fleet: overview(agent()).fleets[0].id }, "it looks at the agent's fleet alone");
    assert.ok(made.every((c) => c.body.account === "keep"), "the same choice");
    assert.equal(new Set(made.map((c) => c.headers["Idempotency-Key"])).size, calls, "a call of its own");
    const note = p.querySelector(".flotte-note").textContent;
    if (error) assert.match(note, error, name);
    else assert.equal(note, "", name);
  }
  // no other operation is called again, and no other error of the removal
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": there(agent()),
    "POST /v1/modules/flotte/ops/removeAgent": { status: 404, body: { error_id: "rights.denied" } },
  });
  await settle(); await settle();
  click(find(p, "data-do", "remove"));
  click(find(p, "data-do", "remove-delete"));
  for (let i = 0; i < 4; i++) await settle();
  assert.equal(opCalls(api, "removeAgent").length, 1);
});

test("nothing is repeated when it is open whether the call took effect, nor after any other refusal", async () => {
  const lost = () => { throw new TypeError("fetch failed"); };
  const timeout = () => { throw new DOMException("timed out", "TimeoutError"); };
  for (const [name, answer] of [
    ["network", lost], ["timeout", timeout], ["502", held("gateway.lost", 502)], ["503", held("lock.held", 503)],
    ["504", held("module.timeout", 504)], ["500", held("version.changed", 500)], ["other", held("flotte.job_pending")], ["busy", held("server.busy")],
  ]) {
    const { p, api } = page({
      "POST /v1/modules/flotte/ops/overview": { body: overview(withSession("stopped")) },
      "POST /v1/modules/flotte/ops/startSession": answer,
    });
    await settle(); await settle();
    click(find(p, "data-agent", A1));
    click(find(p, "data-do", "start"));
    await wait(1200);
    assert.equal(opCalls(api, "startSession").length, 1, name);
    assert.doesNotMatch(p.querySelector(".flotte-note").textContent, /flotte-ui-error-lock-held/, name);
  }
  // a refusal of a moment, then a lost connection: the repeats end there
  let n = 0;
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(withSession("stopped")) },
    "POST /v1/modules/flotte/ops/startSession": () => (n++ === 0 ? held() : lost()),
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  click(find(p, "data-do", "start"));
  await wait(2300);
  assert.equal(opCalls(api, "startSession").length, 2);
});

test("a delivered code is repeated as it was sealed, with the same key", async () => {
  const k = await fleetKey();
  let n = 0;
  const { p, api } = fleetsPage({
    "POST /v1/modules/flotte/ops/overview": { body: fleetWith(withSession("stopped"), { sealKey: k.sealKey }) },
    "POST /v1/modules/flotte/ops/deliverCode": () => (n++ === 0 ? held() : { body: { agent: A1, enroll: "delivered" } }),
  });
  await settle(); await settle();
  find(p, "data-delivery", A1).querySelector("input").value = "the-code";
  click(find(p, "data-do", "deliver"));
  await until(() => opCalls(api, "deliverCode").length === 2, "the repeat");
  const [a, b] = opCalls(api, "deliverCode");
  assert.equal(a.headers["Idempotency-Key"], b.headers["Idempotency-Key"]);
  assert.equal(a.body.sealed, b.body.sealed);
});
