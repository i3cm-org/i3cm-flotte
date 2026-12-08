// Compares the issues of `typecat check` (JSON) with the expected errors and warnings of the
// module. Usage: node tests/typecat/compare.mjs <typecat.json> [--strict]
//
// Every issue is keyed "<error_id> <subject>", the subject being the operation, page, profile,
// name or type the issue names (if any). An error not listed in expected-errors.txt fails; an
// expected error that no longer occurs is reported (remove it from the list). A warning of this
// module not listed in expected-warnings.txt fails, but only once typecat ran without errors: an
// error stops the build of the catalog before most warnings are given. Warnings about the
// kernel's own modules are not compared. With --strict (a tag) any error fails.
import fs from "node:fs";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname);
const [file, flag] = process.argv.slice(2);
const strict = flag === "--strict";
const report = JSON.parse(fs.readFileSync(file, "utf8"));
const list = (name) =>
  fs.readFileSync(path.join(here, name), "utf8").split("\n").map((l) => l.trim()).filter((l) => l && !l.startsWith("#")).sort();
const key = (i) => {
  const p = i.params ?? {};
  return `${i.error_id} ${p.operation ?? p.page ?? p.profile ?? p.name ?? p.type ?? ""}`.trim();
};
// typecat also checks the kernel's own example modules: a warning naming a type or module of
// another namespace is theirs, not this module's
const foreign = (i) => {
  const p = i.params ?? {};
  return (p.module != null && p.module !== "flotte") || (typeof p.type === "string" && !p.type.startsWith("flotte:"));
};

for (const i of report.issues) console.log(`${i.severity}: ${key(i)}: ${i.description}`);

let failed = false;
const errors = report.issues.filter((i) => i.severity === "error").map(key).sort();
const expectedErrors = list("expected-errors.txt");
const unexpected = errors.filter((e) => !expectedErrors.includes(e));
const gone = expectedErrors.filter((e) => !errors.includes(e));
if (unexpected.length) { console.log("::error::unexpected typecat errors:", unexpected.join("; ")); failed = true; }
if (gone.length) console.log("::warning::expected typecat errors no longer given (remove them from tests/typecat/expected-errors.txt):", gone.join("; "));
if (strict && errors.length) { console.log("::error::a release needs typecat without errors"); failed = true; }

if (errors.length === 0) {
  const warnings = report.issues.filter((i) => i.severity === "warning" && !foreign(i)).map(key).sort();
  const expectedWarnings = list("expected-warnings.txt");
  const extra = warnings.filter((w) => !expectedWarnings.includes(w));
  const missing = expectedWarnings.filter((w) => !warnings.includes(w));
  if (extra.length) { console.log("::error::typecat warnings not in tests/typecat/expected-warnings.txt:", extra.join("; ")); failed = true; }
  // the list is also what a kernel with the flag humanOnly will give (checked against the code by
  // the unit tests); a kernel without it gives fewer
  if (missing.length) console.log("::notice::expected typecat warnings not given by this kernel:", missing.join("; "));
} else {
  console.log("::notice::typecat stopped with expected errors; warnings are compared once it runs without errors");
}
process.exit(failed ? 1 : 0);
