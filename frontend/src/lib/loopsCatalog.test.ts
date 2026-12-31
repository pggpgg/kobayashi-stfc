import { describe, expect, it } from "vitest";
import hostilesIndexJson from "../../../data/hostiles/index.json";
import hostileSummary from "../../../data/upstream/data-stfc-space/summary-hostile.json";
import systemTranslations from "../../../data/upstream/data-stfc-space/translations-systems.json";
import type { HostileListItem } from "./api";
import {
  chainGrindForLoopGoal,
  defaultLoopVariantId,
  FUTURE_PATTERN_EXEMPTIONS,
  hostileLabel,
  hostileMatchesLoop,
  LOOP_CATALOG,
  loopGoal,
  resolveLoopHostiles,
  resolveLoopHostilesAscending,
  resolveLoopHostilesAscendingForVariant,
  resolveLoopHostilesForVariant,
  splitLoopName,
} from "./loopsCatalog";

/**
 * The real installed hostile catalog, not fixtures.
 *
 * A loop is only as good as its patterns still matching live upstream names, and
 * synthetic fixtures cannot catch drift by construction — every dead pattern this
 * suite found (`apex-raiders`, `eclipse`) passed the fixture-based tests.
 *
 * The API enriches the compact index with spawn locations, warp, and positive
 * drops from the upstream summary. Include these so unspawned records are
 * distinguishable from their farmable counterparts.
 */
interface CatalogSpawn {
  id: number;
  systems: number[];
  warp: number;
  resources: { min: number; max: number }[];
}
const catalogSpawns: CatalogSpawn[] = hostileSummary;
const systemNames = new Map(
  systemTranslations
    .filter((row) => row.key === "title")
    .map((row) => [Number(row.id), row.text]),
);
const spawnsById = new Map(catalogSpawns.map((row) => [String(row.id), row]));
const installedHostiles: HostileListItem[] = (
  hostilesIndexJson as { hostiles: HostileListItem[] }
).hostiles.map((hostile) => {
  const spawn = spawnsById.get(hostile.id);
  if (!spawn) return hostile;
  return {
    ...hostile,
    system_names: spawn.systems.map((id) => systemNames.get(id) ?? String(id)),
    warp: spawn.warp,
    has_loot: spawn.resources.some((drop) => drop.min > 0 || drop.max > 0),
  };
});

function hostile(
  id: string,
  name: string,
  level: number,
  shipClass = "explorer",
): HostileListItem {
  return {
    id,
    hostile_name: name,
    level,
    ship_class: shipClass,
  };
}

function findLoop(id: string) {
  const loop = LOOP_CATALOG.find((candidate) => candidate.id === id);
  if (!loop) throw new Error(`Missing loop ${id}`);
  return loop;
}

describe("loops catalog", () => {
  it("separates spawned Transogen chasers and excludes unrelated Suliban", () => {
    const ordinary = findLoop("transogen");
    const epic = findLoop("transogen-epic");
    expect(epic.shipPolicy).toBe("required");
    expect(epic.specialtyShipIds).toEqual(["serene_squall"]);
    expect(ordinary.shipPolicy).toBe("recommended");
    for (const [loop, variant, levels] of [
      [ordinary, "transport", [32, 36, 40, 42, 46, 52, 56, 62, 68]],
      [ordinary, "runner", [46, 50, 56, 60, 62, 66, 68, 70]],
      [
        epic,
        null,
        [
          30, 32, 36, 40, 42, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64, 66, 68,
          70,
        ],
      ],
    ] as const) {
      const targets = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variant,
      );
      expect(targets.map((h) => h.level)).toEqual(levels);
      expect(
        hostileMatchesLoop({ ...targets[0], hostile_tags: [] }, loop),
      ).toBe(false);
      expect(hostileMatchesLoop({ ...targets[0], has_loot: false }, loop)).toBe(
        false,
      );
      expect(
        hostileMatchesLoop({ ...targets[0], system_names: [] }, loop),
      ).toBe(false);
      expect(
        hostileMatchesLoop(
          { ...targets[0], hostile_name: "Suliban Patrol" },
          loop,
        ),
      ).toBe(false);
    }
  });

  it("matches representative researched gameplay loops", () => {
    const cases = [
      ["actian", "Actian Apex"],
      ["jem-hadar", "Jem'Hadar Fighter"],
      ["swarm", "SWARM CLUSTER"],
      ["freebooter", "Freebooter Battleship"],
      ["xindi-aquatic", "Xindi-Aquatic Cruiser"],
      ["xindi-aquatic-enhanced", "Xindi-Aquatic Enhanced Cruiser"],
      ["silent-enemies", "SILENT ENEMY"],
      ["augment-exiles", "Hijacked D7 Class"],
      ["augment-exiles", "DY-200-class"],
    ] as const;

    for (const [loopId, name] of cases) {
      const loop = findLoop(loopId);
      expect(hostileMatchesLoop(hostile("1", name, 50), loop)).toBe(true);
    }
  });

  it("keeps overlapping Xindi-Aquatic levels on separate climb ladders", () => {
    const hostiles = [
      hostile("enhanced-41", "Xindi-Aquatic Enhanced Cruiser", 41),
      hostile("cruiser-42", "Xindi-Aquatic Cruiser", 42),
      hostile("scout-34", "Xindi-Aquatic Scout", 34),
      hostile("cruiser-40", "Xindi-Aquatic Cruiser", 40),
    ];

    expect(
      resolveLoopHostilesAscending(hostiles, findLoop("xindi-aquatic")).map(
        ({ id }) => id,
      ),
    ).toEqual(["scout-34", "cruiser-40", "cruiser-42"]);
    expect(
      resolveLoopHostilesAscending(
        hostiles,
        findLoop("xindi-aquatic-enhanced"),
      ).map(({ id }) => id),
    ).toEqual(["enhanced-41"]);
  });

  it("sorts the ladder high-to-low and deduplicates equivalent upstream rows", () => {
    const loop = findLoop("freebooter");
    const result = resolveLoopHostiles(
      [
        hostile("low", "Freebooter Explorer", 43),
        hostile("high-a", "Freebooter Explorer", 57),
        hostile("high-duplicate", "Freebooter Explorer", 57),
        hostile("high-spawn-variant", "Freebooter Explorer ⇁", 57),
        hostile("other", "Federation Patrol", 60),
      ],
      loop,
    );

    expect(result.map((row) => row.id)).toEqual(["high-a", "low"]);
  });

  it("#414 selects the Yoton farming variant over the no-loot ghost regardless of catalog order", () => {
    const loop = findLoop("xindi-aquatic");
    const ghost: HostileListItem = {
      id: "3294438884",
      hostile_name: "Xindi-Aquatic Cruiser",
      display_name: "Xindi-Aquatic Cruiser",
      level: 62,
      ship_class: "interceptor",
      system_names: [],
      warp: 0,
      has_loot: false,
      primary_resource_name: null,
    };
    const yoton: HostileListItem = {
      id: "3919830203",
      hostile_name: "Xindi-Aquatic Cruiser",
      display_name: "Xindi-Aquatic Cruiser",
      level: 62,
      ship_class: "interceptor",
      system_names: ["Yoton"],
      warp: 1000,
      has_loot: true,
      primary_resource_name: "Tech Module",
    };

    const ghostFirst = resolveLoopHostiles([ghost, yoton], loop);
    const yotonFirst = resolveLoopHostiles([yoton, ghost], loop);

    expect(ghostFirst.map((row) => row.id)).toEqual(["3919830203"]);
    expect(yotonFirst.map((row) => row.id)).toEqual(["3919830203"]);
  });

  it("#415 maps repeat-kill survival and farming loot goals to distinct chain objectives", () => {
    expect(chainGrindForLoopGoal("kills_per_hull")).toEqual({
      enabled: true,
      kills_target: 5,
      secondary: "min_hull_damage",
    });
    expect(chainGrindForLoopGoal("farming_loot")).toEqual({
      enabled: true,
      kills_target: 5,
      secondary: "max_expected_loot",
    });
    expect(chainGrindForLoopGoal("one_round")).toBeUndefined();
    expect(chainGrindForLoopGoal("loot_per_hull")).toBeUndefined();
    expect(loopGoal("loot_per_hull").objective).toBe("loot_per_hull");
    expect(
      LOOP_CATALOG.every((loop) => loop.goals.includes("loot_per_hull")),
    ).toBe(true);
  });

  it("applies the [Species] naming scheme and splits optional species tags cleanly", () => {
    expect(LOOP_CATALOG).toHaveLength(30);
    const untaggedIds = LOOP_CATALOG.filter((loop) => !loop.speciesTag).map(
      (loop) => loop.id,
    );
    expect(untaggedIds.sort()).toEqual(["formation-armadas", "silent-enemies"]);

    for (const loop of LOOP_CATALOG) {
      const split = splitLoopName(loop);
      if (loop.speciesTag) {
        expect(loop.name.startsWith(`${loop.speciesTag} `)).toBe(true);
        expect(split).toEqual({
          speciesTag: loop.speciesTag,
          remainder: loop.name.slice(loop.speciesTag.length),
        });
        expect(split.remainder.startsWith(" ")).toBe(true);
      } else {
        expect(split).toEqual({ speciesTag: null, remainder: loop.name });
      }
    }
  });

  it("orders the climb ladder lowest level first", () => {
    const loop = findLoop("actian");
    const descending = resolveLoopHostiles(
      [
        hostile("low", "Actian Chrysalis", 20),
        hostile("high", "Actian Chrysalis", 40),
      ],
      loop,
    );
    const ascending = resolveLoopHostilesAscending(
      [
        hostile("low", "Actian Chrysalis", 20),
        hostile("high", "Actian Chrysalis", 40),
      ],
      loop,
    );
    expect(ascending.map((row) => row.id)).toEqual(
      [...descending].reverse().map((row) => row.id),
    );
    expect(ascending[0]?.level).toBeLessThan(
      ascending[ascending.length - 1]?.level ?? 0,
    );
  });
});

describe("loops catalog liveness against the installed hostile catalog", () => {
  it("loads the real hostile index", () => {
    expect(installedHostiles.length).toBeGreaterThan(1000);
  });

  it.each(
    LOOP_CATALOG.map((loop) => [loop.id, loop] as const),
  )("%s resolves at least one live hostile", (_id, loop) => {
    expect(resolveLoopHostiles(installedHostiles, loop).length).toBeGreaterThan(
      0,
    );
  });

  /**
   * Per-*pattern* liveness, which is the assertion that actually catches drift: a
   * loop with several patterns stays green on the per-loop check above even when
   * individual patterns are dead, which is exactly how `eclipse` (`/eclipse/i`) and
   * `faction-armadas` (Klingon/Romulan) hid.
   */
  it.each(
    LOOP_CATALOG.flatMap((loop) =>
      (loop.hostilePatterns ?? [])
        .map((pattern, index) => ({ loop, pattern, index }))
        .filter(
          ({ index }) =>
            !(FUTURE_PATTERN_EXEMPTIONS[loop.id] ?? []).includes(index),
        )
        .map(
          ({ loop: l, pattern, index }) =>
            [`${l.id}[${index}] ${String(pattern)}`, l, pattern] as const,
        ),
    ),
  )("%s matches at least one live hostile", (_label, loop, pattern) => {
    const matched = installedHostiles.some(
      (candidate) =>
        pattern.test(hostileLabel(candidate)) &&
        !loop.excludePatterns?.some((exclude) =>
          exclude.test(hostileLabel(candidate)),
        ),
    );
    expect(matched).toBe(true);
  });

  /**
   * A "Target hostile" option that resolves nothing renders an empty ladder, the
   * same failure the per-pattern check above catches for whole loops.
   */
  it.each(
    LOOP_CATALOG.flatMap((loop) =>
      (loop.hostileVariants ?? []).map(
        (variant) => [`${loop.id}/${variant.id}`, loop, variant.id] as const,
      ),
    ),
  )("%s target resolves at least one live hostile", (_label, loop, id) => {
    expect(
      resolveLoopHostilesForVariant(installedHostiles, loop, id).length,
    ).toBeGreaterThan(0);
  });

  it("resolves only the twelve requested Mirror Universe targets", () => {
    const loop = findLoop("mu-rep-grind");
    const ladder = resolveLoopHostiles(installedHostiles, loop);

    expect(ladder.map((row) => row.level)).toEqual([
      70, 68, 65, 61, 60, 58, 55, 51, 50, 48, 45, 40,
    ]);
    expect(ladder.map((row) => row.id)).toEqual([
      "383046647",
      "2376900965",
      "1381341814",
      "3162073836",
      "2578891593",
      "1267206309",
      "3496577958",
      "607623533",
      "4152973142",
      "2864818937",
      "2013385428",
      "2016644127",
    ]);
  });

  it("resolves all three farmable Gorn families at each of the 14 hunting grounds", () => {
    const loop = findLoop("gorn-hunters");
    const grounds = [
      [40, "Pentasto", 70],
      [43, "Heloderma", 75],
      [46, "Daboia", 120],
      [49, "Dendroa", 160],
      [51, "Malaco", 185],
      [53, "Varanus", 255],
      [56, "Temminck", 355],
      [60, "Cirriped", 500],
      [61, "Trias", 900],
      [63, "Juras", 1100],
      [65, "Cretac", 1250],
      [66, "Ophio", 1300],
      [68, "Pteros", 1495],
      [70, "Rioha", 1495],
    ];
    const all = resolveLoopHostilesForVariant(installedHostiles, loop);
    expect(defaultLoopVariantId(loop)).toBe("all");
    expect(all).toHaveLength(42);
    for (const [name, shipClass] of [
      ["Acrocanth", "battleship"],
      ["Macronyx", "interceptor"],
      ["Pteran", "explorer"],
    ]) {
      const family = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        name.toLowerCase(),
      );
      expect(
        family.map((row) => [
          row.level,
          row.system_names?.join(", "),
          row.warp,
        ]),
      ).toEqual(grounds);
      expect(
        family.every(
          (row) =>
            row.hostile_name === name &&
            row.ship_class === shipClass &&
            row.has_loot,
        ),
      ).toBe(true);
      expect(all.filter((row) => row.hostile_name === name)).toEqual(
        [...family].reverse(),
      );
    }
  });

  it("resolves the Frontier Raider ladder that shipped dead as 'Apex Raider'", () => {
    const loop = findLoop("apex-raiders");
    expect(resolveLoopHostiles(installedHostiles, loop).length).toBeGreaterThan(
      0,
    );
  });

  it("resolves the Augment Exiles (U.S.S. Reliant) ladder across all five Exile hostile families", () => {
    const loop = findLoop("augment-exiles");
    const ladder = resolveLoopHostiles(installedHostiles, loop);

    expect(loop.specialtyShipIds).toEqual(["uss_reliant"]);
    expect(defaultLoopVariantId(loop)).toBe("hijacked-d7");
    expect(ladder.length).toBe(96);
    expect(Math.min(...ladder.map((row) => row.level))).toBe(26);
    expect(Math.max(...ladder.map((row) => row.level))).toBe(70);
    for (const family of [
      "Hijacked D3 Class",
      "Hijacked D7 Class",
      "Hijacked Legionary",
      "Hijacked U.S.S. Mayflower",
      "DY-200-class",
    ]) {
      expect(ladder.some((row) => hostileLabel(row) === family)).toBe(true);
    }

    // Default variant is Hijacked D7 Class (23 auto-grind pursuit targets, L26..70).
    const defaultD7 = resolveLoopHostilesForVariant(installedHostiles, loop);
    expect(defaultD7.length).toBe(23);
    expect(
      defaultD7.every((row) => hostileLabel(row) === "Hijacked D7 Class"),
    ).toBe(true);

    const regular = resolveLoopHostilesForVariant(
      installedHostiles,
      loop,
      "hijacked-regular",
    );
    expect(regular.length).toBe(69);

    const dy200 = resolveLoopHostilesForVariant(
      installedHostiles,
      loop,
      "dy-200",
    );
    expect(dy200.length).toBe(4);

    const all = resolveLoopHostilesForVariant(installedHostiles, loop, "all");
    expect(all.length).toBe(96);
  });

  it("filters loop hostiles by optional shipClasses on variants", () => {
    const loop = findLoop("polaron-prototypes");
    const samples = [
      hostile("fed-bs", "Federation Polaron Prototype ∃", 51, "battleship"),
      hostile("fed-ex", "Federation Polaron Prototype ∃", 51, "explorer"),
      hostile("kling-int", "Klingon Polaron Prototype ∃", 51, "interceptor"),
    ];
    expect(
      resolveLoopHostilesForVariant(samples, loop, "fed-battleship").map(
        ({ id }) => id,
      ),
    ).toEqual(["fed-bs"]);
    expect(
      resolveLoopHostilesForVariant(samples, loop, "klingon-interceptor").map(
        ({ id }) => id,
      ),
    ).toEqual(["kling-int"]);
  });

  it("resolves Polaron Prototypes across all 9 faction × class variants (L51–80) and excludes Strongholds", () => {
    const loop = findLoop("polaron-prototypes");
    expect(defaultLoopVariantId(loop)).toBe("all");

    const all = resolveLoopHostilesForVariant(installedHostiles, loop, "all");
    expect(all).toHaveLength(270);
    expect(Math.min(...all.map((row) => row.level))).toBe(51);
    expect(Math.max(...all.map((row) => row.level))).toBe(80);
    expect(all.some((row) => /stronghold/i.test(hostileLabel(row)))).toBe(
      false,
    );

    const expectedLevels = Array.from({ length: 30 }, (_, idx) => 51 + idx);
    const variantSpecs = [
      ["fed-battleship", "Federation Polaron Prototype", "battleship"],
      ["fed-explorer", "Federation Polaron Prototype", "explorer"],
      ["fed-interceptor", "Federation Polaron Prototype", "interceptor"],
      ["klingon-battleship", "Klingon Polaron Prototype", "battleship"],
      ["klingon-explorer", "Klingon Polaron Prototype", "explorer"],
      ["klingon-interceptor", "Klingon Polaron Prototype", "interceptor"],
      ["romulan-battleship", "Romulan Polaron Prototype", "battleship"],
      ["romulan-explorer", "Romulan Polaron Prototype", "explorer"],
      ["romulan-interceptor", "Romulan Polaron Prototype", "interceptor"],
    ] as const;

    for (const [variantId, namePrefix, shipClass] of variantSpecs) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(expectedLevels);
      expect(
        ladder.every(
          (row) =>
            hostileLabel(row).startsWith(namePrefix) &&
            row.ship_class === shipClass &&
            row.has_loot === true,
        ),
      ).toBe(true);
    }
  });

  it("climbs the 51 spawned Polaron Solo Squadrons together or by faction", () => {
    const loop = findLoop("polaron-solo-squadrons");
    expect(loop.engagement).toBe("solo_armada");
    expect(loop.defaultGoalId).toBe("damage_dealt");
    expect(loop.climbContinuesOnContested).toBe(true);
    expect(defaultLoopVariantId(loop)).toBe("all");
    const all = resolveLoopHostilesForVariant(installedHostiles, loop, "all");
    expect(all).toHaveLength(51);
    const ids = new Set<string>();
    for (const [variant, faction] of [
      ["fed", "Federation"],
      ["klingon", "Klingon"],
      ["romulan", "Romulan"],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variant,
      );
      expect(ladder.map((row) => row.level)).toEqual([
        51, 53, 55, 57, 59, 61, 63, 65, 67, 69, 70, 71, 72, 73, 75, 77, 79,
      ]);
      for (const row of ladder) {
        expect(hostileLabel(row)).toBe(`${faction} Polaron Solo Squadron`);
        expect(row.inferred_enemy_type).toBe("invading_entities");
        expect(row.has_loot).toBe(true);
        expect(row.system_names?.length).toBeGreaterThan(0);
        ids.add(row.id);
      }
    }
    expect(ids).toEqual(new Set(all.map((row) => row.id)));
    expect(hostileMatchesLoop({ ...all[0], hostile_tags: [] }, loop)).toBe(
      false,
    );
    expect(hostileMatchesLoop({ ...all[0], has_loot: false }, loop)).toBe(
      false,
    );
    expect(hostileMatchesLoop({ ...all[0], system_names: [] }, loop)).toBe(
      false,
    );
    expect(
      hostileMatchesLoop(
        { ...all[0], display_name: "Federation Polaron Raid Squadron" },
        loop,
      ),
    ).toBe(false);
  });

  it("keeps Polaron armadas (Strongholds) separate from Polaron Prototypes and resolves all 6 targets", () => {
    const armadas = findLoop("polaron-armadas");
    const prototypes = findLoop("polaron-prototypes");

    expect(armadas.engagement).toBe("armada");
    expect(armadas.defaultGoalId).toBe("damage_dealt");
    expect(armadas.climbContinuesOnContested).toBe(true);
    expect(defaultLoopVariantId(armadas)).toBe("all");

    const allStrongholds = resolveLoopHostilesForVariant(
      installedHostiles,
      armadas,
      "all",
    );
    expect(allStrongholds.map((row) => row.id).sort()).toEqual(
      [
        "1086833165",
        "201507216",
        "2110554112",
        "252424316",
        "25478842",
        "3823030280",
      ].sort(),
    );
    expect(
      allStrongholds.some((row) => /prototype/i.test(hostileLabel(row))),
    ).toBe(false);

    // Strict separation: neither loop matches the other's targets.
    const allPrototypes = resolveLoopHostilesForVariant(
      installedHostiles,
      prototypes,
      "all",
    );
    expect(
      allPrototypes.some((row) => /stronghold/i.test(hostileLabel(row))),
    ).toBe(false);

    expect(
      resolveLoopHostilesForVariant(installedHostiles, armadas, "stronghold")
        .map((row) => row.id)
        .sort(),
    ).toEqual(["2110554112", "25478842", "3823030280"]);
    expect(
      resolveLoopHostilesForVariant(
        installedHostiles,
        armadas,
        "open-stronghold",
      )
        .map((row) => row.id)
        .sort(),
    ).toEqual(["1086833165", "201507216", "252424316"]);
    expect(
      resolveLoopHostilesForVariant(installedHostiles, armadas, "fed")
        .map((row) => row.id)
        .sort(),
    ).toEqual(["1086833165", "25478842"]);
  });

  it("gives QC Continuum Solo Armadas Borg Type 03.0, 03.1, and 03.2 and removes them from BRG Solo Armadas", () => {
    const revenantLoop = findLoop("ss-revenant-q-continuum-solo-armadas");
    const borgLoop = findLoop("borg-solo-armadas");

    expect(revenantLoop.speciesTag).toBe("QC");
    expect(revenantLoop.name).toBe("QC Continuum Solo Armadas SS Revenant");
    expect(revenantLoop.engagement).toBe("solo_armada");
    expect(revenantLoop.shipPolicy).toBe("recommended");
    expect(revenantLoop.specialtyShipIds).toEqual(["ss_revenant"]);
    expect(revenantLoop.defaultGoalId).toBe("no_hits");
    expect(defaultLoopVariantId(revenantLoop)).toBe("all");
    expect(revenantLoop.hostileVariants?.map((variant) => variant.id)).toEqual([
      "all",
      "borg-type-03-0",
      "borg-type-03-1",
      "borg-type-03-2",
    ]);

    const allType03 = resolveLoopHostilesForVariant(
      installedHostiles,
      revenantLoop,
      "all",
    );
    expect(allType03).toHaveLength(23);

    const variantSpecs = [
      ["borg-type-03-0", "Borg Type 03.0", [42, 44, 46, 48, 50]],
      [
        "borg-type-03-1",
        "Borg Type 03.1",
        [44, 46, 48, 50, 52, 54, 56, 58, 60],
      ],
      [
        "borg-type-03-2",
        "Borg Type 03.2",
        [54, 56, 58, 60, 62, 64, 66, 68, 70],
      ],
    ] as const;

    const seenIds = new Set<string>();
    for (const [variantId, expectedName, expectedLevels] of variantSpecs) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        revenantLoop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(expectedLevels);
      for (const row of ladder) {
        expect(hostileLabel(row)).toBe(expectedName);
        expect(row.inferred_enemy_type).toBe("solo_armadas");
        expect(row.has_loot).toBe(true);
        expect(row.system_names?.length).toBeGreaterThan(0);
        seenIds.add(row.id);
      }
    }
    expect(seenIds).toEqual(new Set(allType03.map((row) => row.id)));

    // Strictly excludes non-Type-03 targets (Polygons, Spheres, Outposts, Assimilated).
    expect(
      allType03.every((row) => /^Borg Type 03\.[012]$/.test(hostileLabel(row))),
    ).toBe(true);

    // BRG Solo Armadas keeps spheres/outposts/conquerors and excludes Borg Type 03 and Borg Polygons.
    expect(borgLoop.speciesTag).toBe("BRG");
    expect(borgLoop.name).toBe("BRG Solo Armadas Borg Cube");
    const borgTargets = resolveLoopHostiles(installedHostiles, borgLoop);
    expect(borgTargets.length).toBeGreaterThan(0);
    expect(
      borgTargets.some((row) => /borg type 03/i.test(hostileLabel(row))),
    ).toBe(false);
    expect(
      borgTargets.some((row) => /borg polygon/i.test(hostileLabel(row))),
    ).toBe(false);
    expect(
      borgTargets.some((row) => /borg sphere/i.test(hostileLabel(row))),
    ).toBe(true);
  });

  it("gives QC Continuum Group Armadas Borg Polygon 1.0, 1.1, and 1.2 as group armadas for SS Revenant", () => {
    const groupLoop = findLoop("qc-continuum-group-armadas");
    const soloLoop = findLoop("ss-revenant-q-continuum-solo-armadas");
    const borgLoop = findLoop("borg-solo-armadas");

    expect(groupLoop.speciesTag).toBe("QC");
    expect(groupLoop.name).toBe("QC Continuum Group Armadas SS Revenant");
    expect(groupLoop.engagement).toBe("armada");
    expect(groupLoop.minOps).toBe(42);
    expect(groupLoop.shipPolicy).toBe("recommended");
    expect(groupLoop.specialtyShipIds).toEqual(["ss_revenant"]);
    expect(groupLoop.defaultGoalId).toBe("damage_dealt");
    expect(groupLoop.climbContinuesOnContested).toBe(true);
    expect(defaultLoopVariantId(groupLoop)).toBe("all");
    expect(groupLoop.hostileVariants?.map((variant) => variant.id)).toEqual([
      "all",
      "borg-polygon-1-0",
      "borg-polygon-1-1",
      "borg-polygon-1-2",
    ]);

    const allPolygons = resolveLoopHostilesForVariant(
      installedHostiles,
      groupLoop,
      "all",
    );
    expect(allPolygons).toHaveLength(23);

    const variantSpecs = [
      ["borg-polygon-1-0", "Borg Polygon 1.0", [42, 44, 46, 48, 50]],
      [
        "borg-polygon-1-1",
        "Borg Polygon 1.1",
        [44, 46, 48, 50, 52, 54, 56, 58, 60],
      ],
      [
        "borg-polygon-1-2",
        "Borg Polygon 1.2",
        [54, 56, 58, 60, 62, 64, 66, 68, 70],
      ],
    ] as const;

    const seenIds = new Set<string>();
    for (const [variantId, expectedName, expectedLevels] of variantSpecs) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        groupLoop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(expectedLevels);
      for (const row of ladder) {
        expect(hostileLabel(row)).toBe(expectedName);
        expect(row.inferred_enemy_type).toBe("group_armadas");
        expect(row.has_loot).toBe(true);
        expect(row.system_names?.length).toBeGreaterThan(0);
        seenIds.add(row.id);
      }
    }
    expect(seenIds).toEqual(new Set(allPolygons.map((row) => row.id)));
    expect(
      allPolygons.every((row) =>
        /^Borg Polygon 1\.[012]$/.test(hostileLabel(row)),
      ),
    ).toBe(true);

    // Strictly disjoint from solo Q Continuum and BRG Solo Armadas.
    const soloIds = new Set(
      resolveLoopHostiles(installedHostiles, soloLoop).map((row) => row.id),
    );
    const borgIds = new Set(
      resolveLoopHostiles(installedHostiles, borgLoop).map((row) => row.id),
    );
    for (const id of seenIds) {
      expect(soloIds.has(id)).toBe(false);
      expect(borgIds.has(id)).toBe(false);
    }
  });

  it("resolves QC Continuum Chaos Module SS Revenant across all 3 Assimilated Q-Continuum hostile classes", () => {
    const chaosLoop = findLoop("qc-continuum-chaos-module");
    const soloLoop = findLoop("ss-revenant-q-continuum-solo-armadas");
    const groupLoop = findLoop("qc-continuum-group-armadas");

    expect(chaosLoop.speciesTag).toBe("QC");
    expect(chaosLoop.name).toBe("QC Continuum Chaos Module SS Revenant");
    expect(chaosLoop.engagement).toBe("hostile");
    expect(chaosLoop.minOps).toBe(38);
    expect(chaosLoop.shipPolicy).toBe("recommended");
    expect(chaosLoop.specialtyShipIds).toEqual(["ss_revenant"]);
    expect(chaosLoop.defaultGoalId).toBe("loot_per_hull");
    expect(defaultLoopVariantId(chaosLoop)).toBe("all");
    expect(chaosLoop.hostileVariants?.map((variant) => variant.id)).toEqual([
      "all",
      "assimilated-coryn",
      "assimilated-prohibitor",
      "assimilated-frohmun",
    ]);

    const allChaos = resolveLoopHostilesForVariant(
      installedHostiles,
      chaosLoop,
      "all",
    );
    expect(allChaos).toHaveLength(51);

    const expectedLevels = [
      38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64, 66, 68, 70,
    ];
    const seenIds = new Set<string>();
    for (const [variantId, expectedName, expectedClass] of [
      ["assimilated-coryn", "Assimilated Coryn-class", "explorer"],
      ["assimilated-prohibitor", "Assimilated Prohibitor-class", "interceptor"],
      ["assimilated-frohmun", "Assimilated Frohmun-class", "battleship"],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        chaosLoop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(expectedLevels);
      for (const row of ladder) {
        expect(hostileLabel(row)).toBe(expectedName);
        expect(row.ship_class).toBe(expectedClass);
        expect(row.has_loot).toBe(true);
        expect(row.system_names?.length).toBeGreaterThan(0);
        seenIds.add(row.id);
      }
    }
    expect(seenIds).toEqual(new Set(allChaos.map((row) => row.id)));

    const soloIds = new Set(
      resolveLoopHostiles(installedHostiles, soloLoop).map((row) => row.id),
    );
    const groupIds = new Set(
      resolveLoopHostiles(installedHostiles, groupLoop).map((row) => row.id),
    );
    for (const id of seenIds) {
      expect(soloIds.has(id)).toBe(false);
      expect(groupIds.has(id)).toBe(false);
    }
  });

  it("resolves MU Omega-Trellium NSEA Protector across all 54 Omega-Trellium hostiles and variants", () => {
    const omegaLoop = findLoop("mu-omega-trellium");
    const repLoop = findLoop("mu-rep-grind");

    expect(omegaLoop.speciesTag).toBe("MU");
    expect(omegaLoop.name).toBe("MU Omega-Trellium NSEA Protector");
    expect(omegaLoop.engagement).toBe("hostile");
    expect(omegaLoop.minOps).toBe(40);
    expect(omegaLoop.shipPolicy).toBe("recommended");
    expect(omegaLoop.specialtyShipIds).toEqual(["nsea_protector"]);
    expect(omegaLoop.defaultGoalId).toBe("loot_per_hull");
    expect(defaultLoopVariantId(omegaLoop)).toBe("all");
    expect(omegaLoop.hostileVariants?.map((variant) => variant.id)).toEqual([
      "all",
      "battleship",
      "explorer",
      "interceptor",
      "imperial",
      "romulan",
      "alliance",
      "alliance-veteran",
    ]);

    const allOmega = resolveLoopHostilesForVariant(
      installedHostiles,
      omegaLoop,
      "all",
    );
    expect(allOmega).toHaveLength(54);
    for (const row of allOmega) {
      expect(row.has_loot).toBe(true);
      expect(row.system_names?.length).toBeGreaterThan(0);
    }

    for (const shipClass of [
      "battleship",
      "explorer",
      "interceptor",
    ] as const) {
      const classTargets = resolveLoopHostilesForVariant(
        installedHostiles,
        omegaLoop,
        shipClass,
      );
      expect(classTargets).toHaveLength(18);
      expect(classTargets.every((row) => row.ship_class === shipClass)).toBe(
        true,
      );
    }

    expect(
      resolveLoopHostilesForVariant(installedHostiles, omegaLoop, "imperial"),
    ).toHaveLength(15);
    expect(
      resolveLoopHostilesForVariant(installedHostiles, omegaLoop, "romulan"),
    ).toHaveLength(3);
    expect(
      resolveLoopHostilesForVariant(installedHostiles, omegaLoop, "alliance"),
    ).toHaveLength(18);
    expect(
      resolveLoopHostilesForVariant(
        installedHostiles,
        omegaLoop,
        "alliance-veteran",
      ),
    ).toHaveLength(18);

    // Disjoint from MU Rep Grind (Planet Harvesters / Miners).
    const repIds = new Set(
      resolveLoopHostiles(installedHostiles, repLoop).map((row) => row.id),
    );
    for (const row of allOmega) {
      expect(repIds.has(row.id)).toBe(false);
    }
  });

  it("resolves Xindi-Reptilian Enterprise NX-01 across Warships (by class), Wanted Warships, and Scouts", () => {
    const reptilianLoop = findLoop("xindi-reptilian");
    const aquaticLoop = findLoop("xindi-aquatic");
    const enhancedLoop = findLoop("xindi-aquatic-enhanced");

    expect(reptilianLoop.speciesTag).toBe("Xindi-Reptilian");
    expect(reptilianLoop.name).toBe("Xindi-Reptilian Enterprise NX-01");
    expect(reptilianLoop.engagement).toBe("hostile");
    expect(reptilianLoop.minOps).toBe(40);
    expect(reptilianLoop.shipPolicy).toBe("recommended");
    expect(reptilianLoop.specialtyShipIds).toEqual(["enterprise_nx_01"]);
    expect(defaultLoopVariantId(reptilianLoop)).toBe("all");
    expect(reptilianLoop.hostileVariants?.map((variant) => variant.id)).toEqual(
      [
        "all",
        "warship-battleship",
        "warship-explorer",
        "warship-interceptor",
        "wanted",
        "scout",
      ],
    );

    const allReptilians = resolveLoopHostilesForVariant(
      installedHostiles,
      reptilianLoop,
      "all",
    );
    expect(allReptilians).toHaveLength(51);

    const warshipLevels = [
      40, 42, 44, 46, 48, 50, 51, 53, 55, 57, 59, 60, 61, 62,
    ];
    const seenIds = new Set<string>();
    for (const [variantId, shipClass] of [
      ["warship-battleship", "battleship"],
      ["warship-explorer", "explorer"],
      ["warship-interceptor", "interceptor"],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        reptilianLoop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(warshipLevels);
      for (const row of ladder) {
        expect(hostileLabel(row)).toBe("Xindi-Reptilian Warship");
        expect(row.ship_class).toBe(shipClass);
        expect(row.has_loot).toBe(true);
        seenIds.add(row.id);
      }
    }

    const wanted = resolveLoopHostilesAscendingForVariant(
      installedHostiles,
      reptilianLoop,
      "wanted",
    );
    expect(wanted.map((row) => row.level)).toEqual([41, 51, 61]);
    for (const row of wanted) {
      expect(hostileLabel(row)).toBe("Wanted Xindi-Reptilian Warship");
      expect(row.ship_class).toBe("survey");
      expect(row.has_loot).toBe(true);
      seenIds.add(row.id);
    }

    const scouts = resolveLoopHostilesAscendingForVariant(
      installedHostiles,
      reptilianLoop,
      "scout",
    );
    expect(scouts.map((row) => row.level)).toEqual([34, 34, 34, 35, 35, 35]);
    for (const row of scouts) {
      expect(hostileLabel(row)).toBe("Xindi-Reptilian Scout");
      expect(row.has_loot).toBe(true);
      seenIds.add(row.id);
    }

    expect(seenIds).toEqual(new Set(allReptilians.map((row) => row.id)));

    const aquaticIds = new Set([
      ...resolveLoopHostiles(installedHostiles, aquaticLoop).map(
        (row) => row.id,
      ),
      ...resolveLoopHostiles(installedHostiles, enhancedLoop).map(
        (row) => row.id,
      ),
    ]);
    for (const id of seenIds) {
      expect(aquaticIds.has(id)).toBe(false);
    }
  });

  it("filters ACT Venom Mantis across Chrysalis, Apex, and Instigator variants", () => {
    const loop = findLoop("actian");
    expect(defaultLoopVariantId(loop)).toBe("all");
    expect(loop.hostileVariants?.map((variant) => variant.id)).toEqual([
      "all",
      "chrysalis",
      "apex",
      "instigator",
    ]);

    const allActian = resolveLoopHostilesForVariant(
      installedHostiles,
      loop,
      "all",
    );
    expect(allActian).toHaveLength(45);
    expect(
      resolveLoopHostiles(installedHostiles, loop).map((row) => row.id),
    ).toEqual(allActian.map((row) => row.id));

    const broodLevels = Array.from({ length: 17 }, (_, idx) => 33 + idx);
    const seen = new Set<string>();
    for (const [variantId, expectedName, shipClass, levels] of [
      ["chrysalis", "Actian Chrysalis", "explorer", broodLevels],
      ["apex", "Actian Apex", "interceptor", broodLevels],
      [
        "instigator",
        "Actian Instigator",
        "explorer",
        [28, 30, 32, 35, 38, 40, 42, 45, 48, 50, 52],
      ],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(levels);
      for (const row of ladder) {
        expect(hostileLabel(row)).toBe(expectedName);
        expect(row.ship_class).toBe(shipClass);
        expect(seen.has(row.id)).toBe(false);
        seen.add(row.id);
      }
    }
    expect([...seen].sort()).toEqual(allActian.map((row) => row.id).sort());
  });

  it("filters AGG Recon Locus by grade band (G4/G5/G6) and ship class with standardized labels", () => {
    const loop = findLoop("aggregation");
    expect(defaultLoopVariantId(loop)).toBe("all");
    expect(
      loop.hostileVariants?.map((variant) => [variant.id, variant.label]),
    ).toEqual([
      ["all", "All Aggregation Hostiles (L45–70)"],
      ["g4", "All G4 Hostiles (L45–49)"],
      ["g5", "All G5 Hostiles (L51–59)"],
      ["g6", "All G6 Hostiles (L61–70)"],
      ["battleship", "Battleships (L45–70)"],
      ["interceptor", "Interceptors (L45–70)"],
      ["explorer", "Explorers (L45–70)"],
      ["extractor-survey", "Aggregation Extractor ★ — Survey (L47–70)"],
    ]);

    const all = resolveLoopHostilesForVariant(installedHostiles, loop, "all");
    expect(all).toHaveLength(53);
    expect(
      resolveLoopHostiles(installedHostiles, loop).map((row) => row.id),
    ).toEqual(all.map((row) => row.id));

    // Grade bands partition all 53 Aggregation hostiles (including Extractors at each grade).
    const gradeSeen = new Set<string>();
    for (const [variantId, minLevel, maxLevel, expectedCount] of [
      ["g4", 45, 49, 11],
      ["g5", 51, 59, 14],
      ["g6", 61, 70, 28],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variantId,
      );
      expect(ladder).toHaveLength(expectedCount);
      for (const row of ladder) {
        expect(row.level).toBeGreaterThanOrEqual(minLevel);
        expect(row.level).toBeLessThanOrEqual(maxLevel);
        expect(row.has_loot).toBe(true);
        expect(gradeSeen.has(row.id)).toBe(false);
        gradeSeen.add(row.id);
      }
    }
    expect([...gradeSeen].sort()).toEqual(all.map((row) => row.id).sort());

    // Ship-class filters also partition all 53 Aggregation hostiles.
    const combatLevels = [
      45, 47, 49, 51, 53, 56, 59, 61, 63, 65, 66, 67, 68, 69, 70,
    ];
    const classSeen = new Set<string>();
    for (const [variantId, shipClass, expectedLevels] of [
      ["battleship", "battleship", combatLevels],
      ["interceptor", "interceptor", combatLevels],
      ["explorer", "explorer", combatLevels],
      ["extractor-survey", "survey", [47, 49, 56, 59, 65, 66, 69, 70]],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(expectedLevels);
      for (const row of ladder) {
        expect(row.ship_class).toBe(shipClass);
        expect(row.has_loot).toBe(true);
        if (variantId === "extractor-survey") {
          expect(hostileLabel(row)).toBe("Aggregation Extractor ★");
        }
        expect(classSeen.has(row.id)).toBe(false);
        classSeen.add(row.id);
      }
    }
    expect([...classSeen].sort()).toEqual(all.map((row) => row.id).sort());
  });

  it("resolves Academy Drones across all 20 spawned Academy Space systems (L61–80) and excludes Duo Wave Defense", () => {
    const loop = findLoop("academy-drones");
    expect(defaultLoopVariantId(loop)).toBe("all");
    expect(loop.hostileVariants?.map((variant) => variant.id)).toEqual([
      "all",
      "battleship",
      "explorer",
      "interceptor",
      "survey",
    ]);
    expect(loop.summary).not.toMatch(/duo wave defense/i);

    const expectedLevels = Array.from({ length: 20 }, (_, idx) => 61 + idx);

    const allSpace = resolveLoopHostilesForVariant(
      installedHostiles,
      loop,
      "all",
    );
    const defaultSpace = resolveLoopHostiles(installedHostiles, loop);
    expect(allSpace).toHaveLength(80);
    expect(defaultSpace.map((row) => row.id)).toEqual(
      allSpace.map((row) => row.id),
    );
    expect(
      allSpace.every(
        (row) =>
          row.level >= 61 &&
          row.level <= 80 &&
          row.has_loot === true &&
          (row.system_names?.length ?? 0) > 0 &&
          !/combat drone/i.test(hostileLabel(row)) &&
          !/↿/.test(hostileLabel(row)),
      ),
    ).toBe(true);

    for (const [variantId, shipClass] of [
      ["battleship", "battleship"],
      ["explorer", "explorer"],
      ["interceptor", "interceptor"],
      ["survey", "survey"],
    ] as const) {
      const ladder = resolveLoopHostilesAscendingForVariant(
        installedHostiles,
        loop,
        variantId,
      );
      expect(ladder.map((row) => row.level)).toEqual(expectedLevels);
      expect(
        ladder.every(
          (row) =>
            row.ship_class === shipClass &&
            row.has_loot === true &&
            !/combat drone/i.test(hostileLabel(row)) &&
            !/↿/.test(hostileLabel(row)),
        ),
      ).toBe(true);
    }

    // Duo Wave Defense drones must not match the loop or any variant.
    expect(
      hostileMatchesLoop(
        hostile("wd-train", "Academy Training Drone ↿", 65, "battleship"),
        loop,
      ),
    ).toBe(false);
    expect(
      hostileMatchesLoop(
        hostile("wd-combat", "Academy Combat Drone ⇆ ↿↿", 65, "battleship"),
        loop,
      ),
    ).toBe(false);
  });
});
