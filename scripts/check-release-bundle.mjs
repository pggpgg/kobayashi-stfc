#!/usr/bin/env node
/**
 * Fails if a release bundle holds a file that comes from neither the repository nor the build.
 *
 * The server writes private files into the folder it runs in, such as `profiles/index.json` with
 * the sync tokens. Run this right before the bundle is packed.
 */
import { execFileSync } from "node:child_process";
import { readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { EXAMPLES } from "./stage-release-bundle.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** Files that the build makes, or that have another path in the repository. */
const FROM_BUILD = new Set([
  "kobayashi",
  "kobayashi.exe",
  "README.txt",
  "LICENSE",
  "bundle-manifest.json",
  ...EXAMPLES,
]);

const [flag, dir] = process.argv.slice(2);
if (flag !== "--bundle-dir" || !dir) {
  throw new Error("usage: check-release-bundle.mjs --bundle-dir <dir>");
}
const bundleDir = path.resolve(dir);
const fromRepository = new Set(
  execFileSync("git", ["ls-files", "-z", "--", "data", "profiles/demo"], {
    cwd: REPO_ROOT,
    encoding: "utf8",
    maxBuffer: Infinity,
  }).split("\0"),
);
const isExpected = (file) =>
  fromRepository.has(file) || FROM_BUILD.has(file) || file.startsWith("frontend/dist/");
const files = (await readdir(bundleDir, { recursive: true, withFileTypes: true }))
  .filter((entry) => !entry.isDirectory())
  .map((entry) => path.relative(bundleDir, path.join(entry.parentPath, entry.name)))
  .map((file) => file.split(path.sep).join("/"));
const unexpected = files.filter((file) => !isExpected(file)).sort();
if (unexpected.length > 0) {
  const message = "Do not publish this bundle. Neither the repository nor the build has these files:";
  console.error([message, ...unexpected].join("\n  "));
  process.exitCode = 1;
} else {
  console.log(`All ${files.length} files come from the repository or the build (${dir})`);
}
