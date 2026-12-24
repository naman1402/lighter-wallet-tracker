import type { NextConfig } from "next";

// `next build` bakes this in, so set it for the build as well as for `next dev`.
const tracker = process.env.TRACKER_URL ?? "http://127.0.0.1:8080";

const config: NextConfig = {
  poweredByHeader: false,
  // Keeps `next dev` from writing its own AGENTS.md here.
  agentRules: false,
  experimental: {
    agentUpgrade: false,
    // PnL takes one upstream request per account, which passes the default 30 s on large wallets.
    proxyTimeout: 120_000,
  },
  // Same origin for the browser, WebSocket upgrades included: the tracker sends no CORS headers.
  rewrites: async () => [{ source: "/api/:path*", destination: `${tracker}/:path*` }],
};

export default config;
