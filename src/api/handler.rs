use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::app::App;
use super::errors::ApiError;
use super::types::{
    AccountFunding, FundingView, LimitQuery, PnlQuery, TradesQuery, TradesView, WalletView,
};
use crate::core::{
    FillPnl, MAX_RECENT_TRADES, WalletPnl, merge_trades, normalize_address, trading_accounts,
    wallet_pnl,
};
use crate::data::lighter::{Leaderboard, LeaderboardQuery, Resolution};
use crate::tracker::{Coverage, Error, TrackedAccount, Wallet};

pub(super) async fn health() -> &'static str {
    "ok"
}

pub(super) async fn leaderboard(
    State(app): State<App>,
    query: Result<Query<LeaderboardQuery>, QueryRejection>,
) -> Result<Json<Leaderboard>, ApiError> {
    let Query(query) = query?;
    Ok(Json(app.leaderboard(query).await?))
}

/// One REST snapshot. No tracker slot, streamed history or background work.
pub(super) async fn preview(
    State(app): State<App>,
    Path(address): Path<String>,
) -> Result<Json<WalletView>, ApiError> {
    let address = normalize_address(&address).ok_or(Error::InvalidAddress)?;
    // shortcut: unpaced Lighter requests on the tracker's IP quota, pace them if the API leaves loopback
    let accounts = trading_accounts(&app.client, &address)
        .await?
        .into_iter()
        .map(|a| TrackedAccount::new(address.clone(), a))
        .collect();
    Ok(Json(
        Wallet {
            address,
            accounts,
            resolved: true,
            error: None,
            omitted: vec![],
        }
        .into(),
    ))
}

pub(super) async fn list(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({ "wallets": app.tracker.list().await? })))
}

pub(super) async fn subscribe(
    State(app): State<App>,
    Path(address): Path<String>,
) -> Result<StatusCode, ApiError> {
    Ok(if app.tracker.subscribe(&address).await? {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    })
}

pub(super) async fn unsubscribe(
    State(app): State<App>,
    Path(address): Path<String>,
) -> Result<StatusCode, ApiError> {
    if app.tracker.unsubscribe(&address).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Error::NotSubscribed.into())
    }
}

pub(super) async fn wallet(
    State(app): State<App>,
    Path(address): Path<String>,
) -> Result<Json<WalletView>, ApiError> {
    Ok(Json(app.tracker.snapshot(&address).await?.into()))
}

pub(super) async fn trades(
    State(app): State<App>,
    Path(address): Path<String>,
    query: Result<Query<TradesQuery>, QueryRejection>,
) -> Result<Json<TradesView>, ApiError> {
    let Query(query) = query?;
    let wallet = app.tracker.snapshot(&address).await?;
    let accounts = wallet.accounts.iter();
    let fills = accounts.map(|a| (a.account.account_index, a.trades.entries.values()));
    let limit = query
        .limit
        .map_or(MAX_RECENT_TRADES, |limit| limit.min(MAX_RECENT_TRADES));
    let mut trades = merge_trades(fills, query.before, limit + 1);
    let has_older = trades.len() > limit;
    trades.truncate(limit);
    Ok(Json(TradesView {
        realized_pnl: FillPnl::of(&trades),
        trades,
        has_older,
        continuous: continuous(&wallet, |a| a.trades.coverage),
    }))
}

pub(super) async fn funding(
    State(app): State<App>,
    Path(address): Path<String>,
    query: Result<Query<LimitQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query?;
    let wallet = app.tracker.snapshot(&address).await?;
    let mut payments: Vec<_> = wallet
        .accounts
        .iter()
        .flat_map(|a| {
            let account_index = a.account.account_index;
            let held = a.funding.entries.values();
            held.map(move |payment| AccountFunding {
                account_index,
                payment,
            })
        })
        .collect();
    payments.sort_by_key(|p| Reverse((p.payment.timestamp, p.payment.funding_id)));
    payments.truncate(
        query
            .limit
            .unwrap_or(MAX_RECENT_TRADES)
            .min(MAX_RECENT_TRADES),
    );
    let continuous = continuous(&wallet, |a| a.funding.coverage);
    Ok(Json(FundingView {
        payments,
        continuous,
    })
    .into_response())
}

/// Every account of the wallet is tracked and its history has no known hole.
fn continuous(wallet: &Wallet, coverage: impl Fn(&TrackedAccount) -> Coverage) -> bool {
    let accounts = &wallet.accounts;
    wallet.resolved
        && wallet.omitted.is_empty()
        && accounts.iter().all(|a| coverage(a) == Coverage::Continuous)
}

// shortcut: costs one unpaced Lighter request per account from the tracker's 60/min quota.
// Each visible chart costs about one such request a minute, so about 30 use up what the
// tracker leaves. Pace it before that.
pub(super) async fn pnl(
    State(app): State<App>,
    Path(address): Path<String>,
    query: Result<Query<PnlQuery>, QueryRejection>,
) -> Result<Json<WalletPnl>, ApiError> {
    let Query(query) = query?;
    let wallet = app.tracker.snapshot(&address).await?;
    if !wallet.resolved {
        return Err(ApiError::Unresolved);
    }
    let tracked = wallet.accounts.iter().map(|a| a.account.account_index);
    let accounts: Vec<i64> = tracked.chain(wallet.omitted).collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let end = query
        .end
        .unwrap_or_else(|| now.map_or(0, |d| d.as_secs() as i64));
    let resolution = query.resolution.unwrap_or(Resolution::Day);
    let pnl = wallet_pnl(&app.client, &accounts, resolution, query.start, end).await?;
    Ok(Json(pnl))
}
