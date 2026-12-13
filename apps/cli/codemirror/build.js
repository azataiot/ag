import { build } from "esbuild";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

// The files the bundle is built from. Their digest goes beside the bundle,
// and a test of ag-cli compares it, so a change here fails until a rebuild.
export const SOURCES = ["build.js", "codemirror.js", "package-lock.json", "package.json"];

export function digest(root) {
  const hash = createHash("sha256");
  for (const name of SOURCES) {
    hash.update(name + "\n");
    hash.update(readFileSync(join(root, name)));
    hash.update("\n");
  }
  return hash.digest("hex");
}

const root = dirname(fileURLToPath(import.meta.url));
const result = await build({
  absWorkingDir: root,
  entryPoints: ["codemirror.js"],
  bundle: true,
  minify: true,
  format: "esm",
  legalComments: "inline",
  outfile: "codemirror.mjs",
  write: false,
  metafile: true,
});
const output = result.metafile.outputs["codemirror.mjs"];
if (output.imports.length) throw new Error("The bundle must contain its runtime dependencies");
const asset = resolve(root, "../assets/codemirror-6");
writeFileSync(asset + ".mjs.gz", gzipSync(result.outputFiles[0].contents, { level: 9, mtime: 0 }));
const packages = new Set();
for (const [input, contribution] of Object.entries(output.inputs)) {
  if (!input.includes("node_modules/") || !contribution.bytesInOutput) continue;
  const parts = input.split("/node_modules/").at(-1).replace(/^node_modules\//, "").split("/");
  const name = parts[0].startsWith("@") ? parts.slice(0, 2).join("/") : parts[0];
  packages.add(input.slice(0, input.lastIndexOf("node_modules/") + 13) + name);
}
const notices = [];
for (const directory of [...packages].sort()) {
  const path = resolve(root, directory);
  const pkg = JSON.parse(readFileSync(join(path, "package.json")));
  const files = readdirSync(path).filter(name => /^(licen[cs]e|notice|copying)(\.|$)/i.test(name)).sort();
  if (!files.length) throw new Error("Missing license text for " + directory);
  const contents = files.map(name => readFileSync(join(path, name), "utf8").trim());
  notices.push([pkg.name + " " + pkg.version, ...contents].join("\n\n"));
}
writeFileSync(asset + ".LICENSE", notices.join("\n\n") + "\n");
writeFileSync(asset + ".sources", digest(root) + "\n");
