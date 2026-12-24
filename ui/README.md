# Wallet dashboard

Next.js client for the tracker API. Needs Node 22.18 or newer and the Rust API on
`127.0.0.1:8080` (`make run` in the repository root).

```sh
npm ci
npm run dev                      # development
npm run build && npm run start   # production
npm run typecheck && npm test
```

Open http://127.0.0.1:3100. Both servers listen on loopback only, since neither has
authentication.

The browser only talks to `/api/*`, which Next proxies to the tracker, WebSockets included.
Set `TRACKER_URL` for another address. `next build` bakes it in, so set it for the build too.

- `hooks/` owns the connection: watchlist, live wallet and PnL.
- `lib/` holds the pure logic: exact decimals, stream frames, PnL series. `test/` covers it.
- `components/` renders it, with all styles in `app/globals.css`.
