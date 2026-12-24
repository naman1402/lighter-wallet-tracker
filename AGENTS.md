# Lighter wallet tracker

Read-only Rust backend for Lighter Core mainnet. Track spot and perpetual
trading for a public Ethereum address, including its main account and linked
subaccounts. Never sign transactions, submit orders or request private keys.

## Working in the repo

- Use Rust 2024. Run `make build` to format and build, then `make test`.
- Check `cargo fmt --check` and `cargo clippy --all-targets --all-features --locked -- -D warnings`.
- Before writing or reviewing Rust, read `.agents/skills/rust-best-practices`
  and `.agents/skills/rust-async-patterns` and apply them. They are local and
  uncommitted, so carry on without them where they are absent.
- `README.md` is the short user guide. `ARCHITECTURE.md` explains the backend
  in Mermaid diagrams. Update them when routes, limits, timers or make targets
  change. Screenshots and the demo GIF live in `assets/`.
- A backend on 8080 and a dashboard on 3100 may already be running. Stop only
  processes you started, by PID, never with `pkill`. Restarting the backend
  clears the watchlist, and `make ui-build` replaces the files that a running
  `make ui-run` serves.
- Register integration tests in the singular `test/` directory with explicit
  `[[test]]` entries in Cargo.toml. Keep CI tests offline. Test one scenario
  per function with a few assertions, and group tests in `mod` blocks.
- Run `make e2e` for the live check in `test/e2e/`. It subscribes the eight
  busiest mainnet wallets on its own port and logs their fills and funding
  for a minute. It needs every wallet live and streamed fills from two of them
  in `/trades`, so it can fail when Lighter is down, reconnecting or quiet.
  Stop any other backend first: they share the IP quota.
- The library denies `missing_docs`. Document every public item.
- Only the main agent commits, after review. Use one-line commit messages
  without co-author trailers. Keep local skills in `.agents/` uncommitted.

## Layout and decisions

- `src/lib.rs` exposes the backend modules. `src/main.rs` starts the tracker
  and the API on mainnet. Its settings are constants; the bind address is the
  optional first argument. No environment variables.
- `api/` is a thin axum layer with no business logic and no state beyond the ranking cache:
  `app` (shared state, serve), `route`, `handler`, `ws`, `errors`, `types`.
  It has no authentication. Tracked wallet, trade and funding
  answers come from tracker memory. PnL costs one unpaced Lighter request
  per account. The WebSocket sends a snapshot again after a resync or lag.
  Keep its tests few: one per route family, over real sockets.
- `data/lighter/` owns REST and WebSocket transport, cursors, keepalives,
  payloads and upstream errors. Keep `data/mod.rs` exports only.
- `core/` exposes stateless `portfolio`, `recent_trades` and `wallet_pnl`
  queries. Reuse Lighter records and exact decimals. Normalize addresses
  before lookup. Keep positions and both sides of internal fills attributable
  to their accounts. Spot quantities have no USD price in the account response.
  REST collateral is cross collateral. Use the stream's `cross_stats` for it
  because top-level streamed collateral also includes isolated margin.
- Compute period PnL from changes in cumulative perp and spot trading PnL.
  Sum interval volumes after the baseline. Check `WalletPnl.complete` before
  quoting a result. A past period is complete only if it ends on a bucket
  boundary. Exclude transfers, staking, pools and binary options.
- Show realized fill PnL for the returned trade rows only. Use the account's
  side, count unknown amounts as pending, and show funding separately.
  Never present the page subtotal or the trading PnL curve as lifetime
  realized PnL.

## Live tracking

- Start one `Tracker` with the Lighter client and mainnet WebSocket URL.
  One Tokio task owns the in-memory maps and shares a connection across
  wallets. `subscribe` registers immediately. Check `resolved`, `omitted`
  and each account's stream flags before assuming the snapshot is current.
- `watch` returns a snapshot and a receiver together. Watch again on
  `Update::Resync` or receiver lag. Dropping a viewer keeps tracking active.
  Explicit unsubscribe discards that wallet. Shutdown or restart clears all.
- Stream snapshots trigger REST backfill. Keep the latest 500 fills and
  500 funding payments per account, keyed by upstream ID. An empty REST
  page cannot prove that a disconnect gap was filled. Streamed fills carry
  no realized PnL. The REST copy replaces them at the next backfill.
- Pace REST and subscription changes under the public limits. Track up to
  200 accounts. Tokio timers schedule account discovery and reconciliation
  after five minutes, with queued work taking priority. One wallet starts
  per 10 seconds, so a round over 200 wallets takes over half an hour. Direct core calls
  share the IP quota and have no global rate limiter. For tracked wallets,
  prefer merging the fills in memory to fetching the same history again.

## Wallet dashboard

- Run `make run` for the Rust API on 127.0.0.1:8080. From a second terminal,
  use `make ui-dev` for development or `make ui-build && make ui-run` for a
  production build. Open http://127.0.0.1:3100. Build and dev install the
  packages in `ui/package-lock.json` when needed. Use Node 22.18+ and
  run `make ui-test` for type checking and offline UI tests.
- Keep the unauthenticated dashboard local. The watchlist belongs to the
  Rust process. Only an explicit removal should unsubscribe a wallet.
- A WebSocket snapshot replaces the wallet view. Refresh recent trades and
  funding on each snapshot, and avoid fetching PnL on every stream event.
- Between PnL loads, streamed changes in portfolio value and live fill volume
  move the chart's last point and the figures. Label them as estimated, since
  transfers move portfolio value too. Lighter streams that value with account
  events such as fills, not with prices, so a wallet that only holds positions
  shows old equity and unrealized PnL. An account gets no estimate until the
  next load if its value was over five seconds old at the load, if it filled a
  spot order since, or if the stream had a gap since. The chart loads again
  every minute times its account count, in a visible tab only. Above ten
  accounts it loads on demand only and shows no estimate.
- Share streams for the first 16 tracked wallets plus the open wallet. Only live
  account changes signal activity. Snapshots and REST history stay quiet.
- Older fills page through `/trades?before=` from memory only. A refresh reads
  every page on show again, so older rows gain realized PnL and gap repairs too.
- GET /leaderboard serves ten Lighter wallets by PnL or volume over 24h,
  7d or 30d. Cache each ranking for five minutes and show Lighter's update time.
- Opening an untracked address uses GET /wallets/{address}/preview for one
  portfolio snapshot. Only Track starts a subscription. Keep previewing and
  loading the leaderboard free of changes to the shared watchlist.

## Deployment

- Railway runs two services from this repository: `backend` from `Dockerfile`
  and `ui` from `ui/Dockerfile`, both built from the repository root. Only
  `ui` has a public domain. It reaches the backend on Railway's private
  network through `TRACKER_URL`, which `next build` bakes in.
- The deployed app has no authentication, and each deploy clears the watchlist.
- `.github/workflows/ci.yml` runs the Rust checks and `make ui-test` on pull
  requests and on `main`. Keep it offline: `make e2e` stays a manual check.
