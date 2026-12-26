import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { buildRefreshPrBody } from "../lib/refresh_triage.mjs";
import { changedBuffScopes, coverageGates, currentFetches, detailCoverage, scrapeCoverage } from "../lib/stfcspace_coverage.mjs";

const root = path.resolve(import.meta.dirname, "../..");

async function scratchDirectory(t) {
  const base = path.join(root, "target/test-tmp");
  await fs.mkdir(base, { recursive: true });
  const dir = await fs.mkdtemp(path.join(base, "coverage-"));
  t.after(async () => {
    assert.ok(dir.startsWith(base + path.sep));
    await fs.rm(dir, { recursive: true, force: true });
  });
  return dir;
}

test("a stale, corrupt or misidentified file cannot fill a detail gap by count", async (t) => {
  const cache = await scratchDirectory(t);
  for (const [name, value] of Object.entries({
    "1.json": '{"id":"1"}', "2.json": "[]", "3.json": "{", "4.json": '{"id":5}',
    "6.json": '{"id":6}', "README.md": "ignored",
  })) await fs.writeFile(path.join(cache, name), value);
  assert.deepEqual(await detailCoverage(cache, [1, 2, 3, 4, 5]), {
    usable: 1, invalid: [2, 3, 4], missing: [5], extra: [6],
  });
});

test("the fetch breakdown ignores earlier runs and retains failed IDs across midnight", async (t) => {
  const data = await scratchDirectory(t);
  const logs = path.join(data, "import_logs");
  await fs.mkdir(logs);
  const writeLog = (segment, started) => fs.writeFile(
    path.join(logs, `fetch-stfcspace-${segment}-${started.slice(0, 10)}.json`),
    JSON.stringify({
      segment, started, fetched: 2, skipped: 3, not_modified: 1, stale_cache_used: 2,
      uncovered_failures: 0, failures: [{ id: 8 }, { id: 6 }],
    }),
  );
  await writeLog("ship", "2026-12-24T10:00:00Z");
  await writeLog("officer", "2026-12-25T00:01:00Z");
  const runs = await currentFetches(data, { started: "2026-12-24T23:59:00Z" });
  assert.deepEqual([...runs.keys()], ["officer"]);
  assert.deepEqual(runs.get("officer").failedIds, [6, 8]);
  assert.equal(runs.get("officer").stale_cache_used, 2);
});

test("refresh triage distinguishes missing catalog rows, stale fetches and names alone", () => {
  const tech = {
    name: "forbidden_tech", summary: 2, indexed: 2, absent: [],
    details: { usable: 2, missing: [], invalid: [], extra: [99] },
    fetch: { fetched: 1, not_modified: 0, skipped: 1, stale_cache_used: 0, uncovered_failures: 0 },
  };
  const coverage = {
    domains: [
      tech,
      { name: "building", summary: 1, indexed: 1, absent: [], details: null },
      { name: "research", summary: 2, indexed: 1, subset: true, absent: [{ id: 90 }] },
    ],
    translationOnly: { forbidden_tech: [{ loca_id: 97503, name: "Stage II" }] },
  };
  const clean = buildRefreshPrBody({ coverage });
  assert.equal(clean.needsTriage, false);
  assert.match(clean.markdown, /97503 Stage II/);
  assert.match(clean.markdown, /summary only/);
  assert.match(clean.markdown, /combat subset/);
  tech.indexed = 1;
  tech.absent.push({ id: 3902065675, name: "[PRO] Klingon Mind Scanner" });
  const gap = buildRefreshPrBody({ coverage });
  assert.equal(gap.needsTriage, true);
  assert.match(gap.markdown, /3902065675 \[PRO\] Klingon Mind Scanner/);
  assert.match(gap.markdown, /import_forbidden_chaos/);
  tech.absent = [];
  tech.fetch.stale_cache_used = 1;
  assert.match(coverageGates(coverage)[0].summary, /stale/);
  tech.fetch.stale_cache_used = 0;
  tech.details.invalid = [1];
  assert.match(coverageGates(coverage)[0].summary, /invalid/);
});

test("refresh triage flags changes to existing targeting text once per full description", () => {
  const changes = [];
  for (const [source, key, short, ids] of [
    ["officer_buffs", "officer_ability_desc", "officer_ability_short_desc", [96001, 96002, 96003, 96005, 96007]],
    ["forbidden_tech", "forbidden_tech_buff_name", "forbidden_tech_short_desc", [96314, 96315, 96316]],
  ]) {
    const rows = text => ids.flatMap(id => [{ id, key, text }, { id, key: short, text }]);
    const old = rows("Bonus against FKR Hostiles.");
    const current = rows("Bonus against FKR Hostiles, and FKR Squadrons.");
    current.push({ id: 99999, key, text: "New against Squadrons" });
    assert.deepEqual(changedBuffScopes(source, old, rows("<b>Bonus</b> against  FKR hostiles")), []);
    assert.deepEqual(changedBuffScopes(source, current, current), []);
    const found = changedBuffScopes(source, old, current);
    assert.deepEqual(found.map(r => r.id), ids);
    changes.push(...found);
  }
  const coverage = { domains: [], translationOnly: {}, buffScopes: { commit: "abc", changes } };
  const result = buildRefreshPrBody({ coverage });
  assert.equal(result.needsTriage, true);
  assert.match(result.markdown, /8 changed descriptions/);
  for (const { id } of changes) assert.equal(result.markdown.split(String(id)).length, 2);
  assert.deepEqual(coverageGates({ ...coverage, buffScopes: { changes: [] } }), []);
});

test("the installed snapshot joins source IDs and excludes native-only supplements", async () => {
  const report = await scrapeCoverage(root);
  const domain = (name) => report.domains.find((d) => d.name === name);
  assert.equal(report.domains.length, 6);
  assert.ok(report.domains.every((d) => d.fetch === null));
  assert.equal(domain("building").details, null);
  assert.ok(domain("research").indexed < domain("research").summary);
  assert.ok(domain("hostile").indexed <= domain("hostile").summary);
  assert.ok(domain("officer").indexed > 0);
  assert.ok(domain("forbidden_tech").indexed > 0);
  assert.ok(!report.translationOnly.ships.some((r) => r.loca_id === 97100));
  assert.ok(!report.translationOnly.forbidden_tech.some((r) => r.loca_id === 97600));
});

test("Squadron CSV rows and every active rank match their reviewed detail bindings", async () => {
  const rows = execFileSync(process.execPath, ["scripts/build_forbidden_tech_csv_rows.mjs"], {
    cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"],
  }).trim().split(/\r?\n/);
  const catalog = JSON.parse(await fs.readFile(path.join(root, "data/forbidden_chaos_tech.json")));
  const csv = (await fs.readFile(path.join(root, "data/import/forbidden_chaos_tech.csv"), "utf8")).split(/\r?\n/);
  for (const fid of [3441389908, 3902065675]) {
    const forFid = (line) => line.includes(`,${fid},`);
    assert.deepEqual(rows.filter(forFid), csv.filter(forFid));
    const item = catalog.items.find((row) => row.fid === fid);
    const detail = JSON.parse(await fs.readFile(path.join(root, `data/upstream/data-stfc-space/forbidden_tech/${fid}.json`)));
    assert.equal(item.bonuses.length, fid === 3441389908 ? 1 : 4);
    for (const { value, rank_curve: curve } of item.bonuses) {
      const group = detail.buffs.find((g) => g.tier === curve.minimum_tier);
      const buff = group.buffs.find((b) => b.id === curve.buff_id);
      assert.deepEqual(curve.values, buff.values.slice(0, detail.tiers.at(-1).max_level).map((v) => v.value));
      assert.equal(curve.values.at(-1), value);
    }
  }
});
