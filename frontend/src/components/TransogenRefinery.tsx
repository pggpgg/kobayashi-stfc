import { useState } from "react";
import type { HostileListItem, ShipListItem } from "../lib/api";
import type { LoopBestRecord } from "../lib/loopsWorkspaceStorage";
import {
  bestTransogenSortie,
  blueprintClaimDays,
  exchangeBalance,
  miningMinutes,
  REFINERY_SOURCE,
  refineryAtTier,
  SQUALL_BLUEPRINTS,
  squallProgress,
} from "../lib/transogen";

interface Props {
  epic: boolean;
  ship?: ShipListItem;
  hostiles: readonly HostileListItem[];
  visible: ReadonlySet<string>;
  records: readonly LoopBestRecord[];
  fingerprint: string | null;
}

export function TransogenRefinery({
  epic,
  ship,
  hostiles,
  visible,
  records,
  fingerprint,
}: Props) {
  const drops = new Set(
    hostiles.flatMap((h) =>
      h.primary_resource_name ? [h.primary_resource_name] : [],
    ),
  );
  const raw = (epic ? ["Epic"] : ["Common", "Uncommon", "Rare"]).map(
    (grade) => `Raw ${grade} Transogen`,
  );
  const resources = [...drops, ...raw];
  const [choice, setChoice] = useState("");
  const [stock, setStock] = useState("0");
  const [cost, setCost] = useState("");
  const [prints, setPrints] = useState("0");
  const [rate, setRate] = useState("");
  const [previewTier, setPreviewTier] = useState("");
  const resource = resources.includes(choice) ? choice : resources[0];
  const balance =
    stock && cost ? exchangeBalance(Number(stock), Number(cost)) : null;
  const days = prints ? blueprintClaimDays(Number(prints)) : null;
  const sortie = drops.has(resource)
    ? bestTransogenSortie(records, visible, fingerprint, ship, resource)
    : null;
  const attempts =
    balance && sortie ? Math.ceil(balance.shortfall / sortie.mean) : 0;
  const tier = ship?.tier ?? 1;
  const level = ship?.level ?? 1;
  const progress = squallProgress(tier, level);
  const offerTier = previewTier ? Number(previewTier) : tier;
  const offers = epic ? refineryAtTier(offerTier) : null;
  const box = offers?.strongbox;
  const payout =
    resource === "Raw Epic Transogen"
      ? offers?.raw
      : resource === "Transogen Manipulator"
        ? offers?.loot
        : undefined;
  const minutes =
    balance && !drops.has(resource) && rate
      ? miningMinutes(balance.shortfall, Number(rate))
      : null;
  return (
    <details className="transogen-refinery">
      <summary>Transogen Refinery · Plan an exchange</summary>
      {epic && (
        <p>
          Squall T{tier} L{level}
          {progress.mining != null &&
            ` · Transogen Haul +${(progress.mining * 100).toLocaleString()}% base Epic mining speed`}
          {progress.manipulators != null &&
            ` · Black Flag +${(progress.manipulators * 100).toLocaleString()}% Manipulators`}
          . The Strongbox scales with tier.{" "}
          {progress.rareOffer
            ? "The Refined Rare offer is unlocked."
            : "The Refined Rare offer unlocks at T5."}{" "}
          {progress.chapel
            ? "SNW Black Ops Chapel shards are unlocked."
            : "SNW Black Ops Chapel shards unlock at T10."}
        </p>
      )}
      <div className="refinery-fields">
        <label>
          Refinery input
          <select
            value={resource}
            onChange={(event) => {
              setChoice(event.target.value);
              setStock("0");
              setCost("");
              setRate("");
            }}
          >
            {resources.map((name) => (
              <option key={name}>{name}</option>
            ))}
          </select>
        </label>
        <label>
          In inventory
          <input
            type="number"
            min="0"
            value={stock}
            onChange={(event) => setStock(event.target.value)}
          />
        </label>
        <label>
          Cost per exchange
          <input
            type="number"
            min="1"
            placeholder="From your offer"
            value={cost}
            onChange={(event) => setCost(event.target.value)}
          />
        </label>
        {!drops.has(resource) && (
          <label>
            Mining rate per hour
            <input
              type="number"
              min="0"
              step="any"
              placeholder="In-game rate (optional)"
              value={rate}
              onChange={(event) => setRate(event.target.value)}
            />
          </label>
        )}
        {epic && (
          <label>
            Preview refinery tier
            <select
              value={previewTier}
              onChange={(event) => {
                setPreviewTier(event.target.value);
                setCost("");
              }}
            >
              <option value="">Ship tier (T{tier})</option>
              {Array.from({ length: 18 }, (_, i) => (
                <option key={i + 1} value={i + 1}>
                  T{i + 1}
                </option>
              ))}
            </select>
          </label>
        )}
      </div>
      <p>
        {drops.has(resource)
          ? "Use the hostile loot exchange for this resource."
          : `Mine this resource to produce ${resource.replace("Raw", "Refined")}.`}{" "}
        Enter the current price. Counts assume a fixed price and exclude
        cooldowns and purchase limits.
      </p>
      <output>
        {balance
          ? balance.shortfall > 0
            ? `Need ${balance.shortfall.toLocaleString()} more for one exchange.`
            : `Enough for ${balance.exchanges.toLocaleString()} ${balance.exchanges === 1 ? "exchange" : "exchanges"} with ${balance.remainder.toLocaleString()} left.`
          : cost && "Use whole amounts and a positive cost."}
        {balance &&
          balance.shortfall > 0 &&
          drops.has(resource) &&
          (sortie
            ? ` About ${attempts.toLocaleString()} ${attempts === 1 ? "sortie" : "sorties"} at L${sortie.level} based on the best saved mean of ${sortie.mean.toLocaleString()} per ${sortie.kills}-kill attempt.`
            : " Run Farming loot with the selected ship for a sortie estimate. Use Automated Defenses on the Squall.")}
        {minutes != null &&
          minutes > 0 &&
          ` About ${minutes.toLocaleString()} min of uninterrupted mining at your entered rate.`}
        {payout != null && (
          <strong>
            {" "}
            T{offerTier} gives {payout} Refined Epic Transogen per exchange
            {balance && balance.exchanges > 0
              ? ` · ${(balance.exchanges * payout).toLocaleString()} total`
              : ""}
            .
          </strong>
        )}
      </output>
      {box && (
        <p>
          <strong>Separate T{offerTier} Strongbox</strong> · {box.uncommon}{" "}
          Refined Uncommon, {box.rare} Refined Rare, {box.squallDust} Squall
          Dust and {box.forgeDust} Forge Dust. Squall Parts by offer grade ·{" "}
          {box.parts
            .map(({ grade, count }) => `G${grade} ${count.toLocaleString()}`)
            .join(" · ")}
          . Check current offers against the{" "}
          <a href={REFINERY_SOURCE} target="_blank" rel="noreferrer">
            published rewards
          </a>
          . Previewing a tier leaves your combat ship unchanged.
        </p>
      )}
      {!epic && (
        <div className="refinery-fields">
          <label>
            Squall blueprints owned
            <input
              type="number"
              min="0"
              value={prints}
              onChange={(event) => setPrints(event.target.value)}
            />
          </label>
          <p>
            Shipyard 30 requires {SQUALL_BLUEPRINTS} blueprints. Claim 2 per day
            with Refined Uncommon Transogen.{" "}
            {days != null && (
              <strong>
                {days} claim {days === 1 ? "day" : "days"} remaining.
              </strong>
            )}
          </p>
        </div>
      )}
    </details>
  );
}
