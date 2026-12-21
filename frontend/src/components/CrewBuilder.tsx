import {
  ArrowLeftRight,
  BadgeCheck,
  Check,
  Crown,
  Layers3,
  Pin,
  Search,
  UserRound,
  Users,
  X,
} from "lucide-react";
import {
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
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
    bridgeIndex?: 0 | 1,
  ) => {
    const name = officerOptions.find((o) => o.id === value)?.name;
    const list = required(seat);
    const pinned = name && list.includes(name);
    const alternatives = seat === "captain" && list.length > (pinned ? 1 : 0);
    const pinText = alternatives
      ? pinned
        ? "Allowed"
        : "Allow captain"
      : pinned
        ? "Pinned"
        : "Pin";
    return (
      <div className={`crew-seat crew-${seat}`} key={label}>
        <div className="seat-label">
          {seat === "captain" ? (
            <Crown size={15} />
          ) : seat === "officer" ? (
            <UserRound size={15} />
          ) : null}
          <span>{label}</span>
        </div>
        <TypeAheadSlot
          label={label}
          officers={officerOptions}
          value={value}
          selectedIds={selectedIds}
          seat={seat}
          seatVerdict={seatVerdict}
          onChange={change}
        />
        {renderBadge(value, seat)}
        {value && (canPin || bridgeIndex !== undefined) && (
          <div className="seat-tools">
            {bridgeIndex !== undefined && (
              <button
                type="button"
                className="crew-pin"
                aria-label={`Make captain · ${name ?? value}`}
                title={
                  crew.captain
                    ? "Swap with the captain"
                    : "Move into the captain’s seat"
                }
                onClick={() => {
                  const bridge: CrewState["bridge"] = [...crew.bridge];
                  bridge[bridgeIndex] = crew.captain;
                  onCrewChange({ ...crew, bridge, captain: value });
                }}
              >
                <ArrowLeftRight size={13} /> Make captain
              </button>
            )}
            {canPin && name && (
              <button
                type="button"
                className="crew-pin"
                aria-pressed={!!pinned}
                aria-label={`${pinText} ${name} · ${label}`}
                title={
                  alternatives
                    ? "The optimizer can choose any listed captain."
                    : `Require ${name} in this role when you optimize.`
                }
                onClick={() => toggle(seat, name)}
              >
                <Pin size={13} fill={pinned ? "currentColor" : "none"} />
                {pinText}
              </button>
            )}
          </div>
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
        <h2>
          <Users size={18} />
          {guided ? "Choose your bridge crew" : "BRIDGE"}
        </h2>
        <span>
          {[crew.captain, ...crew.bridge].filter(Boolean).length} of 3 assigned
        </span>
      </div>
      <div className="crew-bridge">
        {renderSeat(
          "Bridge 1",
          "officer",
          crew.bridge[0],
          (id) => setBridge(0, id),
          0,
        )}
        {renderSeat("Captain", "captain", crew.captain, setCaptain)}
        {renderSeat(
          "Bridge 2",
          "officer",
          crew.bridge[1],
          (id) => setBridge(1, id),
          1,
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
            <h3>
              <Layers3 size={16} />
              Below decks
            </h3>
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
          <Pin size={14} />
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

function searchKey(name: string) {
  return name
    .normalize("NFD")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]/gu, "");
}

const OFFICER_PAGE_SIZE = 40;

function TypeAheadSlot({
  label,
  officers,
  value,
  selectedIds,
  seat,
  seatVerdict,
  onChange,
}: {
  label: string;
  officers: OfficerListItem[];
  value: string | null;
  selectedIds: Set<string>;
  seat: Seat;
  seatVerdict: (
    id: string,
    seat: Seat,
  ) => { verdict: EligibilityVerdict; reason?: string } | null;
  onChange: (id: string | null) => void;
}) {
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(-1);
  const [limit, setLimit] = useState(OFFICER_PAGE_SIZE);
  const listRef = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);

  // Short below-deck slots can be close to either edge, including in PvP.
  useLayoutEffect(() => {
    if (!open) return;
    const input = field.current;
    const list = listRef.current;
    if (!list || !input) return;
    function position() {
      if (!input || !list) return;
      const rect = input.getBoundingClientRect();
      const x = Math.max(
        8,
        Math.min(
          rect.left,
          document.documentElement.clientWidth - list.offsetWidth - 8,
        ),
      );
      list.style.left = `${x - rect.left}px`;
      const below = window.innerHeight - rect.bottom;
      list.dataset.above = String(
        below < Math.min(280, window.innerHeight * 0.4) && rect.top > below,
      );
    }
    position();
    window.addEventListener("resize", position);
    return () => window.removeEventListener("resize", position);
  }, [open]);
  const selectedName = value
    ? (officers.find((o) => o.id === value)?.name ?? value)
    : "";
  const options = useMemo(() => {
    if (!open) return [];
    const term = searchKey(query);
    if (!term && query.trim()) return [];
    // Preserve catalog order within each group. Include the full roster even
    // when browsing without a search term.
    const choices: { id: string | null; name: string }[] = [];
    const related: OfficerListItem[] = [];
    const exact: OfficerListItem[] = [];
    for (const officer of officers) {
      const key = searchKey(officer.name);
      if (term && key === term) exact.push(officer);
      else if (key.startsWith(term)) choices.push(officer);
      else if (key.includes(term)) related.push(officer);
    }
    choices.unshift(...exact);
    choices.push(...related);
    if (value && !term) choices.unshift({ id: null, name: "Clear seat" });
    return choices;
  }, [officers, query, open, value]);

  useEffect(() => {
    if (open && active >= 0)
      listRef.current?.children[active]?.scrollIntoView?.({ block: "nearest" });
  }, [open, active]);

  const close = () => {
    setOpen(false);
    setLimit(OFFICER_PAGE_SIZE);
    setQuery("");
    setActive(-1);
  };
  const select = (id: string | null) => {
    onChange(id);
    close();
  };

  return (
    <div className="crew-picker" data-filled={!!value}>
      {!value && <Search size={15} className="crew-search" />}
      <input
        ref={field}
        type="text"
        role="combobox"
        aria-label={label}
        value={open ? query : selectedName}
        title={selectedName || undefined}
        onChange={(e) => {
          setQuery(e.target.value);
          setLimit(OFFICER_PAGE_SIZE);
          if (listRef.current) listRef.current.scrollTop = 0;
          setActive(-1);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onClick={() => setOpen(true)}
        onBlur={close}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          const last = open
            ? options.length - 1
            : officers.length - 1 + (value ? 1 : 0);
          if (event.key === "Escape" && open) {
            event.preventDefault();
            close();
          } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            setOpen(true);
            if (last < 0) return;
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
        placeholder={
          open ? "Search…" : seat === "below_decks" ? "Add" : "Find officer"
        }
        aria-autocomplete="list"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={
          open && options[active] ? `${listId}-${active}` : undefined
        }
      />
      {value && (
        <button
          type="button"
          className="seat-clear"
          aria-label={`Clear ${label}`}
          title={`Clear ${selectedName}`}
          onClick={() => select(null)}
        >
          <X size={14} />
        </button>
      )}
      {open && (
        <div
          ref={listRef}
          id={listId}
          role="listbox"
          aria-label={label}
          onScroll={(event) => {
            const { scrollHeight, clientHeight, scrollTop } =
              event.currentTarget;
            if (
              scrollHeight - clientHeight - scrollTop < 96 &&
              limit < options.length
            ) {
              setLimit((old) =>
                Math.min(options.length, old + OFFICER_PAGE_SIZE),
              );
            }
          }}
        >
          {options.length === 0 && <span>No match</span>}
          {/* ArrowUp can wrap straight to the end of the full catalog. */}
          {options.slice(0, Math.max(limit, active + 1)).map((o, i) => {
            const ability = o.id ? seatVerdict(o.id, seat) : null;
            const assigned = o.id && selectedIds.has(o.id);
            const status = assigned
              ? value === o.id
                ? "Selected"
                : "Move here"
              : ability
                ? ability.verdict === "works"
                  ? "Works"
                  : ability.verdict === "conditional"
                    ? "Conditional"
                    : "May not work"
                : null;
            return (
              <button
                key={o.id ?? "clear"}
                id={`${listId}-${i}`}
                type="button"
                role="option"
                aria-selected={!!o.id && o.id === value}
                aria-posinset={i + 1}
                aria-setsize={options.length}
                aria-description={ability?.reason}
                title={ability?.reason}
                data-active={active === i}
                tabIndex={-1}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => select(o.id)}
              >
                <span>{o.name}</span>{" "}
                {status && (
                  <small
                    data-verdict={assigned ? "assigned" : ability?.verdict}
                  >
                    {assigned ? (
                      <Check size={12} />
                    ) : ability?.verdict === "works" ? (
                      <BadgeCheck size={13} />
                    ) : null}
                    {status}
                  </small>
                )}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
