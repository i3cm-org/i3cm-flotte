// Checks of the module package, without a key and without the component:
//   node tests/package/check.mjs <kernel checkout>
// 1. The package (packed here as the release packs it, unsigned) carries nothing of the test
//    module under tests/modules/: no file and no catalog entry.
// 2. The profile `flotte:agent` in i3cm/module.ts has exactly the rights listed below. The kernel
//    assigns it to agent accounts other modules made, at their sponsor's request; widening it
//    widens every such agent at once, so a change here needs a deliberate change of this list.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { pathToFileURL } from "node:url";

const AGENT_RIGHTS = [{ sign: "+", art: ["read", "write"], types: ["flotte:Session"], room: "flotte" }];

const kernel = path.resolve(process.argv[2] ?? ".i3cm-kernel");
const repo = path.resolve(import.meta.dirname, "../..");
let failed = false;
const fail = (m) => { console.error(`::error::${m}`); failed = true; };

// 2. the rights of flotte:agent, read from module.ts
const src = fs.readFileSync(path.join(repo, "i3cm/module.ts"), "utf8");
const m = /\{\s*name:\s*"agent",[^\n]*rights:\s*\[([\s\S]*?)\]\s*\}/.exec(src);
if (!m) fail("module.ts: profile agent not found");
else {
  const rights = [...m[1].matchAll(/\{([^{}]*)\}/g)].map(([, body]) => {
    const str = (k) => (new RegExp(`${k}:\\s*"([^"]*)"`).exec(body) ?? [])[1];
    const list = (k) => ((new RegExp(`${k}:\\s*\\[([^\\]]*)\\]`).exec(body) ?? [])[1] ?? "")
      .split(",").map((s) => s.trim().replace(/^"|"$/g, "")).filter(Boolean).sort();
    const r = { sign: str("sign"), art: list("art"), types: list("types"), room: str("room") };
    for (const k of body.replace(/"[^"]*"/g, "").matchAll(/(\w+):/g)) if (!(k[1] in r)) r[k[1]] = "?";
    return r;
  });
  const norm = (l) => JSON.stringify(l.map((r) => ({ ...r, art: [...r.art].sort(), types: [...r.types].sort() })));
  if (norm(rights) !== norm(AGENT_RIGHTS)) fail(`profile agent: rights ${JSON.stringify(rights)}, expected ${JSON.stringify(AGENT_RIGHTS)}`);
  else console.log("profile agent: rights as listed");
}

// 1. the package
const { pack } = await import(pathToFileURL(path.join(kernel, "tools/typecat/pack.mjs")).href);
const out = fs.mkdtempSync(path.join(os.tmpdir(), "flotte-package-"));
pack({ typesDir: path.join(kernel, "types"), repo, out });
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
    o += 512 + Math.ceil(size / 512) * 512;
  }
  for (const n of names) if (/otheragents|^tests\//.test(n)) fail(`${f}: carries ${n}`);
  console.log(`${f}: ${names.length} files, none of the test module`);
}
if (failed) process.exit(1);
