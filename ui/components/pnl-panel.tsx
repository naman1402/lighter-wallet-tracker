"use client";

import { useState } from "react";
import { usePnl } from "../hooks/use-pnl.ts";
import { sign, sum } from "../lib/decimal.ts";
import { clock, compactUsd, utcDate } from "../lib/format.ts";
import { addChange, liveChange, pnlChange, pnlSeries, RANGES, type Live, type Range } from "../lib/pnl.ts";
import { PnlChart } from "./pnl-chart.tsx";
import { Signed } from "./ui.tsx";

/** Above this many requests a range only loads on demand. Lighter allows 60 a minute. */
const MAX_AUTOMATIC_REQUESTS = 10;

export type Metric = "total" | "perp" | "spot";

type Props = { scope: string; address: string; account: number | null; requests: number; tracked: boolean; live: Live };

export function PnlPanel({ address, account, requests, scope, tracked, live }: Props) {
  const [range, setRange] = useState<Range>("30D");
  const [metric, setMetric] = useState<Metric>("total");
  const [approved, setApproved] = useState<Range | null>(null);
  const automatic = requests <= MAX_AUTOMATIC_REQUESTS;
  const enabled = automatic || approved === range;
  // One Lighter request a minute on average, however many accounts the wallet has.
  const every = automatic && tracked ? requests * 60_000 : null;
  const { shown, loading, cooling, refresh, error } = usePnl(address, scope, range, enabled && tracked, every, live);

  // While another range loads, the previous one stays on screen, dimmed.
  const current = shown?.range === range;
  const drawn = enabled && shown && (current || (loading && !error)) ? shown : null;
  // The stream moves the last point between loads. Without a load to correct it there is no estimate.
  const loaded = drawn && pnlChange(drawn.pnl, account);
  const moved = loaded && every && drawn.base ? liveChange(drawn.base, drawn.at, live, account) : null;
  const estimated = !!moved && sign(moved.perp) !== 0;
  const change = loaded && moved ? addChange(loaded, moved) : loaded;
  const series = drawn ? pnlSeries(drawn.pnl, account) : [];
  const last = series.at(-1);
  if (last && moved) {
    const now = addChange(last, moved);
    series[series.length - 1] = { ...last, ...now, total: sum([now.perp, now.spot]) };
  }
  const values = change && { total: sum([change.perp, change.spot]), perp: change.perp, spot: change.spot };
  const start = series[0]?.timestamp;
  const days = drawn && RANGES[drawn.range].days;

  return (
    <section className="pnl" aria-busy={enabled && loading}>
      <div className="toolbar">
        <h2 title="Change in cumulative trading PnL, as Lighter reports it. Excludes transfers, staking, pools and binary options.">Trading PnL</h2>
        <div className="tabs">
          {(Object.keys(RANGES) as Range[]).map((name) => (
            <button key={name} aria-pressed={range === name} onClick={() => setRange(name)}>{name}</button>
          ))}
        </div>
      </div>
      <div className="figures" data-dim={!current}>
        {(["total", "perp", "spot"] as const).map((name) => (
          <button key={name} aria-pressed={metric === name} onClick={() => setMetric(name)}>
            <span>{estimated && name !== "spot" && "≈ "}{name}</span>
            <strong>{values ? <Signed value={values[name]} /> : "–"}</strong>
          </button>
        ))}
        <p>
          <span>Volume</span>
          <strong title={change?.volume}>{change ? compactUsd(change.volume) : "–"}</strong>
        </p>
      </div>
      <div className="plot" data-dim={!current}>
        {drawn && series.length > 1 ? (
          <PnlChart points={series} metric={metric} resolution={RANGES[drawn.range].resolution} />
        ) : (
          <p className="blank" role="status">
            {!enabled ? (
              <>
                This wallet has {requests} accounts, and each range costs one Lighter request per account out of 60 a minute.{" "}
                <button className="link" onClick={() => setApproved(range)}>Load {range}</button>
              </>
            ) : error ? (
              <>{error} <button className="link" onClick={refresh}>Try again</button></>
            ) : drawn ? "Lighter has no PnL history for this range" : "Loading PnL"}
          </p>
        )}
      </div>
      {drawn && (
        <p className="foot">
          <span>
            {!drawn.pnl.complete && start !== undefined && (
              days === null || start > drawn.at / 1000 - (days - 1) * 86_400
                ? `History starts ${utcDate(start * 1000)}. PnL before the first point is not counted. `
                : "Partial: Lighter left out some intervals, so PnL or volume may be missing. "
            )}
            {error && `Refresh failed: ${error}`}
          </span>
          <span>
            {estimated ? (
              <span title="Lighter's own figures are from that time. Since then perp PnL follows the live portfolio value, which a deposit or withdrawal also moves, and volume adds the streamed fills. Spot PnL is not estimated. The next load corrects it.">
                ≈ Perp and total estimated since {clock(drawn.at)}, may include transfers
              </span>
            ) : `As of ${clock(drawn.at)}`}{" "}
            <button className="link" disabled={loading || cooling} title={cooling ? "Available a minute after the last load" : undefined} onClick={refresh}>
              Refresh
            </button>
          </span>
        </p>
      )}
    </section>
  );
}
