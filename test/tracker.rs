//! Drives the tracker against a mock Lighter over real sockets. Virtual time moves
//! only through `tick`, so pacing, backoff and timeouts pass quickly and repeatably.

use std::assert_matches;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lighter_wallet_tracker::data::lighter::Client;
use lighter_wallet_tracker::tracker::{Coverage, Error, TrackedAccount, Tracker, Update, Wallet};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant, advance};
use tokio_tungstenite::tungstenite::Message;

const WALLET: &str = "0xabcdefabcdefabcdefabcdefabcdefabcdefabcd";
const SHOUTED_WALLET: &str = "0xABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCD";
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
        let socket = lighter.stream_main(snapshot).await;
        lighter
            .until_main("the first sync", |a| a.stats_live && settled(a))
            .await;
        (lighter, socket)
    }

    /// `tracking` an account without any activity.
    async fn idle() -> (Self, Socket) {
        Self::tracking(json!({}), trades([], "")).await
    }

    /// A subscribed wallet whose discovery request waits for the returned sender.
    async fn discovering() -> (Self, oneshot::Sender<()>) {
        let lighter = Self::start().await;
        let key = format!("account/{WALLET}");
        lighter.accounts(WALLET, &[MAIN]);
        let release = lighter.hold(&key);
        lighter.tracker.subscribe(WALLET).await.unwrap();
        lighter.until_requested(&key, 1).await;
        (lighter, release)
    }

    /// A discovered wallet whose new connection has confirmed nothing yet.
    async fn connected(accounts: &[i64]) -> (Self, Socket) {
        let mut lighter = Self::start().await;
        lighter.accounts(WALLET, accounts);
        lighter.tracker.subscribe(WALLET).await.unwrap();
        let socket = lighter.socket().await;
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

    /// The next connection, with MAIN subscribed and confirmed by `snapshot`.
    async fn stream_main(&mut self, snapshot: Value) -> Socket {
        let mut socket = self.socket().await;
        assert_eq!(socket.subscribed().await, MAIN);
        socket.acknowledge(MAIN, snapshot);
        socket
    }

    async fn wallet(&self) -> Wallet {
        self.tracker.snapshot(WALLET).await.unwrap()
    }

    async fn until(&self, what: &str, ready: impl Fn(&Wallet) -> bool) -> Wallet {
        for _ in 0..PATIENCE {
            let wallet = self.wallet().await;
            if ready(&wallet) {
                return wallet;
            }
            tick(STEP).await;
        }
        let wallet = self.tracker.snapshot(WALLET).await;
        panic!("timed out waiting for {what}: {wallet:#?}");
    }

    async fn until_main(
        &self,
        what: &str,
        ready: impl Fn(&TrackedAccount) -> bool,
    ) -> TrackedAccount {
        let mut wallet = self.until(what, |w| ready(&w.accounts[0])).await;
        wallet.accounts.swap_remove(0)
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

/// Snapshot fields with one fill of MAIN.
fn with_fill(id: i64) -> Value {
    json!({"trades": {"0": [fill(id, MAIN)]}})
}

fn trades(ids: impl IntoIterator<Item = i64>, next: &str) -> Value {
    let fills: Vec<_> = ids.into_iter().map(|id| fill(id, MAIN)).collect();
    json!({"code": 200, "trades": fills, "next_cursor": next})
}

fn fill_ids(account: &TrackedAccount) -> Vec<i64> {
    account.trades.entries.keys().copied().collect()
}

/// The fills held and the flag that vouches for them.
fn history(account: &TrackedAccount) -> (Vec<i64>, Coverage) {
    (fill_ids(account), account.trades.coverage)
}

fn sizes(account: &TrackedAccount) -> Vec<String> {
    let positions = account.account.positions.iter();
    positions.map(|p| p.position.to_string()).collect()
}

/// A snapshot where market 0 last traded long before market 1.
fn quiet_market() -> Value {
    json!({"trades": {"0": [fill(10, MAIN)], "1": [fill(150, MAIN)]}})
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

/// Whether viewers were told to watch again since the last look.
fn resynced(updates: &mut broadcast::Receiver<Arc<Update>>) -> bool {
    let mut seen = false;
    while let Ok(update) = updates.try_recv() {
        seen |= matches!(&*update, Update::Resync);
    }
    seen
}

mod subscribing {
    use super::*;

    #[tokio::test]
    async fn starts_tracking_once_in_any_case_before_lighter_answers() {
        let lighter = Lighter::start().await;
        let tracker = &lighter.tracker;
        let _held = lighter.hold(&format!("account/{WALLET}"));

        let (first, second, third) = drive("the subscribes", async {
            tokio::join!(
                tracker.subscribe(WALLET),
                tracker.subscribe(SHOUTED_WALLET),
                tracker.subscribe(WALLET),
            )
        })
        .await;

        let mut started = [first, second, third].map(Result::unwrap);
        started.sort_unstable();
        assert_eq!(started, [false, false, true]);
        assert_eq!(tracker.list().await.unwrap(), [WALLET]);
        let wallet = tracker.snapshot(SHOUTED_WALLET).await.unwrap();
        assert_eq!(wallet.address, WALLET);
        assert!(
            !wallet.resolved && wallet.accounts.is_empty(),
            "{wallet:#?}"
        );
    }

    #[tokio::test]
    async fn rejects_an_invalid_address() {
        let lighter = Lighter::start().await;

        let result = lighter.tracker.subscribe("0x12").await;

        assert_eq!(result, Err(Error::InvalidAddress));
    }
}

mod unsubscribing {
    use super::*;

    #[tokio::test]
    async fn forgets_the_wallet_and_ignores_a_discovery_that_finishes_later() {
        let (mut lighter, release) = Lighter::discovering().await;

        let first = lighter.tracker.unsubscribe(WALLET).await;
        let second = lighter.tracker.unsubscribe(WALLET).await;
        assert_eq!((first, second), (Ok(true), Ok(false)));
        let gone = lighter.tracker.snapshot(WALLET).await;
        assert_eq!(gone.unwrap_err(), Error::NotSubscribed);

        release.send(()).unwrap();
        pass(Duration::from_secs(5)).await;

        let tracked = lighter.tracker.list().await.unwrap();
        let connected = lighter.sockets.try_recv().is_ok();
        assert_eq!((tracked, connected), (vec![], false));
    }

    #[tokio::test]
    async fn discards_a_discovery_in_flight_before_a_resubscribe() {
        let (lighter, release) = Lighter::discovering().await;

        lighter.tracker.unsubscribe(WALLET).await.unwrap();
        lighter.accounts(WALLET, &[SUB]);
        lighter.tracker.subscribe(WALLET).await.unwrap();
        drop(release);

        let wallet = lighter
            .until("fresh discovery", |w| {
                w.accounts.iter().any(|a| a.account.account_index == SUB)
            })
            .await;
        assert_eq!(wallet.accounts.len(), 1, "{wallet:#?}");
    }

    #[tokio::test]
    async fn stops_and_restarts_one_wallet_on_the_shared_connection() {
        let mut lighter = Lighter::start().await;
        lighter.accounts(WALLET, &[MAIN]);
        lighter.accounts(OTHER, &[SUB]);
        lighter.tracker.subscribe(OTHER).await.unwrap();
        lighter.tracker.subscribe(WALLET).await.unwrap();
        let mut socket = lighter.socket().await;
        let mut streamed = [socket.subscribed().await, socket.subscribed().await];
        streamed.sort_unstable();
        assert_eq!(streamed, [MAIN, SUB]);
        for account in streamed {
            socket.acknowledge(account, json!({}));
        }
        lighter
            .until("the wallet", |w| w.accounts.first().is_some_and(|a| a.live))
            .await;

        lighter.tracker.unsubscribe(WALLET).await.unwrap();
        assert_eq!(socket.request().await, ("unsubscribe".to_owned(), MAIN));

        lighter.tracker.subscribe(WALLET).await.unwrap();
        assert_eq!(socket.request().await, ("subscribe".to_owned(), MAIN));
    }

    #[tokio::test]
    async fn last_wallet_closes_its_viewers_and_the_connection() {
        let (lighter, mut socket) = Lighter::idle().await;
        let (_, mut updates) = lighter.tracker.watch(WALLET).await.unwrap();

        lighter.tracker.unsubscribe(WALLET).await.unwrap();

        let closed = updates.recv().await.unwrap_err();
        assert_eq!(closed, broadcast::error::RecvError::Closed);
        socket.closed().await;
    }
}

mod merging {
    use super::*;

    fn balances(account: &TrackedAccount) -> Vec<String> {
        let assets = account.account.assets.iter();
        assets.map(|a| a.balance.to_string()).collect()
    }

    #[tokio::test]
    async fn deltas_change_only_what_they_name_on_their_own_account() {
        let (lighter, mut socket) = Lighter::connected(&[MAIN, SUB]).await;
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

        // The last message sent, so everything before it is applied too.
        let wallet = lighter
            .until("both deltas", |w| {
                balances(&w.accounts[1]).last().is_some_and(|b| b == "31")
            })
            .await;
        let (main, sub) = (&wallet.accounts[0], &wallet.accounts[1]);

        assert_eq!(
            [sizes(main), sizes(sub)],
            [["1", "0.123456789012345678"], ["1", "5"]]
        );
        assert_eq!([balances(main), balances(sub)], [["2", "30"], ["2", "31"]]);
        // Both keep the internal fill 50. The stranger's 52 and the binary option 53 are dropped.
        assert_eq!([fill_ids(main), fill_ids(sub)], [vec![50, 51], vec![50]]);
        assert_eq!(main.funding.entries[&9].change.to_string(), "-0.000012");
        let stats = main.stats.as_ref().unwrap();
        assert_eq!(stats.collateral.to_string(), "10.5");
    }
}

mod backfill {
    use super::*;

    #[tokio::test]
    async fn joins_rest_with_what_streamed_meanwhile_and_takes_the_rest_copy() {
        let mut lighter = Lighter::start().await;
        let key = format!("trades/{MAIN}");
        lighter.accounts(WALLET, &[MAIN]);
        let mut page = trades([101, 100, 99], "");
        page["trades"][0]["bid_account_pnl"] = json!("12.5");
        lighter.answer(&key, page);
        let payment = |id: i64| json!({"funding_id": id, "market_id": 1, "change": "-0.5"});
        lighter.answer(
            &format!("positionFunding/{MAIN}"),
            json!({"code": 200, "position_fundings": [payment(9), payment(8)]}),
        );
        let release = lighter.hold(&key);
        lighter.tracker.subscribe(WALLET).await.unwrap();
        let mut streamed = with_fill(100);
        streamed["funding_histories"] = json!({"1": [payment(9)]});
        let socket = lighter.stream_main(streamed).await;
        lighter.until_requested(&key, 1).await;
        socket.fills(MAIN, &[fill(101, MAIN), fill(102, MAIN)]);
        let main = lighter
            .until_main("streamed fills", |a| a.trades.entries.len() == 3)
            .await;
        assert_eq!(main.trades.coverage, Coverage::Syncing);

        release.send(()).unwrap();

        let main = lighter.until_main("the backfill", settled).await;
        assert_eq!(
            history(&main),
            (vec![99, 100, 101, 102], Coverage::Continuous)
        );
        let pnl = main.trades.entries[&101].bid_account_pnl;
        assert_eq!(pnl.unwrap().to_string(), "12.5");
        let payments: Vec<_> = main.funding.entries.keys().copied().collect();
        assert_eq!(
            (payments, main.funding.coverage),
            (vec![8, 9], Coverage::Continuous)
        );
    }

    #[tokio::test]
    async fn quiet_markets_old_fill_leaves_no_hole_at_first_or_after_a_reconnect() {
        let (mut lighter, socket) =
            Lighter::tracking(quiet_market(), trades(51..=150, "older")).await;
        let whole = ((51..=150).collect(), Coverage::Continuous);
        let wallet = lighter.wallet().await;
        assert_eq!(history(&wallet.accounts[0]), whole, "first sync");

        drop(socket);
        let _socket = lighter.stream_main(quiet_market()).await;

        let main = lighter
            .until_main("the resync", |a| a.live && settled(a))
            .await;
        assert_eq!(history(&main), whole, "after the reconnect");
    }

    #[tokio::test]
    async fn quiet_market_cannot_mask_rest_lag_on_an_active_one() {
        let (lighter, _socket) = Lighter::tracking(quiet_market(), trades([120], "")).await;

        let wallet = lighter.wallet().await;

        assert_eq!(wallet.accounts[0].trades.coverage, Coverage::Gap);
    }
}

mod reconnect {
    use super::*;

    #[tokio::test]
    async fn restores_missed_fills_and_drops_positions_closed_offline() {
        let key = format!("trades/{MAIN}");
        let mut held = with_fill(10);
        held["positions"] = json!({"1": {"market_id": 1, "position": "2", "sign": 1}});
        let (mut lighter, socket) = Lighter::tracking(held, trades([10], "")).await;
        lighter.answer(&key, trades(30..=40, "older"));
        lighter.answer(&format!("{key}/older"), trades(5..30, "oldest"));

        drop(socket);
        let wallet = lighter.until("the loss", |w| !w.accounts[0].live).await;
        assert!(wallet.error.is_some(), "the loss is not reported");
        let main = &wallet.accounts[0];
        assert_eq!(main.trades.coverage, Coverage::Syncing);
        assert_eq!(sizes(main), ["2"]);

        let _socket = lighter.stream_main(with_fill(40)).await;
        let wallet = lighter
            .until("the backfill", |w| {
                w.accounts[0].trades.coverage == Coverage::Continuous
            })
            .await;
        assert_eq!(fill_ids(&wallet.accounts[0]), (5..=40).collect::<Vec<_>>());
        assert_eq!(sizes(&wallet.accounts[0]), [""; 0]);
        assert_eq!(wallet.error, None);
        let pages = ["older", "oldest"].map(|c| lighter.requested(&format!("{key}/{c}")));
        assert_eq!(pages, [1, 0], "requests per older page");
    }

    #[tokio::test]
    async fn connection_that_confirms_nothing_is_replaced_with_growing_delays() {
        let (mut lighter, mut silent) = Lighter::connected(&[MAIN]).await;
        silent.subscribed().await;
        silent.closed().await;
        let error = lighter.wallet().await.error.unwrap();
        assert!(error.contains("not acknowledged"), "{error}");
        let mut socket = lighter.socket().await;
        assert_eq!(socket.subscribed().await, MAIN);

        let mut waits = Vec::new();
        for _ in 0..3 {
            let lost = Instant::now();
            drop(socket);
            socket = lighter.socket().await;
            waits.push(lost.elapsed());
        }

        // The silent connection already counts as the first loss.
        let least = [2, 4, 8].map(Duration::from_secs);
        assert!(
            waits.iter().zip(&least).all(|(wait, least)| wait >= least),
            "waited {waits:?}, expected at least {least:?}"
        );
    }

    #[tokio::test]
    async fn healthy_connection_resets_the_backoff_on_unsubscribe() {
        let (mut lighter, mut socket) = Lighter::idle().await;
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

        let waited = asked.elapsed();
        assert!(waited < Duration::from_secs(5), "waited {waited:?}");
    }
}

mod draining {
    use super::*;

    #[tokio::test]
    async fn old_connection_streams_until_its_replacement_takes_over() {
        let (mut lighter, mut socket) = Lighter::idle().await;

        socket.send(json!({"type": "shutdown", "close_in_ms": 7000}));
        socket.fills(MAIN, &[fill(20, MAIN)]);
        let main = lighter
            .until_main("the fill", |a| !a.trades.entries.is_empty())
            .await;
        assert!(main.live, "{main:#?}");

        let mut replacement = lighter.socket().await;
        assert_eq!(replacement.subscribed().await, MAIN);
        socket.closed().await;
        replacement.acknowledge(MAIN, json!({}));
        let main = lighter.until_main("the switch", |a| a.live).await;
        assert_eq!(fill_ids(&main), [20]);
    }
}

mod acknowledgement {
    use super::*;

    #[tokio::test]
    async fn unconfirmed_account_is_asked_again_without_disturbing_the_rest() {
        let (lighter, mut socket) = Lighter::connected(&[MAIN, SUB]).await;
        let served = socket.subscribed().await;
        let ignored = socket.subscribed().await;
        socket.acknowledge(served, json!({}));
        socket.send(json!({"type":"subscribed/user_stats","channel":format!("user_stats:{ignored}"),"timestamp":1,"stats":{}}));
        socket.send(json!({"error": {"code": 30005, "message": "Invalid Channel"}}));
        let wallet = lighter.until("an error", |w| w.error.is_some()).await;
        let error = wallet.error.unwrap();
        assert!(error.contains("30005"), "{error}");

        let requests = [socket.request().await, socket.request().await];
        // Mainnet rejects a repeated subscribe on the confirmed stats channel.
        let expected = ["unsubscribe", "subscribe"].map(|kind| (kind.to_owned(), ignored));
        assert_eq!(requests, expected);

        socket.acknowledge(ignored, json!({}));
        let wallet = lighter
            .until("both accounts", |w| {
                w.accounts.iter().all(|a| a.live && a.stats_live)
            })
            .await;
        assert_eq!(wallet.error, None);
    }

    #[tokio::test]
    async fn retries_queue_behind_accounts_never_asked_for() {
        let accounts: Vec<i64> = (MAIN..MAIN + 100).collect();
        let (_lighter, mut socket) = Lighter::connected(&accounts).await;
        let mut asked = Vec::new();

        while asked.len() < accounts.len() {
            let (kind, account) = socket.request().await;
            if kind != "subscribe" {
                continue;
            }
            // Only the first account goes live. The others confirm stats alone and time out.
            if asked.is_empty() {
                socket.acknowledge(account, json!({}));
            } else {
                socket.send(json!({"type":"subscribed/user_stats","channel":format!("user_stats:{account}"),"stats":{}}));
            }
            asked.push(account);
        }

        asked.sort_unstable();
        asked.dedup();
        assert_eq!(
            asked.len(),
            accounts.len(),
            "distinct accounts in the first 100 requests"
        );
    }

    /// Such a snapshot belongs to an earlier subscription that has since been cancelled.
    #[tokio::test]
    async fn snapshot_arriving_before_its_request_confirms_nothing() {
        let (lighter, mut socket) = Lighter::connected(&[MAIN, SUB]).await;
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
                let wallet = lighter.wallet().await;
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
    async fn healthy_wallet_ignores_unrelated_errors() {
        let (lighter, socket) = Lighter::idle().await;

        socket.send(json!({"error": {"code": 30003, "message": "Already Subscribed"}}));
        socket.fills(MAIN, &[fill(1, MAIN)]);

        let wallet = lighter
            .until("frame after error", |w| {
                w.accounts[0].trades.entries.contains_key(&1)
            })
            .await;
        let main = &wallet.accounts[0];
        assert_eq!(
            (main.live, main.stats_live, wallet.error),
            (true, true, None)
        );
    }
}

mod reconciliation {
    use super::*;

    #[tokio::test]
    async fn adds_a_new_subaccount_and_keeps_the_streamed_portfolio() {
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

        assert!(wallet.accounts[0].live, "{wallet:#?}");
        let main = &wallet.accounts[0].account;
        assert_eq!(
            [
                main.collateral,
                main.cross_asset_value,
                main.total_asset_value,
                main.available_balance,
            ],
            [100, 90, 110, 80].map(Into::into)
        );
        assert_eq!(sizes(&wallet.accounts[0]), ["5"]);
    }

    #[tokio::test]
    async fn closes_the_gap_an_empty_rest_history_left_after_a_reconnect() {
        let key = format!("trades/{MAIN}");
        let (mut lighter, socket) = Lighter::tracking(with_fill(10), trades([10], "")).await;
        lighter.answer(&key, trades([], ""));
        drop(socket);
        let _socket = lighter.stream_main(with_fill(40)).await;
        let main = lighter.until_main("the backfill", settled).await;
        assert_eq!((main.live, main.trades.coverage), (true, Coverage::Gap));

        lighter.answer(&key, trades(10..=40, ""));
        pass(Duration::from_secs(300)).await;

        let main = lighter
            .until_main("reconciliation", |a| {
                a.trades.coverage == Coverage::Continuous
            })
            .await;
        assert_eq!(fill_ids(&main), (10..=40).collect::<Vec<_>>());
    }
}

mod discovery {
    use super::*;

    /// Lighter refuses to look up `wallet` until its accounts are set.
    async fn subscribe_failing(lighter: &Lighter, wallet: &str, status: u16, code: i64) {
        let body = json!({"code": code, "message": "refused"});
        lighter.answer_with(&format!("account/{wallet}"), status, body);
        lighter.tracker.subscribe(wallet).await.unwrap();
    }

    #[tokio::test]
    async fn retry_resolves_the_wallet_and_starts_the_stream() {
        let mut lighter = Lighter::start().await;
        subscribe_failing(&lighter, WALLET, 429, 23000).await;
        let wallet = lighter.until("the failure", |w| w.error.is_some()).await;
        assert!(!wallet.resolved, "{wallet:#?}");

        lighter.accounts(WALLET, &[MAIN]);

        let wallet = lighter.until("a retry", |w| w.resolved).await;
        assert_eq!((wallet.error, wallet.accounts.len()), (None, 1));
        let mut socket = lighter.socket().await;
        assert_eq!(socket.subscribed().await, MAIN);
    }

    #[tokio::test]
    async fn retry_takes_priority_over_history() {
        let accounts: Vec<i64> = (100..118).collect();
        let (lighter, mut socket) = Lighter::connected(&accounts).await;
        for _ in &accounts {
            let id = socket.subscribed().await;
            socket.acknowledge(id, json!({}));
        }
        let key = format!("account/{OTHER}");
        subscribe_failing(&lighter, OTHER, 429, 23000).await;
        lighter.until_requested(&key, 1).await;

        lighter.accounts(OTHER, &[SUB]);
        let failed = Instant::now();
        drive_by(Duration::from_millis(250), "the retry", async {
            while !lighter.tracker.snapshot(OTHER).await.unwrap().resolved {
                tokio::task::yield_now().await;
            }
        })
        .await;

        let waited = failed.elapsed();
        assert!(waited < Duration::from_secs(30), "waited {waited:?}");
    }

    #[tokio::test]
    async fn repeated_failure_does_not_starve_other_wallets() {
        // REST trails the stream at first, which leaves a gap for reconciliation to close.
        let (lighter, _socket) = Lighter::tracking(with_fill(40), trades([10], "")).await;
        lighter.answer(&format!("trades/{MAIN}"), trades(10..=40, ""));
        let failing = format!("account/{OTHER}");
        // Two of them, so one is always queued or in flight.
        for wallet in [OTHER, "0x2222222222222222222222222222222222222222"] {
            subscribe_failing(&lighter, wallet, 500, 29500).await;
        }

        pass(Duration::from_secs(900)).await;

        let coverage = lighter.wallet().await.accounts[0].trades.coverage;
        let attempts = lighter.requested(&failing);
        assert!(
            coverage == Coverage::Continuous && attempts > 1,
            "{coverage:?} after {attempts} failing attempts"
        );
    }

    #[tokio::test]
    async fn retries_do_not_pile_up_during_an_outage() {
        let lighter = Lighter::start().await;
        let wallets: Vec<String> = (0..12).map(|i| format!("0x{i:040x}")).collect();
        for wallet in &wallets {
            subscribe_failing(&lighter, wallet, 500, 29500).await;
        }
        pass(Duration::from_secs(900)).await;
        let asked = |wallet: &String| lighter.requested(&format!("account/{wallet}"));
        let during: Vec<_> = wallets.iter().map(asked).collect();
        for wallet in &wallets {
            lighter.accounts(wallet, &[]);
        }

        // Shorter than the five minutes after which a resolved wallet is looked up again.
        pass(Duration::from_secs(280)).await;

        let after = wallets.iter().map(asked);
        let most = after
            .zip(during)
            .map(|(after, during)| after - during)
            .max();
        assert_eq!(most, Some(1), "lookups of one wallet once Lighter was back");
    }

    #[tokio::test]
    async fn retries_wait_behind_first_discoveries() {
        let lighter = Lighter::start().await;
        let mut wallets: Vec<String> = (0..6).map(|i| format!("0x{i:040x}")).collect();
        for wallet in &wallets {
            subscribe_failing(&lighter, wallet, 500, 29500).await;
        }

        pass(Duration::from_secs(300)).await;

        wallets.retain(|wallet| lighter.requested(&format!("account/{wallet}")) == 0);
        assert!(wallets.is_empty(), "never asked for {wallets:?}");
    }
}

/// Late arrivals only add time, so the lower bounds hold on a slow machine too.
mod pacing {
    use super::*;

    #[tokio::test]
    async fn first_sync_spaces_subscribes_by_700_ms_and_requests_by_2_seconds() {
        let mut lighter = Lighter::start().await;
        lighter.accounts(WALLET, &(1..=6).collect::<Vec<_>>());
        let started = Instant::now();
        lighter.tracker.subscribe(WALLET).await.unwrap();
        let mut socket = lighter.socket().await;
        let mut subscribes = Vec::new();
        for _ in 0..6 {
            let account = socket.subscribed().await;
            subscribes.push(started.elapsed());
            socket.acknowledge(account, json!({}));
        }
        lighter
            .until("every backfill", |w| w.accounts.iter().all(settled))
            .await;
        let rest = lighter.rest.lock().unwrap();
        let requests: Vec<_> = rest.requests.iter().map(|(at, _)| *at - started).collect();

        let spaced = |times: &[Duration], gap: Duration| {
            (0..).zip(times).all(|(n, at)| *at + STEP >= n * gap)
        };
        assert!(
            spaced(&subscribes, Duration::from_millis(700)),
            "subscribes at {subscribes:?}"
        );
        assert!(
            spaced(&requests, Duration::from_secs(2)),
            "requests at {requests:?}"
        );
        // One discovery, then fills and funding of each account.
        assert_eq!(requests.len(), 1 + 2 * 6, "{:#?}", rest.requests);
    }
}

mod limits {
    use super::*;

    #[tokio::test]
    async fn account_beyond_the_upstream_limit_stays_listed_after_a_short_answer() {
        let lighter = Lighter::start().await;
        let key = format!("account/{WALLET}");
        lighter.accounts(WALLET, &(1..=201).collect::<Vec<_>>());
        lighter.tracker.subscribe(WALLET).await.unwrap();
        let wallet = lighter.until("the accounts", |w| w.resolved).await;
        assert_eq!((wallet.accounts.len(), wallet.omitted), (200, vec![201]));

        lighter.accounts(WALLET, &[]);
        pass(Duration::from_secs(330)).await;

        let lookups = lighter.requested(&key);
        assert_eq!((lookups, lighter.wallet().await.omitted), (2, vec![201]));
    }

    #[tokio::test]
    async fn freed_slots_go_to_omitted_accounts_at_once() {
        let lighter = Lighter::start().await;
        lighter.accounts(OTHER, &(1000..1200).collect::<Vec<_>>());
        lighter.accounts(WALLET, &[MAIN]);
        lighter.tracker.subscribe(OTHER).await.unwrap();
        lighter.tracker.subscribe(WALLET).await.unwrap();
        lighter.until("the omission", |w| w.omitted == [MAIN]).await;

        lighter.tracker.unsubscribe(OTHER).await.unwrap();
        let freed = Instant::now();
        lighter
            .until("the pickup", |w| !w.accounts.is_empty())
            .await;

        let waited = freed.elapsed();
        assert!(waited < Duration::from_secs(60), "waited {waited:?}");
    }
}

mod shutdown {
    use super::*;

    #[tokio::test]
    async fn stops_every_handle_and_closes_the_connection() {
        let (lighter, mut socket) = Lighter::idle().await;

        lighter.tracker.clone().shutdown().await;

        assert_eq!(lighter.tracker.list().await, Err(Error::Stopped));
        socket.closed().await;
        drive("a second shutdown", lighter.tracker.shutdown()).await;
    }

    #[tokio::test]
    async fn happens_when_the_last_handle_is_dropped() {
        let (lighter, mut socket) = Lighter::idle().await;

        // The rest of `lighter` stays, and with it the manual clock.
        drop(lighter.tracker);

        socket.closed().await;
    }
}

mod viewers {
    use super::*;

    #[tokio::test]
    async fn each_get_every_fill_once_and_can_leave_without_ending_the_tracking() {
        let (lighter, socket) = Lighter::idle().await;
        let (_, mut first) = lighter.tracker.watch(WALLET).await.unwrap();
        let (_, mut second) = lighter.tracker.watch(WALLET).await.unwrap();
        drop(lighter.tracker.watch(WALLET).await.unwrap());

        socket.fills(MAIN, &[fill(1, MAIN)]);
        socket.fills(MAIN, &[fill(1, MAIN), fill(2, MAIN)]);
        lighter
            .until_main("two fills", |a| a.trades.entries.len() == 2)
            .await;

        assert_eq!(
            [new_fills(&mut first), new_fills(&mut second)],
            [[1, 2], [1, 2]]
        );

        drop((first, second));
        assert_eq!(lighter.tracker.list().await.unwrap(), [WALLET]);
    }

    #[tokio::test]
    async fn slow_one_lags_and_resumes_from_a_fresh_watch() {
        let (lighter, socket) = Lighter::idle().await;
        let (_, mut lagging) = lighter.tracker.watch(WALLET).await.unwrap();
        for id in 1..=300 {
            socket.fills(MAIN, &[fill(id, MAIN)]);
        }
        lighter
            .until_main("300 fills", |a| a.trades.entries.len() == 300)
            .await;
        assert_matches!(
            lagging.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        );

        let (wallet, mut fresh) = lighter.tracker.watch(WALLET).await.unwrap();
        socket.fills(MAIN, &[fill(301, MAIN)]);
        lighter
            .until_main("next fill", |a| a.trades.entries.len() == 301)
            .await;

        let held = wallet.accounts[0].trades.entries.len();
        assert_eq!((held, new_fills(&mut fresh)), (300, vec![301]));
    }

    #[tokio::test]
    async fn resync_after_a_disconnect_and_after_each_snapshot() {
        let (mut lighter, socket) = Lighter::idle().await;
        let (_, mut updates) = lighter.tracker.watch(WALLET).await.unwrap();

        drop(socket);
        lighter.until_main("the loss", |a| !a.live).await;
        assert!(resynced(&mut updates), "no resync after the disconnect");

        let mut socket = lighter.socket().await;
        socket.subscribed().await;
        // A finished backfill resyncs too, which would hide a missing one here.
        let release = lighter.hold(&format!("trades/{MAIN}"));
        let (_, mut updates) = lighter.tracker.watch(WALLET).await.unwrap();
        socket.send(json!({"type": "subscribed/account_all", "account": MAIN}));
        lighter.until_main("the snapshot", |a| a.live).await;
        assert!(
            resynced(&mut updates),
            "no resync after the account snapshot"
        );

        release.send(()).unwrap();
        lighter.until_main("the backfill", settled).await;
        let (_, mut updates) = lighter.tracker.watch(WALLET).await.unwrap();
        socket.send(json!({"type": "subscribed/user_stats", "channel": format!("user_stats:{MAIN}"), "stats": {}}));
        lighter.until_main("the stats", |a| a.stats_live).await;
        assert!(resynced(&mut updates), "no resync after the stats snapshot");
    }
}

mod core_views {
    use lighter_wallet_tracker::core::{Portfolio, merge_trades};

    use super::*;

    #[tokio::test]
    async fn portfolio_drops_closed_positions_and_recent_trades_merge_the_fills() {
        let held = json!({
            "positions": {"0": {"position": "0"}, "1": {"market_id": 1, "position": "2", "sign": 1, "position_value": "10"}},
            "trades": {"0": [fill(10, MAIN)]},
        });
        let (lighter, _socket) = Lighter::tracking(held, trades([10, 9], "")).await;
        let wallet = lighter.wallet().await;
        assert_eq!(sizes(&wallet.accounts[0]), ["0", "2"]);

        let accounts = wallet.accounts.iter();
        let fills = accounts.map(|a| (a.account.account_index, a.trades.entries.values()));
        assert_eq!(merge_trades(fills, None, 10).len(), 2);

        let accounts = wallet.accounts.into_iter().map(|a| a.account);
        let portfolio = Portfolio::new(accounts.collect());
        assert_eq!(portfolio.positions().count(), 1);
    }
}
