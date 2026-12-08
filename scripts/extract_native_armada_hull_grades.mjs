#!/usr/bin/env node
/** Extract native HullSpec grades for armada hostiles from the game's static client cache.
 * node scripts/extract_native_armada_hull_grades.mjs <cache.bin> <new-output.json> [--root <repo-root>]
 * Reads only static entity groups 1 (HullSpecs) and 12 (ComponentSpecs, when matching upstream
 * component signatures). Never reads player groups.
 */
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { fileURLToPath } from "node:url";
import { fields } from "./inspect_stfc_combat_config.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const MAX_BYTES = 128 * 1024 * 1024;
const ARMADA_TYPES = ["solo_armadas", "group_armadas", "outpost_armadas"];
const NATIVE_SPECIAL_COMPONENT_TYPE = 6;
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
function packedIntegers(rows, number) {
  return rows.filter(f => f.number === number).flatMap(field => {
    if (field.wire === 0) {
      const result = Number(BigInt.asIntN(64, field.value));
      if (!Number.isSafeInteger(result)) throw Error(`Unsafe native integer ${number}`);
      return [result];
    }
    if (field.wire !== 2) throw Error(`Invalid packed wire type ${number}`);
    const out = [];
    for (let i = 0; i < field.value.length;) {
      let value = 0n, shift = 0n, terminated = false;
      for (let n = 0; n < 10 && i < field.value.length; n++) {
        const byte = field.value[i++];
        value |= BigInt(byte & 127) << shift;
        shift += 7n;
        if (!(byte & 128)) { terminated = true; break; }
      }
      const decoded = Number(BigInt.asIntN(64, value));
      if (!terminated || !Number.isSafeInteger(decoded)) throw Error(`Invalid packed native integer ${number}`);
      out.push(decoded);
    }
    return out;
  });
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

function readSpecialComponentIds(group12Rows) {
  const special = new Set();
  for (const entry of group12Rows.filter(f => f.number === 1 && f.wire === 2)) {
    const row = nested(entry);
    const id = integer(row, 1);
    const comp = nested(one(row, 2, 2, true));
    if (integer(comp, 1) === NATIVE_SPECIAL_COMPONENT_TYPE) special.add(id);
  }
  return special;
}

function resolveUpstreamCandidates(candidates, upstream) {
  const upFaction = upstream.faction?.id ?? -1;
  const exact = candidates.filter(h =>
    h.loca_id === upstream.loca_id &&
    h.rarity === upstream.rarity &&
    h.hull_type === upstream.hull_type &&
    h.faction_id === upFaction,
  );
  if (exact.length) return exact;
  const locaRarity = candidates.filter(h =>
    h.loca_id === upstream.loca_id &&
    h.rarity === upstream.rarity,
  );
  if (locaRarity.length) return locaRarity;
  const metaMatch = candidates.filter(h =>
    h.rarity === upstream.rarity &&
    h.hull_type === upstream.hull_type &&
    h.faction_id === upFaction,
  );
  return metaMatch.length ? metaMatch : candidates;
}

export function extractNativeArmadaHullGrades(cacheBytes, selection, upstreamHostiles = null) {
  if (!cacheBytes.length || cacheBytes.length > MAX_BYTES) throw Error("Invalid static cache size");
  const groups1 = [];
  const groups12 = [];
  for (const field of fields(cacheBytes).filter(f => f.number === 1)) {
    if (field.wire !== 2) continue;
    const row = nested(field);
    const groupCode = integer(row, 1);
    if (groupCode === 1) groups1.push(nested(one(row, 2, 2, true)));
    else if (groupCode === 12) groups12.push(nested(one(row, 2, 2, true)));
  }
  if (groups1.length !== 1) throw Error(`Expected exactly one static HullSpec group, found ${groups1.length}`);

  const hasUpstream = upstreamHostiles instanceof Map && upstreamHostiles.size > 0;
  if (hasUpstream && groups12.length !== 1) {
    throw Error(`Expected exactly one static ComponentSpec group, found ${groups12.length}`);
  }
  const specialComponents = hasUpstream ? readSpecialComponentIds(groups12[0]) : new Set();

  const hullById = new Map();
  const hullsBySignature = new Map();
  for (const entry of groups1[0].filter(f => f.number === 1 && f.wire === 2)) {
    const row = nested(entry);
    const hullId = integer(row, 1);
    const meta = selection.get(hullId);
    if (!meta && !hasUpstream) continue;
    if (hullById.has(hullId)) throw Error(`Duplicate native HullSpec ${hullId}`);
    const payload = one(row, 2, 2, true);
    const hull = nested(payload);
    if (integer(hull, 1) !== hullId) throw Error(`HullSpec payload id mismatch for ${hullId}`);
    const defaultComponents = hasUpstream
      ? packedIntegers(hull, 13).filter(cid => cid > 0 && !specialComponents.has(cid))
      : [];
    const parsed = {
      hull_id: hullId,
      id_str: text(hull, 2),
      grade: integer(hull, 6),
      hull_type: integer(hull, 4),
      rarity: integer(hull, 25),
      faction_id: integer(hull, 26),
      loca_id: integer(nested(one(hull, 12, 2, true)), 2),
      source: provenance(payload),
    };
    hullById.set(hullId, parsed);
    if (hasUpstream && defaultComponents.length > 0) {
      const sig = JSON.stringify(defaultComponents);
      if (!hullsBySignature.has(sig)) hullsBySignature.set(sig, []);
      hullsBySignature.get(sig).push(parsed);
    }
  }

  const resolved = [];
  const missingIds = [];
  const ambiguousIds = [];
  for (const id of [...selection.keys()].sort((a, b) => a - b)) {
    const meta = selection.get(id);
    const direct = hullById.get(id);
    if (direct) {
      resolved.push({
        id,
        hull_id: direct.hull_id,
        match_kind: "hull_id",
        id_str: direct.id_str,
        grade: direct.grade,
        hull_type: direct.hull_type,
        rarity: direct.rarity,
        faction_id: direct.faction_id,
        loca_id: direct.loca_id,
        inferred_enemy_type: meta.inferred_enemy_type,
        index_rarity: meta.rarity ?? null,
        rarity_matches_index: direct.rarity === meta.rarity,
        source: direct.source,
      });
      continue;
    }

    const upstream = hasUpstream ? upstreamHostiles.get(id) : null;
    if (!upstream) {
      missingIds.push(id);
      continue;
    }
    const upComps = (upstream.components ?? []).map(c => c?.id).filter(cid => Number.isSafeInteger(cid) && cid > 0);
    const candidates = upComps.length
      ? resolveUpstreamCandidates(hullsBySignature.get(JSON.stringify(upComps)) ?? [], upstream)
      : [];
    if (!candidates.length) {
      missingIds.push(id);
      continue;
    }
    const grades = new Set(candidates.map(c => c.grade));
    if (grades.size !== 1) {
      ambiguousIds.push({ id, candidate_hull_ids: candidates.map(c => c.hull_id), grades: [...grades].sort((a, b) => a - b) });
      continue;
    }
    const sortedCands = [...candidates].sort((a, b) => a.hull_id - b.hull_id);
    const primary = sortedCands[0];
    resolved.push({
      id,
      hull_id: primary.hull_id,
      ...(sortedCands.length > 1 ? { matched_hull_ids: sortedCands.map(c => c.hull_id) } : {}),
      match_kind: "component_signature",
      id_str: primary.id_str,
      grade: primary.grade,
      hull_type: primary.hull_type,
      rarity: primary.rarity,
      faction_id: primary.faction_id,
      loca_id: primary.loca_id,
      inferred_enemy_type: meta.inferred_enemy_type,
      index_rarity: meta.rarity ?? null,
      rarity_matches_index: primary.rarity === meta.rarity,
      source: primary.source,
    });
  }

  if (ambiguousIds.length) {
    throw Error(`Ambiguous armada hull grades for ${JSON.stringify(ambiguousIds)}`);
  }

  const gradeCounts = {};
  for (const h of resolved) gradeCounts[h.grade] = (gradeCounts[h.grade] ?? 0) + 1;
  const selectedStaticGroups = hasUpstream ? [1, 12] : [1];
  return {
    schema_version: 1,
    source_kind: "native-armada-hull-grades",
    provenance: {
      cache_sha256: sha(cacheBytes),
      cache_byte_length: cacheBytes.length,
      selected_static_groups: selectedStaticGroups,
      schema_revision: "netniV/stfc-mod@e0b8552bc2e8922423c6cdf3ba00ba0a81bf23c0",
      field_binding: "HullSpec fields 1 id, 2 id_str, 4 hull_type, 6 grade, 12 loca_id, 13 default_component_ids, 25 rarity, 26 faction_id, plus ComponentSpec field 1 native_type (excluding Special type 6), as reviewed in scripts/import_native_hostile_snapshot.mjs; level is not read",
      selection: "Hostiles in data/hostiles/index.json whose inferred_enemy_type is solo_armadas, group_armadas or outpost_armadas, matched by direct HullSpec id or exact ordered non-Special component signature with loca_id, rarity, hull_type and faction_id",
      limitation: "Client configuration is not proof of server combat behavior. Grade is the native HullSpec grade; it is not inferred from level, rarity or name.",
    },
    selected_count: selection.size,
    extracted_count: resolved.length,
    grade_counts: gradeCounts,
    hulls: resolved,
    missing_ids: missingIds,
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
  const selection = selectArmadaHostiles(index);
  const upstreamDir = path.join(root, "data", "upstream", "data-stfc-space", "hostiles");
  const upstreamHostiles = new Map();
  if (fs.existsSync(upstreamDir)) {
    for (const id of selection.keys()) {
      const upstreamPath = path.join(upstreamDir, `${id}.json`);
      if (fs.existsSync(upstreamPath)) {
        upstreamHostiles.set(id, JSON.parse(fs.readFileSync(upstreamPath, "utf8")));
      }
    }
  }
  const result = extractNativeArmadaHullGrades(fs.readFileSync(input), selection, upstreamHostiles);
  fs.writeFileSync(output, JSON.stringify(result, null, 2) + "\n", { flag: "wx" });
  const solo = result.hulls.filter(h => h.inferred_enemy_type === "solo_armadas");
  console.log(`Selected ${result.selected_count}, extracted ${result.extracted_count}, missing ${result.missing_ids.length}; grades ${JSON.stringify(result.grade_counts)}; solo armadas grade 6: ${solo.filter(h => h.grade === 6).length}/${solo.length}`);
}
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
