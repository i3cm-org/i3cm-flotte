// Checks of the module package, without a key and without the component:
//   node tests/package/check.mjs <kernel checkout> [<package of a required module>...]
// 1. The package (packed here as the release packs it, unsigned) carries nothing of the test
//    module under tests/modules/: no file and no catalog entry.
// 2. The profile `flotte:agent`, as the package's catalog part (module.json) carries it, is exactly
//    the one below: these rights, nothing included, not a guardian, no other field. The kernel
//    assigns it to agent accounts other modules made, at their sponsor's request; widening it
//    widens every such agent at once, so a change here needs a deliberate change of this list.
// 3. The package names the kernel it needs: `minKernel` and `kernelFeatures` in module.json are
//    exactly the ones below. An older kernel refuses the package by them alone; without them it
//    would install code it cannot run.
// 4. The browser code: every .js file is reached from the one the frame loads, and every element of
//    the module is defined there (browser.mjs).
import path from "node:path";
import { packed } from "./packed.mjs";
import { unloaded } from "./browser.mjs";

const AGENT_PROFILE = {
  name: "flotte:agent",
  assign: "account",
  rights: [{ sign: "+", art: ["read", "write"], types: ["flotte:Session"], room: "flotte" }],
  includes: [],
  guardian: false,
};
const NEEDS = { minKernel: "0.13.0-beta.1", kernelFeatures: ["module-transactions", "pane-typed", "blockers"] };
// a stable form for the comparison: keys sorted, lists of words sorted
const canon = (v) =>
  Array.isArray(v) ? (v.every((x) => typeof x === "string") ? [...v].sort() : v.map(canon))
  : v && typeof v === "object" ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, canon(v[k])]))
  : v;

const kernel = path.resolve(process.argv[2] ?? ".i3cm-kernel");
let failed = false;
let profileSeen = false;
const fail = (m) => { console.error(`::error::${m}`); failed = true; };

// the package
const packages = await packed(kernel, process.argv.slice(3));
if (packages.length !== 1) fail(`expected one package, found ${packages.map((p) => p.file).join(", ")}`);
for (const { file: f, entries, signed } of packages) {
  if (signed) fail(`${f}: unexpectedly signed`);
  for (const [name, body] of entries) {
    if (body.includes("otheragents")) fail(`${f}: ${name} mentions the test module`);
    if (/otheragents|^tests\//.test(name)) fail(`${f}: carries ${name}`);
  }
  console.log(`${f}: ${entries.size} files, none of the test module`);
  if (entries.has("module.json")) {
    profileSeen = true;
    const module = JSON.parse(entries.get("module.json").toString("utf8")).modules?.[0];
    for (const [name, want] of Object.entries(NEEDS)) {
      const is = module?.[name];
      if (JSON.stringify(canon(is)) !== JSON.stringify(canon(want)))
        fail(`${f}: ${name} is ${JSON.stringify(is)}, expected ${JSON.stringify(want)}`);
      else console.log(`${name}: ${JSON.stringify(is)}`);
    }
    const profiles = module?.profiles ?? [];
    const agent = profiles.filter((x) => x.name === AGENT_PROFILE.name);
    if (agent.length !== 1) fail(`${f}: ${agent.length} profiles ${AGENT_PROFILE.name}`);
    else if (JSON.stringify(canon(agent[0])) !== JSON.stringify(canon(AGENT_PROFILE)))
      fail(`${f}: profile ${AGENT_PROFILE.name} is ${JSON.stringify(agent[0])}, expected ${JSON.stringify(AGENT_PROFILE)}`);
    else console.log(`profile ${AGENT_PROFILE.name}: as listed`);
  }
  const errors = unloaded(entries, "flotte");
  for (const e of errors) fail(`${f}: ${e}`);
  if (errors.length === 0) console.log("browser code: every file is loaded, every element defined");
}
if (!profileSeen) fail("no module.json in the package");
if (failed) process.exit(1);
