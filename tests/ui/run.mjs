// Runs the component tests of the module's pages under node --test, without a browser.
//   node tests/ui/run.mjs <kernel checkout>
// Translates i3cm/ui/*.ts with the kernel's TypeScript (tools/typecat) into a temporary directory,
// points "@i3cm/ui" at the kernel's ui/lib/i3cm-ui.js, and runs tests/ui/*.test.mjs there.
import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { copyFileSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const kernel = resolve(process.argv[2] ?? ".i3cm-kernel");
const here = resolve(import.meta.dirname);
const src = resolve(here, "../../i3cm/ui");
const require = createRequire(join(kernel, "tools/typecat/package.json"));
const ts = require("typescript");
const out = mkdtempSync(join(tmpdir(), "flotte-ui-"));
const lib = pathToFileURL(join(kernel, "ui/lib/i3cm-ui.js")).href;
const testing = pathToFileURL(join(kernel, "ui/lib/testing.js")).href;

for (const f of readdirSync(src).filter((f) => f.endsWith(".ts"))) {
  const r = ts.transpileModule(readFileSync(join(src, f), "utf8"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ES2022 },
    fileName: f,
  });
  const js = r.outputText.replaceAll('"@i3cm/ui"', JSON.stringify(lib)).replace(/(from\s+"\.\/[^"]+)\.ts"/g, '$1.js"');
  writeFileSync(join(out, f.replace(/\.ts$/, ".js")), js);
}
const tests = readdirSync(here).filter((f) => f.endsWith(".test.mjs"));
for (const t of tests) {
  writeFileSync(join(out, t), readFileSync(join(here, t), "utf8").replaceAll("@i3cm/testing", testing).replaceAll("@i3cm/ui", lib));
}
const r = spawnSync(process.execPath, ["--test", ...tests.map((t) => join(out, t))], { stdio: "inherit" });
process.exit(r.status ?? 1);
