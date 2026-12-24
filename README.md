# Lighter wallet tracker

A wallet dashboard for [Lighter](https://lighter.xyz), in the spirit of hyperdash for
Hyperliquid. Paste a public Ethereum address and see what that wallet is doing on Lighter
mainnet, across its main account and subaccounts:

- open perp positions, spot balances, equity and exposure
- recent fills with realized PnL, and funding payments
- trading PnL over time, from 24 hours to all time, reloaded every minute per account,
  with a live estimate in between for wallets that are actively trading
- live updates while a wallet is tracked
- a live fill feed and notifications for the first 16 tracked wallets plus the open wallet
- a leaderboard of the top wallets by PnL or volume, to pick wallets from

It is read-only. It uses public Lighter data and never asks for keys or signs anything.

Live demo: https://lighter-tracker-ui.up.railway.app (shared and without login, so the
watchlist is whatever visitors made it, and it resets on every deploy).

![Home page with the leaderboard](assets/leaderboard.png)

![A tracked wallet](assets/wallet.png)

Tracked wallets signal their trades as they happen: a live feed on the home page, popups in
the corner, and new fills highlighted on the wallet page.

![Live activity feed and fill popups on the home page](assets/live-feed.png)

![New fills highlighted on a wallet page](assets/live-fills.png)

![Demo: picking a wallet from the leaderboard, tracking it, the PnL chart and the grouped fills](assets/demo.gif)

## Run it

You need Rust, Node 22.18 or newer, and two terminals.

```sh
make run                       # terminal 1: backend on 127.0.0.1:8080
make ui-build && make ui-run   # terminal 2: dashboard on 127.0.0.1:3100
```

Open http://127.0.0.1:3100. Tracked wallets live in the backend's memory, so restarting it
clears the watchlist. There is no login: keep both servers on your own machine.

## Make commands

| Command | What it does |
|---|---|
| `make build` | Formats and builds the backend |
| `make run` | Starts the backend |
| `make test` | Runs the offline backend tests |
| `make e2e` | Tracks the eight busiest mainnet wallets for a minute and prints their live fills |
| `make ui-dev` | Starts the dashboard in development mode |
| `make ui-build` | Builds the dashboard for production |
| `make ui-run` | Serves the production build |
| `make ui-test` | Type-checks the dashboard and runs its tests |

## How it works

The Rust backend reads Lighter's REST and WebSocket APIs, keeps tracked wallets in memory and
serves them to the Next.js dashboard. [ARCHITECTURE.md](ARCHITECTURE.md) explains the backend
in diagrams.
