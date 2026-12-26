/** Offline ID joins. A cache file, a catalog row and a simulated ability are different claims. */
import fs from "node:fs/promises";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { EXTENDED_DOMAINS } from "./check_stfcspace_summary_drift.mjs";
import { readCachedDetailIfUsable } from "./stfcspace_detail_fetch.mjs";
import { runConcurrentPool } from "./stfcspace_http.mjs";

const upstream = "upstream/data-stfc-space";
const sources = {
  ship: {
    normalized: `${upstream}/ship_id_registry.json`, list: "ships", key: "numeric_id",
    cache: "ships", translation: "ships", nameKey: "ship_name",
  },
  hostile: {
    normalized: "hostiles/index.json", list: "hostiles", key: "id",
    cache: "hostiles", translation: "ships", nameKey: "ship_name",
  },
  research: {
    normalized: "research_catalog.json", list: "items", key: "rid",
    cache: "research", translation: "research", nameKey: "research_project_name", subset: true,
  },
  officer: {
    normalized: "officers/officers.canonical.json", list: "officers", key: "source_officer_id",
    cache: "officers", translation: "officer_names", nameKey: "officer_name",
  },
  building: {
    normalized: "buildings/index.json", list: "buildings", key: "bid",
    cache: null, translation: "starbase_modules", nameKey: "starbase_module_name",
  },
  forbidden_tech: {
    normalized: "forbidden_chaos_tech.json", list: "items", key: "fid",
    cache: "forbidden_tech", translation: "forbidden_tech", nameKey: "forbidden_tech_name",
  },
};

async function read(file) {
  return JSON.parse(await fs.readFile(file, "utf8"));
}

export async function detailCoverage(dir, ids) {
  const files = new Set((await fs.readdir(dir).catch((error) => {
    if (error.code === "ENOENT") return [];
    throw error;
  })).filter((file) => /^\d+\.json$/.test(file)));
  const missing = [];
  const present = [];
  for (const id of ids) {
    if (files.delete(`${id}.json`)) present.push(id);
    else missing.push(id);
  }
  const valid = await runConcurrentPool(present, 8, async (id) =>
    (await readCachedDetailIfUsable(path.join(dir, `${id}.json`), id)).ok);
  const invalid = present.filter((_, i) => !valid[i]);
  const extra = [...files].map((file) => Number.parseInt(file, 10)).sort((a, b) => a - b);
  return { usable: present.length - invalid.length, missing, invalid, extra };
}

/** Only use detail logs started after this run's catalog fetch. Never borrow a previous run. */
export async function currentFetches(data, catalog) {
  const logs = new Map();
  if (!catalog) return logs;
  const dir = path.join(data, "import_logs");
  const start = Date.parse(catalog.started);
  if (!Number.isFinite(start)) throw new Error("Missing catalog fetch start time");
  for (const file of (await fs.readdir(dir)).sort()) {
    const date = /^fetch-stfcspace-.*-(\d{4}-\d\d-\d\d)\.json$/.exec(file)?.[1];
    if (!date || date < catalog.started.slice(0, 10)) continue;
    const log = await read(path.join(dir, file));
    if (Date.parse(log.started) >= start) {
      const { fetched, not_modified, skipped, stale_cache_used, uncovered_failures } = log;
      const failedIds = log.failures.map((f) => f.id).sort((a, b) => a - b);
      logs.set(log.segment, { fetched, not_modified, skipped, stale_cache_used, uncovered_failures, failedIds });
    }
  }
  return logs;
}

// Compare the full descriptions. Short translations often repeat the same change.
const buffDescriptions = {
  officer_buffs: "officer_ability_desc",
  forbidden_tech: "forbidden_tech_buff_name",
};

function wording(text) {
  return text.replace(/<[^>]+>|\{[^}]+\}/g, "").toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

/** Candidate eligibility changes only. Translations alone cannot establish combat rules. */
export function changedBuffScopes(source, before, after) {
  const descriptions = (rows) => new Map(rows
    .filter(r => r.key === buffDescriptions[source] && Number.isSafeInteger(r.id) && typeof r.text === "string")
    .map(r => [r.id, r.text]));
  const prior = descriptions(before);
  const changes = [];
  for (const [id, text] of descriptions(after)) {
    if (!prior.has(id)) continue;
    const old = wording(prior.get(id));
    const current = wording(text);
    if (old === current) continue;
    // Capture target and ship clauses, including qualifiers such as "except" or "only".
    if (!/\b(against|fighting|installed on|while on|ships?|hostiles?|targets?|squadrons?|armadas?|invading entities|pve|pvp|fkr)\b/.test(old + " " + current)) continue;
    changes.push({ source, id, before: prior.get(id), after: text });
  }
  return changes.sort((a, b) => a.id - b.id);
}

async function compareBuffScopes(root, ref) {
  const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  const commit = git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}").trim();
  const changes = [];
  for (const source of Object.keys(buffDescriptions)) {
    const file = `data/${upstream}/translations-${source}.json`;
    const prior = JSON.parse(git("show", commit + ":" + file));
    changes.push(...changedBuffScopes(source, prior, await read(path.join(root, file))));
  }
  return { commit, changes };
}

export async function scrapeCoverage(root, catalog = null, compareRef = null) {
  const data = path.join(root, "data");
  const base = path.join(data, upstream);
  const fetches = await currentFetches(data, catalog);
  const domains = [];
  const translations = new Map();
  for (const { name, file } of EXTENDED_DOMAINS) {
    const { normalized, list, key, cache, translation, nameKey, subset = false } = sources[name];
    const summary = await read(path.join(base, file));
    if (!Array.isArray(summary) || !summary.length || summary.some((r) => !Number.isSafeInteger(r?.id))) {
      throw new Error(`Expected non-empty summary with numeric IDs in ${file}`);
    }
    if (!translations.has(translation)) {
      const rows = await read(path.join(base, `translations-${translation}.json`));
      const names = new Map(rows.filter((r) => r.key === nameKey && r.id != null).map((r) => [r.id, r.text]));
      translations.set(translation, { names, used: new Set() });
    }
    // Ship and hostile names share a localization namespace.
    const { names, used } = translations.get(translation);
    const byId = new Map(summary.map((r) => [r.id, r.loca_id ?? r.id]));
    for (const loca of byId.values()) used.add(loca);
    const ids = [...byId.keys()].sort((a, b) => a - b);
    const indexed = new Set((await read(path.join(data, normalized)))[list].map((r) => String(r[key])));
    const absent = ids.filter((id) => !indexed.has(String(id))).map((id) => ({
      id, loca_id: byId.get(id), name: names.get(byId.get(id)) ?? null,
    }));
    const details = cache ? await detailCoverage(path.join(base, cache), ids) : null;
    const fetch = fetches.get(name) ?? null;
    if (catalog && cache && !fetch) throw new Error(`No current detail fetch log for ${name}`);
    domains.push({
      name, summary: ids.length, details, fetch,
      indexed: ids.length - absent.length, absent, subset,
    });
  }
  const translationOnly = {};
  for (const [source, { names, used }] of translations) {
    translationOnly[source] = [...names].filter(([id]) => !used.has(id))
      .map(([loca_id, name]) => ({ loca_id, name })).sort((a, b) => b.loca_id - a.loca_id);
  }
  const buffScopes = compareRef ? await compareBuffScopes(root, compareRef) : null;
  return { schema_version: 1, domains, translationOnly, buffScopes };
}

export function coverageGates(report) {
  const gates = report.domains.flatMap(({ name, details, absent, subset, fetch }) => {
    const gaps = [];
    if (details?.missing.length) gaps.push(`${details.missing.length} missing details`);
    if (details?.invalid.length) gaps.push(`${details.invalid.length} invalid details`);
    if (fetch?.stale_cache_used) gaps.push(`${fetch.stale_cache_used} stale fallbacks`);
    if (fetch?.uncovered_failures) gaps.push(`${fetch.uncovered_failures} uncovered fetch failures`);
    if (!subset && absent.length) gaps.push(`${absent.length} missing catalog IDs`);
    if (!gaps.length) return [];
    let remediation = "Check the reported IDs, refresh missing details and review the corresponding catalog import.";
    if (name === "forbidden_tech" && absent.length) {
      remediation = "Run `node scripts/report_forbidden_chaos_fid_coverage.mjs`, review the stat units and conditions, then update the CSV and run `cargo run --locked --bin import_forbidden_chaos`.";
    } else if (name === "officer" && absent.length) {
      remediation = "Match the source officer IDs in `data/officers/officers.canonical.json` and review the abilities and their conditions.";
    }
    return [{
      id: `scrape_${name}`, title: `${name} coverage`, ok: false, summary: gaps.join(", "), remediation,
    }];
  });
  if (report.buffScopes?.changes.length) {
    gates.push({
      id: "buff_scope_review", title: "Review existing buff descriptions", ok: false,
      summary: `${report.buffScopes.changes.length} changed descriptions mention targets or ships`,
      remediation: "Compare the before and after text in scrape_coverage.json with the modeled conditions. Confirm eligibility before changing combat behavior.",
    });
  }
  return gates;
}

function sample(rows, render = String) {
  return rows.slice(0, 5).map(render).join(", ") + (rows.length > 5 ? ` (+${rows.length - 5} more)` : "");
}

function named(row) {
  // Keep upstream text inside a single inline code span in PRs.
  const label = String(row.name ?? "").replace(/<[^>]*>/g, "").replace(/[`\r\n|]/g, " ").trim().slice(0, 80);
  return "`" + [row.id ?? row.loca_id, label].join(" ").trim() + "`";
}

export function formatCoverage(report) {
  const lines = [
    "## Scrape coverage", "",
    "| Domain | Summary IDs | Usable details | Extra files | Catalog IDs matched |",
    "| --- | ---: | ---: | ---: | ---: |",
  ];
  const notes = [];
  for (const { name, summary, details, indexed, absent, subset, fetch } of report.domains) {
    lines.push(`| ${name} | ${summary} | ${details?.usable ?? "summary only"} | ${details?.extra.length ?? "—"} | ${indexed}${subset ? " (combat subset)" : ""} |`);
    if (details?.missing.length) notes.push(`- ${name} missing details — ${sample(details.missing)}`);
    if (details?.invalid.length) notes.push(`- ${name} malformed or mismatched details — ${sample(details.invalid)}`);
    if (fetch?.failedIds?.length) notes.push(`- ${name} failed fetches — ${sample(fetch.failedIds)}`);
    if (!subset && absent.length) notes.push(`- ${name} missing from catalog — ${sample(absent, named)}`);
  }
  lines.push("", "Counts use distinct summary IDs. Catalog matches do not verify ability behavior. Research includes only mapped combat nodes.");
  if (notes.length) lines.push("", ...notes);
  if (report.buffScopes) {
    const { commit, changes } = report.buffScopes;
    lines.push("", "### Existing buffs with possible eligibility changes", "",
      `Compared with \`${commit.slice(0, 12)}\`. Found ${changes.length} descriptions to review. The JSON includes both versions.`);
    for (const source of Object.keys(buffDescriptions)) {
      const ids = changes.filter(r => r.source === source).map(r => r.id);
      if (ids.length) lines.push(`- ${source} — ${ids.slice(0, 25).join(", ")}${ids.length > 25 ? " …" : ""}`);
    }
  }
  const runs = report.domains.filter((d) => d.fetch);
  if (runs.length) {
    lines.push("", "| Detail fetch | Updated | Unchanged | Skipped | Stale fallback | Uncovered |", "| --- | ---: | ---: | ---: | ---: | ---: |");
    for (const { name, fetch: f } of runs) {
      lines.push(`| ${name} | ${f.fetched} | ${f.not_modified} | ${f.skipped} | ${f.stale_cache_used} | ${f.uncovered_failures} |`);
    }
  }
  lines.push("", "### Names without a matching summary localization ID", "",
    "These can include aliases and unreleased content. They do not establish playable targets or count as missing downloads.", "");
  for (const [source, rows] of Object.entries(report.translationOnly)) {
    if (rows.length) lines.push(`- ${source} (${rows.length}) — ${sample(rows, named)}`);
  }
  return lines.join("\n") + "\n";
}
