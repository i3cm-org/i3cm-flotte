// The module's writes of `tasks:Task` follow the pinned tasks catalog:
//   node tests/catalog/check.mjs <catalog.json>
// The catalog is built by typecat from the kernel's types, the tasks package and this module. The
// attach of the module's task names every attribute of `tasks:Task` but `subject`, `status`,
// `role` and `description` empty (EMPTY_ATTRS in ops/logic/src/tasks.rs), and the detach unlinks
// every end of the task first (ENDS). Both lists must be the type as the catalog has it; the unit
// tests check the names of the job parts against the same lists. FACETS must be the types that
// require `tasks:Task`, but for those the tasks module attaches and takes off itself: a new one would
// keep the module from taking its task off, or from deleting the object.
//
// And what the search finds: the text of a snapshot is in no index, a session is found by the name
// of its agent, and the search in the frame's header knows fleets and agents, nothing else.
import fs from "node:fs";
import path from "node:path";

const repo = path.resolve(import.meta.dirname, "../..");
const catalog = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const source = fs.readFileSync(path.join(repo, "ops/logic/src/tasks.rs"), "utf8");
let failed = false;
const fail = (m) => { console.error(`::error::${m}`); failed = true; };

const listed = (name) => {
  const m = source.match(new RegExp(`pub const ${name}: \\[&str; \\d+\\] = \\[([^\\]]*)\\];`));
  if (!m) { fail(`${name} not found in tasks.rs`); return new Set(); }
  return new Set([...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]));
};

const task = (catalog.types ?? []).find((t) => t.name === "tasks:Task");
if (!task) fail("tasks:Task is not in the catalog");
const attributes = new Set((task?.attributes ?? []).map((a) => a.name));
for (const kept of ["subject", "status", "role", "description"]) {
  if (!attributes.delete(kept)) fail(`tasks:Task has no attribute ${kept}`);
}
const ends = new Set();
for (const r of catalog.references ?? []) {
  if (r.holder?.type === "tasks:Task" && r.holder.end) ends.add(r.holder.end);
  if (r.target?.type === "tasks:Task" && r.target.end) ends.add(r.target.end);
}
// the module names the reference of each end it unlinks; a far end belongs to one of another name
for (const r of catalog.references ?? []) {
  if (r.holder?.type === "tasks:Task" && r.name !== `tasks:Task.${r.holder.end}`) fail(`${r.name}: not named after its end`);
  if (r.target?.type === "tasks:Task" && r.target.end && !source.includes(`"${r.target.end}" => "${r.holder.end}",`)) fail(`${r.target.end}: not the far end of ${r.name} in tasks.rs`);
}
const own = ["tasks:Open", "tasks:Escalation"];
const facets = new Set((catalog.types ?? [])
  .filter((t) => (t.requires?.types ?? []).includes("tasks:Task") && !own.includes(t.name)).map((t) => t.name));
for (const [name, want] of [["EMPTY_ATTRS", attributes], ["ENDS", ends], ["FACETS", facets]]) {
  const have = listed(name);
  const missing = [...want].filter((x) => !have.has(x)).sort();
  const unknown = [...have].filter((x) => !want.has(x)).sort();
  if (missing.length || unknown.length) fail(`${name}: missing ${JSON.stringify(missing)}, unknown ${JSON.stringify(unknown)}`);
}

const screen = (catalog.textTypes ?? []).find((t) => t.name === "flotte:screen");
if (!screen) fail("the text flotte:screen is not in the catalog");
else if (screen.search !== false) fail("the text flotte:screen is in the search index");
for (const lang of ["de", "en"]) {
  const name = fs.readFileSync(path.join(repo, `i3cm/i18n/${lang}.ftl`), "utf8").match(/^flotte-Session-name = (.*)$/m)?.[1] ?? "";
  if (!name.includes("{ $agentName }")) fail(`${lang}: the display name of a session does not name its agent`);
}
const shown = (catalog.types ?? []).filter((t) => t.name.startsWith("flotte:") && t.defaultView).map((t) => t.name).sort();
if (shown.join() !== "flotte:Agent,flotte:Fleet") fail(`default views: ${shown.join() || "none"}`);
if (failed) process.exit(1);
console.log("the writes of tasks:Task and what the search finds follow the catalog");
