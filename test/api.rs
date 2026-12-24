//! Drives the API over real sockets against a fake Lighter REST. The stream URL is
//! unreachable, so wallets resolve through REST and never go live.

use std::future::pending;
use std::time::Duration;

use futures_util::StreamExt;
use lighter_wallet_tracker::api::{self, App};
use lighter_wallet_tracker::tracker::Tracker;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
mod support;

const WALLET: &str = "0xabcdefabcdefabcdefabcdefabcdefabcdefabcd";
const ACCOUNTS: &str = r#"{"code":200,"accounts":[{"account_index":7,
    "l1_address":"0xabcdefabcdefabcdefabcdefabcdefabcdefabcd","collateral":"10.50",
    "positions":[{"market_id":1,"sign":-1,"position":"2","position_value":"30"},{"market_id":2}]}]}"#;
const PNL: &str =
    r#"{"code":200,"pnl":[{"timestamp":0,"trade_pnl":"1"},{"timestamp":86400,"trade_pnl":"4"}]}"#;

/// Starts the API on a free port. Lighter answers one request per body.
async fn start(bodies: Vec<&'static str>) -> (String, JoinHandle<Vec<String>>) {
    let (client, lighter) = support::serve(bodies).await;
    let tracker = Tracker::start(client.clone(), "ws://127.0.0.1:1");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    tokio::spawn(api::serve(listener, App::new(client, tracker), pending()));
    (host, lighter)
}

async fn call(method: Method, host: &str, path: &str) -> (StatusCode, Value) {
    let request = reqwest::Client::new().request(method, format!("http://{host}{path}"));
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

/// Subscribes the wallet and waits until Lighter has returned its accounts.
async fn track(host: &str) -> Value {
    let path = format!("/wallets/{WALLET}");
    assert_eq!(call(Method::PUT, host, &path).await.0, StatusCode::CREATED);
    for _ in 0..200 {
        let (_, wallet) = call(Method::GET, host, &path).await;
        if wallet["resolved"] == true {
            return wallet;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("wallet never resolved");
}

#[tokio::test]
async fn tracked_wallet_shows_open_positions_with_exact_decimals() {
    let (host, _lighter) = start(vec![ACCOUNTS]).await;

    let wallet = track(&host).await;

    let account = &wallet["accounts"][0]["account"];
    assert_eq!(account["collateral"], "10.50");
    assert_eq!(account["positions"].as_array().unwrap().len(), 1);
    assert_eq!(wallet["totals"]["short_exposure"], "-30");
}

#[tokio::test]
async fn bad_requests_are_refused_with_a_reason() {
    let (host, _lighter) = start(vec![]).await;

    let untracked = call(Method::GET, &host, &format!("/wallets/{WALLET}/funding")).await;
    let malformed = call(Method::PUT, &host, "/wallets/0x1234").await;
    let no_start = call(Method::GET, &host, &format!("/wallets/{WALLET}/pnl")).await;
    let ranking = call(Method::GET, &host, "/leaderboard?sort_by=unknown").await;
    let cursor = format!("/wallets/{WALLET}/trades?before=5:7:both");
    let cursor = call(Method::GET, &host, &cursor).await;

    let reason = json!({ "error": "wallet is not subscribed" });
    assert_eq!(untracked, (StatusCode::NOT_FOUND, reason));
    assert_eq!(malformed.0, StatusCode::BAD_REQUEST);
    assert!(no_start.1["error"].is_string(), "{no_start:?}");
    assert_eq!(ranking.0, StatusCode::BAD_REQUEST);
    assert_eq!(cursor.0, StatusCode::BAD_REQUEST);
    assert!(cursor.1["error"].is_string(), "{cursor:?}");
}

#[tokio::test]
async fn pnl_asks_lighter_for_the_wallets_accounts() {
    let (host, lighter) = start(vec![ACCOUNTS, PNL]).await;
    track(&host).await;

    let path = format!("/wallets/{WALLET}/pnl?start=0&end=86400");
    let (status, pnl) = call(Method::GET, &host, &path).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&pnl["change"]["perp"], &pnl["complete"]),
        (&json!("3"), &json!(true))
    );
    assert!(lighter.await.unwrap()[1].contains("pnl?by=index&value=7&resolution=1d"));
}

#[tokio::test]
async fn websocket_opens_with_a_snapshot_and_refuses_an_untracked_wallet() {
    let (host, _lighter) = start(vec![ACCOUNTS]).await;
    let url = format!("ws://{host}/wallets/{WALLET}/ws");
    assert!(tokio_tungstenite::connect_async(&url).await.is_err());
    track(&host).await;

    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let first = socket.next().await.unwrap().unwrap();

    let frame: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(
        (&frame["type"], &frame["wallet"]["address"]),
        (&json!("snapshot"), &json!(WALLET))
    );
}

#[tokio::test]
async fn rankings_share_a_cache_and_open_wallets_without_tracking() {
    let board = r#"{"code":200,"updated_at":123,"entries":[{"rank":1,"l1_address":"0xabcdefabcdefabcdefabcdefabcdefabcdefabcd","pnl":-0.1234567890123456789,"volume":42,"account_value":50}]}"#;
    let (host, upstream) = start(vec![board, ACCOUNTS]).await;
    let path = "/leaderboard?sort_by=volume&time_window=7d";
    let (a, b) = tokio::join!(
        call(Method::GET, &host, path),
        call(Method::GET, &host, path)
    );
    assert_eq!(a, b);
    assert_eq!(a.1["entries"][0]["pnl"], "-0.1234567890123456789");
    let preview = call(Method::GET, &host, &format!("/wallets/{WALLET}/preview")).await;
    assert_eq!(preview.1["accounts"][0]["account"]["account_index"], 7);
    assert_eq!(
        call(Method::GET, &host, "/wallets").await.1["wallets"],
        json!([])
    );
    let request = &upstream.await.unwrap()[0];
    assert!(
        request.contains("pnlLeaderboard?limit=10&sort_dir=desc&sort_by=volume&time_window=7d"),
        "{request}"
    );
}
