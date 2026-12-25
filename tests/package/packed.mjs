// The module's package, packed as the release packs it (unsigned, without the component), read into
// memory: [{ file, entries: Map<name, Buffer>, signed }].
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { pathToFileURL } from "node:url";

/** `kernel`: a kernel checkout with its typecat installed; `modules`: packages of required modules. */
export async function packed(kernel, modules) {
  const { pack } = await import(pathToFileURL(path.join(kernel, "tools/typecat/pack.mjs")).href);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "flotte-package-"));
  const repo = path.resolve(import.meta.dirname, "../..");
  pack({ typesDir: path.join(kernel, "types"), repo, out, modules: modules.map((m) => path.resolve(m)) });
  return fs.readdirSync(out).filter((f) => f.endsWith(".tar.gz")).map((file) => {
    const tar = zlib.gunzipSync(fs.readFileSync(path.join(out, file)));
    const entries = new Map();
    for (let o = 0; o + 512 <= tar.length; ) {
      const name = tar.toString("utf8", o, o + 100).replace(/\0.*$/s, "");
      if (!name) break;
      const size = parseInt(tar.toString("utf8", o + 124, o + 136).replace(/\0.*$/s, "").trim() || "0", 8);
      entries.set(name, tar.subarray(o + 512, o + 512 + size));
      o += 512 + Math.ceil(size / 512) * 512;
    }
    return { file, entries, signed: fs.existsSync(path.join(out, `${file}.sig`)) };
  });
}
