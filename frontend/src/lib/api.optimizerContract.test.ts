import { afterEach, describe, expect, it, vi } from "vitest";
import { optimize, optimizerRequestDownload, optimizeStart } from "./api";

afterEach(() => vi.unstubAllGlobals());

describe("generated optimizer request contract", () => {
  it("keeps the shortlist limit on both paths and omits the profile key from exports", async () => {
    const fetchMock = vi
      .fn()
      .mockImplementation(async () => new Response("{}"));
    vi.stubGlobal("fetch", fetchMock);
    const request = {
      ship: "realta",
      hostile: "123",
      result_limit: 3,
      max_candidates: 40,
      optimize_cache_key: "private-profile-key",
    };
    for (const send of [optimize, optimizeStart]) {
      await send(request);
      const wire = JSON.parse(fetchMock.mock.lastCall?.[1].body);
      expect(wire).toMatchObject(request);
      const exported = optimizerRequestDownload(request);
      expect(exported).not.toHaveProperty("optimize_cache_key");
      delete wire.optimize_cache_key;
      expect(JSON.parse(JSON.stringify(exported))).toEqual(wire);
    }
  });

  it("preserves advanced options on synchronous optimize requests", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response("{}", { status: 200 }));
    vi.stubGlobal("fetch", fetchMock);
    await optimize({
      ship: "realta",
      hostile: "123",
      strategy: "tiered",
      objective: "round_one",
      local_refinement: true,
      constraints: { must_include: ["Tom Paris"] },
      tiered_top_k: 12,
    });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toMatchObject({
      strategy: "tiered",
      objective: "round_one",
      local_refinement: true,
      constraints: { must_include: ["Tom Paris"] },
      tiered_top_k: 12,
    });
  });

  it("preserves the supported budget options on asynchronous requests", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response("{}", { status: 200 }));
    vi.stubGlobal("fetch", fetchMock);
    await optimizeStart({
      ship: "realta",
      hostile: "123",
      objective: "damage_dealt",
      analytical_prefilter_keep: 30,
      local_refinement_seeds: 4,
      local_refinement_rounds: 2,
      exhaustive_scout_sims: 20,
      exhaustive_scout_top_keep: 10,
      tiered_scout_uniform: false,
      tiered_confirm_budget_cap_mult: 1.5,
    });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toMatchObject({
      objective: "damage_dealt",
      analytical_prefilter_keep: 30,
      local_refinement_seeds: 4,
      local_refinement_rounds: 2,
      exhaustive_scout_sims: 20,
      exhaustive_scout_top_keep: 10,
      tiered_scout_uniform: false,
      tiered_confirm_budget_cap_mult: 1.5,
    });
  });
});
