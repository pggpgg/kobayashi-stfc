import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HostileListItem } from "../lib/api";
import HostilePicker from "./HostilePicker";

const hostiles: HostileListItem[] = [
  {
    id: "hostile_a",
    hostile_name: "Borg Probe",
    level: 30,
    ship_class: "interceptor",
  },
  {
    id: "hostile_b",
    hostile_name: "Klingon Bird",
    level: 20,
    ship_class: "explorer",
  },
];

describe("HostilePicker", () => {
  beforeEach(() => {
    Element.prototype.scrollIntoView = vi.fn();
  });

  it("combines words and level, prioritizes names and searches through every spawn system", () => {
    const onChange = vi.fn();
    const list = [
      {
        id: "55001",
        level: 55,
        hostile_name: "Federation Combat Ship",
        ship_class: "interceptor",
        system_names: ["Jem'Hadar"],
      },
      {
        id: "12355",
        level: 37,
        hostile_name: "Jem'Hadar Battleship",
        ship_class: "battleship",
      },
      {
        id: "267224388",
        level: 55,
        hostile_name: "Jem’Hadar Battleship",
        ship_class: "battleship",
        system_names: ["A", "B", "Had'met"],
        primary_resource_name: "Antimatter Units",
        warp: 80,
      },
    ];
    render(<HostilePicker hostiles={list} value="" onChange={onChange} />);
    const input = screen.getByRole("combobox");
    fireEvent.focus(input);
    for (const value of [
      "55 Jem Hadar",
      "Jem'Hadar 55",
      "55 hadmet",
      "antimatter 55",
      "W80",
      "267224388",
    ]) {
      fireEvent.change(input, { target: { value } });
      expect(screen.getAllByRole("option")[0].textContent).toContain(
        "267224388",
      );
    }
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onChange).toHaveBeenCalledWith("267224388");
    expect(input.getAttribute("aria-expanded")).toBe("false");
  });

  it("preserves a selection beyond the first page and lets the user reach the last entry", () => {
    const catalog = Array.from({ length: 223 }, (_, i) => ({
      ...hostiles[0],
      id: String(i),
      hostile_name: `Target ${i}`,
    }));
    const onChange = vi.fn();
    render(
      <HostilePicker hostiles={catalog} value="220" onChange={onChange} />,
    );
    const input = screen.getByRole("combobox");
    fireEvent.focus(input);
    expect(screen.getAllByRole("option").length).toBeLessThan(200);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onChange).toHaveBeenCalledWith("220");
    fireEvent.click(input);
    fireEvent.keyDown(input, { key: "ArrowUp" });
    const active = input.getAttribute("aria-activedescendant");
    expect(document.getElementById(active ?? "")?.textContent).toContain(
      "Target 222",
    );
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onChange).toHaveBeenLastCalledWith("222");
  });

  it("keeps type numbers and star grades separate from level filters", () => {
    const list = [
      "Borg Type 03.1",
      "Borg Type 03.2",
      "Quantum Adjudicator 2★",
      "Quantum Adjudicator 3★",
    ].map((hostile_name, i) => ({
      ...hostiles[0],
      hostile_name,
      id: String(200 + i),
    }));
    render(<HostilePicker hostiles={list} value="" onChange={vi.fn()} />);
    const input = screen.getByRole("combobox");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "borg 03.1" } });
    expect(screen.getByRole("option").textContent).toContain("Borg Type 03.1");
    fireEvent.change(input, { target: { value: "30 quantum 3★" } });
    expect(screen.getByRole("option").textContent).toContain("Adjudicator 3★");
  });

  it("leaves the previous target intact on no match and Escape", () => {
    const onChange = vi.fn();
    render(
      <HostilePicker
        hostiles={hostiles}
        value="hostile_a"
        onChange={onChange}
      />,
    );
    const input = screen.getByRole("combobox") as HTMLInputElement;
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "unknown" } });
    expect(screen.getByRole("status").textContent).toContain("No match");
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Escape" });
    expect(onChange).not.toHaveBeenCalled();
    expect(input.value).toBe("Lvl 30 · Borg Probe");
  });

  it("shows level-first selected hostile label with full title when closed", () => {
    render(
      <HostilePicker
        hostiles={hostiles}
        value="hostile_a"
        onChange={vi.fn()}
      />,
    );
    const input = screen.getByRole("combobox") as HTMLInputElement;
    expect(input.value).toBe("Lvl 30 · Borg Probe");
    expect(input.title).toBe("Lvl 30 · Borg Probe");
  });

  it("filters list by name or level and selects on click", () => {
    const onChange = vi.fn();
    render(<HostilePicker hostiles={hostiles} value="" onChange={onChange} />);
    const input = screen.getByRole("combobox");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "klingon" } });
    const option = screen.getByRole("option", {
      name: /Lvl 20 · Klingon Bird/,
    });
    fireEvent.mouseDown(option);
    fireEvent.click(option);
    expect(onChange).toHaveBeenCalledWith("hostile_b");
  });

  it("#414 disambiguates duplicate (name, level) hostiles by spawn system/warp and searches by system", () => {
    const duplicateHostiles: HostileListItem[] = [
      {
        id: "3294438884",
        hostile_name: "Xindi-Aquatic Cruiser",
        level: 62,
        ship_class: "interceptor",
        system_names: [],
        warp: 0,
        has_loot: false,
        primary_resource_name: null,
      },
      {
        id: "3919830203",
        hostile_name: "Xindi-Aquatic Cruiser",
        level: 62,
        ship_class: "interceptor",
        system_names: ["Yoton"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Tech Module",
      },
    ];
    const onChange = vi.fn();
    render(
      <HostilePicker
        hostiles={duplicateHostiles}
        value="3919830203"
        onChange={onChange}
      />,
    );
    const input = screen.getByRole("combobox") as HTMLInputElement;
    expect(input.value).toBe("Lvl 62 · Xindi-Aquatic Cruiser (Yoton, W1000)");
    expect(input.title).toBe("Lvl 62 · Xindi-Aquatic Cruiser (Yoton, W1000)");

    fireEvent.focus(input);
    expect(
      screen.getByRole("option", {
        name: "Lvl 62 · Xindi-Aquatic Cruiser (no system, no loot · #3294438884)",
      }),
    ).toBeTruthy();

    fireEvent.change(input, { target: { value: "yoton" } });
    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(1);
    expect(options[0].getAttribute("aria-label")).toBe(
      "Lvl 62 · Xindi-Aquatic Cruiser (Yoton, W1000)",
    );
    expect(options[0].textContent).toContain("Tech Module · #3919830203");
  });
});
