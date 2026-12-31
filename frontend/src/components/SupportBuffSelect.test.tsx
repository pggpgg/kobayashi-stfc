import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { SupportBuffId } from "../lib/supportBuffs";
import SupportBuffSelect from "./SupportBuffSelect";

describe("SupportBuffSelect", () => {
  it("groups support buffs by source with stat category chips", () => {
    render(<SupportBuffSelect selected={[]} onChange={vi.fn()} />);

    expect(screen.getByText("Titan-A Fortify")).toBeTruthy();
    expect(screen.getByText("Cerritos")).toBeTruthy();
    expect(screen.getByText("Defiant")).toBeTruthy();
    expect(screen.getByText("Only one Fortify level can apply.")).toBeTruthy();

    const fortifyGroup = screen.getByText("Titan-A Fortify").closest("section");
    expect(fortifyGroup).toBeTruthy();
    expect(
      within(fortifyGroup as HTMLElement).getByText("Max fortification"),
    ).toBeTruthy();
    expect(
      within(fortifyGroup as HTMLElement).getByText("Fortification"),
    ).toBeTruthy();
    expect(
      within(fortifyGroup as HTMLElement).getAllByText("Crit damage").length,
    ).toBeGreaterThan(0);
    expect(
      within(fortifyGroup as HTMLElement).getAllByText("Weapon damage").length,
    ).toBeGreaterThan(0);

    const defiantGroup = screen.getByText("Defiant").closest("section");
    expect(defiantGroup).toBeTruthy();
    expect(
      within(defiantGroup as HTMLElement).getByText("Research gate"),
    ).toBeTruthy();

    const anomalyGroup = screen
      .getByText("Galactic Anomaly")
      .closest("section");
    expect(anomalyGroup).toBeTruthy();
    expect(
      within(anomalyGroup as HTMLElement).getByText("System buff"),
    ).toBeTruthy();
    expect(
      within(anomalyGroup as HTMLElement).getByText(
        "Squadron Support (+10K Infusion, L50–53)",
      ),
    ).toBeTruthy();
    expect(
      within(anomalyGroup as HTMLElement).getByText("Infusion Capacitors"),
    ).toBeTruthy();
  });

  it("toggles selected support buff ids", () => {
    const onChange = vi.fn();
    render(
      <SupportBuffSelect selected={["cerritos_support"]} onChange={onChange} />,
    );

    fireEvent.click(
      screen.getByRole("checkbox", { name: /Cerritos Support/i }),
    );
    expect(onChange).toHaveBeenCalledWith([]);

    fireEvent.click(
      screen.getByRole("checkbox", { name: /Defiant Reinforce/i }),
    );
    expect(onChange).toHaveBeenCalledWith([
      "cerritos_support",
      "defiant_reinforce",
    ] satisfies SupportBuffId[]);
  });

  it("normalizes incompatible selections when toggling", () => {
    const onChange = vi.fn();
    render(
      <SupportBuffSelect
        selected={["titan_a_fortification"]}
        onChange={onChange}
      />,
    );

    fireEvent.click(
      screen.getByRole("checkbox", { name: /Max fortification/i }),
    );
    expect(onChange).toHaveBeenCalledWith([
      "titan_a_max_fortification",
    ] satisfies SupportBuffId[]);
  });

  it("surfaces validation feedback for unsupported or duplicate selections", () => {
    render(
      <SupportBuffSelect
        selected={["unknown_buff", "cerritos_support", "cerritos_support"]}
        onChange={vi.fn()}
      />,
    );

    expect(screen.getByRole("status").textContent).toMatch(
      /Unsupported support buff/,
    );
    expect(screen.getByText("Support buffs (1)")).toBeTruthy();
  });

  it("shows Taunt under a Vindicator ship-ability group for The Vindicator", () => {
    render(
      <SupportBuffSelect
        selected={[]}
        onChange={vi.fn()}
        shipId="the_vindicator"
      />,
    );
    const group = screen.getByText("Vindicator").closest("section");
    expect(group).toBeTruthy();
    expect(within(group as HTMLElement).getByText("Ship ability")).toBeTruthy();
    expect(within(group as HTMLElement).getByText("Taunt")).toBeTruthy();
  });

  it("hides Taunt for other ships", () => {
    render(
      <SupportBuffSelect
        selected={[]}
        onChange={vi.fn()}
        shipId="uss_saladin"
      />,
    );
    expect(screen.queryByText("Vindicator")).toBeNull();
    expect(screen.queryByText("Taunt")).toBeNull();
    expect(screen.getByText("Cerritos")).toBeTruthy();
  });

  it("does not count a selected Taunt that does not apply to the ship", () => {
    const selected: SupportBuffId[] = ["cerritos_support", "vindicator_taunt"];
    const { rerender } = render(
      <SupportBuffSelect
        selected={selected}
        onChange={vi.fn()}
        shipId="uss_saladin"
      />,
    );
    expect(screen.getByText("Support buffs (1)")).toBeTruthy();
    rerender(
      <SupportBuffSelect
        selected={selected}
        onChange={vi.fn()}
        shipId="the_vindicator"
      />,
    );
    expect(screen.getByText("Support buffs (2)")).toBeTruthy();
  });
});
