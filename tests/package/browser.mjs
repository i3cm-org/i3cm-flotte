// What the browser gets of a package's code. The frame puts the module's templates into the page and
// imports one file, ui/<module>/<module>.js; everything else is there only if that file imports it,
// directly or through others. An import used only as a type is gone after the translation: the file
// is delivered, but no page ever loads it.
import path from "node:path";

/** The errors of the browser code in `entries` (name to content), as texts. */
export function unloaded(entries, module) {
  const errors = [];
  const dir = `ui/${module}/`;
  const code = (n) => entries.get(n).toString("utf8");
  const loaded = new Set();
  const todo = [`${dir}${module}.js`];
  while (todo.length) {
    const file = todo.pop();
    if (loaded.has(file)) continue;
    if (!entries.has(file)) { errors.push(`${file} is imported, but not in the package`); continue; }
    loaded.add(file);
    for (const re of [/^\s*import\s*["'](\.[^"']+)["']/gm, /^\s*(?:import|export)\b[^;"'=]*\bfrom\s*["'](\.[^"']+)["']/gm, /\bimport\(\s*["'](\.[^"']+)["']/g])
      for (const m of code(file).matchAll(re)) todo.push(path.posix.join(path.posix.dirname(file), m[1]));
  }
  for (const n of entries.keys())
    if (n.startsWith(dir) && n.endsWith(".js") && !loaded.has(n)) errors.push(`${n} is delivered, but no page loads it`);
  // every element of the module that a template or the loaded code makes is defined by loaded code
  const all = [...loaded].map(code).join("\n");
  const defined = new Set([...all.matchAll(/customElements\.define\(\s*["']([^"']+)["']/g)].map((m) => m[1]));
  const template = entries.get(`ui/${module}.html`)?.toString("utf8") ?? "";
  const made = [
    ...[...template.matchAll(/<([a-z][\w.]*-[\w.-]*)/g)].map((m) => m[1]),
    ...[...all.matchAll(/\b(?:createElement|el)\(\s*["']([a-z][\w.]*-[\w.-]*)["']/g)].map((m) => m[1]),
  ].filter((t) => t.startsWith(`${module}-`));
  for (const t of new Set(made)) if (!defined.has(t)) errors.push(`<${t}> is used, but no loaded code defines it`);
  if (made.length === 0) errors.push("no element of the module found: this check looks at the wrong place");
  return errors;
}
