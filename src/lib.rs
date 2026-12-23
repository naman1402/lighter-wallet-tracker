//! Read-only wallet tracker for Lighter L2.
//!
//! Give it a public Ethereum address and it reports the perp and spot trading of the
//! wallet's main account and subaccounts. It never signs or sends anything.
//!
//! - [`data`] talks to Lighter over REST and WebSocket and defines its records.
//! - [`core`] answers one-off questions: holdings, recent trades and period PnL.
//! - [`tracker`] keeps subscribed wallets current in memory and streams their changes.
//! - [`api`] serves the tracked wallets over HTTP and WebSocket.

#![deny(missing_docs)]

pub mod api;
pub mod core;
pub mod data;
pub mod tracker;
