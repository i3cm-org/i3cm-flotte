// Component tests of the pages and of <flotte-screen>, against a fake api (no browser).
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle } from "@i3cm/testing";

installDom();
const { runs, age } = await import("./screen.js");
const { visible, signal, FlotteMain } = await import("./flotte.js");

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

test("the screen shows text as text and always its age", () => {
  const s = document.createElement("flotte-screen");
  s.show(`${ESC}[7m<script>alert(1)</script>${ESC}[0m`, 42, false);
  assert.match(s.textContent, /flotte-ui-screen-at: 42 s/);
  const pre = s.querySelector("pre");
  assert.equal(pre.textContent, "<script>alert(1)</script>");
  assert.equal(pre.querySelector("span").getAttribute("class"), "flotte-inv");
  assert.equal(pre.querySelectorAll("script").length, 0);
  s.show(null, null, true);
  assert.equal(s.textContent, "flotte-ui-screen-waiting");
  assert.equal(age(600), "10 min");
  assert.equal(age(7200), "2 h");
});

test("special characters of an input are made visible", () => {
  assert.equal(visible("a b\t\u0007​"), "a·b⇥<07><U+200B>");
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

test("an input is shown with visible characters first and sent through the pane route only on Send", async () => {
  const { p, api } = page({
    "POST /v1/modules/flotte/ops/overview": { body: overview(agent({ canScreen: true, canWrite: true })) },
    [`GET /v1/agents/${ACC}/pane`]: { body: { screen: "hello", ageSeconds: 3 } },
    [`POST /v1/agents/${ACC}/pane/keys`]: { body: { job: "j1" } },
    "POST /v1/modules/flotte/ops/jobs": { body: { jobs: [] } },
  });
  await settle(); await settle();
  click(find(p, "data-agent", A1));
  await settle(); await settle();
  assert.match(p.querySelector("flotte-screen").textContent, /hello/);
  const field = p.querySelector("textarea");
  field.value = "ls -la";
  field.dispatchEvent({ type: "input" });
  click(find(p, "data-do", "preview"));
  await settle();
  assert.match(p.textContent, /ls·-la/);
  assert.ok(!api.calls.some((c) => c.path.endsWith("/pane/keys")));
  click(find(p, "data-do", "send"));
  await settle(); await settle();
  const sent = api.calls.find((c) => c.path === `/v1/agents/${ACC}/pane/keys`);
  assert.deepEqual(sent.body, { keys: "ls -la", enter: true });
});
