//! Drives the tracker against a mock Lighter over real sockets. Virtual time moves
//! only through `tick`, so pacing, backoff and timeouts pass quickly and repeatably.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lighter_wallet_tracker::data::lighter::{Client, MarketKind};
use lighter_wallet_tracker::tracker::{Coverage, Error, TrackedAccount, Tracker, Update, Wallet};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant, advance};
use tokio_tungstenite::tungstenite::Message;

const WALLET: &str = "0xabcdefabcdefabcdefabcdefabcdefabcdefabcd";
const OTHER: &str = "0x1111111111111111111111111111111111111111";
const MAIN: i64 = 7;
const SUB: i64 = 8;
const STEP: Duration = Duration::from_millis(50);
/// Steps before a wait fails, about 5 real seconds.
const PATIENCE: usize = 4_000;

/// Moves the clock one step and gives real sockets a moment to catch up.
async fn tick(step: Duration) {
    advance(step).await;
    tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(1)))
        .await
        .unwrap();
}

async fn pass(time: Duration) {
    let step = Duration::from_millis(500);
    for _ in 0..time.div_duration_f64(step) as usize {
        tick(step).await;
    }
}

/// Completes `future` while time passes, or panics.
async fn drive<T>(what: &str, future: impl Future<Output = T>) -> T {
    drive_by(STEP, what, future).await
}

/// A zero `step` lets sockets work while the clock stands still.
async fn drive_by<T>(step: Duration, what: &str, future: impl Future<Output = T>) -> T {
    tokio::pin!(future);
    for _ in 0..PATIENCE {
        tokio::select! {
            biased;
            value = &mut future => return value,
            () = tick(step) => {}
        }
    }
    panic!("timed out waiting for {what}");
}

/// Canned REST answers by `endpoint/account` or `endpoint/account/cursor`. Anything else is an empty page.
#[derive(Default)]
struct Rest {
    answers: HashMap<String, (u16, Value)>,
    held: HashMap<String, oneshot::Receiver<()>>,
    requests: Vec<(Instant, String)>,
}

/// One accepted WebSocket. Dropping it cuts the connection.
struct Socket {
    requests: mpsc::UnboundedReceiver<Value>,
    outgoing: mpsc::UnboundedSender<Value>,
}

impl Socket {
    fn send(&self, message: Value) {
        self.outgoing.send(message).unwrap();
    }

    /// The next subscribe or unsubscribe, which covers both channels of an account.
    async fn request(&mut self) -> (String, i64) {
        drive("a subscription change", async {
            let (first, second) = (self.requests.recv().await, self.requests.recv().await);
            let (first, second) = (first.unwrap(), second.unwrap());
            let account = first["channel"].as_str().unwrap();
            let account = account.strip_prefix("account_all/").unwrap();
            assert_eq!(second["channel"], format!("user_stats/{account}"));
            let kind = first["type"].as_str().unwrap().to_owned();
            (kind, account.parse().unwrap())
        })
        .await
    }

    async fn subscribed(&mut self) -> i64 {
        let (kind, account) = self.request().await;
        assert_eq!(kind, "subscribe");
        account
    }

    async fn closed(&mut self) {
        drive("the socket to close", async {
            while self.requests.recv().await.is_some() {}
        })
        .await;
    }

    /// Answers a subscribe with both snapshots. `data` overrides `account_all` fields.
    fn acknowledge(&self, account: i64, data: Value) {
        let mut snapshot = json!({"type": "subscribed/account_all", "account": account, "assets": {}, "positions": {}, "trades": {}});
        for (key, value) in data.as_object().unwrap() {
            snapshot[key] = value.clone();
        }
        self.send(snapshot);
        self.send(json!({"type": "subscribed/user_stats", "channel": format!("user_stats:{account}"), "stats": {"collateral": "10.5"}}));
    }

    fn fills(&self, account: i64, fills: &[Value]) {
        self.send(json!({"type": "update/account_all", "account": account, "assets": null, "trades": {"0": fills}}));
    }
}

struct Lighter {
    rest: Arc<Mutex<Rest>>,
    sockets: mpsc::UnboundedReceiver<Socket>,
    tracker: Tracker,
    /// A waiting blocking task stops Tokio from advancing the clock by itself.
    _manual_clock: std_mpsc::Sender<()>,
}

impl Lighter {
    async fn start() -> Self {
        tokio::time::pause();
        let (manual_clock, released) = std_mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || released.recv());

        let rest = Arc::new(Mutex::new(Rest::default()));
        let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", api.local_addr().unwrap());
        let state = rest.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = api.accept().await {
                tokio::spawn(answer(tcp, state.clone()));
            }
        });

        let ws = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_url = format!("ws://{}", ws.local_addr().unwrap());
        let (accepted, sockets) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = ws.accept().await {
                let (requests, received) = mpsc::unbounded_channel();
                let (outgoing, messages) = mpsc::unbounded_channel();
                let _ = accepted.send(Socket {
                    requests: received,
                    outgoing,
                });
                tokio::spawn(stream(tcp, requests, messages));
            }
        });

        let tracker = Tracker::start(Client::new(&host).unwrap(), ws_url);
        Self {
            rest,
            sockets,
            tracker,
            _manual_clock: manual_clock,
        }
    }

    /// A subscribed wallet with a streaming main account.
    async fn tracking(snapshot: Value, trades: Value) -> (Self, Socket) {
        let mut lighter = Self::start().await;
        lighter.accounts(WALLET, &[MAIN]);
        lighter.answer(&format!("trades/{MAIN}"), trades);
        lighter.tracker.subscribe(WALLET).await.unwrap();
        let mut socket = lighter.socket().await;
        assert_eq!(socket.subscribed().await, MAIN);
        socket.acknowledge(MAIN, snapshot);
        lighter
            .until("the first sync", |w| {
                w.accounts[0].stats_live && settled(&w.accounts[0])
            })
            .await;
        (lighter, socket)
    }

    fn answer(&self, key: &str, body: Value) {
        self.answer_with(key, 200, body);
    }

    fn answer_with(&self, key: &str, status: u16, body: Value) {
        let mut rest = self.rest.lock().unwrap();
        rest.answers.insert(key.to_owned(), (status, body));
    }

    fn accounts(&self, wallet: &str, accounts: &[i64]) {
        let accounts: Vec<_> = accounts
            .iter()
            .map(|id| json!({"account_index": id, "l1_address": wallet, "account_type": u8::from(*id != MAIN)}))
            .collect();
        let body = json!({"code": 200, "accounts": accounts});
        self.answer(&format!("account/{wallet}"), body);
    }

    /// Holds the next answer for `key` until the sender is used or dropped.
    fn hold(&self, key: &str) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        self.rest.lock().unwrap().held.insert(key.to_owned(), held);
        release
    }

    fn requested(&self, key: &str) -> usize {
        let rest = self.rest.lock().unwrap();
        rest.requests.iter().filter(|(_, k)| k == key).count()
    }

    async fn until_requested(&self, key: &str, times: usize) {
        drive(key, async {
            while self.requested(key) < times {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    async fn socket(&mut self) -> Socket {
        drive("a connection", self.sockets.recv()).await.unwrap()
    }

    async fn until(&self, what: &str, ready: impl Fn(&Wallet) -> bool) -> Wallet {
        for _ in 0..PATIENCE {
            let wallet = self.tracker.snapshot(WALLET).await.unwrap();
            if ready(&wallet) {
                return wallet;
            }
            tick(STEP).await;
        }
        let wallet = self.tracker.snapshot(WALLET).await;
        panic!("timed out waiting for {what}: {wallet:#?}");
    }
}

async fn answer(mut tcp: TcpStream, rest: Arc<Mutex<Rest>>) {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        if tcp.read_buf(&mut request).await.unwrap() == 0 {
            return;
        }
    }
    let request = String::from_utf8(request).unwrap();
    let target = request.split(' ').nth(1).unwrap();
    let (path, query) = target.split_once('?').unwrap();
    let query: HashMap<_, _> = query.split('&').filter_map(|p| p.split_once('=')).collect();
    let account = query.get("account_index").or(query.get("value")).unwrap();
    let endpoint = path.strip_prefix("/api/v1/").unwrap();
    let mut key = format!("{endpoint}/{account}");
    if let Some(cursor) = query.get("cursor") {
        key = format!("{key}/{cursor}");
    }
    let (held, answer) = {
        let mut rest = rest.lock().unwrap();
        rest.requests.push((Instant::now(), key.clone()));
        (rest.held.remove(&key), rest.answers.get(&key).cloned())
    };
    if let Some(held) = held {
        let _ = held.await;
    }
    let (status, body) = answer.unwrap_or((200, json!({"code": 200, "trades": []})));
    let body = body.to_string();
    let length = body.len();
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
    );
    // The client may have given up on a held request.
    let _ = tcp.write_all(response.as_bytes()).await;
}

async fn stream(
    tcp: TcpStream,
    requests: mpsc::UnboundedSender<Value>,
    mut messages: mpsc::UnboundedReceiver<Value>,
) {
    let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
    let greeting = Message::text(r#"{"type":"connected"}"#);
    ws.send(greeting).await.unwrap();
    loop {
        tokio::select! {
            message = messages.recv() => match message {
                Some(message) => ws.send(Message::text(message.to_string())).await.unwrap(),
                None => return,
            },
            // Polling also answers the client's pings.
            frame = ws.next() => match frame {
                Some(Ok(Message::Text(text))) => {
                    let _ = requests.send(serde_json::from_str(&text).unwrap());
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            }
        }
    }
}

/// A perp fill bought by `account` from an outsider.
fn fill(id: i64, account: i64) -> Value {
    json!({"trade_id": id, "market_kind": "perps", "ask_account_id": 999, "bid_account_id": account, "size": "0.1", "price": "2000"})
}

fn trades(ids: impl IntoIterator<Item = i64>, next: &str) -> Value {
    let fills: Vec<_> = ids.into_iter().map(|id| fill(id, MAIN)).collect();
    json!({"code": 200, "trades": fills, "next_cursor": next})
}

fn fill_ids(account: &TrackedAccount) -> Vec<i64> {
    account.trades.entries.keys().copied().collect()
}

fn settled(account: &TrackedAccount) -> bool {
    account.trades.coverage != Coverage::Syncing && account.funding.coverage != Coverage::Syncing
}

fn new_fills(updates: &mut broadcast::Receiver<Arc<Update>>) -> Vec<i64> {
    let mut ids = Vec::new();
    while let Ok(update) = updates.try_recv() {
        if let Update::Account(data) = &*update {
            ids.extend(data.trades.values().flatten().map(|fill| fill.trade_id));
        }
    }
    ids
}

#[tokio::test]
async fn subscribing_is_idempotent_and_never_waits_for_lighter() {
    let lighter = Lighter::start().await;
    let tracker = &lighter.tracker;
    let _held = lighter.hold(&format!("account/{WALLET}"));
    let shouting = WALLET.to_uppercase().replace("0X", "0x");

    let (first, second, third) = tokio::join!(
        tracker.subscribe(WALLET),
        tracker.subscribe(&shouting),
        tracker.subscribe(WALLET),
    );
    let started = [first, second, third].map(|result| u8::from(result.unwrap()));
    assert_eq!(started.iter().sum::<u8>(), 1);
    assert_eq!(tracker.subscribe("0x12").await, Err(Error::InvalidAddress));

    lighter
        .until_requested(&format!("account/{WALLET}"), 1)
        .await;
    drop(tracker.watch(WALLET).await.unwrap());
    let wallet = tracker.snapshot(&shouting).await.unwrap();
    assert!(!wallet.resolved && wallet.accounts.is_empty());
    assert_eq!(tracker.list().await.unwrap(), [WALLET]);

    assert_eq!(tracker.unsubscribe(WALLET).await, Ok(true));
    assert_eq!(tracker.unsubscribe(WALLET).await, Ok(false));
    let gone = tracker.snapshot(WALLET).await;
    assert_eq!(gone.unwrap_err(), Error::NotSubscribed);
}

#[tokio::test]
async fn accounts_stay_separate_and_deltas_merge_into_snapshots() {
    let mut lighter = Lighter::start().await;
    lighter.accounts(WALLET, &[MAIN, SUB]);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    let internal = json!({"trade_id": 50, "market_kind": "spot", "market_id": 2048, "ask_account_id": MAIN, "bid_account_id": SUB});
    for _ in 0..2 {
        let account = socket.subscribed().await;
        socket.acknowledge(
            account,
            json!({
                "assets": {"1": {"asset_id": 1, "balance": "2"}, "3": {"asset_id": 3, "balance": "30"}},
                "positions": {"0": {"market_id": 0, "position": "1"}, "1": {"market_id": 1, "position": "5"}},
                "trades": {"2048": [internal]},
            }),
        );
    }
    socket.send(json!({
        "type": "update/account_all", "account": MAIN, "assets": null,
        "positions": {"1": {"market_id": 1, "position": "0.123456789012345678", "sign": -1}},
        "trades": {
            "0": [fill(51, MAIN), fill(52, 12345)],
            "65536": [{"trade_id": 53, "market_kind": "bo", "bid_account_id": MAIN}],
        },
        "funding_histories": {"1": [{"funding_id": 9, "market_id": 1, "change": "-0.000012"}]},
    }));
    socket.send(json!({"type": "update/account_all", "account": SUB, "assets": {"3": {"asset_id": 3, "balance": "31"}}}));

    let wallet = lighter
        .until("both deltas", |w| {
            w.accounts
                .iter()
                .all(|a| a.stats_live && !a.account.assets.is_empty())
                && w.accounts[0].trades.entries.contains_key(&51)
                && w.accounts[1].account.assets[1].balance.to_string() == "31"
        })
        .await;
    let [main, sub] = &wallet.accounts[..] else {
        panic!("{wallet:#?}")
    };
    let sizes = |a: &TrackedAccount| {
        let positions = a.account.positions.iter();
        positions
            .map(|p| p.position.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(sizes(main), ["1", "0.123456789012345678"]);
    assert_eq!(sizes(sub), ["1", "5"]);
    assert_eq!(main.account.assets.len(), 2, "null assets are unchanged");
    assert_eq!(sub.account.assets.len(), 2, "one changed asset of two");
    assert_eq!(fill_ids(main), [50, 51], "no binary options or strangers");
    assert_eq!(fill_ids(sub), [50], "both sides of an internal trade");
    assert_eq!(main.trades.entries[&50].market_kind, MarketKind::Spot);
    let paid = &main.funding.entries[&9].change;
    assert_eq!(paid.to_string(), "-0.000012");
    let stats = main.stats.as_ref().unwrap();
    assert_eq!(stats.collateral.to_string(), "10.5");
}

#[tokio::test]
async fn fills_streamed_during_the_first_backfill_are_kept_once() {
    let mut lighter = Lighter::start().await;
    let key = format!("trades/{MAIN}");
    lighter.accounts(WALLET, &[MAIN]);
    lighter.answer(&key, trades([101, 100, 99], ""));
    let release = lighter.hold(&key);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    socket.subscribed().await;
    socket.acknowledge(MAIN, json!({"trades": {"0": [fill(100, MAIN)]}}));
    lighter.until_requested(&key, 1).await;

    socket.fills(MAIN, &[fill(101, MAIN), fill(102, MAIN)]);
    let wallet = lighter
        .until("streamed fills", |w| {
            w.accounts[0].trades.entries.len() == 3
        })
        .await;
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Syncing);

    release.send(()).unwrap();
    let wallet = lighter
        .until("the backfill", |w| settled(&w.accounts[0]))
        .await;
    assert_eq!(fill_ids(&wallet.accounts[0]), [99, 100, 101, 102]);
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Continuous);
}

#[tokio::test]
async fn every_watcher_gets_each_fill_once_until_unsubscribed() {
    let (lighter, mut socket) = Lighter::tracking(json!({}), trades([], "")).await;
    let (_, mut first) = lighter.tracker.watch(WALLET).await.unwrap();
    let (_, mut second) = lighter.tracker.watch(WALLET).await.unwrap();
    drop(lighter.tracker.watch(WALLET).await.unwrap());

    socket.fills(MAIN, &[fill(1, MAIN)]);
    socket.fills(MAIN, &[fill(1, MAIN), fill(2, MAIN)]);
    lighter
        .until("two fills", |w| w.accounts[0].trades.entries.len() == 2)
        .await;
    assert_eq!(new_fills(&mut first), [1, 2]);
    assert_eq!(new_fills(&mut second), [1, 2]);

    lighter.tracker.unsubscribe(WALLET).await.unwrap();
    let closed = first.recv().await.unwrap_err();
    assert_eq!(closed, broadcast::error::RecvError::Closed);
    socket.closed().await;
}

#[tokio::test]
async fn disconnect_backfills_pages_until_the_last_known_fill() {
    let key = format!("trades/{MAIN}");
    let (mut lighter, socket) =
        Lighter::tracking(json!({"trades": {"0": [fill(10, MAIN)]}}), trades([10], "")).await;
    lighter.answer(&key, trades(30..=40, "older"));
    lighter.answer(&format!("{key}/older"), trades(5..30, "oldest"));

    drop(socket);
    let wallet = lighter.until("the loss", |w| !w.accounts[0].live).await;
    assert!(wallet.error.is_some());
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Syncing);

    let mut socket = lighter.socket().await;
    assert_eq!(socket.subscribed().await, MAIN);
    socket.acknowledge(MAIN, json!({"trades": {"0": [fill(40, MAIN)]}}));
    let wallet = lighter
        .until("the backfill", |w| {
            w.accounts[0].trades.coverage == Coverage::Continuous
        })
        .await;
    assert_eq!(
        fill_ids(&wallet.accounts[0]),
        (5..=40).collect::<Vec<_>>(),
        "every fill missed offline"
    );
    assert_eq!(lighter.requested(&format!("{key}/oldest")), 0);
    assert_eq!(wallet.error, None);
}

#[tokio::test]
async fn unproven_backfill_stays_a_gap_until_reconciliation_closes_it() {
    let key = format!("trades/{MAIN}");
    let (mut lighter, socket) =
        Lighter::tracking(json!({"trades": {"0": [fill(10, MAIN)]}}), trades([10], "")).await;
    lighter.answer(&key, trades([], ""));
    drop(socket);
    let mut socket = lighter.socket().await;
    socket.subscribed().await;
    socket.acknowledge(MAIN, json!({"trades": {"0": [fill(40, MAIN)]}}));
    let wallet = lighter
        .until("the backfill", |w| settled(&w.accounts[0]))
        .await;
    assert!(wallet.accounts[0].live);
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Gap);

    lighter.answer(&key, trades(10..=40, ""));
    pass(Duration::from_secs(300)).await;
    let wallet = lighter
        .until("reconciliation", |w| {
            w.accounts[0].trades.coverage == Coverage::Continuous
        })
        .await;
    assert_eq!(wallet.accounts[0].trades.entries.len(), 31);
}

#[tokio::test]
async fn draining_connection_streams_until_its_replacement_is_up() {
    let (mut lighter, mut socket) = Lighter::tracking(json!({}), trades([], "")).await;

    socket.send(json!({"type": "shutdown", "close_in_ms": 7000}));
    socket.fills(MAIN, &[fill(20, MAIN)]);
    let wallet = lighter
        .until("the fill", |w| !w.accounts[0].trades.entries.is_empty())
        .await;
    assert!(wallet.accounts[0].live);

    let mut replacement = lighter.socket().await;
    assert_eq!(replacement.subscribed().await, MAIN);
    socket.closed().await;
    replacement.acknowledge(MAIN, json!({}));
    let wallet = lighter.until("the switch", |w| w.accounts[0].live).await;
    assert_eq!(fill_ids(&wallet.accounts[0]), [20]);
}

#[tokio::test]
async fn silent_connection_is_replaced_with_growing_delays() {
    let mut lighter = Lighter::start().await;
    lighter.accounts(WALLET, &[MAIN]);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut silent = lighter.socket().await;
    silent.subscribed().await;
    silent.closed().await;
    let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
    let error = wallet.error.unwrap();
    assert!(error.contains("not acknowledged"), "{error}");

    let mut socket = lighter.socket().await;
    for delay in [2, 4, 8].map(Duration::from_secs) {
        let lost = Instant::now();
        drop(socket);
        socket = lighter.socket().await;
        assert!(lost.elapsed() >= delay, "{:?}", lost.elapsed());
    }
}

#[tokio::test]
async fn unacknowledged_account_is_asked_again_without_disturbing_the_rest() {
    let mut lighter = Lighter::start().await;
    lighter.accounts(WALLET, &[MAIN, SUB]);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    let served = socket.subscribed().await;
    let ignored = socket.subscribed().await;
    socket.acknowledge(served, json!({}));
    // Only user_stats was confirmed. Mainnet rejects a repeated subscribe on that channel.
    socket.send(json!({"type":"subscribed/user_stats","channel":format!("user_stats:{ignored}"),"timestamp":1,"stats":{}}));
    socket.send(json!({"error": {"code": 30005, "message": "Invalid Channel"}}));
    lighter
        .until("the rejection", |w| {
            w.error.as_ref().is_some_and(|e| e.contains("30005"))
        })
        .await;

    assert_eq!(socket.request().await, ("unsubscribe".to_owned(), ignored));
    assert_eq!(socket.subscribed().await, ignored);
    socket.acknowledge(ignored, json!({}));
    let wallet = lighter
        .until("both accounts", |w| {
            w.accounts.iter().all(|a| a.live && a.stats_live)
        })
        .await;
    assert_eq!(wallet.error, None);
}

#[tokio::test]
async fn reconciliation_discovers_new_subaccounts() {
    let held = json!({"positions": {"0": {"position": "5"}}});
    let (lighter, mut socket) = Lighter::tracking(held, trades([], "")).await;
    socket.send(
        json!({"type":"update/user_stats","channel":format!("user_stats:{MAIN}"),
        "timestamp":2, "stats":{"collateral":"120","portfolio_value":"110","available_balance":"80",
        "cross_stats":{"collateral":"100","portfolio_value":"90"}}}),
    );
    lighter.accounts(WALLET, &[MAIN, SUB]);

    pass(Duration::from_secs(300)).await;
    assert_eq!(socket.subscribed().await, SUB);
    socket.acknowledge(SUB, json!({}));
    let wallet = lighter
        .until("the subaccount", |w| {
            w.accounts.len() == 2 && w.accounts[1].live
        })
        .await;
    let main = &wallet.accounts[0];
    assert!(main.live);
    assert_eq!(main.account.collateral, 100.into());
    assert_eq!(main.account.cross_asset_value, 90.into());
    assert_eq!(main.account.total_asset_value, 110.into());
    assert_eq!(main.account.available_balance, 80.into());
    let positions = main.account.positions.len();
    assert_eq!(positions, 1, "REST does not overwrite the stream");
}

#[tokio::test]
async fn work_finishing_after_unsubscribe_is_ignored() {
    let mut lighter = Lighter::start().await;
    let key = format!("account/{WALLET}");
    lighter.accounts(WALLET, &[MAIN]);
    let release = lighter.hold(&key);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    lighter.until_requested(&key, 1).await;

    lighter.tracker.unsubscribe(WALLET).await.unwrap();
    release.send(()).unwrap();
    pass(Duration::from_secs(5)).await;
    assert!(lighter.tracker.list().await.unwrap().is_empty());
    assert!(
        lighter.sockets.try_recv().is_err(),
        "nothing left to stream"
    );

    lighter.accounts(OTHER, &[SUB]);
    lighter.tracker.subscribe(OTHER).await.unwrap();
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    let (first, second) = (socket.subscribed().await, socket.subscribed().await);
    for account in [first, second] {
        socket.acknowledge(account, json!({}));
    }
    lighter.until("the wallet", |w| w.accounts[0].live).await;

    lighter.tracker.unsubscribe(WALLET).await.unwrap();
    assert_eq!(socket.request().await, ("unsubscribe".to_owned(), MAIN));
    lighter.tracker.subscribe(WALLET).await.unwrap();
    assert_eq!(socket.subscribed().await, MAIN);
}

/// Such a snapshot belongs to an earlier subscription that has since been cancelled.
#[tokio::test]
async fn snapshot_arriving_before_its_request_confirms_nothing() {
    let mut lighter = Lighter::start().await;
    lighter.accounts(WALLET, &[MAIN, SUB]);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    // Pacing holds the second subscribe back for as long as the clock stands still.
    let first = drive_by(Duration::ZERO, "one subscribe", socket.requests.recv()).await;
    let first = if first.unwrap()["channel"] == format!("account_all/{MAIN}") {
        MAIN
    } else {
        SUB
    };
    socket.acknowledge(MAIN + SUB - first, json!({}));
    socket.acknowledge(first, json!({}));
    let live = drive_by(Duration::ZERO, "a live account", async {
        loop {
            let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
            let live = wallet.accounts.iter().filter(|a| a.live);
            let live: Vec<_> = live.map(|a| a.account.account_index).collect();
            if !live.is_empty() {
                return live;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(live, [first]);
}

#[tokio::test]
async fn failures_are_reported_and_retried() {
    let mut lighter = Lighter::start().await;
    let key = format!("account/{WALLET}");
    let limited = json!({"code": 23000, "message": "Too Many Requests!"});
    lighter.answer_with(&key, 429, limited);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let wallet = lighter.until("the failure", |w| w.error.is_some()).await;
    assert!(!wallet.resolved);

    lighter.accounts(WALLET, &[MAIN]);
    let wallet = lighter.until("a retry", |w| w.resolved).await;
    assert_eq!((wallet.error, wallet.accounts.len()), (None, 1));
    lighter.socket().await;
}

/// Late arrivals only add time, so the bounds hold on a slow machine too.
#[tokio::test]
async fn requests_and_subscriptions_are_paced() {
    let mut lighter = Lighter::start().await;
    let accounts: Vec<i64> = (1..=6).collect();
    lighter.accounts(WALLET, &accounts);
    let started = Instant::now();
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    for n in 0..6 {
        let account = socket.subscribed().await;
        assert!(started.elapsed() + STEP >= n * Duration::from_millis(700));
        socket.acknowledge(account, json!({}));
    }
    lighter
        .until("every backfill", |w| w.accounts.iter().all(settled))
        .await;

    let rest = lighter.rest.lock().unwrap();
    assert_eq!(rest.requests.len(), 1 + 2 * 6);
    for (n, (at, key)) in (0..).zip(&rest.requests) {
        let earliest = n * Duration::from_secs(2);
        assert!(*at - started + STEP >= earliest, "{n} {key}");
    }
}

#[tokio::test]
async fn accounts_beyond_the_upstream_limit_are_reported() {
    let lighter = Lighter::start().await;
    let accounts: Vec<i64> = (1..=201).collect();
    lighter.accounts(WALLET, &accounts);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let wallet = lighter.until("the accounts", |w| w.resolved).await;
    assert_eq!(wallet.accounts.len(), 200);
    assert_eq!(wallet.omitted, [201]);
}

#[tokio::test]
async fn shutdown_stops_every_handle_and_closes_the_connection() {
    let (lighter, mut socket) = Lighter::tracking(json!({}), trades([], "")).await;
    let clone = lighter.tracker.clone();
    clone.shutdown().await;
    assert_eq!(lighter.tracker.list().await, Err(Error::Stopped));
    clone.shutdown().await;
    socket.closed().await;
}

#[tokio::test]
async fn dropping_the_last_handle_closes_the_connection() {
    let (lighter, mut socket) = Lighter::tracking(json!({}), trades([], "")).await;
    let Lighter {
        tracker,
        _manual_clock,
        ..
    } = lighter;
    drop(tracker);
    socket.closed().await;
}

#[tokio::test]
async fn a_quiet_market_cannot_mask_rest_lag_on_an_active_one() {
    let snapshot = json!({"trades": {"0": [fill(10, MAIN)], "1": [fill(150, MAIN)]}});
    let (lighter, _socket) = Lighter::tracking(snapshot, trades([120], "")).await;
    let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Gap);
}

#[tokio::test]
async fn resubscribe_discards_in_flight_discovery() {
    let lighter = Lighter::start().await;
    let key = format!("account/{WALLET}");
    lighter.accounts(WALLET, &[MAIN]);
    let release = lighter.hold(&key);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    lighter.until_requested(&key, 1).await;
    lighter.tracker.unsubscribe(WALLET).await.unwrap();
    lighter.accounts(WALLET, &[SUB]);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    drop(release);
    let wallet = lighter
        .until("fresh discovery", |w| {
            w.accounts.iter().any(|a| a.account.account_index == SUB)
        })
        .await;
    assert_eq!(wallet.accounts.len(), 1);
}

#[tokio::test]
async fn slow_watcher_can_resume_without_blocking_tracking() {
    let (lighter, socket) = Lighter::tracking(json!({}), trades([], "")).await;
    let (_, mut lagging) = lighter.tracker.watch(WALLET).await.unwrap();
    for id in 1..=300 {
        socket.fills(MAIN, &[fill(id, MAIN)]);
    }
    lighter
        .until("300 fills", |w| w.accounts[0].trades.entries.len() == 300)
        .await;
    assert!(matches!(
        lagging.try_recv(),
        Err(broadcast::error::TryRecvError::Lagged(_))
    ));
    let (wallet, mut fresh) = lighter.tracker.watch(WALLET).await.unwrap();
    assert_eq!(wallet.accounts[0].trades.entries.len(), 300);
    socket.fills(MAIN, &[fill(301, MAIN)]);
    lighter
        .until("next fill", |w| w.accounts[0].trades.entries.len() == 301)
        .await;
    assert_eq!(new_fills(&mut fresh), [301]);
}

#[tokio::test]
async fn healthy_wallet_ignores_unrelated_stream_errors() {
    let (lighter, socket) = Lighter::tracking(json!({}), trades([], "")).await;
    socket.send(json!({"error": {"code": 30003, "message": "Already Subscribed"}}));
    socket.fills(MAIN, &[fill(1, MAIN)]);
    let wallet = lighter
        .until("frame after error", |w| {
            w.accounts[0].trades.entries.contains_key(&1)
        })
        .await;
    assert!(wallet.accounts[0].live && wallet.accounts[0].stats_live);
    assert_eq!(wallet.error, None);
}

#[tokio::test]
async fn a_healthy_connection_resets_backoff_on_unsubscribe() {
    let (mut lighter, mut socket) = Lighter::tracking(json!({}), trades([], "")).await;
    for _ in 0..5 {
        drop(socket);
        socket = lighter.socket().await;
    }
    assert_eq!(socket.subscribed().await, MAIN);
    socket.acknowledge(MAIN, json!({}));
    pass(Duration::from_secs(70)).await;
    lighter.tracker.unsubscribe(WALLET).await.unwrap();
    socket.closed().await;
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let asked = Instant::now();
    lighter.socket().await;
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "waited {:?}",
        asked.elapsed()
    );
}

#[tokio::test]
async fn discovery_retries_take_priority_over_history() {
    let mut lighter = Lighter::start().await;
    let accounts: Vec<i64> = (100..118).collect();
    lighter.accounts(WALLET, &accounts);
    lighter.tracker.subscribe(WALLET).await.unwrap();
    let mut socket = lighter.socket().await;
    for _ in 0..18 {
        let id = socket.subscribed().await;
        socket.acknowledge(id, json!({}));
    }
    let limited = json!({"code": 23000, "message": "Too Many Requests!"});
    lighter.answer_with(&format!("account/{OTHER}"), 429, limited);
    lighter.tracker.subscribe(OTHER).await.unwrap();
    lighter
        .until_requested(&format!("account/{OTHER}"), 1)
        .await;
    lighter.accounts(OTHER, &[SUB]);
    let failed = Instant::now();
    while !lighter.tracker.snapshot(OTHER).await.unwrap().resolved {
        assert!(failed.elapsed() < Duration::from_secs(70));
        tick(Duration::from_millis(250)).await;
    }
    assert!(
        failed.elapsed() < Duration::from_secs(30),
        "waited {:?}",
        failed.elapsed()
    );
}

#[tokio::test]
async fn a_quiet_markets_old_fill_leaves_no_hole() {
    let quiet = json!({"trades": {"0": [fill(10, MAIN)], "1": [fill(150, MAIN)]}});
    let (mut lighter, socket) = Lighter::tracking(quiet.clone(), trades(51..=150, "older")).await;
    let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Continuous);
    assert_eq!(
        fill_ids(&wallet.accounts[0]),
        (51..=150).collect::<Vec<_>>()
    );

    drop(socket);
    let mut socket = lighter.socket().await;
    assert_eq!(socket.subscribed().await, MAIN);
    socket.acknowledge(MAIN, quiet);
    let wallet = lighter
        .until("the resync", |w| {
            w.accounts[0].live && settled(&w.accounts[0])
        })
        .await;
    assert_eq!(
        fill_ids(&wallet.accounts[0]),
        (51..=150).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_failing_discovery_does_not_starve_other_wallets() {
    // REST trails the stream at first, which leaves a gap for reconciliation to close.
    let (lighter, _socket) =
        Lighter::tracking(json!({"trades": {"0": [fill(40, MAIN)]}}), trades([10], "")).await;
    lighter.answer(&format!("trades/{MAIN}"), trades(10..=40, ""));
    let failure = json!({"code": 29500, "message": "internal"});
    lighter.answer_with(&format!("account/{OTHER}"), 500, failure);
    lighter.tracker.subscribe(OTHER).await.unwrap();

    pass(Duration::from_secs(900)).await;

    let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
    assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Continuous);
    assert!(lighter.requested(&format!("account/{OTHER}")) > 1);
}

#[tokio::test]
async fn rest_copy_of_a_streamed_fill_wins() {
    let mut full = fill(10, MAIN);
    full["bid_account_pnl"] = json!("12.5");
    let (lighter, _socket) = Lighter::tracking(
        json!({"trades": {"0": [fill(10, MAIN)]}}),
        json!({"code": 200, "trades": [full]}),
    )
    .await;
    let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
    let pnl = wallet.accounts[0].trades.entries[&10].bid_account_pnl;
    assert_eq!(pnl.unwrap().to_string(), "12.5");
}

#[tokio::test]
async fn tracked_state_feeds_the_core_views() {
    use lighter_wallet_tracker::core::{Portfolio, merge_trades};
    let held = json!({
        "positions": {"0": {"position": "0"}, "1": {"market_id": 1, "position": "2", "sign": 1, "position_value": "10"}},
        "trades": {"0": [fill(10, MAIN)]},
    });
    let (lighter, _socket) = Lighter::tracking(held, trades([10, 9], "")).await;
    let wallet = lighter.tracker.snapshot(WALLET).await.unwrap();
    assert_eq!(
        wallet.accounts[0].account.positions.len(),
        2,
        "raw, with closed ones"
    );

    let accounts = wallet.accounts.iter();
    let portfolio = Portfolio::new(accounts.map(|a| a.account.clone()).collect());
    assert_eq!(portfolio.positions().count(), 1);
    let fills = wallet
        .accounts
        .iter()
        .map(|a| (a.account.account_index, a.trades.entries.values()));
    assert_eq!(merge_trades(fills, 10).len(), 2);
}

#[tokio::test]
async fn viewers_are_told_when_coverage_changes() {
    let open = json!({"positions": {"1": {"market_id": 1, "position": "2", "sign": 1}}});
    let (mut lighter, socket) = Lighter::tracking(open, trades([], "")).await;
    let (_, mut updates) = lighter.tracker.watch(WALLET).await.unwrap();
    let mut resynced = |what: &str| {
        let mut seen = false;
        while let Ok(update) = updates.try_recv() {
            seen |= matches!(&*update, Update::Resync);
        }
        assert!(seen, "no resync after {what}");
    };

    drop(socket);
    lighter.until("the loss", |w| !w.accounts[0].live).await;
    resynced("the disconnect");

    let mut socket = lighter.socket().await;
    assert_eq!(socket.subscribed().await, MAIN);
    socket.send(json!({"type": "subscribed/account_all", "account": MAIN}));
    let wallet = lighter.until("the snapshot", |w| w.accounts[0].live).await;
    assert!(
        wallet.accounts[0].account.positions.is_empty(),
        "closed while offline"
    );
    resynced("the account snapshot");

    socket.send(json!({"type": "subscribed/user_stats", "channel": format!("user_stats:{MAIN}"), "stats": {}}));
    lighter
        .until("the stats", |w| w.accounts[0].stats_live)
        .await;
    resynced("the stats snapshot");
}

#[tokio::test]
async fn freed_slots_go_to_omitted_accounts_at_once() {
    let lighter = Lighter::start().await;
    lighter.accounts(OTHER, &(1000..1200).collect::<Vec<_>>());
    lighter.accounts(WALLET, &[MAIN]);
    lighter.tracker.subscribe(OTHER).await.unwrap();
    drive("the full wallet", async {
        while !lighter.tracker.snapshot(OTHER).await.unwrap().resolved {
            tokio::task::yield_now().await;
        }
    })
    .await;
    lighter.tracker.subscribe(WALLET).await.unwrap();
    lighter.until("the omission", |w| w.omitted == [MAIN]).await;

    lighter.tracker.unsubscribe(OTHER).await.unwrap();
    let freed = Instant::now();
    lighter
        .until("the pickup", |w| !w.accounts.is_empty())
        .await;
    assert!(
        freed.elapsed() < Duration::from_secs(60),
        "{:?}",
        freed.elapsed()
    );
}

#[tokio::test]
async fn retries_wait_behind_first_discoveries() {
    let lighter = Lighter::start().await;
    let wallets: Vec<String> = (0..6).map(|i| format!("0x{i:040x}")).collect();
    for wallet in &wallets {
        let failure = json!({"code": 29500, "message": "internal"});
        lighter.answer_with(&format!("account/{wallet}"), 500, failure);
        lighter.tracker.subscribe(wallet).await.unwrap();
    }
    pass(Duration::from_secs(300)).await;
    for wallet in &wallets {
        assert!(
            lighter.requested(&format!("account/{wallet}")) > 0,
            "{wallet}"
        );
    }
}
