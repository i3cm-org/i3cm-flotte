// Runs the component tests of the module's pages under node --test, without a browser.
//   node tests/ui/run.mjs <kernel checkout> <package of the module tasks>
// The tests run against the browser code as the package carries it (translated and rewritten by the
// kernel's packer), not against the sources: what the translation drops is missing here too. Points
// "@i3cm/ui" at the kernel's ui/lib/i3cm-ui.js, and runs tests/ui/*.test.mjs there.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { packed } from "../package/packed.mjs";

const kernel = resolve(process.argv[2] ?? ".i3cm-kernel");
const here = resolve(import.meta.dirname);
const out = mkdtempSync(join(tmpdir(), "flotte-ui-"));
const lib = pathToFileURL(join(kernel, "ui/lib/i3cm-ui.js")).href;
const testing = pathToFileURL(join(kernel, "ui/lib/testing.js")).href;

const [{ entries }] = await packed(kernel, process.argv.slice(3));
for (const [name, body] of entries) {
  if (!/^ui\/flotte\/.*\.js$/.test(name)) continue;
  const f = join(out, name.slice("ui/flotte/".length));
  mkdirSync(dirname(f), { recursive: true });
  writeFileSync(f, body.toString("utf8").replaceAll('"@i3cm/ui"', JSON.stringify(lib)));
}
const tests = readdirSync(here).filter((f) => f.endsWith(".test.mjs"));
for (const t of tests) {
  writeFileSync(join(out, t), readFileSync(join(here, t), "utf8").replaceAll("@i3cm/testing", testing).replaceAll("@i3cm/ui", lib));
}
const r = spawnSync(process.execPath, ["--test", ...tests.map((t) => join(out, t))], { stdio: "inherit" });
process.exit(r.status ?? 1);
