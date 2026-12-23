use std::assert_matches;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lighter_wallet_tracker::data::lighter::{self, Error, Event, MarketKind};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

type Socket = WebSocketStream<TcpStream>;

/// Accepts one connection, greets it like Lighter and hands the socket to `script`.
async fn serve<F>(
    script: impl FnOnce(Socket) -> F + Send + 'static,
) -> (String, JoinHandle<F::Output>)
where
    F: Future<Output: Send + 'static> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.send(Message::text(r#"{"session_id":"s","type":"connected"}"#))
            .await
            .unwrap();
        script(ws).await
    });
    (url, server)
}

async fn next_json(ws: &mut Socket) -> Value {
    let message = ws.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn drain(mut events: Receiver<Event>) -> Vec<Event> {
    let mut received = Vec::new();
    while let Some(event) = events.recv().await {
        received.push(event);
    }
    received
}

/// Subscribes, receives `frames`, then a ping, and is closed like by a restarting Lighter server.
/// Returns the events, and the two subscribes and the pong the server got back.
async fn replay(frames: &'static str) -> (Vec<Event>, [Value; 3]) {
    let (url, server) = serve(async move |mut ws: Socket| {
        let subscribes = [next_json(&mut ws).await, next_json(&mut ws).await];
        for line in frames.lines() {
            ws.send(Message::text(line)).await.unwrap();
        }
        ws.send(Message::text(r#"{"type":"ping"}"#)).await.unwrap();
        let pong = next_json(&mut ws).await;
        ws.send(Message::text(r#"{"type":"shutdown","close_in_ms":7350}"#))
            .await
            .unwrap();
        let restart = CloseFrame {
            code: CloseCode::Restart,
            reason: "server shutting down".into(),
        };
        ws.close(Some(restart)).await.unwrap();
        let [account_all, user_stats] = subscribes;
        [account_all, user_stats, pong]
    })
    .await;
    let (connection, events) = lighter::connect(&url).await.unwrap();
    connection.subscribe(314233).unwrap();
    (drain(events).await, server.await.unwrap())
}

mod stream {
    use super::*;

    /// Real mainnet frames: a snapshot, a position delta, a spot fill, stats and an error.
    #[tokio::test]
    async fn delivers_a_recorded_session_in_order_until_the_server_restarts() {
        let (events, sent) = replay(include_str!("fixtures/ws.ndjson")).await;

        assert_eq!(
            sent,
            [
                json!({"type": "subscribe", "channel": "account_all/314233"}),
                json!({"type": "subscribe", "channel": "user_stats/314233"}),
                json!({"type": "pong"}),
            ]
        );
        let [
            Event::AccountAll {
                snapshot: true,
                data: snapshot,
                ..
            },
            Event::AccountAll {
                snapshot: false,
                data: delta,
                ..
            },
            Event::AccountAll {
                snapshot: false,
                data: spot,
                ..
            },
            Event::UserStats {
                snapshot: false,
                account: 314233,
                ..
            },
            Event::Error { code: 30005, .. },
            Event::Shutdown,
            Event::Disconnected(Error::Closed(reason)),
        ] = &events[..]
        else {
            panic!("unexpected events: {events:?}");
        };
        assert_eq!(snapshot.assets.as_ref().map(|a| a.len()), Some(3));
        assert_eq!(delta.assets, None, "null means unchanged");
        let fill = &spot.trades[&2049][0];
        assert_eq!((fill.market_kind, fill.taker_fee), (MarketKind::Spot, 273));
        assert_eq!(reason, "1012 server shutting down");
    }

    // Below, reaching `Shutdown` proves that the frame did not cost every wallet its connection.

    #[tokio::test]
    async fn survives_null_maps_and_reads_them_as_empty() {
        let (events, _) = replay(r#"{"type":"update/account_all","account":314233,"positions":null,"trades":null,"funding_histories":null}"#).await;
        assert_matches!(
            &events[..],
            [Event::AccountAll { data, .. }, Event::Shutdown, _]
                if data.positions.is_empty() && data.trades.is_empty()
        );
    }

    #[tokio::test]
    async fn survives_a_user_stats_snapshot_without_a_timestamp() {
        let (events, _) =
            replay(r#"{"type":"subscribed/user_stats","channel":"user_stats:314233","stats":{}}"#)
                .await;
        assert_matches!(
            &events[..],
            [Event::UserStats { snapshot: true, .. }, Event::Shutdown, _]
        );
    }

    #[tokio::test]
    async fn survives_asset_and_market_ids_above_65535() {
        let (events, _) = replay(r#"{"type":"update/account_all","account":314233,"assets":{"65536":{"asset_id":65536}},"trades":{"65536":[{"market_id":65536,"market_kind":"bo"}]}}"#).await;
        assert_matches!(
            &events[..],
            [Event::AccountAll { data, .. }, Event::Shutdown, _]
                if data.assets.as_ref().unwrap()[&65536].asset_id == 65536
                    && data.trades[&65536][0].market_id == 65536
        );
    }
}

mod connection {
    use super::*;

    #[tokio::test]
    async fn handshake_waits_through_a_ping_before_the_greeting() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::Ping(Default::default())).await.unwrap();
            ws.send(Message::text(r#"{"type":"connected"}"#))
                .await
                .unwrap();
            let _ = ws.next().await;
        });

        let connected = lighter::connect(&url).await;

        assert_matches!(connected, Ok(_));
    }

    #[tokio::test]
    async fn silent_link_is_dropped_as_stale_before_lighter_would_close_it() {
        let (url, _server) = serve(async |ws: Socket| {
            // Never reads, so pings go unanswered.
            std::future::pending::<()>().await;
            drop(ws);
        })
        .await;
        let (_connection, mut events) = lighter::connect(&url).await.unwrap();
        tokio::time::pause();
        let started = tokio::time::Instant::now();

        let event = events.recv().await;

        let waited = started.elapsed();
        assert_matches!(
            &event,
            Some(Event::Disconnected(Error::Closed(reason)))
                // Past the 90 s allowance, and inside the 2 minutes after which Lighter closes it.
                if reason == "no frames from server"
                    && (Duration::from_secs(90)..=Duration::from_secs(120)).contains(&waited),
            "after {waited:?}"
        );
    }

    #[tokio::test]
    async fn pings_keep_an_answering_link_open_past_the_stale_deadline() {
        let (url, _server) = serve(async |mut ws: Socket| {
            // Reading is what makes tungstenite answer each ping with a pong.
            while ws.next().await.is_some() {}
        })
        .await;
        let (_connection, mut events) = lighter::connect(&url).await.unwrap();
        tokio::time::pause();

        let quiet = tokio::time::timeout(Duration::from_secs(300), events.recv()).await;

        assert_matches!(quiet, Err(_), "the link was dropped");
    }

    #[tokio::test]
    async fn full_event_queue_delivers_what_was_queued_and_then_a_disconnect() {
        const CAPACITY: usize = 4096;
        let (url, server) = serve(async |mut ws: Socket| {
            for _ in 0..=CAPACITY {
                let update = r#"{"type":"update/account_all","account":8}"#;
                ws.feed(Message::text(update)).await.unwrap();
            }
            ws.flush().await.unwrap();
            // The reader drops its socket before waiting for space to report lag.
            let _ = ws.next().await;
        })
        .await;
        let (connection, events) = lighter::connect(&url).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        // The pump lets go of its side right after the socket.
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Checked before draining: the link is gone although nobody has read the disconnect.
        assert_matches!(connection.subscribe(8), Err(Error::Closed(_)));
        let events = drain(events).await;
        let queued = events
            .iter()
            .take_while(|event| matches!(event, Event::AccountAll { .. }))
            .count();
        assert_eq!(queued, CAPACITY);
        assert_matches!(
            &events[CAPACITY..],
            [Event::Disconnected(Error::Closed(reason))] if reason == "event consumer lagging"
        );
    }
}
