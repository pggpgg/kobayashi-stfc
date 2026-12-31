import supportBuffCatalogJson from "../../../data/support_buffs.json";
import {
  isAttackerDebuffWhenPlayerSupportBuff,
  isDefenderRoutedWhenPlayerSupportBuff,
  normalizeSupportBuffSelection,
  retainSupportBuffsForShip,
  SUPPORT_BUFF_OPTIONS,
  supportBuffAppliesToShip,
  supportBuffOptionsForShip,
  supportBuffOptionsForSide,
} from "./supportBuffs";

interface SupportBuffCatalogEntry {
  id?: string;
  label?: string;
  display_name?: string;
  description?: string;
  source?: string;
  provenance_notes?: string[];
  ship_ids?: string[];
  stat_targets?: Array<{
    stat: string;
    value: number;
    stacking: "additive" | "multiplicative";
    layer?: string;
  }>;
}

interface SupportBuffCatalog {
  buffs: Record<string, SupportBuffCatalogEntry>;
}

const supportBuffCatalog = supportBuffCatalogJson as SupportBuffCatalog;

describe("support buff catalog", () => {
  it("derives selectable options from shared catalog metadata", () => {
    expect(SUPPORT_BUFF_OPTIONS).toHaveLength(8);

    for (const option of SUPPORT_BUFF_OPTIONS) {
      const catalogEntry = supportBuffCatalog.buffs[option.id];
      expect(catalogEntry).toBeDefined();
      expect(catalogEntry.id).toBe(option.id);
      expect(option.label).toBe(catalogEntry.display_name);
      expect(option.description).toBe(catalogEntry.description);
      expect(option.source).toBe(catalogEntry.source);
      expect(option.provenanceNotes).toEqual(catalogEntry.provenance_notes);
      expect(option.provenanceNotes.length).toBeGreaterThan(0);
      expect(option.statTargets).toEqual(catalogEntry.stat_targets ?? []);
      expect(option.shipIds).toEqual(catalogEntry.ship_ids ?? []);

      for (const target of option.statTargets) {
        expect(target.stat.length).toBeGreaterThan(0);
        expect(Number.isFinite(target.value)).toBe(true);
        expect(["additive", "multiplicative"]).toContain(target.stacking);
        expect(target.layer).toBe("static_bonuses");
      }
    }
  });
});

describe("supportBuffOptionsForSide", () => {
  it("partitions catalog entries by static_bonus_target", () => {
    const attacker = supportBuffOptionsForSide("attacker").map((o) => o.id);
    const defender = supportBuffOptionsForSide("defender").map((o) => o.id);
    const debuff = supportBuffOptionsForSide("debuff").map((o) => o.id);

    expect(attacker).toEqual([
      "titan_a_fortification",
      "titan_a_max_fortification",
      "cerritos_support",
    ]);
    expect(defender).toEqual([
      "titan_a_fortification",
      "titan_a_max_fortification",
      "defiant_reinforce",
    ]);
    expect(debuff).toEqual(["mantis_sting"]);
    expect(isDefenderRoutedWhenPlayerSupportBuff("mantis_sting")).toBe(false);
    expect(isDefenderRoutedWhenPlayerSupportBuff("defiant_reinforce")).toBe(
      true,
    );
    expect(isAttackerDebuffWhenPlayerSupportBuff("mantis_sting")).toBe(true);
  });
});

describe("normalizeSupportBuffSelection", () => {
  it("drops unsupported ids and duplicate selections", () => {
    const result = normalizeSupportBuffSelection([
      "cerritos_support",
      "unknown_buff",
      "cerritos_support",
    ]);

    expect(result.ids).toEqual(["cerritos_support"]);
    expect(result.issues.map((issue) => issue.type)).toEqual([
      "unsupported",
      "duplicate",
    ]);
  });

  it("resolves incompatible exclusive groups by highest priority", () => {
    const result = normalizeSupportBuffSelection([
      "titan_a_fortification",
      "titan_a_max_fortification",
      "defiant_reinforce",
    ]);

    expect(result.ids).toEqual([
      "defiant_reinforce",
      "titan_a_max_fortification",
    ]);
    expect(result.issues).toEqual([
      expect.objectContaining({
        type: "incompatible",
        id: "titan_a_fortification",
        keptId: "titan_a_max_fortification",
      }),
    ]);
  });
});

describe("ship-restricted support buffs", () => {
  it("applies Taunt only to The Vindicator (case-insensitive, trimmed)", () => {
    expect(supportBuffAppliesToShip("vindicator_taunt", "the_vindicator")).toBe(
      true,
    );
    expect(
      supportBuffAppliesToShip("vindicator_taunt", "  The_Vindicator "),
    ).toBe(true);
    expect(supportBuffAppliesToShip("vindicator_taunt", "uss_saladin")).toBe(
      false,
    );
    expect(supportBuffAppliesToShip("vindicator_taunt", null)).toBe(false);
    expect(supportBuffAppliesToShip("vindicator_taunt", undefined)).toBe(false);
  });

  it("treats unrestricted and unknown ids as applicable", () => {
    expect(supportBuffAppliesToShip("cerritos_support", null)).toBe(true);
    expect(supportBuffAppliesToShip("not_a_buff", "uss_saladin")).toBe(true);
  });

  it("lists Taunt in ship options only for The Vindicator", () => {
    const ids = (ship: string | null) =>
      supportBuffOptionsForShip(ship).map((o) => o.id);
    expect(ids("the_vindicator")).toContain("vindicator_taunt");
    expect(ids("uss_saladin")).not.toContain("vindicator_taunt");
    expect(ids(null)).not.toContain("vindicator_taunt");
    expect(ids("uss_saladin")).toContain("cerritos_support");
  });

  it("excludes Taunt and PvE Galactic Anomaly from every PvP side", () => {
    for (const side of ["attacker", "defender", "debuff"] as const) {
      const ids = supportBuffOptionsForSide(side).map((o) => o.id);
      expect(ids).not.toContain("vindicator_taunt");
      expect(ids).not.toContain("galactic_anomaly_squadron_support");
    }
  });

  it("retainSupportBuffsForShip drops inapplicable ids and keeps unknown ones", () => {
    const ids = ["cerritos_support", "vindicator_taunt", "mystery"];
    expect(retainSupportBuffsForShip(ids, "uss_saladin")).toEqual([
      "cerritos_support",
      "mystery",
    ]);
    expect(retainSupportBuffsForShip(ids, "the_vindicator")).toEqual(ids);
  });
});
