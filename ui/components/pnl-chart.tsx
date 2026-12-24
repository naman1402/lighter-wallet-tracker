"use client";

import { useEffect, useId, useMemo, useRef, useState } from "react";
import { compactUsd, hour, signedCompactUsd, time, usd, utcDate, utcDay, utcMonth } from "../lib/format.ts";
import { type SeriesPoint, ticks } from "../lib/pnl.ts";
import type { Metric } from "./pnl-panel.tsx";
import { Signed } from "./ui.tsx";

const HEIGHT = 300;
const AXIS_WIDTH = 60;
const TOP = 12;
const PLOT_BOTTOM = 222;
const VOLUME_TOP = 238;
const VOLUME_BOTTOM = 276;

type Props = { points: SeriesPoint[]; metric: Metric; resolution: "1h" | "1d" };

/** Cumulative PnL above, volume per interval below, on one time axis. */
export function PnlChart({ points, metric, resolution }: Props) {
  const frame = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [active, setActive] = useState<number | null>(null);
  const gradient = useId();

  useEffect(() => {
    if (!frame.current) return;
    const observer = new ResizeObserver(([entry]) => entry && setWidth(entry.contentRect.width));
    observer.observe(frame.current);
    return () => observer.disconnect();
  }, []);

  const plot = useMemo(() => layout(points, metric, width), [points, metric, width]);
  const { xs, ys, zero, line, area, bars, yTicks } = plot;
  const baseline = (zero - TOP) / (PLOT_BOTTOM - TOP);
  const last = points.length - 1;
  // A shorter range can replace the points under the pointer.
  const index = active === null ? null : Math.min(active, last);
  const point = index === null ? null : points[index];
  const right = width - AXIS_WIDTH;

  const label = (t: number) => {
    if (resolution === "1h") return hour(t * 1000);
    // Only the live point is off the daily grid.
    return t % 86_400 ? `${hour(t * 1000)} (now)` : utcDate(t * 1000);
  };
  const span = points[last]!.timestamp - points[0]!.timestamp;
  const axisLabel = span <= 2 * 86_400 ? time : span <= 200 * 86_400 ? utcDay : utcMonth;
  const xCount = Math.max(2, Math.min(points.length, 7, Math.floor(right / 110)));
  const xTicks = Array.from({ length: xCount }, (_, i) => Math.round(((i + 0.5) / xCount) * last));

  const pick = (event: React.PointerEvent<SVGSVGElement>) => {
    const x = event.clientX - event.currentTarget.getBoundingClientRect().left;
    setActive(xs.reduce((best, at, i) => (Math.abs(at - x) < Math.abs(xs[best]! - x) ? i : best), 0));
  };
  const onKeyDown = (event: React.KeyboardEvent) => {
    const at = index ?? last;
    const next = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: last }[event.key];
    if (event.key === "Escape") setActive(null);
    if (next === undefined) return;
    event.preventDefault();
    setActive(Math.max(0, Math.min(last, next)));
  };
  const described = points[index ?? last]!;

  return (
    <div className="chart" ref={frame}>
      {width > 0 && (
        <svg
          width={width}
          height={HEIGHT}
          tabIndex={0}
          role="slider"
          aria-label={`Cumulative ${metric} PnL over time`}
          aria-valuemin={0}
          aria-valuemax={last}
          aria-valuenow={index ?? last}
          aria-valuetext={`${label(described.timestamp)}: PnL ${usd(described[metric])}, volume ${usd(described.volume)}`}
          onPointerMove={pick}
          onPointerDown={pick}
          onPointerLeave={() => setActive(null)}
          onBlur={() => setActive(null)}
          onKeyDown={onKeyDown}
        >
          <defs>
            <linearGradient id={gradient} gradientUnits="userSpaceOnUse" x1="0" x2="0" y1={TOP} y2={PLOT_BOTTOM}>
              <stop offset={baseline} stopColor="var(--gain)" />
              <stop offset={baseline} stopColor="var(--loss)" />
            </linearGradient>
            <linearGradient id={`${gradient}-area`} gradientUnits="userSpaceOnUse" x1="0" x2="0" y1={TOP} y2={PLOT_BOTTOM}>
              <stop stopColor="var(--gain)" stopOpacity={0.22} />
              <stop offset={baseline} stopColor="var(--gain)" stopOpacity={0.02} />
              <stop offset={baseline} stopColor="var(--loss)" stopOpacity={0.02} />
              <stop offset="1" stopColor="var(--loss)" stopOpacity={0.22} />
            </linearGradient>
          </defs>
          {yTicks.map(({ value, y }) => (
            <g key={value}>
              <line className="grid" data-zero={value === 0} x1={0} x2={right} y1={y} y2={y} />
              <text x={width} y={y + 4} textAnchor="end">{signedCompactUsd(value)}</text>
            </g>
          ))}
          <path d={area} fill={`url(#${gradient}-area)`} />
          <path d={line} className="line" stroke={`url(#${gradient})`} />
          {bars.map((bar, i) => <rect key={i} className="volume" data-active={i === index} {...bar} />)}
          <text x={width} y={VOLUME_BOTTOM} textAnchor="end">Volume</text>
          {xTicks.map((i) => (
            <text key={i} x={xs[i]} y={HEIGHT - 6} textAnchor="middle">{axisLabel(points[i]!.timestamp * 1000)}</text>
          ))}
          {index !== null && point && (
            <>
              <line className="crosshair" x1={xs[index]} x2={xs[index]} y1={TOP} y2={VOLUME_BOTTOM} />
              <circle cx={xs[index]} cy={ys[index]} r={4.5} fill={ys[index]! <= zero ? "var(--gain)" : "var(--loss)"} />
            </>
          )}
        </svg>
      )}
      {index !== null && point && (
        <div className="tooltip" style={xs[index]! > width / 2 ? { right: width - xs[index]! + 14 } : { left: xs[index]! + 14 }}>
          <p>{label(point.timestamp)}</p>
          <dl>
            {(["total", "perp", "spot"] as const).map((name) => (
              <div key={name} data-active={name === metric}><dt>{name}</dt><dd><Signed value={point[name]} /></dd></div>
            ))}
            <div><dt>volume</dt><dd>{compactUsd(point.volume)}</dd></div>
          </dl>
        </div>
      )}
    </div>
  );
}

function layout(points: SeriesPoint[], metric: Metric, width: number) {
  // Pixels do not need exact decimals.
  const values = points.map((p) => Number(p[metric]));
  const volumes = points.map((p) => Number(p.volume));
  const low = Math.min(0, ...values);
  const high = Math.max(0, ...values);
  const pad = (high - low) * 0.06 || 1;
  const start = points[0]!.timestamp;
  const span = points.at(-1)!.timestamp - start || 1;
  const right = Math.max(0, width - AXIS_WIDTH);
  const slot = right / points.length;
  // Half a bar of room on both sides.
  const x = (t: number) => slot / 2 + ((t - start) / span) * (right - slot);
  const y = (v: number) => TOP + ((high + pad - v) / (high - low + 2 * pad)) * (PLOT_BOTTOM - TOP);
  const xs = points.map((p) => x(p.timestamp));
  const ys = values.map(y);
  const line = xs.map((at, i) => `${i ? "L" : "M"}${at.toFixed(1)} ${ys[i]!.toFixed(1)}`).join("");
  const mostVolume = Math.max(...volumes) || 1;
  const barWidth = Math.max(1, Math.min(24, slot - 2));
  return {
    xs,
    ys,
    line,
    zero: y(0),
    area: `${line}L${xs.at(-1)!.toFixed(1)} ${y(0)}L${xs[0]!.toFixed(1)} ${y(0)}Z`,
    yTicks: ticks(low - pad, high + pad, 5).map((value) => ({ value, y: y(value) })),
    bars: volumes.map((volume, i) => {
      const height = (volume / mostVolume) * (VOLUME_BOTTOM - VOLUME_TOP);
      return { x: xs[i]! - barWidth / 2, y: VOLUME_BOTTOM - height, width: barWidth, height };
    }),
  };
}
