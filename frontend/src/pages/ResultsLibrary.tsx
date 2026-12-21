import {
  ArrowRight,
  Bookmark,
  BookmarkPlus,
  Crosshair,
  Rocket,
  Search,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useProfile } from "../contexts/ProfileContext";
import type { PresetSummary } from "../lib/api";
import {
  fetchHostiles,
  fetchPreset,
  fetchPresets,
  fetchShips,
  formatApiError,
} from "../lib/api";
import { hostileIndex } from "../lib/hostileSearch";
import "./ResultsLibrary.css";

export default function ResultsLibrary() {
  const { activeProfileId } = useProfile();
  // A profile change immediately removes the previous profile's saved crews.
  return <PresetList key={activeProfileId} profileId={activeProfileId} />;
}

function PresetList({ profileId }: { profileId: string | null }) {
  const [presets, setPresets] = useState<PresetSummary[]>([]);
  const [ships, setShips] = useState(new Map<string, string>());
  const [targets, setTargets] = useState(new Map<string, string>());
  const [loading, setLoading] = useState(true);
  const [attempt, setAttempt] = useState(0);
  const [opening, setOpening] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [error, setError] = useState<string | null>(null);
  const navigate = useNavigate();
  const loadRequest = useRef(0);

  useEffect(() => {
    let active = true;
    setLoading(true);
    setError(null);
    fetchPresets(profileId)
      .then((list) => {
        if (!active) return;
        setPresets(list);
        if (!list.length) return;
        // The saved IDs remain usable if a catalog is unavailable or changed.
        fetchShips(false, profileId)
          .then((items) => {
            if (active)
              setShips(new Map(items.map((s) => [s.id, s.ship_name])));
          })
          .catch(() => {});
        fetchHostiles()
          .then((items) => {
            if (!active) return;
            const { byId } = hostileIndex(items);
            setTargets(
              new Map(
                list.map(({ scenario }) => [
                  scenario,
                  byId.get(scenario)?.label ?? scenario,
                ]),
              ),
            );
          })
          .catch(() => {});
      })
      .catch((e) => {
        if (active) setError(formatApiError(e));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
      loadRequest.current++;
    };
  }, [profileId, attempt]);

  const handleLoad = async (id: string) => {
    const request = ++loadRequest.current;
    setError(null);
    setOpening(id);
    try {
      const preset = await fetchPreset(id, profileId);
      if (request === loadRequest.current) navigate("/", { state: { preset } });
    } catch (e) {
      if (request === loadRequest.current) {
        setError(formatApiError(e));
        setOpening(null);
      }
    }
  };

  const term = query.trim().toLowerCase();
  const matches = presets.filter((p) =>
    [
      p.name,
      p.ship,
      p.scenario,
      ships.get(p.ship),
      targets.get(p.scenario),
    ].some((value) => value?.toLowerCase().includes(term)),
  );
  return (
    <div className="preset-library">
      <h1>Results Library</h1>
      <p>Load a saved ship, target and crew into the Workspace.</p>
      {loading && <p role="status">Loading…</p>}
      {error && (
        <div role="alert">
          {error}
          {!presets.length && (
            <button type="button" onClick={() => setAttempt((n) => n + 1)}>
              Retry
            </button>
          )}
        </div>
      )}
      {!loading && !error && !presets.length && (
        <div className="preset-empty">
          <BookmarkPlus size={32} />
          <strong>No saved presets. Save a crew from the Workspace.</strong>
          <Link to="/">
            Open Workspace <ArrowRight size={16} />
          </Link>
        </div>
      )}
      {presets.length > 0 && (
        <>
          <div className="preset-filter">
            <label>
              <Search size={17} />
              <input
                type="search"
                aria-label="Search saved presets"
                placeholder="Search by preset, ship or target"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </label>
            <span role="status">
              {matches.length} of {presets.length}{" "}
              {presets.length === 1 ? "preset" : "presets"}
            </span>
          </div>
          {matches.length === 0 && (
            <div className="preset-empty">
              <strong>No presets match this search.</strong>
              <button type="button" onClick={() => setQuery("")}>
                Clear search
              </button>
            </div>
          )}
          <ul>
            {matches.map((p) => (
              <li key={p.id}>
                <h2>
                  <Bookmark size={18} /> {p.name}
                </h2>
                <span title={p.ship}>
                  <Rocket size={16} /> {ships.get(p.ship) ?? p.ship}
                </span>
                <span title={p.scenario}>
                  <Crosshair size={16} />{" "}
                  {targets.get(p.scenario) ?? p.scenario}
                </span>
                <button
                  type="button"
                  disabled={opening !== null}
                  aria-busy={opening === p.id}
                  onClick={() => handleLoad(p.id)}
                >
                  {opening === p.id ? "Loading…" : "Load"}{" "}
                  <ArrowRight size={16} />
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
