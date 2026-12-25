// Component tests of <flotte-screen> alone. The tests of the pages are in a file of their own, which
// does not import screen.js: there the page has to bring it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { installDom } from "@i3cm/testing";

installDom();
const { runs, age } = await import("./screen.js");

const ESC = "\u001b";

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
