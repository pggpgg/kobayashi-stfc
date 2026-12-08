#!/usr/bin/env node
/** Extract native HullSpec grades for armada hostiles from the game's static client cache.
 * node scripts/extract_native_armada_hull_grades.mjs <cache.bin> <new-output.json> [--root <repo-root>]
 * Reads only static entity group 1 (HullSpecs). Never reads player groups.
 */
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { fileURLToPath } from "node:url";
import { fields } from "./inspect_stfc_combat_config.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const MAX_BYTES = 128 * 1024 * 1024;
const ARMADA_TYPES = ["solo_armadas", "group_armadas", "outpost_armadas"];
const sha = bytes => crypto.createHash("sha256").update(bytes).digest("hex");
const nested = field => fields(field.value, field.dataOffset);
function one(rows, number, wire, required = false) {
  const matches = rows.filter(f => f.number === number);
  if (matches.length > 1 || (matches.length && matches[0].wire !== wire) || (required && !matches.length)) throw Error(`Invalid native field ${number}`);
  return matches[0];
}
function integer(rows, number, fallback = 0) {
  const field = one(rows, number, 0);
  if (!field) return fallback;
  const result = Number(BigInt.asIntN(64, field.value));
  if (!Number.isSafeInteger(result)) throw Error(`Unsafe native integer ${number}`);
  return result;
}
function text(rows, number) {
  const field = one(rows, number, 2, true);
  if (field.value.length > 1024) throw Error("Native name too long");
  return new TextDecoder("utf-8", { fatal: true }).decode(field.value);
}
function provenance(field) {
  return { sha256: sha(field.value), byte_offset: field.dataOffset, byte_length: field.value.length };
}

export function selectArmadaHostiles(index) {
  const selection = new Map();
  for (const row of index?.hostiles ?? []) {
    if (!ARMADA_TYPES.includes(row?.inferred_enemy_type)) continue;
    const raw = row.id;
    if (typeof raw !== "string" && typeof raw !== "number") continue;
    const str = String(raw);
    if (!/^[0-9]+$/.test(str)) continue;
    const id = Number(str);
    if (!Number.isSafeInteger(id) || id <= 0) continue;
    selection.set(id, { inferred_enemy_type: row.inferred_enemy_type, rarity: row.rarity });
  }
  return selection;
}

export function extractNativeArmadaHullGrades(cacheBytes, selection) {
  if (!cacheBytes.length || cacheBytes.length > MAX_BYTES) throw Error("Invalid static cache size");
  const groups = [];
  for (const field of fields(cacheBytes).filter(f => f.number === 1)) {
    if (field.wire !== 2) continue;
    const row = nested(field);
    if (integer(row, 1) === 1) groups.push(nested(one(row, 2, 2, true)));
  }
  if (groups.length !== 1) throw Error(`Expected exactly one static HullSpec group, found ${groups.length}`);
  const hulls = new Map();
  for (const entry of groups[0].filter(f => f.number === 1 && f.wire === 2)) {
    const row = nested(entry);
    const id = integer(row, 1);
    const meta = selection.get(id);
    if (!meta) continue;
    if (hulls.has(id)) throw Error(`Duplicate native HullSpec ${id}`);
    const payload = one(row, 2, 2, true);
    const hull = nested(payload);
    if (integer(hull, 1) !== id) throw Error(`HullSpec payload id mismatch for ${id}`);
    const rarity = integer(hull, 25);
    hulls.set(id, {
      id,
      id_str: text(hull, 2),
      grade: integer(hull, 6),
      hull_type: integer(hull, 4),
      rarity,
      faction_id: integer(hull, 26),
      loca_id: integer(nested(one(hull, 12, 2, true)), 2),
      inferred_enemy_type: meta.inferred_enemy_type,
      index_rarity: meta.rarity ?? null,
      rarity_matches_index: rarity === meta.rarity,
      source: provenance(payload),
    });
  }
  const sorted = [...hulls.values()].sort((a, b) => a.id - b.id);
  const gradeCounts = {};
  for (const h of sorted) gradeCounts[h.grade] = (gradeCounts[h.grade] ?? 0) + 1;
  return {
    schema_version: 1,
    source_kind: "native-armada-hull-grades",
    provenance: {
      cache_sha256: sha(cacheBytes),
      cache_byte_length: cacheBytes.length,
      selected_static_groups: [1],
      schema_revision: "netniV/stfc-mod@e0b8552bc2e8922423c6cdf3ba00ba0a81bf23c0",
      field_binding: "HullSpec fields 1 id, 2 id_str, 4 hull_type, 6 grade, 12 loca_id, 25 rarity, 26 faction_id, as reviewed in scripts/import_native_hostile_snapshot.mjs; level is not read",
      selection: "Hostiles in data/hostiles/index.json whose inferred_enemy_type is solo_armadas, group_armadas or outpost_armadas",
      limitation: "Client configuration is not proof of server combat behavior. Grade is the native HullSpec grade; it is not inferred from level, rarity or name.",
    },
    selected_count: selection.size,
    extracted_count: sorted.length,
    grade_counts: gradeCounts,
    hulls: sorted,
    missing_ids: [...selection.keys()].filter(id => !hulls.has(id)).sort((a, b) => a - b),
  };
}

export function main(args) {
  const usage = "Usage: node scripts/extract_native_armada_hull_grades.mjs <cache.bin> <new-output.json> [--root <repo-root>]";
  const positional = [];
  let root = ROOT;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--root") {
      if (i + 1 >= args.length) throw new Error(usage);
      root = path.resolve(args[++i]);
    } else positional.push(args[i]);
  }
  if (positional.length !== 2) throw new Error(usage);
  const input = path.resolve(positional[0]), output = path.resolve(positional[1]);
  if (input === output) throw new Error("Output must differ from input");
  const stat = fs.statSync(input);
  if (!stat.isFile() || stat.size > MAX_BYTES) throw new Error("Invalid input file");
  const index = JSON.parse(fs.readFileSync(path.join(root, "data", "hostiles", "index.json"), "utf8"));
  const result = extractNativeArmadaHullGrades(fs.readFileSync(input), selectArmadaHostiles(index));
  fs.writeFileSync(output, JSON.stringify(result, null, 2) + "\n", { flag: "wx" });
  const solo = result.hulls.filter(h => h.inferred_enemy_type === "solo_armadas");
  console.log(`Selected ${result.selected_count}, extracted ${result.extracted_count}, missing ${result.missing_ids.length}; grades ${JSON.stringify(result.grade_counts)}; solo armadas grade 6: ${solo.filter(h => h.grade === 6).length}/${solo.length}`);
}
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
