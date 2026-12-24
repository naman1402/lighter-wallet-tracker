//! Subscribes Lighter's busiest wallets through the API and logs their updates for a minute.
//! Needs mainnet, so `make test` skips it. Run it with `make e2e`.

use std::collections::BTreeSet;
use std::future::pending;
use std::time::Duration;

use futures_util::{StreamExt, stream::select_all};
use lighter_wallet_tracker::api::{self, App};
use lighter_wallet_tracker::data::lighter::{Client, MAINNET_API, MAINNET_WS};
use lighter_wallet_tracker::tracker::Tracker;
use reqwest::StatusCode;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::time::{Instant, timeout_at};

const WATCH: Duration = Duration::from_secs(60);
/// More wallets than have to trade: high volume does not mean a fill every minute.
const BUSIEST: &str = "/api/v1/pnlLeaderboard?sort_by=volume&time_window=24h&sort_dir=desc&limit=8";

#[tokio::test]
#[ignore = "needs Lighter mainnet, run `make e2e`"]
async fn streamed_fills_of_several_wallets_land_in_their_history() {
    let client = Client::new(MAINNET_API).unwrap();
    let tracker = Tracker::start(client.clone(), MAINNET_WS);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap();
    tokio::spawn(api::serve(listener, App::new(client, tracker), pending()));

    let ranking = get(&format!("{MAINNET_API}{BUSIEST}")).await;
    let mut sockets = Vec::new();
    for entry in ranking["entries"].as_array().unwrap() {
        let wallet = entry["l1_address"].as_str().unwrap().to_lowercase();
        let url = format!("{host}/wallets/{wallet}");
        let put = reqwest::Client::new().put(format!("http://{url}"));
        let put = put.timeout(Duration::from_secs(30));
        assert_eq!(put.send().await.unwrap().status(), StatusCode::CREATED);
        let ws = tokio_tungstenite::connect_async(format!("ws://{url}/ws")).await;
        println!("[{}] subscribed {wallet}", &wallet[..8]);
        sockets.push(ws.unwrap().0.map(move |frame| (wallet.clone(), frame)));
    }

    let mut frames = select_all(sockets);
    let mut confirmed = BTreeSet::new();
    let end = Instant::now() + WATCH;
    while let Ok(Some((wallet, message))) = timeout_at(end, frames.next()).await {
        let frame: Value = serde_json::from_str(message.unwrap().to_text().unwrap()).unwrap();
        let newest = log(&wallet[..8], &frame);
        let Some((account, fill)) = newest.filter(|_| !confirmed.contains(&wallet)) else {
            continue;
        };
        let history = get(&format!("http://{host}/wallets/{wallet}/trades")).await;
        let mut rows = history["trades"].as_array().unwrap().iter();
        assert!(
            rows.any(|row| row["account_index"] == account && row["trade"]["trade_id"] == fill),
            "fill {fill} of {wallet} was streamed but is not in /trades"
        );
        println!("[{}] CONFIRMED fill {fill} is in /trades", &wallet[..8]);
        confirmed.insert(wallet);
    }
    // Going live needs no trading, so every wallet must manage it.
    let tracked = get(&format!("http://{host}/wallets")).await;
    let mut backfilled = false;
    for wallet in tracked["wallets"].as_array().unwrap() {
        let view = get(&format!("http://{host}/wallets/{}", text(wallet))).await;
        let accounts = view["accounts"].as_array().unwrap();
        assert!(
            accounts.iter().any(live),
            "{wallet} is not live: error {}, resolved {}, omitted {}",
            view["error"],
            view["resolved"],
            view["omitted"]
        );
        backfilled |= accounts.iter().any(|a| a["trades"] == "continuous");
    }
    assert!(backfilled, "no account finished its REST trade backfill");
    assert!(
        confirmed.len() >= 2,
        "only {confirmed:?} had a streamed fill in {WATCH:?}, see the snapshot lines for errors"
    );
}

async fn get(url: &str) -> Value {
    // Lighter's CDN can refuse a request without a User-Agent.
    let request = reqwest::Client::new()
        .get(url)
        .header("user-agent", "lighter-wallet-tracker")
        .timeout(Duration::from_secs(30));
    let response = request.send().await.unwrap().error_for_status();
    serde_json::from_str(&response.unwrap().text().await.unwrap()).unwrap()
}

/// Prints one API frame. Returns the account and ID of its newest fill, if it has one.
/// Leaves out positions: a market maker's arrive hundreds of times a second, mostly unchanged.
fn log(wallet: &str, frame: &Value) -> Option<(i64, i64)> {
    if frame["type"] == "snapshot" {
        let accounts = frame["wallet"]["accounts"].as_array().unwrap();
        let live = accounts.iter().filter(|a| live(a)).count();
        let error = frame["wallet"]["error"].as_str().unwrap_or("none");
        let total = accounts.len();
        println!("[{wallet}] snapshot: {live} of {total} accounts live, error: {error}");
        return None;
    }
    if frame["type"] == "stats" {
        let account = &frame["account"];
        let equity = text(&frame["stats"]["portfolio_value"]);
        println!("[{wallet}] account {account} equity {equity}");
        return None;
    }
    let data = &frame["data"];
    let account = data["account"].as_i64().unwrap();
    for payment in entries(&data["funding_histories"]) {
        let (market, change) = (&payment["market_id"], text(&payment["change"]));
        println!("[{wallet}] account {account} funding {change} on market {market}");
    }
    let mut newest = None;
    for fill in entries(&data["trades"]) {
        let is_buyer = fill["bid_account_id"] == account;
        let side = if is_buyer { "BUY" } else { "SELL" };
        let [size, market, price] = ["size", "market_symbol", "price"].map(|key| text(&fill[key]));
        println!("[{wallet}] account {account} fill {side} {size} {market} @ {price}");
        newest = newest.max(fill["trade_id"].as_i64());
    }
    newest.map(|id| (account, id))
}

/// Both of the account's streams are acknowledged.
fn live(account: &Value) -> bool {
    account["live"] == true && account["stats_live"] == true
}

/// Flattens the lists that an account frame groups by market.
fn entries(by_market: &Value) -> impl Iterator<Item = &Value> {
    let lists = by_market.as_object().unwrap().values();
    lists.flat_map(|list| list.as_array().unwrap())
}

/// A JSON string without its quotes.
fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}
