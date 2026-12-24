"use client";

import { createContext, useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { useWatchlist } from "./use-watchlist.tsx";
import { addActivity, changedPositions, liveFills, type Activity, type Entry } from "../lib/activity.ts";
import { ApiError, messageOf, request } from "../lib/api.ts";
import type { Fill, Frame, Wallet } from "../lib/types.ts";
import { applyFrame } from "../lib/wallet.ts";
import { Notifications } from "../components/notifications.tsx";

export const WATCH_LIMIT = 16;
/** Busy accounts send dozens of frames a second. */
const FLUSH_MS = 100;
const MAX_RETRY_MS = 15_000;

export type Link = "connecting" | "live" | "reconnecting" | "untracked";
type State = { link: Link; wallet: Wallet | null; error: string | null; updatedAt: number | null };
export const INITIAL: State = { link: "connecting", wallet: null, error: null, updatedAt: null };

type Viewer = {
  address: string;
  receive: (state: State, changes: { fills: Fill[]; positions: string[]; snapshot: boolean; funding: boolean }) => void;
};

const View = createContext<(viewer: Viewer | null) => void>(() => {});
export const useViewer = () => useContext(View);
/** `live` counts the watched wallets whose stream is connected. */
const Feed = createContext<{ entries: Entry[]; live: number }>({ entries: [], live: 0 });
export const useFeed = () => useContext(Feed);

export function LiveProvider({ children }: { children: React.ReactNode }) {
  const { wallets, error } = useWatchlist();
  const [viewer, setViewer] = useState<Viewer | null>(null);
  const [{ feed, popups }, setActivity] = useState<Activity>({ feed: [], popups: [] });
  const [links, setLinks] = useState(new Map<string, Link>());
  const watched = wallets?.slice(0, WATCH_LIMIT) ?? [];
  const addresses = new Set(watched);
  if (viewer && (wallets || error)) addresses.add(viewer.address);

  useEffect(() => {
    if (!wallets) return;
    const tracked = (entry: Entry) => wallets.includes(entry.address);
    setActivity(({ feed, popups }) => ({ feed: feed.filter(tracked), popups: popups.filter(tracked) }));
  }, [wallets]);

  const publish = (address: string, fills: Fill[]) => setActivity((held) => addActivity(held, address, fills));
  const report = (address: string, link: Link) => setLinks((held) => new Map(held).set(address, link));
  const dismiss = (address: string) => setActivity((held) => ({
    ...held, popups: held.popups.filter((p) => p.address !== address),
  }));

  return (
    <View value={setViewer}>
      {[...addresses].map((address) => (
        <Stream
          key={address}
          address={address}
          wallets={wallets}
          viewer={viewer?.address === address ? viewer : null}
          publish={publish}
          report={report}
        />
      ))}
      <Feed value={{ entries: feed, live: watched.filter((a) => links.get(a) === "live").length }}>{children}</Feed>
      <Notifications popups={popups} dismiss={dismiss} />
    </View>
  );
}

// Keep the latest wallet off React's render path. Only its open page needs the price ticks.
function Stream({ address, wallets, viewer, publish, report }: {
  address: string;
  wallets: string[] | null;
  viewer: Viewer | null;
  publish: (address: string, fills: Fill[]) => void;
  report: (address: string, link: Link) => void;
}) {
  const current = useRef(INITIAL);
  const seen = useRef(new Set<string>());
  const [attempt, setAttempt] = useState(0);
  // Tracking refreshes the watchlist, whether from this page, the sidebar or another tab.
  useEffect(() => {
    if (current.current.link === "untracked" && wallets?.includes(address)) setAttempt((n) => n + 1);
  }, [wallets, address]);
  useEffect(() => {
    const state = current.current;
    viewer?.receive(state, { fills: [], positions: [], snapshot: state.link === "live", funding: false });
  }, [viewer]);

  const update = useEffectEvent((state: State, frames: Frame[] = []) => {
    let wallet = state.wallet;
    let snapshot = false;
    let funding = false;
    const positions: string[] = [];
    for (const frame of frames) {
      if (frame.type === "snapshot") {
        snapshot = true;
        positions.length = 0;
      } else if (frame.type === "account" && viewer) {
        positions.push(...changedPositions(wallet, frame));
        funding ||= Object.keys(frame.data.funding_histories).length > 0;
      }
      wallet = applyFrame(wallet, frame);
    }
    if (state.link !== current.current.link) report(address, state.link);
    current.current = { ...state, wallet };
    const fills = liveFills(frames, seen.current);
    if (fills.length) publish(address, fills);
    viewer?.receive(current.current, { fills, positions, snapshot, funding });
  });

  useEffect(() => {
    const path = `/wallets/${address}`;
    const abort = new AbortController();
    const { signal } = abort;
    let socket: WebSocket | undefined;
    let frames: Frame[] = [];
    let flushTimer: ReturnType<typeof setTimeout> | undefined;
    let retryTimer: ReturnType<typeof setTimeout> | undefined;
    let failures = 0;

    const flush = () => {
      flushTimer = undefined;
      failures = 0;
      update({ ...current.current, link: "live", error: null, updatedAt: Date.now() }, frames);
      frames = [];
    };

    const retry = (error: string) => {
      update({ ...current.current, link: "reconnecting", error });
      retryTimer = setTimeout(connect, Math.min(1_000 * 2 ** failures++, MAX_RETRY_MS));
    };

    // The request tells an untracked wallet from an outage. A refused WebSocket hides its status.
    const connect = async () => {
      try {
        const wallet = await request<Wallet>(path, { signal });
        if (signal.aborted) return;
        const held = current.current;
        update({ ...held, wallet, link: held.link === "untracked" ? "connecting" : held.link, updatedAt: Date.now() });
      } catch (cause) {
        if (signal.aborted) return;
        if (cause instanceof ApiError && cause.status === 404) {
          return update({ ...current.current, link: "untracked", error: null });
        }
        return retry(messageOf(cause));
      }
      socket = new WebSocket(`/api${path}/ws`);
      socket.onmessage = ({ data }) => {
        if (signal.aborted) return;
        frames.push(JSON.parse(data));
        flushTimer ??= setTimeout(flush, FLUSH_MS);
      };
      socket.onclose = () => {
        if (signal.aborted) return;
        clearTimeout(flushTimer);
        if (frames.length) flush();
        retry("The live connection closed.");
      };
    };
    void connect();

    return () => {
      abort.abort();
      clearTimeout(flushTimer);
      clearTimeout(retryTimer);
      socket?.close();
    };
  }, [address, attempt]);

  return null;
}
