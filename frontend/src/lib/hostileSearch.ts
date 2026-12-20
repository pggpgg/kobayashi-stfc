import { type HostileListItem, hostileSortLabel } from "./api";

function hostileNameLevelKey(h: HostileListItem): string {
  return `${hostileSortLabel(h).toLocaleLowerCase()}|${h.level}`;
}

function formatHostileDiscriminator(h: HostileListItem): string {
  const systems = h.system_names?.filter(Boolean) ?? [];
  if (systems.length > 0) {
    const shown =
      systems.length <= 2
        ? systems.join(", ")
        : `${systems.slice(0, 2).join(", ")} +${systems.length - 2}`;
    return h.warp != null && h.warp > 0 ? `${shown}, W${h.warp}` : shown;
  }
  if (h.warp != null && h.warp > 0) {
    return `W${h.warp} · #${h.id}`;
  }
  if (h.has_loot === false) {
    return `no system, no loot · #${h.id}`;
  }
  return `no system · #${h.id}`;
}

function hostileRowLabel(h: HostileListItem, disambiguate = false): string {
  const base = hostileSortLabel(h);
  if (!disambiguate) {
    return `Lvl ${h.level} · ${base}`;
  }
  return `Lvl ${h.level} · ${base} (${formatHostileDiscriminator(h)})`;
}

function normalize(value: string) {
  return value
    .toLowerCase()
    .normalize("NFKD")
    .replace(/\p{M}/gu, "")
    .replace(/['’]/g, "")
    .replace(/[^\p{L}\p{N}\p{S}.]+/gu, " ")
    .trim();
}

export interface HostileOption {
  id: string;
  label: string;
  detail: string;
  name: string;
  terms: string;
  level: number;
}

function makeIndex(hostiles: HostileListItem[]) {
  const seen = new Set<string>();
  const duplicates = new Set<string>();
  for (const hostile of hostiles) {
    const key = hostileNameLevelKey(hostile);
    if (seen.has(key)) duplicates.add(key);
    seen.add(key);
  }
  const byId = new Map<string, HostileOption>();
  const options = hostiles.map((h) => {
    const duplicate = duplicates.has(hostileNameLevelKey(h));
    const label = hostileRowLabel(h, duplicate);
    const name = normalize(hostileSortLabel(h));
    const systems = h.system_names ?? [];
    const warp = h.warp ? `W${h.warp}` : "";
    const resource =
      h.primary_resource_name || (h.has_loot === false ? "No loot" : "");
    const detail = [
      !duplicate &&
        systems[0] &&
        (systems.length > 1
          ? `${systems[0]} +${systems.length - 1}`
          : systems[0]),
      !duplicate && warp,
      resource,
      !label.includes(`#${h.id}`) && `#${h.id}`,
    ]
      .filter(Boolean)
      .join(" · ");
    const option = {
      id: h.id,
      label,
      detail,
      name,
      level: h.level,
      terms: normalize(
        [
          label,
          h.hostile_name,
          h.ship_class,
          h.faction_tag,
          ...systems,
          warp,
          resource,
          h.id,
        ].join(" "),
      ),
    };
    byId.set(h.id, option);
    return option;
  });
  return { byId, options };
}

// All fleet docks share an immutable catalog. Release the index with that array.
const indexes = new WeakMap<HostileListItem[], ReturnType<typeof makeIndex>>();
export function hostileIndex(hostiles: HostileListItem[]) {
  let index = indexes.get(hostiles);
  if (!index) {
    index = makeIndex(hostiles);
    indexes.set(hostiles, index);
  }
  return index;
}

/** Stable buckets preserve the catalog's name / level / ID order within each rank. */
export function searchHostiles(options: HostileOption[], query: string) {
  const id = query.trim().toLowerCase();
  const q = normalize(query);
  if (!q) return options;
  const tokens = q.split(" ");
  // Preserve type numbers like "03.1" and grade labels like "2★" as name tokens.
  const level = tokens.find((t) => /^\d{1,2}$/.test(t));
  const words = tokens.filter(
    (t) => t !== level && t !== "lvl" && t !== "level",
  );
  const phrase = words.join(" ");
  const matches: HostileOption[][] = [[], [], [], [], []];
  for (const row of options) {
    if (row.id.toLowerCase() === id || row.name === q) {
      matches[0].push(row);
      continue;
    }
    if (level && row.level !== Number(level)) continue;
    if (!words.every((word) => row.terms.includes(word))) continue;
    if (row.name === phrase) matches[1].push(row);
    else if (row.name.startsWith(phrase)) matches[2].push(row);
    else if (words.every((word) => row.name.includes(word)))
      matches[3].push(row);
    else matches[4].push(row);
  }
  return matches.flat();
}
