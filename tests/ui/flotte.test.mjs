// Component tests of the pages and of <flotte-screen>, against a fake api (no browser).
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle } from "@i3cm/testing";

installDom();
const { runs, age } = await import("./screen.js");
const { visible, signal, commands, accountCommands, tokenEndsSoon, FlotteMain } = await import("./flotte.js");

const ESC = "\u001b";
const ACC = "00000000-0000-4000-8000-00000000acc1";
const A1 = "00000000-0000-4000-8000-0000000000a1";

test("a snapshot is split into text runs; SGR becomes classes, nothing else survives", () => {
  const r = runs(`${ESC}[1;31mred${ESC}[0m plain ${ESC}[92mbright${ESC}[39m<b>x</b>`);
  assert.deepEqual(r, [
    { text: "red", classes: ["flotte-b", "flotte-fg1"] },
    { text: " plain ", classes: [] },
    { text: "bright", classes: ["flotte-fg10"] },
    { text: "<b>x</b>", classes: [] },
  ]);
  assert.deepEqual(runs(`${ESC}]0;title${ESC}x`), [{ text: "]0;title", classes: [] }, { text: "x", classes: [] }]);
  assert.deepEqual(runs(`${ESC}[38;5;200mx${ESC}[38;2;1;2;3my`), [{ text: "x", classes: [] }, { text: "y", classes: [] }]);
});

test("sub-parameters after a colon belong to their parameter", () => {
  assert.deepEqual(runs(`${ESC}[38:5:1mx${ESC}[4:3;1my`), [
    { text: "x", classes: ["flotte-fg1"] },
    { text: "y", classes: ["flotte-b", "flotte-u", "flotte-fg1"] },
  ]);
  assert.deepEqual(runs(`${ESC}[38:2::1:2:3;1mz`), [{ text: "z", classes: ["flotte-b"] }]);
  assert.deepEqual(runs(`${ESC}[38:5:200;4mw`), [{ text: "w", classes: ["flotte-u"] }]);
});

test("the screen shows text as text and always its age", () => {
  const s = document.createElement("flotte-screen");
  s.show(`${ESC}[7m<script>alert(1)</script>${ESC}[0m`, 42, false);
  assert.match(s.textContent, /flotte-ui-screen-at: 42 s/);
  const pre = s.querySelector("pre");
  assert.equal(pre.textContent, "<script>alert(1)</script>");
  assert.equal(pre.querySelector("span").getAttribute("class"), "flotte-inv");
  assert.equal(pre.querySelectorAll("script").length, 0);
  assert.equal(pre.getAttribute("role"), null);
  s.show(null, null, true);
  assert.equal(s.textContent, "flotte-ui-screen-waiting");
  assert.equal(age(600), "10 min");
  assert.equal(age(7200), "2 h");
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
  canStart: true, canShare: false, canWrite: false, canScreen: false, ...extra,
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

test("without a pane profile the detail says so and offers only start and stop", async () => {
  const { p, api } = page({ "POST /v1/modules/flotte/ops/overview": { body: overview(agent({})) }, "POST /v1/modules/flotte/ops/stopSession": { body: {} } });
  await settle(); await settle();
  assert.match(p.textContent, /flotte-Session-state-running/);
  click(find(p, "data-agent", A1));
  assert.match(p.textContent, /flotte-ui-screen-none/);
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
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: true })) },
    [`GET /v1/agents/${ACC}/pane`]: () => (++shown === 1 ? { body: { text: "old", ageSeconds: 30, job: "s1" } } : { body: { text: `new${shown}`, ageSeconds: 0 } }),
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [{ id: "k1", kind: "keys", state: "done", error: null, payload: "ls", requestedAt: "2026-12-07T10:00:00.000Z" }] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /old/);
  await wait(2200);
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /new2/);
  assert.equal(paneCalls(api), 2, "no more fetching once the snapshot is fresh");
  // inputs made on the command line are listed with their outcome
  assert.match(p.querySelector(".flotte-jobs").textContent, /ls → flotte-Job-state-done/);
});

test("sessions shared outside the visible fleets come in a list of their own", async () => {
  const { p } = page({
    "POST /v1/modules/flotte/ops/overview": { body: { fleets: [], shared: [agent({ canStart: false, canScreen: true })], canAdmin: false, now: "2026-12-07T10:00:00.000Z" } },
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
  assert.deepEqual(asked, ["flotte-ui-remove-confirm flotte-ui-remove-confirm-maybe-deleted flotte-ui-remove-confirm-unbound"],
    "without the account's state the page says both, each with its condition");
  assert.ok(api.calls.some((c) => c.path === "/v1/modules/flotte/ops/removeAgent" && c.body.agent === A1));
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
  assert.match(en, /^flotte-ui-remove-confirm-unbound = .*only unbound/m);
  assert.match(en, /^flotte-ui-remove-confirm-maybe-deleted = If this module made .*deleted.*cannot be undone/m);
  assert.match(en, /^flotte-ui-command-code-note = .*answer gets lost, the old token has ended/m);
  assert.doesNotMatch(en, /curl/);
});

test("manage fleets: a missing right or any other refusal shows no way out", async () => {
  globalThis.confirm = () => true;
  for (const [op, status, body] of [
    ["removeAgent", 404, { error_id: "rights.denied", description: "no right for this", hint: "Ask for the profile." }],
    ["removeAgent", 409, { error_id: "version.changed", description: "changed meanwhile", hint: "" }],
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
    await settle(); await settle();
    const note = p.querySelector(".flotte-note");
    assert.match(note.textContent, new RegExp(body.description), `${op} ${body.error_id}: the message`);
    assert.equal(note.querySelector(".flotte-way-out"), null, `${op} ${body.error_id}: no way out`);
    assert.doesNotMatch(note.textContent, /flotte-ui-delete-account-failed|flotte-ui-error-rights-denied/, `${op} ${body.error_id}`);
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
  assert.deepEqual(asked, ["flotte-ui-remove-confirm flotte-ui-remove-confirm-deleted"]);
  assert.ok(!api.calls.some((c) => c.path.endsWith("/removeAgent")), "no call without a yes");
});
