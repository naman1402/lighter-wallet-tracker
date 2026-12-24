# Backend architecture

The backend is one Rust process with four modules. Data flows left to right.

```mermaid
flowchart LR
    subgraph Lighter mainnet
        REST[REST API]
        WS[WebSocket stream]
    end
    subgraph Rust backend
        DATA["data/lighter<br/>transport and payloads"]
        TRACKER["tracker<br/>in-memory state, one task"]
        CORE["core<br/>stateless calculations"]
        API["api<br/>axum HTTP and WebSocket"]
    end
    UI[Next.js dashboard]

    REST --> DATA
    WS --> DATA
    DATA --> TRACKER
    DATA --> CORE
    TRACKER --> API
    CORE --> API
    API <--> UI
```

| Module | Owns | Never does |
|---|---|---|
| `data/lighter` | HTTP client, WebSocket connection, payload types, upstream errors | keep state |
| `core` | portfolio totals, fill merging, period PnL | keep state |
| `tracker` | every tracked wallet, in memory | talk HTTP to clients |
| `api` | routes, JSON shapes, error codes, ranking cache | business logic |

## 1. `data/lighter`: what we take from Lighter

```mermaid
flowchart TB
    subgraph REST["REST, on request"]
        A["account?by=l1_address<br/>accounts of a wallet, positions, balances"]
        T["trades<br/>fills, 100 per page, with realized PnL"]
        F["positionFunding<br/>funding payments, 100 per page"]
        P["pnl<br/>cumulative trading PnL and volume, 1h or 1d buckets"]
        L["pnlLeaderboard<br/>top ten wallets by PnL or volume"]
    end
    subgraph WSS["WebSocket, pushed"]
        AA["account_all/{id}<br/>positions, assets, new fills, new funding"]
        US["user_stats/{id}<br/>equity, collateral, available balance, margin usage"]
    end
    A --> Client
    T --> Client
    F --> Client
    P --> Client
    L --> Client
    AA --> Connection
    US --> Connection
```

| Source | Used for | Called by |
|---|---|---|
| `account` | finding a wallet's accounts, first portfolio | tracker, preview |
| `trades`, `positionFunding` | history backfill, and the realized PnL that streamed fills lack | tracker |
| `pnl` | PnL chart | `core::wallet_pnl` |
| `pnlLeaderboard` | home page rankings | api |
| `account_all`, `user_stats` | live updates | tracker |

One WebSocket connection is shared by all wallets. A background task keeps it healthy.

```mermaid
flowchart LR
    S[socket] -->|frame| P{parse}
    P -->|"subscribed = snapshot<br/>update = delta"| E[Event to tracker]
    P -->|ping| Pong[send pong]
    Timer["every 30 s"] -->|ping| S
    Stale["no frame for 90 s"] --> D[Disconnected event]
    Full["tracker 4096 events behind"] --> D
```

## 2. `tracker`: the in-memory store

One Tokio task owns all state, so there are no locks. Everything else talks to it through
channels.

```mermaid
flowchart TB
    H["Tracker handle<br/>subscribe, unsubscribe, list, snapshot, watch"] -->|"mpsc commands"| M
    subgraph M["Manager task"]
        W["wallets: HashMap address -> Subscription<br/>resolved, error, omitted, due, broadcast sender"]
        AC["accounts: HashMap account id -> TrackedAccount<br/>account, stats, live flags,<br/>trades: History, funding: History"]
        Q["Rest: job queue, one request every 2 s"]
        ST["Stream: shared connection,<br/>one subscription change every 0.7 s"]
    end
    Q <-->|"account, trades, positionFunding"| LR[Lighter REST]
    ST <-->|"account_all, user_stats"| LW[Lighter WebSocket]
    M -->|"broadcast Update per wallet"| V["watchers: API WebSockets"]
```

Limits: 200 streamed accounts, 500 fills and 500 funding payments per account. Nothing is
written to disk, so a restart clears everything.

### The event loop

The task waits on four things at once and handles whichever is ready.

```mermaid
flowchart TB
    L{{"select!"}}
    L -->|command| C["subscribe: add wallet, queue discovery<br/>unsubscribe: drop wallet and its accounts<br/>watch: snapshot plus receiver"]
    L -->|stream event| E["apply to the account<br/>snapshot: start backfill, publish Resync<br/>delta: publish Account or Stats"]
    L -->|REST reply| R["accounts: add new ones, subscribe them<br/>history page: merge, queue next page"]
    L -->|"timer, every 10 s"| T["housekeeping"]
    C --> L
    E --> L
    R --> L
    T --> L
```

### Tracking one wallet

```mermaid
sequenceDiagram
    participant API
    participant M as Manager
    participant R as Lighter REST
    participant S as Lighter WebSocket

    API->>M: subscribe(address)
    M-->>API: registered, not yet resolved
    M->>R: account?by=l1_address
    R-->>M: accounts of the wallet
    loop each account
        M->>S: subscribe account_all and user_stats
        S-->>M: snapshots (account is live)
        M->>R: trades, first page
        M->>R: positionFunding, first page
        R-->>M: history pages, merged by ID
    end
    loop while tracked
        S-->>M: delta: position change, new fill, new stats
        M-->>API: Update to every watcher
    end
```

### Timers and polling

There is no cron. Two pacers and one housekeeping timer do all scheduled work.

```mermaid
flowchart LR
    subgraph Pacers
        P1["REST queue<br/>1 request per 2 s<br/>half of Lighter's 60 per minute"]
        P2["Stream changes<br/>1 per 0.7 s<br/>under 200 messages per minute"]
    end
    subgraph HK["Housekeeping, every 10 s"]
        K1["Acknowledgements<br/>account not live 30 s after subscribing:<br/>subscribe again, or replace the connection"]
        K2["Reconciliation<br/>wallet due after 5 minutes:<br/>fetch its account list again"]
    end
    K2 --> P1
    K1 --> P2
```

Reconciliation is the poller. It finds new subaccounts, retries failed lookups, and triggers
a fresh backfill for live accounts. Queued history work goes first, and one routine refresh
starts per tick.

When Lighter fails, the REST queue backs off for every request. When the stream drops, the
tracker reconnects with backoff, marks every account not live, and subscribes again.

### History and gaps

Each account's fills and funding sit in a `History`: a map keyed by Lighter's ID, filled
from both the stream and REST. Its `coverage` says how far to trust it.

```mermaid
stateDiagram-v2
    [*] --> Syncing: account added
    Syncing --> Continuous: REST pages reach what we already hold
    Continuous --> Syncing: stream interrupted, or new backfill
    Syncing --> Gap: REST ended before reaching the last known entry
    Gap --> Syncing: next reconciliation retries
```

Streamed fills arrive first, without realized PnL. The REST copy of the same fill replaces
them at the next backfill.

### How `core` fits in

`core` has no state. The API calls it with what the tracker holds.

```mermaid
flowchart LR
    T["tracker snapshot"] --> P["Portfolio::new<br/>totals, exposure, assets"]
    T --> M["merge_trades<br/>fills across accounts, newest first, PnL per row"]
    D["data: pnl"] --> W["wallet_pnl<br/>period PnL and volume, with a complete flag"]
    P --> API
    M --> API
    W --> API
```

## 3. `api`: what the dashboard talks to

| Route | Answer | Source |
|---|---|---|
| `GET /leaderboard` | top ten by PnL or volume | Lighter, cached 5 minutes |
| `GET /wallets/{address}/preview` | one portfolio snapshot, no tracking | Lighter |
| `GET /wallets` | tracked addresses | tracker |
| `PUT /wallets/{address}` | start tracking | tracker |
| `DELETE /wallets/{address}` | stop tracking | tracker |
| `GET /wallets/{address}` | accounts, positions, balances, totals | tracker |
| `GET /wallets/{address}/trades` | fills, 100 per page, `before=` for older | tracker |
| `GET /wallets/{address}/funding` | funding payments | tracker |
| `GET /wallets/{address}/pnl` | trading PnL over a period | Lighter, per request |
| `GET /wallets/{address}/ws` | live frames | tracker |

The browser only calls `/api/*` on the dashboard, which Next.js proxies to the backend.

```mermaid
sequenceDiagram
    participant UI as Dashboard
    participant API
    participant T as Tracker

    UI->>API: GET /leaderboard
    API-->>UI: rankings
    UI->>API: PUT /wallets/{address}
    API->>T: subscribe
    UI->>API: GET /wallets/{address}/ws
    API->>T: watch
    API-->>UI: snapshot frame (the whole wallet)
    UI->>API: GET /trades, GET /funding, GET /pnl
    loop live
        T-->>API: Update
        API-->>UI: account or stats frame
        UI->>API: GET /trades when a frame carries a fill
        UI->>API: GET /pnl every n minutes for n accounts, up to ten
    end
    Note over UI,API: after a resync or lag the API sends a new snapshot,<br/>and the UI fetches /trades and /funding again
```

The WebSocket carries three frame types.

| Frame | Carries | The UI then |
|---|---|---|
| `snapshot` | the whole wallet, without fills or funding | replaces its view, refetches fills and funding |
| `account` | changed positions and assets, new fills and funding | patches the view, refetches fills if any arrived |
| `stats` | equity, collateral, margin usage for one account | patches the summary |
