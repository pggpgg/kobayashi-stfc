import { useEffect, useRef, useState } from "react";
import { useProfile } from "../contexts/ProfileContext";
import {
  type FleetLoadoutChange,
  type FleetLoadouts as FleetLoadoutsData,
  fetchFleetLoadouts,
  formatApiError,
  saveFleetLoadouts,
} from "../lib/api";

const slots = [
  { id: "forbidden", label: "Forbidden Tech", field: "forbidden_fid" },
  { id: "chaos", label: "Chaos Tech", field: "chaos_fid" },
] as const;

type FleetShip = FleetLoadoutsData["ships"][number];

function applyChange(ships: FleetShip[], change: FleetLoadoutChange) {
  const field = change.slot === "forbidden" ? "forbidden_fid" : "chaos_fid";
  return ships.map((ship) => {
    if (ship.psid === change.psid) {
      return { ...ship, loadout: { ...ship.loadout, [field]: change.fid } };
    }
    if (change.fid !== null && ship.loadout[field] === change.fid) {
      return { ...ship, loadout: { ...ship.loadout, [field]: null } };
    }
    return ship;
  });
}

export default function FleetLoadouts() {
  const { activeProfileId } = useProfile();
  return (
    <FleetLoadoutEditor
      key={activeProfileId ?? "default"}
      profileId={activeProfileId}
    />
  );
}

function FleetLoadoutEditor({ profileId }: { profileId: string | null }) {
  const [snapshot, setSnapshot] = useState<FleetLoadoutsData | null>(null);
  const [changes, setChanges] = useState<FleetLoadoutChange[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const [saving, setSaving] = useState(false);
  const saveInFlight = useRef(false);

  useEffect(() => {
    const controller = new AbortController();
    fetchFleetLoadouts(profileId, controller.signal)
      .then((data) => {
        if (!controller.signal.aborted) setSnapshot(data);
      })
      .catch((error) => {
        if (!controller.signal.aborted) setError(formatApiError(error));
      });
    return () => controller.abort();
  }, [profileId]);

  const ships = changes.reduce(applyChange, snapshot?.ships ?? []);
  const inventory = snapshot?.inventory ?? [];
  const optionsBySlot = {
    forbidden: inventory.filter((item) => item.slot === "forbidden"),
    chaos: inventory.filter((item) => item.slot === "chaos"),
  };
  const legacy = [snapshot?.legacy.forbidden_fid, snapshot?.legacy.chaos_fid]
    .filter((fid) => fid != null)
    .map(
      (fid) =>
        inventory.find((item) => item.fid === fid)?.name ?? `Tech ${fid}`,
    );

  function changeSlot(
    ship: FleetShip,
    slot: (typeof slots)[number],
    fid: number | null,
  ) {
    const previousOwner =
      fid === null
        ? undefined
        : ships.find(
            (row) => row.psid !== ship.psid && row.loadout[slot.field] === fid,
          );
    const item = inventory.find((entry) => entry.fid === fid);
    setNotice(
      previousOwner && item
        ? `${item.name} will move from ${previousOwner.ship_name} to ${ship.ship_name}.`
        : "",
    );
    setChanges((edits) => [...edits, { psid: ship.psid, slot: slot.id, fid }]);
  }

  async function save() {
    if (changes.length === 0 || saveInFlight.current) return;
    saveInFlight.current = true;
    setSaving(true);
    setError(null);
    try {
      setSnapshot(await saveFleetLoadouts(changes, profileId));
      setChanges([]);
      setNotice("Fleet loadouts saved.");
    } catch (error) {
      setError(formatApiError(error));
    } finally {
      saveInFlight.current = false;
      setSaving(false);
    }
  }

  return (
    <section className="fleet-loadouts-page">
      <h1>Fleet Loadouts</h1>
      {error && <p role="alert">{error}</p>}
      {!snapshot && !error && <p role="status">Loading fleet loadouts…</p>}
      {snapshot && ships.length === 0 && (
        <p>Sync your ships with the Community Mod to set up loadouts.</p>
      )}
      {ships.length > 0 && inventory.length === 0 && (
        <p>
          Sync Forbidden Tech and Chaos Tech to populate the equipment menus.
        </p>
      )}
      {legacy.length > 0 && (
        <p className="fleet-loadouts-note">
          Assign your previous profile selection to a ship ({legacy.join(", ")}
          ).
        </p>
      )}
      {ships.length > 0 && (
        <fieldset disabled={saving} aria-label="Ship tech assignments">
          <table className="fleet-loadouts-table">
            <thead>
              <tr>
                <th scope="col">Ship</th>
                {slots.map((slot) => (
                  <th key={slot.id} scope="col">
                    {slot.label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {ships.map((ship) => {
                const copies = ships.filter(
                  (other) => other.ship_id === ship.ship_id,
                );
                const sameBuild = copies.filter(
                  (other) =>
                    other.tier === ship.tier && other.level === ship.level,
                );
                const build = `Tier ${ship.tier} · Level ${ship.level}`;
                const copyId =
                  sameBuild.length > 1 ? ` · Ship ${ship.psid}` : "";
                return (
                  <tr key={ship.psid}>
                    <th scope="row">
                      {ship.ship_name}
                      <small>
                        {build}
                        {copyId}
                        {sameBuild.length > 1 &&
                          sameBuild[0].psid === ship.psid &&
                          " · Used for this build in sims"}
                      </small>
                    </th>
                    {slots.map((slot) => {
                      const options = optionsBySlot[slot.id];
                      const equipped = ship.loadout[slot.field];
                      return (
                        <td key={slot.id}>
                          <span
                            className="fleet-loadouts-mobile-label"
                            aria-hidden="true"
                          >
                            {slot.label}
                          </span>
                          <select
                            aria-label={`${ship.ship_name} ${slot.label}${copies.length > 1 ? ` (${build}${copyId})` : ""}`}
                            value={equipped ?? ""}
                            onChange={(event) =>
                              changeSlot(
                                ship,
                                slot,
                                event.target.value === ""
                                  ? null
                                  : Number(event.target.value),
                              )
                            }
                          >
                            <option value="">Empty slot</option>
                            {equipped !== null &&
                              !options.some(
                                (item) => item.fid === equipped,
                              ) && (
                                <option value={equipped} disabled>
                                  Tech {equipped} (unavailable)
                                </option>
                              )}
                            {options.map((item) => (
                              <option value={item.fid} key={item.fid}>
                                {item.name} · T{item.tier} L{item.level}
                              </option>
                            ))}
                          </select>
                        </td>
                      );
                    })}
                  </tr>
                );
              })}
            </tbody>
          </table>
          <footer className="fleet-loadouts-actions">
            <button
              type="button"
              disabled={changes.length === 0 || saving}
              onClick={save}
            >
              {saving ? "Saving…" : "Save changes"}
            </button>
            <span role="status">
              {notice || (changes.length > 0 ? "Unsaved changes" : "Saved")}
            </span>
          </footer>
        </fieldset>
      )}
    </section>
  );
}
