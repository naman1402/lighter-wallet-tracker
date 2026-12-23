use std::str::FromStr;

use lighter_wallet_tracker::data::lighter::{
    Account, Client, Error, MarketKind, Page, PnlPoint, PositionFunding, PositionSide, Resolution,
    Trade, TradeType,
};
use rust_decimal::Decimal;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

fn dec(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap()
}

async fn serve(
    status: &'static str,
    bodies: Vec<&'static str>,
) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for body in bodies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            while !request.ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0, "client hung up mid-request");
                request.extend_from_slice(&chunk[..read]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            requests.push(
                String::from_utf8(request)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned(),
            );
        }
        requests
    });
    (host, server)
}

#[test]
fn account_keeps_ids_and_exact_balances() {
    let page: Page<Account> = serde_json::from_str(include_str!("fixtures/account.json")).unwrap();
    let account = &page.items[0];

    assert_eq!(
        (
            account.account_index,
            account.account_type,
            account.account_trading_mode
        ),
        (778157, 0, 1)
    );
    assert_eq!(
        account.assets[0].margin_balance.to_string(),
        "466.840822981096"
    );
    assert_eq!(account.positions.len(), 2);
    assert_eq!(account.transaction_time, Some(1798027473533829));
}

#[test]
fn trades_page_decodes_perp_and_spot_fills() {
    let page: Page<Trade> = serde_json::from_str(include_str!("fixtures/trades.json")).unwrap();
    let [perp, spot] = &page.items[..] else {
        panic!("{page:?}")
    };

    assert_eq!(
        page.next_cursor.as_deref(),
        Some("eyJpbmRleCI6NDMwNzMwNzEzMjN9")
    );
    assert_eq!(
        (perp.market_kind, perp.kind, perp.taker_fee),
        (MarketKind::Perps, TradeType::Trade, 0)
    );
    assert_eq!(perp.bid_account_pnl, dec("-0.051390"));
    assert_eq!(
        (spot.market_kind, spot.market_id, spot.ask_id),
        (MarketKind::Spot, 2049, 577023702445793741)
    );
    assert_eq!(spot.ask_account_pnl, dec("0.059537"));
}

#[test]
fn pnl_numbers_decode_without_float_rounding() {
    let page: Page<PnlPoint> = serde_json::from_str(include_str!("fixtures/pnl.json")).unwrap();
    // 19 significant digits: an f64 would round this.
    let precise: PnlPoint =
        serde_json::from_str(r#"{"timestamp":1,"trade_pnl":1234567.123456789012}"#).unwrap();

    assert_eq!(page.items.len(), 12);
    assert_eq!(page.items[11].trade_spot_pnl, dec("-2.5"));
    assert_eq!(precise.trade_pnl.to_string(), "1234567.123456789012");
}

#[test]
fn funding_keeps_signed_change_and_side() {
    let page: Page<PositionFunding> =
        serde_json::from_str(include_str!("fixtures/funding.json")).unwrap();
    let funding = &page.items[0];

    assert_eq!(
        (funding.timestamp, funding.market_id, funding.position_side),
        (1798027200, 0, PositionSide::Long)
    );
    assert_eq!(funding.change, dec("-0.000012"));
}

#[tokio::test]
async fn trades_request_filters_perp_and_spot_and_passes_cursor() {
    let (host, server) = serve("200 OK", vec![include_str!("fixtures/trades.json")]).await;

    let page = Client::new(&host)
        .unwrap()
        .trades(46671, Some("abc="))
        .await
        .unwrap();

    assert_eq!(
        server.await.unwrap()[0],
        "GET /api/v1/trades?account_index=46671&market_type=perp%2Cspot&sort_by=trade_id&limit=100&cursor=abc%3D HTTP/1.1"
    );
    assert_eq!(page.items.len(), 2);
}

#[tokio::test]
async fn lighter_error_body_becomes_api_error() {
    for status in ["400 Bad Request", "200 OK"] {
        let (host, _server) = serve(
            status,
            vec![r#"{"code":21103,"message":"invalid account l1 address"}"#],
        )
        .await;
        let err = Client::new(&host)
            .unwrap()
            .accounts_by_l1_address("0xbad")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Api { code: 21103, .. }), "{err:?}");
    }
}

#[tokio::test]
async fn empty_trade_page_and_missing_list_are_distinct() {
    let (host, _server) = serve(
        "200 OK",
        vec![r#"{"code":200,"trades":[]}"#, r#"{"code":200}"#],
    )
    .await;
    let client = Client::new(&host).unwrap();
    assert!(client.trades(1, None).await.unwrap().items.is_empty());
    assert!(matches!(
        client.trades(1, None).await,
        Err(Error::Decode(_))
    ));
}

#[tokio::test]
async fn repeated_account_cursor_rejects_incomplete_wallet() {
    let page = r#"{"code":200,"accounts":[{"account_index":134}],"next_cursor":"a"}"#;
    let (host, server) = serve("200 OK", vec![page, page]).await;
    let result = Client::new(&host)
        .unwrap()
        .accounts_by_l1_address("0x1111111111111111111111111111111111111111")
        .await;
    assert!(matches!(result, Err(Error::Decode(_))), "{result:?}");
    assert!(server.await.unwrap()[1].contains("&cursor=a"));
}

#[tokio::test]
async fn invalid_chart_range_is_rejected_locally() {
    let client = Client::new("http://127.0.0.1:0").unwrap();
    let err = client
        .pnl(134, Resolution::Hour, i64::MAX, i64::MIN)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidTimeRange));
}
