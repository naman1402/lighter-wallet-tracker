use std::assert_matches;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lighter_wallet_tracker::data::lighter::{self, AccountAll, Error, Event, MarketKind};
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

/// What the client received, and what the server got back from it.
struct Session {
    events: Vec<Event>,
    subscribes: [Value; 2],
    pong: Value,
}

/// Subscribes, receives `frames`, then a ping, and is closed like by a restarting Lighter server.
async fn replay(frames: &'static str) -> Session {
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
        (subscribes, pong)
    })
    .await;
    let (connection, events) = lighter::connect(&url).await.unwrap();
    connection.subscribe(314233).unwrap();
    let events = drain(events).await;
    let (subscribes, pong) = server.await.unwrap();
    Session {
        events,
        subscribes,
        pong,
    }
}

mod stream {
    use super::*;

    /// Real mainnet frames: a snapshot, a position delta, a spot fill, stats and an error.
    const RECORDED: &str = include_str!("fixtures/ws.ndjson");

    fn account_all(event: &Event) -> &AccountAll {
        match event {
            Event::AccountAll { data, .. } => data,
            other => panic!("expected AccountAll, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn subscribes_to_both_channels_of_the_account() {
        let session = replay(RECORDED).await;
        assert_eq!(
            session.subscribes,
            [
                json!({"type": "subscribe", "channel": "account_all/314233"}),
                json!({"type": "subscribe", "channel": "user_stats/314233"}),
            ]
        );
    }

    #[tokio::test]
    async fn answers_a_ping_with_a_pong() {
        let session = replay(RECORDED).await;
        assert_eq!(session.pong, json!({"type": "pong"}));
    }

    #[tokio::test]
    async fn delivers_every_frame_in_order_and_marks_only_the_snapshot() {
        let session = replay(RECORDED).await;
        assert_matches!(
            &session.events[..],
            [
                Event::AccountAll { snapshot: true, .. },
                Event::AccountAll {
                    snapshot: false,
                    ..
                },
                Event::AccountAll {
                    snapshot: false,
                    ..
                },
                Event::UserStats {
                    snapshot: false,
                    ..
                },
                Event::Error { .. },
                Event::Shutdown,
                Event::Disconnected(_),
            ]
        );
    }

    #[tokio::test]
    async fn snapshot_carries_every_asset() {
        let session = replay(RECORDED).await;
        let assets = &account_all(&session.events[0]).assets;
        assert_eq!(assets.as_ref().map(|a| a.len()), Some(3), "{assets:?}");
    }

    #[tokio::test]
    async fn null_assets_on_a_delta_mean_unchanged() {
        let session = replay(RECORDED).await;
        assert_eq!(account_all(&session.events[1]).assets, None);
    }

    #[tokio::test]
    async fn spot_fill_arrives_under_its_market() {
        let session = replay(RECORDED).await;
        let trades = &account_all(&session.events[2]).trades;
        assert_eq!(trades[&2049][0].market_kind, MarketKind::Spot);
    }

    #[tokio::test]
    async fn user_stats_name_the_account_of_their_channel() {
        let session = replay(RECORDED).await;
        assert_matches!(
            session.events[3],
            Event::UserStats {
                account: 314233,
                ..
            }
        );
    }

    #[tokio::test]
    async fn rejected_request_keeps_its_error_code() {
        let session = replay(RECORDED).await;
        assert_matches!(session.events[4], Event::Error { code: 30005, .. });
    }

    #[tokio::test]
    async fn spot_fill_keeps_its_taker_fee() {
        let session = replay(RECORDED).await;
        assert_eq!(
            account_all(&session.events[2]).trades[&2049][0].taker_fee,
            273
        );
    }

    #[tokio::test]
    async fn server_restart_ends_with_the_close_reason() {
        let session = replay(RECORDED).await;
        assert_matches!(
            session.events.last(),
            Some(Event::Disconnected(Error::Closed(reason))) if reason == "1012 server shutting down"
        );
    }

    // Below, reaching `Shutdown` proves that the frame did not cost every wallet its connection.

    #[tokio::test]
    async fn survives_null_maps_and_reads_them_as_empty() {
        let session = replay(r#"{"type":"update/account_all","account":314233,"positions":null,"trades":null,"funding_histories":null}"#).await;
        assert_matches!(
            &session.events[..],
            [Event::AccountAll { data, .. }, Event::Shutdown, _]
                if data.positions.is_empty() && data.trades.is_empty()
        );
    }

    #[tokio::test]
    async fn survives_a_user_stats_snapshot_without_a_timestamp() {
        let session =
            replay(r#"{"type":"subscribed/user_stats","channel":"user_stats:314233","stats":{}}"#)
                .await;
        assert_matches!(
            &session.events[..],
            [Event::UserStats { snapshot: true, .. }, Event::Shutdown, _]
        );
    }

    #[tokio::test]
    async fn survives_an_asset_id_above_65535() {
        let session = replay(r#"{"type":"update/account_all","account":314233,"assets":{"65536":{"asset_id":65536}}}"#).await;
        assert_matches!(
            &session.events[..],
            [Event::AccountAll { data, .. }, Event::Shutdown, _]
                if data.assets.as_ref().unwrap()[&65536].asset_id == 65536
        );
    }

    #[tokio::test]
    async fn survives_a_market_id_above_65535() {
        let session = replay(r#"{"type":"update/account_all","account":314233,"trades":{"65536":[{"market_id":65536,"market_kind":"bo"}]}}"#).await;
        assert_matches!(
            &session.events[..],
            [Event::AccountAll { data, .. }, Event::Shutdown, _]
                if data.trades[&65536][0].market_id == 65536
        );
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
}

mod handshake {
    use super::*;

    #[tokio::test]
    async fn waits_through_a_ping_before_the_greeting() {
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
}

mod keepalive {
    use super::*;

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
}

mod full_event_queue {
    use super::*;

    const CAPACITY: usize = 4096;

    #[tokio::test]
    async fn subscribing_fails_once_the_link_is_dropped() {
        let (url, server) = serve(async |mut ws: Socket| {
            for _ in 0..=CAPACITY {
                let update = r#"{"type":"update/account_all","account":8}"#;
                ws.feed(Message::text(update)).await.unwrap();
            }
            ws.flush().await.unwrap();
            let _ = ws.next().await;
        })
        .await;
        let (connection, _undrained) = lighter::connect(&url).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        // The pump lets go of its side right after the socket.
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert_matches!(connection.subscribe(8), Err(Error::Closed(_)));
    }

    /// Everything a consumer still receives after sleeping through one event too many.
    async fn overflow() -> Vec<Event> {
        let (url, server) = serve(async |mut ws: Socket| {
            for _ in 0..=CAPACITY {
                ws.feed(Message::text(
                    r#"{"type":"update/account_all","account":8}"#,
                ))
                .await
                .unwrap();
            }
            ws.flush().await.unwrap();
            // The reader drops its socket before waiting for space to report lag.
            let _ = ws.next().await;
        })
        .await;
        let (_connection, events) = lighter::connect(&url).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        drain(events).await
    }

    #[tokio::test]
    async fn still_delivers_what_was_queued() {
        let events = overflow().await;
        let queued = events
            .iter()
            .take_while(|event| matches!(event, Event::AccountAll { .. }))
            .count();
        assert_eq!(queued, CAPACITY);
    }

    #[tokio::test]
    async fn ends_with_an_explicit_disconnect() {
        let events = overflow().await;
        assert_matches!(
            &events[CAPACITY..],
            [Event::Disconnected(Error::Closed(reason))] if reason == "event consumer lagging"
        );
    }
}
