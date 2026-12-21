import { memo, useId } from "react";

// Schematic class silhouettes. The caller supplies the tint and facing direction.
function HullDiagram({ hull }: { hull: string | undefined }) {
  const id = useId();
  const body = hull?.toLowerCase();
  return (
    <svg
      aria-hidden="true"
      className="hull-diagram"
      viewBox="0 0 214 152"
      fill="none"
    >
      <defs>
        <linearGradient id={id} x1="0" x2="0" y1="0" y2="1">
          <stop stopColor="currentColor" stopOpacity=".7" />
          <stop offset=".46" stopColor="currentColor" stopOpacity=".24" />
          <stop offset="1" stopColor="currentColor" stopOpacity=".09" />
        </linearGradient>
        <linearGradient id={`${id}-trail`}>
          <stop stopColor="currentColor" stopOpacity="0" />
          <stop offset="1" stopColor="currentColor" />
        </linearGradient>
      </defs>
      <g stroke="currentColor" strokeWidth=".75">
        <circle cx="111" cy="76" r="68" opacity=".19" />
        <circle cx="111" cy="76" r="60" opacity=".36" strokeDasharray="1 5" />
        <circle cx="111" cy="76" r="49" opacity=".15" />
        <path
          d="M21 76H212M111 0V152M33 31L189 121M33 121L189 31"
          opacity=".16"
        />
        <path
          d="M43 76A68 68 0 0 1 57 35 M166 36 A68 68 0 0 1 179 76 M132 141A68 68 0 0 1 86 139"
          strokeWidth="2"
          opacity=".62"
        />
        <path d="M32 76h10m140 0h10M111 4v8m0 128v8" />
      </g>
      <g
        transform="rotate(-18 111 76)"
        stroke="currentColor"
        strokeLinejoin="round"
      >
        <path
          d="M-16 72H64M3 76H61M-10 80H64"
          stroke={`url(#${id}-trail)`}
          strokeWidth="2.5"
        />
        <g fill={`url(#${id})`} strokeWidth="1.2">
          {body === "explorer" ? (
            <>
              <path d="M70 70 86 48H54l-8-5 8-5h57l7 5-7 5H98L90 66h25l18-13 25 4 15 12v14l-15 12-25 4-18-13H90l8 18h13l7 5-7 5H54l-8-5 8-5h32L70 82Z" />
              <ellipse cx="144" cy="76" rx="21" ry="15" />
              <path d="M52 43h50M52 109h50M123 76h42" />
            </>
          ) : body === "survey" ? (
            <>
              <path d="M58 62 77 41h41l16 15h21l15 13v14l-15 13h-21l-16 15H77L58 90Z" />
              <path d="M69 55h51l10 9H61Zm0 42h51l10-9H61ZM83 43v12m15-12v12m14-12v12M83 97v12m15-12v12m14-12v12M146 57v38" />
              <path d="M46 59h17v9H46zm0 25h17v9H46z" />
            </>
          ) : body === "battleship" || body === "armada" ? (
            <>
              <path d="M57 65 50 46l11-5h24l18 8h25l37 15 12 12-12 12-37 15h-25l-18 8H61l-11-5 7-19Z" />
              <path d="m51 46 44 9 29 1 30 9H84zm0 60 44-9 29-1 30-9H84zM75 48l12 14m-12 42 12-14M45 71h17v10H45z" />
            </>
          ) : (
            <>
              <path d="M68 67 44 24l72 28 60 21v6l-60 21-72 28 24-43Z" />
              <path d="m44 24 50 38 50 7-51-21zm0 104 50-38 50-7-51 21zM56 50l42 17M56 102l42-17" />
            </>
          )}
          <path d="M56 69h35l16-6 40 8 17 5-17 5-40 8-16-6H56Z" />
        </g>
        <path d="M65 76h76M54 69v14" strokeWidth="2" />
        <path d="m110 72 23 4-23 4-7-4Z" fill="currentColor" />
        <path d="M77 72v8m4-8v8m4-8v8" strokeWidth="1.5" />
      </g>
    </svg>
  );
}
export default memo(HullDiagram);
