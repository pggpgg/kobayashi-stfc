import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const script = fileURLToPath(new URL("../check-release-bundle.mjs", import.meta.url));
const STAGED = [
  "LICENSE",
  "README.txt",
  "bundle-manifest.json",
  "data/officers/officers.canonical.json",
  "examples/search.json",
  "frontend/dist/assets/index.js",
  "kobayashi",
  "profiles/demo/profile.json",
];

async function checkBundle(t, files) {
  const bundle = await fs.mkdtemp(path.join(os.tmpdir(), "kobayashi-bundle-"));
  t.after(() => fs.rm(bundle, { recursive: true, force: true }));
  for (const file of files) {
    await fs.mkdir(path.dirname(path.join(bundle, file)), { recursive: true });
    await fs.writeFile(path.join(bundle, file), "");
  }
  return spawnSync(process.execPath, [script, "--bundle-dir", bundle], { encoding: "utf8" });
}

test("a bundle with files of the repository and the build passes", async (t) => {
  const result = await checkBundle(t, STAGED);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /^All 8 files /);
});

test("files that a server leaves behind stop the release", async (t) => {
  const left = ["profiles/demo/officer_learning.json", "profiles/index.json", "sync.log"];
  const result = await checkBundle(t, [...STAGED, ...left]);
  assert.equal(result.status, 1, result.stderr);
  assert.deepEqual(result.stderr.match(/^ {2}.+$/gm).map((line) => line.trim()), left);
});
