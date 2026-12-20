import {
  type CSSProperties,
  type KeyboardEvent,
  memo,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import type { HostileListItem } from "../lib/api";
import { hostileIndex, searchHostiles } from "../lib/hostileSearch";
import "./HostilePicker.css";

const PAGE_SIZE = 40;

interface HostilePickerProps {
  hostiles: HostileListItem[];
  value: string;
  onChange: (id: string) => void;
  disabled?: boolean;
  /** Match header `<select>` styling */
  style?: CSSProperties;
}

export default memo(function HostilePicker({
  hostiles,
  value,
  onChange,
  disabled,
  style,
}: HostilePickerProps) {
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [highlight, setHighlight] = useState(0);
  const [limit, setLimit] = useState(PAGE_SIZE);
  const list = useRef<HTMLDivElement>(null);
  const index = useMemo(() => hostileIndex(hostiles), [hostiles]);
  const selected = index.byId.get(value);
  const selectedLabel = selected?.label ?? value;
  const loading = !disabled && hostiles.length === 0;
  const expanded = open && !loading && !disabled;
  const matches = useMemo(() => {
    if (!expanded) return [];
    if (query.trim() || !selected) return searchHostiles(index.options, query);
    // Enter on an untouched input must keep a selection deep in the list.
    return [selected, ...index.options.filter((row) => row !== selected)];
  }, [expanded, index, query, selected]);
  const visible = useMemo(() => matches.slice(0, limit), [matches, limit]);
  const active = Math.min(highlight, visible.length - 1);
  const activeId = visible[active]
    ? `${listId}-opt-${visible[active].id}`
    : undefined;

  useEffect(() => {
    if (activeId)
      document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
  }, [activeId]);

  const search = (text: string) => {
    setQuery(text);
    setHighlight(0);
    setLimit(PAGE_SIZE);
    if (list.current) list.current.scrollTop = 0;
    setOpen(true);
  };
  const select = (id: string) => {
    onChange(id);
    setOpen(false);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (disabled || loading || event.nativeEvent.isComposing) return;
    if (!expanded) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        search("");
      } else if (
        event.key.length === 1 &&
        !event.ctrlKey &&
        !event.metaKey &&
        !event.altKey
      ) {
        event.currentTarget.select();
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      setOpen(false);
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (visible[active]) select(visible[active].id);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!matches.length) return;
      const next =
        (active + (event.key === "ArrowDown" ? 1 : -1) + matches.length) %
        matches.length;
      if (next >= limit) setLimit(Math.min(matches.length, next + PAGE_SIZE));
      setHighlight(next);
    }
  };

  return (
    <div className="hostile-picker" style={style}>
      <input
        type="text"
        role="combobox"
        value={loading ? "" : expanded ? query : selectedLabel}
        title={selectedLabel || undefined}
        readOnly={loading}
        onChange={(event) => search(event.target.value)}
        onFocus={() => {
          if (!loading && !disabled) search("");
        }}
        onClick={() => {
          if (!expanded && !loading) search("");
        }}
        onBlur={() => setOpen(false)}
        onKeyDown={onKeyDown}
        placeholder={loading ? "Loading…" : "Name, level, system, loot or ID"}
        aria-label="Scenario"
        autoComplete="off"
        aria-autocomplete="list"
        aria-expanded={expanded}
        aria-controls={expanded ? listId : undefined}
        aria-activedescendant={activeId}
        disabled={disabled}
      />
      {expanded && (
        <div className="hostile-popup" onMouseDown={(e) => e.preventDefault()}>
          <div className="hostile-count" role="status">
            {matches.length ? (
              <>
                <strong>
                  {matches.length.toLocaleString()}{" "}
                  {matches.length === 1 ? "match" : "matches"}
                </strong>
                <span>Name · Level · System · Loot · ID</span>
              </>
            ) : (
              "No match. Try a name, level or system."
            )}
          </div>
          <div
            ref={list}
            id={listId}
            role="listbox"
            aria-label="Hostile targets"
            onScroll={(event) => {
              const el = event.currentTarget;
              if (
                visible.length < matches.length &&
                el.scrollTop + el.clientHeight >= el.scrollHeight - 80
              ) {
                setLimit((n) => n + PAGE_SIZE);
              }
            }}
          >
            {visible.map((row, i) => (
              <button
                key={row.id}
                type="button"
                role="option"
                id={`${listId}-opt-${row.id}`}
                aria-label={row.label}
                aria-describedby={
                  row.detail ? `${listId}-detail-${row.id}` : undefined
                }
                aria-selected={row.id === value}
                aria-posinset={i + 1}
                aria-setsize={matches.length}
                data-active={i === active}
                tabIndex={-1}
                onMouseMove={() => setHighlight(i)}
                onClick={() => select(row.id)}
              >
                <span>{row.label}</span>
                {row.detail && (
                  <small id={`${listId}-detail-${row.id}`}>{row.detail}</small>
                )}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
});
