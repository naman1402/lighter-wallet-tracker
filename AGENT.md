# lighter-wallet-tracker

Read-only wallet tracker for Lighter L2: positions, trades, PnL and live activity.
It must never sign or submit transactions, or ask for private keys.

## Commands

- `make build`: format, then build
- `make test`: run tests

## Layout

- `src/main.rs`: binary entry point
- `test/`: integration tests. Cargo only auto-discovers `tests/`, so each file here needs a `[[test]]` entry with `name` and `path` in `Cargo.toml`.
