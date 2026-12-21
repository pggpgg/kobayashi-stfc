import { useEffect, useState } from "react";
import CrewBuilder from "../components/CrewBuilder";
import ProfileSwitcher from "../components/ProfileSwitcher";
import SimResults from "../components/SimResults";
import SupportBuffSelect from "../components/SupportBuffSelect";
import { useProfile } from "../contexts/ProfileContext";
import { useWorkspaceMode } from "../contexts/WorkspaceModeContext";
import type { OfficerListItem, ShipListItem } from "../lib/api";
import { fetchOfficers, fetchShips, getShipTiersLevels } from "../lib/api";
import {
  belowDeckSlotCount,
  DEFAULT_BELOW_DECK_UNLOCK_LEVELS,
} from "../lib/types";
import { usePvpWorkspace } from "../lib/usePvpWorkspace";

const selectStyle = {
  padding: "0.4rem 0.6rem",
  background: "var(--bg)",
  border: "1px solid var(--border)",
  borderRadius: 6,
  color: "var(--text)",
} as const;

function ShipSelectors({
  label,
  shipId,
  onShipIdChange,
  shipTier,
  onShipTierChange,
  shipLevel,
  onShipLevelChange,
  ships,
  onBelowDeckUnlockLevelsChange,
}: {
  label: string;
  shipId: string;
  onShipIdChange: (id: string) => void;
  shipTier: number;
  onShipTierChange: (t: number) => void;
  shipLevel: number;
  onShipLevelChange: (l: number) => void;
  ships: ShipListItem[];
  onBelowDeckUnlockLevelsChange?: (levels: number[]) => void;
}) {
  const [tiers, setTiers] = useState<number[]>([1]);
  const [levels, setLevels] = useState<number[]>([50]);

  useEffect(() => {
    if (!shipId) return;
    let cancelled = false;
    getShipTiersLevels(shipId)
      .then((tl) => {
        if (cancelled || !tl) return;
        const nextTiers = tl.tiers?.length ? tl.tiers : [1];
        const nextLevels = tl.levels?.length ? tl.levels : [1];
        setTiers(nextTiers);
        setLevels(nextLevels);
        if (!nextTiers.includes(shipTier)) onShipTierChange(nextTiers[0]);
        if (!nextLevels.includes(shipLevel)) onShipLevelChange(nextLevels[0]);
        onBelowDeckUnlockLevelsChange?.(
          tl.crew_slots?.length
            ? tl.crew_slots
                .map((s) => Number(s.unlock_level))
                .filter(Number.isFinite)
                .sort((a, b) => a - b)
            : [...DEFAULT_BELOW_DECK_UNLOCK_LEVELS],
        );
      })
      .catch(() => {
        if (!cancelled)
          onBelowDeckUnlockLevelsChange?.([
            ...DEFAULT_BELOW_DECK_UNLOCK_LEVELS,
          ]);
      });
    return () => {
      cancelled = true;
    };
  }, [
    shipId,
    onBelowDeckUnlockLevelsChange,
    onShipTierChange,
    onShipLevelChange,
  ]);

  return (
    <ShipRowDisplay
      label={label}
      shipId={shipId}
      onShipIdChange={(id) => {
        onShipIdChange(id);
        onShipTierChange(1);
        onShipLevelChange(1);
        setTiers([1]);
        setLevels([1]);
        onBelowDeckUnlockLevelsChange?.([...DEFAULT_BELOW_DECK_UNLOCK_LEVELS]);
      }}
      shipTier={shipTier}
      onShipTierChange={onShipTierChange}
      shipLevel={shipLevel}
      onShipLevelChange={onShipLevelChange}
      ships={ships}
      tiers={tiers}
      levels={levels}
    />
  );
}

function ShipRowDisplay({
  label,
  shipId,
  onShipIdChange,
  shipTier,
  onShipTierChange,
  shipLevel,
  onShipLevelChange,
  ships,
  tiers,
  levels,
}: {
  label: string;
  shipId: string;
  onShipIdChange: (id: string) => void;
  shipTier: number;
  onShipTierChange: (t: number) => void;
  shipLevel: number;
  onShipLevelChange: (l: number) => void;
  ships: ShipListItem[];
  tiers: number[];
  levels: number[];
}) {
  return (
    <div
      style={{
        display: "flex",
        flexWrap: "wrap",
        gap: "0.75rem",
        alignItems: "center",
        marginBottom: "0.75rem",
      }}
    >
      <span style={{ fontWeight: 600, minWidth: 80 }}>{label}</span>
      <select
        aria-label={label}
        value={shipId}
        onChange={(e) => onShipIdChange(e.target.value)}
        style={{ ...selectStyle, minWidth: 200 }}
      >
        <option value="">Ship…</option>
        {ships.map((s) => (
          <option key={s.id} value={s.id}>
            {s.ship_name || (typeof s.name === "string" ? s.name : s.id)}
          </option>
        ))}
      </select>
      <label>
        Tier{" "}
        <select
          value={shipTier}
          onChange={(e) => onShipTierChange(Number(e.target.value))}
          style={selectStyle}
        >
          {tiers.map((t) => (
            <option key={t} value={t}>
              {t}
            </option>
          ))}
        </select>
      </label>
      <label>
        Level{" "}
        <select
          value={shipLevel}
          onChange={(e) => onShipLevelChange(Number(e.target.value))}
          style={selectStyle}
        >
          {levels.map((l) => (
            <option key={l} value={l}>
              {l}
            </option>
          ))}
        </select>
      </label>
    </div>
  );
}

function useSideCatalog(ownedOnly: boolean, profile: string | null) {
  const [ships, setShips] = useState<ShipListItem[]>([]);
  const [officers, setOfficers] = useState<OfficerListItem[]>([]);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let cancelled = false;
    setShips([]);
    setOfficers([]);
    setFailed(false);
    if (!profile && ownedOnly) return;
    const fail = () => {
      if (!cancelled) setFailed(true);
    };
    fetchShips(ownedOnly, profile)
      .then((items) => {
        if (!cancelled) setShips(items);
      })
      .catch(fail);
    fetchOfficers(ownedOnly, profile)
      .then((items) => {
        if (!cancelled) setOfficers(items);
      })
      .catch(fail);
    return () => {
      cancelled = true;
    };
  }, [ownedOnly, profile]);
  return { ships, officers, failed };
}

export default function PvpWorkspace() {
  const pvp = usePvpWorkspace();
  const { activeProfileId } = useProfile();
  const { ownedOnly } = useWorkspaceMode();
  const attacker = useSideCatalog(
    ownedOnly,
    ownedOnly ? activeProfileId : null,
  );
  const separate = ownedOnly && pvp.opponentProfileId !== activeProfileId;
  const opponent = useSideCatalog(
    true,
    separate ? pvp.opponentProfileId : null,
  );
  const defender = separate ? opponent : attacker;

  return (
    <div
      style={{ display: "flex", flexDirection: "column", minHeight: "100vh" }}
    >
      <header
        style={{
          padding: "1rem 1.25rem",
          borderBottom: "1px solid var(--border)",
          background: "var(--surface)",
        }}
      >
        <h1 style={{ margin: "0 0 0.5rem", fontSize: "1.25rem" }}>PvP</h1>
        <p
          style={{
            margin: "0 0 1rem",
            color: "var(--text-muted)",
            fontSize: "0.9rem",
          }}
        >
          Optimize attacker crews vs a fixed opponent ship and profile.
        </p>
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            gap: "1rem",
            alignItems: "center",
          }}
        >
          <ProfileSwitcher />
          <label>
            Opponent profile{" "}
            <select
              value={pvp.opponentProfileId}
              onChange={(e) => pvp.setOpponentProfileId(e.target.value)}
              style={{ ...selectStyle, minWidth: 160 }}
            >
              <option value="">Select…</option>
              {pvp.profiles.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name ?? p.id}
                </option>
              ))}
            </select>
          </label>
          <label>
            Sims{" "}
            <input
              type="number"
              min={100}
              max={100000}
              value={pvp.simsPerCrew}
              onChange={(e) => pvp.setSimsPerCrew(Number(e.target.value))}
              style={{ ...selectStyle, width: 100 }}
            />
          </label>
          <button
            type="button"
            onClick={() => void pvp.handleRunSim()}
            disabled={!pvp.canRun || pvp.loadingSim}
          >
            {pvp.loadingSim ? "Simulating…" : "Run sim"}
          </button>
          <button
            type="button"
            onClick={() => void pvp.handleRunOptimize()}
            disabled={!pvp.canRun || pvp.loadingOptimize}
          >
            {pvp.loadingOptimize ? "Optimizing…" : "Run optimize"}
          </button>
        </div>
      </header>

      {pvp.error && <ErrorBanner message={pvp.error} />}
      {(attacker.failed || defender.failed) && (
        <ErrorBanner message="Could not load all ships and officers. Refresh to retry." />
      )}

      <div
        className="workspace-body"
        style={{ display: "flex", flex: 1, minHeight: 0 }}
      >
        <main style={{ flex: 1, padding: "1rem 1.25rem", overflow: "auto" }}>
          <section style={{ marginBottom: "1.5rem" }}>
            <h2 style={{ fontSize: "1rem", marginBottom: "0.5rem" }}>
              Attacker (your profile)
            </h2>
            <ShipSelectors
              label="Ship"
              shipId={pvp.attackerShipId}
              onShipIdChange={pvp.setAttackerShipId}
              shipTier={pvp.attackerShipTier}
              onShipTierChange={pvp.setAttackerShipTier}
              shipLevel={pvp.attackerShipLevel}
              onShipLevelChange={pvp.setAttackerShipLevel}
              ships={attacker.ships}
              onBelowDeckUnlockLevelsChange={pvp.setBelowDeckUnlockLevels}
            />
            <CrewBuilder
              belowDecksSlots={belowDeckSlotCount(
                pvp.attackerShipLevel,
                pvp.belowDeckUnlockLevels,
              )}
              crew={pvp.attackerCrew}
              onCrewChange={pvp.setAttackerCrew}
              officerOptions={attacker.officers}
            />
            <div style={{ marginTop: "0.75rem" }}>
              <SupportBuffSelect
                side="attacker"
                summaryLabel="Attacker buffs"
                panelTitle="Attacker alliance buffs"
                helpText="Alliance support applied to your attacking ship (e.g. Cerritos)."
                selected={pvp.attackerSupportBuffs}
                onChange={pvp.setAttackerSupportBuffs}
              />
            </div>
          </section>

          <section>
            <h2 style={{ fontSize: "1rem", marginBottom: "0.5rem" }}>
              Defender (opponent)
            </h2>
            <ShipSelectors
              label="Ship"
              shipId={pvp.defenderShipId}
              onShipIdChange={pvp.setDefenderShipId}
              shipTier={pvp.defenderShipTier}
              onShipTierChange={pvp.setDefenderShipTier}
              shipLevel={pvp.defenderShipLevel}
              onShipLevelChange={pvp.setDefenderShipLevel}
              ships={defender.ships}
              onBelowDeckUnlockLevelsChange={
                pvp.setDefenderBelowDeckUnlockLevels
              }
            />
            <CrewBuilder
              belowDecksSlots={belowDeckSlotCount(
                pvp.defenderShipLevel,
                pvp.defenderBelowDeckUnlockLevels,
              )}
              crew={pvp.defenderCrew}
              onCrewChange={pvp.setDefenderCrew}
              officerOptions={defender.officers}
            />
            <div
              style={{
                display: "flex",
                flexWrap: "wrap",
                gap: "0.75rem",
                marginTop: "0.75rem",
              }}
            >
              <SupportBuffSelect
                side="defender"
                summaryLabel="Defender buffs"
                panelTitle="Defender alliance buffs"
                helpText="Fortify and Defiant Reinforce apply to the opponent defender in this PvP scenario."
                selected={pvp.defenderSupportBuffs}
                onChange={pvp.setDefenderSupportBuffs}
              />
              <SupportBuffSelect
                side="debuff"
                summaryLabel="Attacker debuffs"
                panelTitle="Alliance debuffs on attacker"
                helpText="Syndicate debuffs applied to your attacking ship (e.g. Mantis sting when modeled)."
                selected={pvp.defenderAllianceDebuffs}
                onChange={pvp.setDefenderAllianceDebuffs}
              />
            </div>
          </section>
        </main>

        <aside
          className="pvp-results"
          style={{
            padding: "1rem",
            overflow: "auto",
            background: "var(--surface)",
          }}
        >
          <SimResults
            simResult={pvp.simResult}
            recommendations={pvp.recommendations}
            warnings={pvp.resultWarnings}
            unresolvedOfficers={pvp.unresolvedOfficers}
            loadingSim={pvp.loadingSim}
            loadingOptimize={pvp.loadingOptimize}
            optimizeProgress={null}
            optimizeCrewsDone={null}
            optimizeTotalCrews={null}
          />
        </aside>
      </div>
    </div>
  );
}

function ErrorBanner({ message }: { message: string }) {
  return (
    <div
      style={{
        padding: "0.75rem 1.25rem",
        background: "rgba(200, 60, 60, 0.15)",
        borderBottom: "1px solid var(--border)",
      }}
    >
      {message}
    </div>
  );
}
