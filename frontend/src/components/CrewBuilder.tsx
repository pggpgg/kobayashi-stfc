import {
  memo,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import type {
  EligibilityVerdict,
  OfficerEligibilityResponse,
  OfficerListItem,
} from "../lib/api";
import { resolveEffectiveScenarioTags } from "../lib/enemyTypes";
import type { CrewState } from "../lib/types";
import type {
  ConstraintSettings,
  UpdateOptimizerSettings,
} from "../lib/useOptimizerSettings";
import { joinOfficerList, splitOfficerList } from "../lib/workspaceRequests";
import "./CrewBuilder.css";
import { EligibilityBadge } from "./EligibilityBadge";

interface CrewBuilderProps {
  /** Guided mode hides optimizer-oriented pinning and progressively reveals optional below decks. */
  guided?: boolean;
  /** Resolved below-decks officer slot count for the current ship level + unlock schedule. */
  belowDecksSlots: number;
  crew: CrewState;
  constraints?: ConstraintSettings;
  onConstraintsChange?: UpdateOptimizerSettings;
  onCrewChange: (crew: CrewState) => void;
  officerOptions?: OfficerListItem[];
  /** Selected combat scenario override (""=Auto → uses inferredEnemyType or generic hostiles). */
  enemyType?: string;
  /** Auto-inferred base enemy_type for the selected target (e.g. "solo_armadas"). */
  inferredEnemyType?: string | null;
  /** Additive Wave Defense mode toggle (evaluates eligibility across [base, "waves"]). */
  waveDefense?: boolean;
  /** Officer eligibility matrix for per-slot badges; null until loaded. */
  eligibility?: OfficerEligibilityResponse | null;
}

const seatFields = {
  captain: "optimizeCaptainMust",
  officer: "optimizeBridgeMust",
  below_decks: "optimizeBelowMust",
} as const;
type Seat = keyof typeof seatFields;
const seatNames: Record<Seat, string> = {
  captain: "Captain",
  officer: "Bridge",
  below_decks: "Below decks",
};

export default memo(function CrewBuilder({
  guided = false,
  belowDecksSlots,
  crew,
  constraints,
  onCrewChange,
  onConstraintsChange,
  officerOptions = [],
  enemyType = "",
  inferredEnemyType = null,
  waveDefense = false,
  eligibility = null,
}: CrewBuilderProps) {
  const belowN = belowDecksSlots;
  const [showGuidedBelowDecks, setShowGuidedBelowDecks] = useState(false);

  // Live eligibility badges: best verdict across a seat's ability ids and ALL active engagement
  // tags (e.g. ["solo_armadas", "waves"] in Wave Defense), matching backend any-tag-eligible rules.
  const scenarioKeys = useMemo(
    () =>
      resolveEffectiveScenarioTags(inferredEnemyType, enemyType, waveDefense),
    [inferredEnemyType, enemyType, waveDefense],
  );
  const seatVerdict = useCallback(
    (
      officerId: string | null | undefined,
      seat: "captain" | "officer" | "below_decks",
    ): { verdict: EligibilityVerdict; reason?: string } | null => {
      if (!eligibility || !officerId) return null;
      const seats = eligibility.officer_abilities[officerId];
      if (!seats) return null;
      const ids =
        seat === "officer"
          ? (seats.officer ?? [])
          : seats[seat]
            ? [seats[seat] as string]
            : [];
      const rank = { works: 2, conditional: 1, does_not_work: 0 } as const;
      let best: { verdict: EligibilityVerdict; reason?: string } | null = null;
      for (const id of ids) {
        const scenarios = eligibility.matrix[id]?.scenarios;
        if (!scenarios) continue;
        for (const scenarioKey of scenarioKeys) {
          const sv = scenarios[scenarioKey];
          if (!sv) continue;
          if (!best || rank[sv.verdict] > rank[best.verdict]) best = sv;
        }
      }
      return best;
    },
    [eligibility, scenarioKeys],
  );
  const renderBadge = useCallback(
    (
      officerId: string | null | undefined,
      seat: "captain" | "officer" | "below_decks",
    ) => {
      const v = seatVerdict(officerId, seat);
      return (
        <EligibilityBadge verdict={v?.verdict ?? null} reason={v?.reason} />
      );
    },
    [seatVerdict],
  );

  const selectedIds = useMemo(
    () =>
      new Set(
        [crew.captain, ...crew.bridge, ...crew.belowDeck].filter(
          Boolean,
        ) as string[],
      ),
    [crew.captain, crew.bridge, crew.belowDeck],
  );

  const clearIdFromOtherSlots = useCallback(
    (id: string | null): Partial<CrewState> => {
      if (!id) return {};
      return {
        captain: crew.captain === id ? null : crew.captain,
        bridge: [
          crew.bridge[0] === id ? null : crew.bridge[0],
          crew.bridge[1] === id ? null : crew.bridge[1],
        ] as [string | null, string | null],
        belowDeck: crew.belowDeck.map((o) => (o === id ? null : o)),
      };
    },
    [crew.captain, crew.bridge, crew.belowDeck],
  );

  const setCaptain = useCallback(
    (id: string | null) => {
      const cleared = clearIdFromOtherSlots(id);
      onCrewChange({ ...crew, ...cleared, captain: id });
    },
    [crew, onCrewChange, clearIdFromOtherSlots],
  );

  const setBridge = useCallback(
    (index: number, id: string | null) => {
      const cleared = clearIdFromOtherSlots(id);
      const bridge = [...(cleared.bridge ?? crew.bridge)] as [
        string | null,
        string | null,
      ];
      bridge[index] = id;
      onCrewChange({ ...crew, ...cleared, bridge });
    },
    [crew, onCrewChange, clearIdFromOtherSlots],
  );

  const setBelowDeck = useCallback(
    (index: number, id: string | null) => {
      const cleared = clearIdFromOtherSlots(id);
      const belowDeck = [...(cleared.belowDeck ?? crew.belowDeck)];
      belowDeck[index] = id;
      onCrewChange({ ...crew, ...cleared, belowDeck });
    },
    [crew, onCrewChange, clearIdFromOtherSlots],
  );

  // Use the Strategy panel's actual constraints as the single source of truth.
  const required = (seat: Seat) =>
    splitOfficerList(constraints?.[seatFields[seat]]);
  const toggle = (seat: Seat, name: string) => {
    const list = required(seat);
    const next = list.includes(name)
      ? list.filter((n) => n !== name)
      : [...list, name];
    onConstraintsChange?.({ [seatFields[seat]]: joinOfficerList(next) });
  };
  const canPin = !guided && constraints && onConstraintsChange;
  const renderSeat = (
    label: string,
    seat: Seat,
    value: string | null,
    change: (id: string | null) => void,
  ) => {
    const name = officerOptions.find((o) => o.id === value)?.name;
    const list = required(seat);
    const pinned = name && list.includes(name);
    const alternatives = seat === "captain" && list.length > (pinned ? 1 : 0);
    return (
      <div className={`crew-seat crew-${seat}`} key={label}>
        <span>{label}</span>
        <TypeAheadSlot
          label={label}
          officers={officerOptions}
          value={value}
          selectedIds={selectedIds}
          onChange={change}
        />
        {renderBadge(value, seat)}
        {canPin && name && (
          <button
            type="button"
            className="crew-pin"
            aria-pressed={!!pinned}
            aria-label={`${alternatives ? "Allow" : "Pin"} ${name} · ${label}`}
            title={
              alternatives
                ? "The optimizer can choose any listed captain."
                : `Require ${name} in this role when you optimize.`
            }
            onClick={() => toggle(seat, name)}
          >
            {alternatives
              ? pinned
                ? "Allowed"
                : "Allow captain"
              : pinned
                ? "Pinned"
                : "Pin"}
          </button>
        )}
      </div>
    );
  };
  const activeSeats = (Object.keys(seatFields) as Seat[]).filter(
    (seat) => required(seat).length > 0,
  );
  return (
    <section
      className="crew-builder"
      id={constraints ? "guided-crew" : undefined}
    >
      <div className="crew-heading">
        <h2>{guided ? "Choose your bridge crew" : "BRIDGE"}</h2>
        <span>
          {[crew.captain, ...crew.bridge].filter(Boolean).length} of 3 assigned
        </span>
      </div>
      <div className="crew-bridge">
        {renderSeat("Bridge 1", "officer", crew.bridge[0], (id) =>
          setBridge(0, id),
        )}
        {renderSeat("Captain", "captain", crew.captain, setCaptain)}
        {renderSeat("Bridge 2", "officer", crew.bridge[1], (id) =>
          setBridge(1, id),
        )}
      </div>
      {guided && belowN > 0 && (
        <button
          type="button"
          className="crew-pin"
          aria-expanded={showGuidedBelowDecks}
          onClick={() => setShowGuidedBelowDecks((visible) => !visible)}
        >
          {showGuidedBelowDecks
            ? "Hide optional below decks"
            : `Add optional below-deck officers (${belowN} slots)`}
        </button>
      )}
      {belowN > 0 && (!guided || showGuidedBelowDecks) && (
        <>
          <div className="crew-heading">
            <h3>Below decks</h3>
            <span>
              {crew.belowDeck.slice(0, belowN).filter(Boolean).length} of{" "}
              {belowN} assigned
            </span>
          </div>
          <div className="crew-below">
            {crew.belowDeck
              .slice(0, belowN)
              .map((id, i) =>
                renderSeat(`Below ${i + 1}`, "below_decks", id, (next) =>
                  setBelowDeck(i, next),
                ),
              )}
          </div>
        </>
      )}
      {canPin && (
        <div className="crew-constraints">
          {activeSeats.length === 0 ? (
            "Pin an officer to keep them in that role when you optimize."
          ) : (
            <>
              <strong>Search constraints</strong>
              {activeSeats.map((seat) => (
                <div key={seat}>
                  {seatNames[seat]}
                  {seat === "captain" && required(seat).length > 1
                    ? " (any one)"
                    : ""}
                  {required(seat).map((name) => (
                    <button
                      type="button"
                      className="crew-pin"
                      key={name}
                      aria-label={`Remove ${name} from ${seatNames[seat]} requirements`}
                      onClick={() => toggle(seat, name)}
                    >
                      {name} ×
                    </button>
                  ))}
                </div>
              ))}
            </>
          )}
        </div>
      )}
    </section>
  );
});

function TypeAheadSlot({
  label,
  officers,
  value,
  selectedIds,
  onChange,
}: {
  label: string;
  officers: OfficerListItem[];
  value: string | null;
  selectedIds: Set<string>;
  onChange: (id: string | null) => void;
}) {
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(-1);
  const listRef = useRef<HTMLDivElement>(null);
  const selectedName = value
    ? (officers.find((o) => o.id === value)?.name ?? value)
    : "";
  const options = useMemo(() => {
    if (!open) return [];
    const term = query.trim().toLowerCase();
    const matching = term
      ? officers.filter((o) => o.name.toLowerCase().includes(term))
      : officers;
    const choices: { id: string | null; name: string }[] = matching.slice(
      0,
      200,
    );
    if (value && !term) choices.unshift({ id: null, name: "Clear seat" });
    return choices;
  }, [officers, query, open, value]);

  useEffect(() => {
    if (open && active >= 0)
      listRef.current?.children[active]?.scrollIntoView?.({ block: "nearest" });
  }, [open, active]);

  const close = () => {
    setOpen(false);
    setQuery("");
    setActive(-1);
  };
  const select = (id: string | null) => {
    onChange(id);
    close();
  };

  return (
    <div className="crew-picker">
      <input
        type="text"
        role="combobox"
        aria-label={label}
        value={open ? query : selectedName}
        title={selectedName || undefined}
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(-1);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onClick={() => setOpen(true)}
        onBlur={close}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          const last = options.length - 1;
          if (event.key === "Escape" && open) {
            event.preventDefault();
            close();
          } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            setOpen(true);
            setActive(
              event.key === "ArrowDown"
                ? active >= last
                  ? 0
                  : active + 1
                : active <= 0
                  ? last
                  : active - 1,
            );
          } else if (event.key === "Enter" && open) {
            const choice = options[active] ?? (query.trim() && options[0]);
            if (choice) {
              event.preventDefault();
              select(choice.id);
            }
          }
        }}
        placeholder="Select…"
        aria-autocomplete="list"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={
          open && options[active] ? `${listId}-${active}` : undefined
        }
      />
      {open && (
        <div ref={listRef} id={listId} role="listbox" aria-label={label}>
          {options.length === 0 && <span>No match</span>}
          {options.map((o, i) => (
            <button
              key={o.id ?? "clear"}
              id={`${listId}-${i}`}
              type="button"
              role="option"
              aria-selected={!!o.id && o.id === value}
              data-active={active === i}
              tabIndex={-1}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => select(o.id)}
            >
              {o.name}
              {o.id && selectedIds.has(o.id) ? " ✓" : ""}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
