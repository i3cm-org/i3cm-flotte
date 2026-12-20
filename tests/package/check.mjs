// Checks of the module package, without a key and without the component:
//   node tests/package/check.mjs <kernel checkout> [<package of a required module>...]
// 1. The package (packed here as the release packs it, unsigned) carries nothing of the test
//    module under tests/modules/: no file and no catalog entry.
// 2. The profile `flotte:agent`, as the package's catalog part (module.json) carries it, is exactly
//    the one below: these rights, nothing included, not a guardian, no other field. The kernel
//    assigns it to agent accounts other modules made, at their sponsor's request; widening it
//    widens every such agent at once, so a change here needs a deliberate change of this list.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { pathToFileURL } from "node:url";

const AGENT_PROFILE = {
  name: "flotte:agent",
  assign: "account",
  rights: [{ sign: "+", art: ["read", "write"], types: ["flotte:Session"], room: "flotte" }],
  includes: [],
  guardian: false,
};
// a stable form for the comparison: keys sorted, lists of words sorted
const canon = (v) =>
  Array.isArray(v) ? (v.every((x) => typeof x === "string") ? [...v].sort() : v.map(canon))
  : v && typeof v === "object" ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, canon(v[k])]))
  : v;

const kernel = path.resolve(process.argv[2] ?? ".i3cm-kernel");
const repo = path.resolve(import.meta.dirname, "../..");
let failed = false;
let profileSeen = false;
const fail = (m) => { console.error(`::error::${m}`); failed = true; };

// 1. the package
const { pack } = await import(pathToFileURL(path.join(kernel, "tools/typecat/pack.mjs")).href);
const out = fs.mkdtempSync(path.join(os.tmpdir(), "flotte-package-"));
// the modules this one requires (tasks), as packages
const modules = process.argv.slice(3).map((m) => path.resolve(m));
pack({ typesDir: path.join(kernel, "types"), repo, out, modules });
const files = fs.readdirSync(out).filter((f) => f.endsWith(".tar.gz"));
if (files.length !== 1) fail(`expected one package, found ${files.join(", ")}`);
for (const f of files) {
  if (fs.existsSync(path.join(out, `${f}.sig`))) fail(`${f}: unexpectedly signed`);
  const tar = zlib.gunzipSync(fs.readFileSync(path.join(out, f)));
  const names = [];
  for (let o = 0; o + 512 <= tar.length; ) {
    const name = tar.toString("utf8", o, o + 100).replace(/\0.*$/s, "");
    if (!name) break;
    const size = parseInt(tar.toString("utf8", o + 124, o + 136).replace(/\0.*$/s, "").trim() || "0", 8);
    names.push(name);
    const body = tar.subarray(o + 512, o + 512 + size);
    if (body.includes("otheragents")) fail(`${f}: ${name} mentions the test module`);
    if (name === "module.json") {
      profileSeen = true;
      const profiles = JSON.parse(body.toString("utf8")).modules?.[0]?.profiles ?? [];
      const agent = profiles.filter((x) => x.name === AGENT_PROFILE.name);
      if (agent.length !== 1) fail(`${f}: ${agent.length} profiles ${AGENT_PROFILE.name}`);
      else if (JSON.stringify(canon(agent[0])) !== JSON.stringify(canon(AGENT_PROFILE)))
        fail(`${f}: profile ${AGENT_PROFILE.name} is ${JSON.stringify(agent[0])}, expected ${JSON.stringify(AGENT_PROFILE)}`);
      else console.log(`profile ${AGENT_PROFILE.name}: as listed`);
    }
    o += 512 + Math.ceil(size / 512) * 512;
  }
  for (const n of names) if (/otheragents|^tests\//.test(n)) fail(`${f}: carries ${n}`);
  console.log(`${f}: ${names.length} files, none of the test module`);
}
if (!profileSeen) fail("no module.json in the package");
if (failed) process.exit(1);
