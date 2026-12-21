import {
  Activity,
  BookOpen,
  Boxes,
  ChartNoAxesCombined,
  ChevronRight,
  Compass,
  Database,
  Layers3,
  type LucideIcon,
  Menu,
  PanelLeftClose,
  PanelLeftOpen,
  Repeat2,
  Search,
  Swords,
  UsersRound,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { Link, useLocation } from "react-router-dom";
import { useWorkspaceMode } from "../contexts/WorkspaceModeContext";
import ProfileSwitcher from "./ProfileSwitcher";
import "./Shell.css";

interface Destination {
  path: string;
  label: string;
  icon: LucideIcon;
  keywords: string;
}
const sections: { name: string; items: Destination[] }[] = [
  {
    name: "Combat",
    items: [
      {
        path: "/",
        label: "Workspace",
        icon: Compass,
        keywords: "ship simulate optimize crew target",
      },
      {
        path: "/loops",
        label: "Loops workspace",
        icon: Repeat2,
        keywords: "grind farm ladder",
      },
      {
        path: "/pvp",
        label: "PvP",
        icon: Swords,
        keywords: "opponent player vs defender",
      },
    ],
  },
  {
    name: "Fleet",
    items: [
      {
        path: "/fleet",
        label: "Fleet Allocator",
        icon: Boxes,
        keywords: "multi-ship docks",
      },
      {
        path: "/fleet-loadouts",
        label: "Fleet Loadouts",
        icon: Layers3,
        keywords: "officers",
      },
      {
        path: "/roster",
        label: "Roster & Profile",
        icon: UsersRound,
        keywords: "sync import buffs officers buildings research",
      },
    ],
  },
  {
    name: "Analysis",
    items: [
      {
        path: "/results",
        label: "Results Library",
        icon: ChartNoAxesCombined,
        keywords: "saved presets load",
      },
      {
        path: "/sensitivity",
        label: "Sensitivity",
        icon: Activity,
        keywords: "morris sobol",
      },
    ],
  },
  {
    name: "Reference",
    items: [
      {
        path: "/data",
        label: "Data & Mechanics",
        icon: Database,
        keywords: "engine coverage",
      },
      {
        path: "/learn",
        label: "Learn",
        icon: BookOpen,
        keywords: "help guide instructions",
      },
    ],
  },
];

const destinations = sections.flatMap((s) => s.items);
const modes = [
  {
    value: "guided",
    label: "Guided",
    hint: "Build and test a crew step by step",
  },
  {
    value: "roster",
    label: "Roster",
    hint: "Use ships and officers from this profile",
  },
  {
    value: "sandbox",
    label: "Sandbox",
    hint: "Explore the catalog and change ship tier and level",
  },
] as const;

function QuickNavigation({ onDismiss }: { onDismiss: () => void }) {
  const { pathname } = useLocation();
  const dialog = useRef<HTMLDialogElement>(null);
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const words = query.trim().toLowerCase().split(/\s+/);
  const matches = destinations.filter(({ label, keywords }) =>
    words.every((w) => `${label} ${keywords}`.toLowerCase().includes(w)),
  );
  const active = matches[index];

  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  useEffect(() => {
    if (active)
      dialog.current
        ?.querySelector('[data-active="true"]')
        ?.scrollIntoView?.({ block: "nearest" });
  }, [active]);

  return (
    <dialog
      ref={dialog}
      className="quick-nav"
      aria-label="Quick navigation"
      onClose={onDismiss}
      onClick={(e) => {
        if (e.target === e.currentTarget) dialog.current?.close();
      }}
    >
      <div>
        <div className="quick-find">
          <Search size={20} />
          <input
            aria-label="Find a page"
            placeholder="Find a page or tool…"
            type="search"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setIndex(0);
            }}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || !matches.length) return;
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                setIndex(
                  (i) =>
                    (i + (e.key === "ArrowDown" ? 1 : -1) + matches.length) %
                    matches.length,
                );
              } else if (e.key === "Enter" && active) {
                e.preventDefault();
                dialog.current
                  ?.querySelector<HTMLAnchorElement>('[data-active="true"]')
                  ?.click();
              }
            }}
          />
          <button
            type="button"
            className="shell-icon"
            aria-label="Close navigation"
            onClick={() => dialog.current?.close()}
          >
            <X size={19} />
          </button>
        </div>
        <nav aria-label="Page shortcuts">
          {matches.map(({ path, label, icon: Icon }, i) => (
            <Link
              key={path}
              to={path}
              data-active={active?.path === path}
              onMouseMove={() => setIndex(i)}
              onFocus={() => setIndex(i)}
              aria-current={pathname === path ? "page" : undefined}
              onClick={() => dialog.current?.close()}
            >
              <Icon size={18} />
              {label}
              <ChevronRight size={16} />
            </Link>
          ))}
          {!matches.length && <p>No pages match your search.</p>}
        </nav>
        <span className="sr-only" aria-live="polite">
          {active?.label ?? "No matches"}
        </span>
      </div>
    </dialog>
  );
}

const compactKey = "kobayashi_compact_navigation";

export default function Shell({ children }: { children: ReactNode }) {
  const { pathname } = useLocation();
  const { mode, setMode } = useWorkspaceMode();
  const [quick, setQuick] = useState(false);
  const [compact, setCompact] = useState(() => {
    try {
      return localStorage.getItem(compactKey) === "true";
    } catch {
      return false;
    }
  });
  const current = destinations.find((item) => item.path === pathname);
  useEffect(() => {
    const shortcut = (event: KeyboardEvent) => {
      if (
        !(event.metaKey || event.ctrlKey) ||
        event.key.toLowerCase() !== "k" ||
        event.altKey ||
        event.defaultPrevented
      )
        return;
      if (document.querySelector('[aria-modal="true"],dialog[open]')) return;
      event.preventDefault();
      setQuick(true);
    };
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, []);
  useEffect(() => {
    if (current) document.title = `${current.label} · Kobayashi`;
  }, [current]);

  return (
    <div className="app-shell" data-compact={compact} data-page={pathname}>
      <a href="#main" className="skip-link">
        Skip to content
      </a>
      <aside className="rail" aria-label="Navigation sidebar">
        <Link to="/" className="wordmark" aria-label="Kobayashi home">
          <img src="/kobayashi.svg" alt="" width="35" height="35" />
          <span>Kobayashi</span>
        </Link>
        <nav aria-label="Main navigation">
          {sections.map(({ name, items }) => (
            <div className="nav-section" key={name}>
              <div className="nav-group">{name}</div>
              {items.map(({ path, label, icon: Icon }) => (
                <Link
                  key={path}
                  to={path}
                  aria-current={pathname === path ? "page" : undefined}
                  aria-label={label}
                  title={label}
                >
                  <Icon size={18} aria-hidden="true" />
                  <span>{label}</span>
                </Link>
              ))}
            </div>
          ))}
        </nav>
        <button
          type="button"
          className="rail-toggle"
          aria-label={compact ? "Expand navigation" : "Collapse navigation"}
          title={compact ? "Expand navigation" : "Collapse navigation"}
          onClick={() => {
            setCompact(!compact);
            try {
              localStorage.setItem(compactKey, String(!compact));
            } catch {}
          }}
        >
          {compact ? <PanelLeftOpen size={18} /> : <PanelLeftClose size={18} />}
          <span>Collapse</span>
        </button>
      </aside>
      <div className="shell-content">
        <header className="app-bar">
          <button
            type="button"
            className="shell-icon mobile-nav"
            aria-label="Open navigation"
            onClick={() => setQuick(true)}
          >
            <Menu size={23} />
          </button>
          <div className="bar-heading">
            {pathname === "/" ? (
              <h1>Workspace</h1>
            ) : (
              <span>{current?.label}</span>
            )}
          </div>
          <fieldset className="mode-switch" aria-label="Workspace mode">
            {modes.map(({ value, label, hint }) => (
              <button
                key={value}
                type="button"
                aria-pressed={mode === value}
                title={hint}
                onClick={() => setMode(value)}
              >
                {label}
              </button>
            ))}
          </fieldset>
          <button
            type="button"
            className="jump-button"
            onClick={() => setQuick(true)}
            title="Find a page (Ctrl or ⌘ + K)"
            aria-label="Quick jump Ctrl K"
            aria-keyshortcuts="Control+k Meta+k"
          >
            <Search size={16} />
            <span>Quick jump</span> <kbd>Ctrl K</kbd>
          </button>
          <ProfileSwitcher />
        </header>
        <main id="main" tabIndex={-1}>
          {children}
        </main>
      </div>
      {quick && <QuickNavigation onDismiss={() => setQuick(false)} />}
    </div>
  );
}
