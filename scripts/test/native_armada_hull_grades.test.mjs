import test from "node:test";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { extractNativeArmadaHullGrades, main, selectArmadaHostiles } from "../extract_native_armada_hull_grades.mjs";

function varint(value) {
  let n = BigInt(value); const out = [];
  do { out.push(Number(n & 127n) | (n > 127n ? 128 : 0)); n >>= 7n; } while (n);
  return Buffer.from(out);
}
const concat = (...p) => Buffer.concat(p);
const integer = (number, value) => concat(varint(number * 8), varint(value));
const bytes = (number, value) => concat(varint(number * 8 + 2), varint(value.length), value);
const hullPayload = (o) => concat(
  integer(1, o.payloadId ?? o.id), bytes(2, Buffer.from(o.name)), integer(4, o.hullType),
  integer(6, o.grade), bytes(12, concat(integer(1, 7), integer(2, o.loca))),
  integer(25, o.rarity), integer(26, o.faction));
const entry = (id, payload) => bytes(1, concat(integer(1, id), bytes(2, payload)));
const group = (code, entries) => bytes(1, concat(integer(1, code), bytes(2, entries)));
const cache = (entries, extra = []) => concat(
  group(1, concat(...entries)), group(12, entry(100, Buffer.from("other-secret"))),
  bytes(2, Buffer.from("player-secret")), ...extra);

const index = { hostiles: [
  { id: "100", inferred_enemy_type: "solo_armadas", rarity: 3 },
  { id: 200, inferred_enemy_type: "group_armadas", rarity: 2 },
  { id: "300", inferred_enemy_type: "outpost_armadas", rarity: 1 },
  { id: "400", inferred_enemy_type: "solo_armadas", rarity: 1 },
  { id: "500", inferred_enemy_type: "marauders", rarity: 1 },
  { id: "kobayashi_theoretical_damage_sponge", inferred_enemy_type: "group_armadas", rarity: 1 },
] };
const h100 = { id: 100, name: "solo-a", hullType: 4, grade: 6, loca: 11, rarity: 3, faction: 9 };
const h200 = { id: 200, name: "group-b", hullType: 2, grade: 5, loca: 22, rarity: 4, faction: 8 };
const h300 = { id: 300, name: "out-c", hullType: 1, grade: 6, loca: 33, rarity: 1, faction: 7 };
const h500 = { id: 500, name: "unrelated", hullType: 1, grade: 1, loca: 44, rarity: 1, faction: 1 };

test("selection keeps armada types with numeric ids only", () => {
  const sel = selectArmadaHostiles(index);
  assert.deepEqual([...sel.keys()].sort((a, b) => a - b), [100, 200, 300, 400]);
  assert.deepEqual(sel.get(100), { inferred_enemy_type: "solo_armadas", rarity: 3 });
  assert.equal(selectArmadaHostiles({ hostiles: [{ id: "-5", inferred_enemy_type: "solo_armadas" }, { id: "0", inferred_enemy_type: "solo_armadas" }] }).size, 0);
});

test("extraction returns selected hulls with provenance and ignores everything else", () => {
  const p100 = hullPayload(h100);
  const input = cache([entry(100, p100), entry(200, hullPayload(h200)), entry(300, hullPayload(h300)), entry(500, hullPayload(h500))]);
  const out = extractNativeArmadaHullGrades(input, selectArmadaHostiles(index));
  assert.deepEqual(out.hulls.map(h => h.id), [100, 200, 300]);
  const h = out.hulls[0];
  assert.deepEqual([h.id_str, h.grade, h.hull_type, h.rarity, h.faction_id, h.loca_id], ["solo-a", 6, 4, 3, 9, 11]);
  assert.equal(h.inferred_enemy_type, "solo_armadas");
  assert.equal(h.rarity_matches_index, true);
  assert.equal(h.source.byte_length, p100.length);
  assert.ok(input.subarray(h.source.byte_offset, h.source.byte_offset + h.source.byte_length).equals(p100));
  assert.equal(h.source.sha256, crypto.createHash("sha256").update(p100).digest("hex"));
  assert.deepEqual(out.grade_counts, { 5: 1, 6: 2 });
  assert.equal(out.selected_count, 4);
  assert.equal(out.extracted_count, 3);
  assert.deepEqual(out.missing_ids, [400]);
  assert.deepEqual(out.provenance.selected_static_groups, [1]);
  assert.equal(out.provenance.cache_sha256, crypto.createHash("sha256").update(input).digest("hex"));
  assert.equal(out.provenance.cache_byte_length, input.length);
  const json = JSON.stringify(out);
  assert.ok(!json.includes("secret"));
  assert.ok(!json.includes("unrelated"));
});

test("rarity_matches_index is false when rarities differ", () => {
  const out = extractNativeArmadaHullGrades(cache([entry(200, hullPayload(h200))]), selectArmadaHostiles(index));
  assert.equal(out.hulls[0].rarity, 4);
  assert.equal(out.hulls[0].index_rarity, 2);
  assert.equal(out.hulls[0].rarity_matches_index, false);
});

test("output is deterministic and sorted by id", () => {
  const input = cache([entry(300, hullPayload(h300)), entry(100, hullPayload(h100))]);
  const sel = selectArmadaHostiles(index);
  const a = extractNativeArmadaHullGrades(input, sel);
  assert.deepEqual(extractNativeArmadaHullGrades(input, sel), a);
  assert.deepEqual(a.hulls.map(h => h.id), [100, 300]);
});

test("payload id mismatch, duplicates and group count problems throw", () => {
  const sel = selectArmadaHostiles(index);
  assert.throws(() => extractNativeArmadaHullGrades(cache([entry(100, hullPayload({ ...h100, payloadId: 101 }))]), sel), /mismatch/);
  assert.throws(() => extractNativeArmadaHullGrades(cache([entry(100, hullPayload(h100)), entry(100, hullPayload(h100))]), sel), /Duplicate/);
  assert.throws(() => extractNativeArmadaHullGrades(group(12, Buffer.alloc(0)), sel), /exactly one/);
  assert.throws(() => extractNativeArmadaHullGrades(cache([], [group(1, Buffer.alloc(0))]), sel), /exactly one/);
  assert.throws(() => extractNativeArmadaHullGrades(Buffer.alloc(0), sel), /size/);
});

test("main refuses input as output and refuses to overwrite", () => {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  fs.mkdirSync(path.join(root, "target"), { recursive: true });
  const dir = fs.mkdtempSync(path.join(root, "target", "armada-grades-"));
  try {
    fs.mkdirSync(path.join(dir, "data", "hostiles"), { recursive: true });
    fs.writeFileSync(path.join(dir, "data", "hostiles", "index.json"), JSON.stringify(index));
    const input = path.join(dir, "cache.bin"), output = path.join(dir, "out.json");
    fs.writeFileSync(input, cache([entry(100, hullPayload(h100))]));
    assert.throws(() => main([input, input, "--root", dir]), /differ/);
    const log = console.log; console.log = () => {};
    try { main([input, output, "--root", dir]); } finally { console.log = log; }
    assert.equal(JSON.parse(fs.readFileSync(output, "utf8")).extracted_count, 1);
    assert.throws(() => main([input, output, "--root", dir]), /EEXIST/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
