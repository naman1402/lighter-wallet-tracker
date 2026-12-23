use std::assert_matches;

use lighter_wallet_tracker::data::lighter::{
    Account, Client, Error, MarketKind, Page, PnlPoint, PositionFunding, PositionSide, Resolution,
    Trade, TradeType,
};
use rust_decimal::Decimal;
mod support;
use support::{serve, serve_with_status};

const UNKNOWN_ACCOUNT: &str = r#"{"code":21100,"message":"account not found"}"#;
/// A page of accounts that is not the last one.
const FIRST_PAGE: &str = r#"{"code":200,"accounts":[{"account_index":134}],"next_cursor":"a"}"#;

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

mod decoding {
    use super::*;

    #[test]
    fn account_keeps_its_mode_and_every_digit_of_a_balance() {
        let page: Page<Account> =
            serde_json::from_str(include_str!("fixtures/account.json")).unwrap();
        let account = &page.items[0];
        assert_eq!(
            (
                account.account_index,
                account.account_type,
                account.account_trading_mode,
                account.positions.len()
            ),
            (778157, 0, 1, 2)
        );
        assert_eq!(
            account.assets[0].margin_balance.to_string(),
            "466.840822981096"
        );
    }

    #[test]
    fn trades_keep_64_bit_order_ids_and_pnl_on_the_side_that_earned_it() {
        let page: Page<Trade> = serde_json::from_str(include_str!("fixtures/trades.json")).unwrap();
        let [perp, spot] = &page.items[..] else {
            panic!("expected two trades, got {page:?}");
        };
        assert_eq!(
            (perp.market_kind, perp.kind, perp.taker_fee),
            (MarketKind::Perps, TradeType::Trade, 0)
        );
        assert_eq!(
            (spot.market_kind, spot.market_id, spot.ask_id),
            (MarketKind::Spot, 2049, 577023702445793741)
        );
        assert_eq!(
            (perp.bid_account_pnl, spot.ask_account_pnl),
            (Some(dec("-0.051390")), Some(dec("0.059537")))
        );
    }

    #[test]
    fn trade_is_served_with_its_order_ids_as_strings() {
        let trade = Trade {
            ask_id: 577023702445793741,
            ..Trade::default()
        };
        let served = serde_json::to_value(trade).unwrap();
        assert_eq!(served["ask_id"], "577023702445793741");
    }

    #[test]
    fn pnl_point_keeps_its_sign_and_is_not_rounded_as_a_float() {
        let page: Page<PnlPoint> = serde_json::from_str(include_str!("fixtures/pnl.json")).unwrap();
        assert_eq!(page.items[11].trade_spot_pnl, dec("-2.5"));

        // 19 significant digits: an f64 would round this.
        let point: PnlPoint =
            serde_json::from_str(r#"{"timestamp":1,"trade_pnl":1234567.123456789012}"#).unwrap();
        assert_eq!(point.trade_pnl.to_string(), "1234567.123456789012");
    }

    #[test]
    fn funding_payment_keeps_its_market_side_and_sign() {
        let page: Page<PositionFunding> =
            serde_json::from_str(include_str!("fixtures/funding.json")).unwrap();
        let paid = &page.items[0];
        assert_eq!(
            (paid.timestamp, paid.position_side, paid.change),
            (1798027200, PositionSide::Long, dec("-0.000012"))
        );

        // The recorded payment is for market 0, which a lost field would also give.
        let other: PositionFunding =
            serde_json::from_str(r#"{"funding_id":7,"market_id":36}"#).unwrap();
        assert_eq!((other.funding_id, other.market_id), (7, 36));
    }
}

mod trades {
    use super::*;

    #[tokio::test]
    async fn requests_perp_and_spot_fills_after_the_cursor() {
        let (client, server) = serve(vec![include_str!("fixtures/trades.json")]).await;

        let page = client.trades(46671, Some("abc=")).await.unwrap();

        assert_eq!(page.items.len(), 2, "{page:?}");
        assert_eq!(
            server.await.unwrap(),
            [
                "GET /api/v1/trades?account_index=46671&market_type=perp%2Cspot&sort_by=trade_id&limit=100&cursor=abc%3D HTTP/1.1"
            ]
        );
    }

    #[tokio::test]
    async fn fails_when_the_list_is_missing() {
        let (client, _server) = serve(vec![r#"{"code":200}"#]).await;
        let result = client.trades(1, None).await;
        assert_matches!(result, Err(Error::Decode(_)));
    }
}

mod accounts_by_l1_address {
    use super::*;

    #[tokio::test]
    async fn returns_the_api_error_of_the_body_whatever_the_http_status() {
        for status in ["400 Bad Request", "200 OK"] {
            let body = r#"{"code":21103,"message":"invalid account l1 address"}"#;
            let (client, _server) = serve_with_status(status, vec![body]).await;
            let result = client.accounts_by_l1_address("0xbad").await;
            assert_matches!(result, Err(Error::Api { code: 21103, .. }), "{status}");
        }
    }

    #[tokio::test]
    async fn is_empty_only_when_the_first_page_says_account_not_found() {
        let (client, _server) = serve(vec![UNKNOWN_ACCOUNT]).await;
        let unknown = client.accounts_by_l1_address("0xabc").await;
        assert_matches!(unknown.as_deref(), Ok([]));

        let (client, _server) = serve(vec![FIRST_PAGE, UNKNOWN_ACCOUNT]).await;
        let cut_short = client.accounts_by_l1_address("0xabc").await;
        assert_matches!(cut_short, Err(Error::Api { code: 21100, .. }));
    }

    #[tokio::test]
    async fn requests_the_next_page_and_fails_when_its_cursor_repeats() {
        let (client, server) = serve(vec![FIRST_PAGE, FIRST_PAGE]).await;

        let result = client.accounts_by_l1_address("0xabc").await;

        assert_matches!(result, Err(Error::Decode(_)));
        let requests = server.await.unwrap();
        assert!(requests[1].contains("&cursor=a"), "{requests:?}");
    }
}

mod pnl {
    use super::*;

    #[tokio::test]
    async fn rejects_a_reversed_period_without_a_request() {
        let client = Client::new("http://127.0.0.1:0").unwrap();
        let result = client.pnl(134, Resolution::Hour, i64::MAX, i64::MIN).await;
        assert_matches!(result, Err(Error::InvalidTimeRange));
    }
}
