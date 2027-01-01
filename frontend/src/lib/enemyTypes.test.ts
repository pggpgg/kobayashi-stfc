import { describe, expect, it } from "vitest";
import { resolveEffectiveScenarioTags } from "./enemyTypes";

describe("resolveEffectiveScenarioTags", () => {
  it.each([
    [null, "", false, ["red_moving_space"]],
    ["solo_armadas", "", false, ["solo_armadas"]],
    ["group_armadas", "", true, ["group_armadas", "waves"]],
    ["solo_armadas", "waves", false, ["solo_armadas", "waves"]],
    ["waves", "", false, ["red_moving_space", "waves"]],
    ["waves", "", true, ["red_moving_space", "waves"]],
    ["waves", "waves", false, ["red_moving_space", "waves"]],
    ["waves", "solo_armadas", false, ["solo_armadas"]],
    ["waves", "solo_armadas", true, ["solo_armadas", "waves"]],
  ])("inferred=%s override=%s waveDefense=%s", (inferred, override, waveDefense, expected) => {
    expect(
      resolveEffectiveScenarioTags(inferred, override, waveDefense),
    ).toEqual(expected);
  });
});
