"use client";

import { memo, useState } from "react";
import { usePnl } from "../hooks/use-pnl.ts";
import { sum } from "../lib/decimal.ts";
import { clock, compactUsd, utcDate } from "../lib/format.ts";
import { pnlChange, pnlSeries, RANGES, type Range } from "../lib/pnl.ts";
import { PnlChart } from "./pnl-chart.tsx";
import { Signed } from "./ui.tsx";

/** Above this many requests a range only loads on demand. Lighter allows 60 a minute. */
const MAX_AUTOMATIC_REQUESTS = 10;

export type Metric = "total" | "perp" | "spot";

export const PnlPanel = memo(function PnlPanel({ address, account, requests, scope }: { scope: string; address: string; account: number | null; requests: number }) {
  const [range, setRange] = useState<Range>("30D");
  const [metric, setMetric] = useState<Metric>("total");
  const [approved, setApproved] = useState<Range | null>(null);
  const enabled = requests <= MAX_AUTOMATIC_REQUESTS || approved === range;
  const { shown, loading, cooling, refresh, error } = usePnl(address, scope, range, enabled);

  // While another range loads, the previous one stays on screen, dimmed.
  const current = shown?.range === range;
  const drawn = enabled && shown && (current || (loading && !error)) ? shown : null;
  const change = drawn && pnlChange(drawn.pnl, account);
  const series = drawn ? pnlSeries(drawn.pnl, account) : [];
  const values = change && { total: sum([change.perp, change.spot]), perp: change.perp, spot: change.spot };
  const start = series[0]?.timestamp;
  const days = drawn && RANGES[drawn.range].days;

  return (
    <section className="pnl" aria-busy={enabled && loading}>
      <div className="toolbar">
        <h2 title="Change in cumulative trading PnL. Excludes transfers, staking, pools and binary options.">Trading PnL</h2>
        <div className="tabs">
          {(Object.keys(RANGES) as Range[]).map((name) => (
            <button key={name} aria-pressed={range === name} onClick={() => setRange(name)}>{name}</button>
          ))}
        </div>
      </div>
      <div className="figures" data-dim={!current}>
        {(["total", "perp", "spot"] as const).map((name) => (
          <button key={name} aria-pressed={metric === name} onClick={() => setMetric(name)}>
            <span>{name}</span>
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
            As of {clock(drawn.at)}{" "}
            <button className="link" disabled={loading || cooling} title={cooling ? "Available a minute after the last load" : undefined} onClick={refresh}>
              Refresh
            </button>
          </span>
        </p>
      )}
    </section>
  );
});
