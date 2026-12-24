//! HTTP and WebSocket API over the tracker. Rankings and previews work without a subscription.
//!
//! | Route | Answer |
//! |---|---|
//! | `GET /health` | `ok` |
//! | `GET /leaderboard?sort_by=pnl&time_window=24h` | top ten by pnl or volume over 24h, 7d or 30d |
//! | `GET /wallets/{address}/preview` | one portfolio snapshot without starting tracking |
//! | `GET /wallets` | tracked addresses |
//! | `PUT /wallets/{address}` | starts tracking: 201, or 200 if already tracked |
//! | `DELETE /wallets/{address}` | stops tracking: 204 |
//! | `GET /wallets/{address}` | accounts, open positions, balances and totals |
//! | `GET /wallets/{address}/trades?limit=&before=` | newest fills across accounts, 100 at most |
//! | `GET /wallets/{address}/funding?limit=` | newest funding payments across accounts, 100 at most |
//! | `GET /wallets/{address}/pnl?start=&end=&resolution=` | trading PnL; `resolution` is `1h` or `1d` |
//! | `GET /wallets/{address}/ws` | a `snapshot` frame, then `account` and `stats` frames |
//!
//! A `snapshot` frame is the wallet answer and carries no fills or funding. It comes first and
//! again after every resync, when some may have been missed: fetch `/trades` and `/funding`
//! after each one and merge by ID and account.
//!
//! Each `/trades` row has its account side's `realized_pnl` or null when unknown.
//! The response's `realized_pnl.confirmed` sums only known rows in this page.
//! `realized_pnl.pending` counts unknown rows independently of history continuity.
//! Funding has its own timeline. Neither period nor lifetime PnL follows from a page.
//!
//! While `/trades` answers `has_older`, pass its last row as `before=trade_id:account_index:side`
//! for the next page. Pages come from memory, which holds the latest 500 fills per account.
//!
//! Handler errors are `{"error": "..."}`. Decimals and order IDs are strings. There is no
//! authentication.

mod app;
mod errors;
mod handler;
mod route;
mod types;
mod ws;

pub use app::{App, serve};
