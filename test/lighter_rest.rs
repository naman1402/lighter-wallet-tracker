use std::assert_matches;

use lighter_wallet_tracker::data::lighter::{
    Account, Client, Error, MarketKind, Page, PnlPoint, PositionFunding, PositionSide, Resolution,
    Trade, TradeType,
};
use rust_decimal::Decimal;
mod support;
use support::{serve, serve_with_status};

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

mod account {
    use super::*;

    fn recorded() -> Account {
        let page: Page<Account> =
            serde_json::from_str(include_str!("fixtures/account.json")).unwrap();
        page.items.into_iter().next().unwrap()
    }

    #[test]
    fn keeps_its_index_type_and_trading_mode() {
        let account = recorded();
        assert_eq!(
            (
                account.account_index,
                account.account_type,
                account.account_trading_mode
            ),
            (778157, 0, 1)
        );
    }

    #[test]
    fn keeps_every_digit_of_a_balance() {
        let account = recorded();
        assert_eq!(
            account.assets[0].margin_balance.to_string(),
            "466.840822981096"
        );
    }

    #[test]
    fn keeps_every_listed_position() {
        let positions = recorded().positions;
        assert_eq!(positions.len(), 2, "{positions:?}");
    }

    #[test]
    fn keeps_its_transaction_time() {
        assert_eq!(recorded().transaction_time, Some(1798027473533829));
    }
}

mod trade {
    use super::*;

    fn recorded_page() -> Page<Trade> {
        serde_json::from_str(include_str!("fixtures/trades.json")).unwrap()
    }

    /// The perp fill and the spot fill, which are all the page holds.
    fn recorded() -> [Trade; 2] {
        recorded_page().items.try_into().unwrap()
    }

    #[test]
    fn page_keeps_the_next_cursor() {
        assert_eq!(
            recorded_page().next_cursor.as_deref(),
            Some("eyJpbmRleCI6NDMwNzMwNzEzMjN9")
        );
    }

    #[test]
    fn keeps_the_kind_and_zero_fee_of_a_perp_fill() {
        let [perp, _] = recorded();
        assert_eq!(
            (perp.market_kind, perp.kind, perp.taker_fee),
            (MarketKind::Perps, TradeType::Trade, 0)
        );
    }

    #[test]
    fn keeps_the_market_and_64_bit_order_id_of_a_spot_fill() {
        let [_, spot] = recorded();
        assert_eq!(
            (spot.market_kind, spot.market_id, spot.ask_id),
            (MarketKind::Spot, 2049, 577023702445793741)
        );
    }

    #[test]
    fn keeps_realized_pnl_on_the_side_that_earned_it() {
        let [perp, spot] = recorded();
        assert_eq!(
            (perp.bid_account_pnl, spot.ask_account_pnl),
            (Some(dec("-0.051390")), Some(dec("0.059537")))
        );
    }
}

mod pnl_point {
    use super::*;

    fn recorded() -> Vec<PnlPoint> {
        let page: Page<PnlPoint> = serde_json::from_str(include_str!("fixtures/pnl.json")).unwrap();
        page.items
    }

    #[test]
    fn page_keeps_every_point() {
        assert_eq!(recorded().len(), 12);
    }

    #[test]
    fn keeps_negative_spot_pnl() {
        assert_eq!(recorded()[11].trade_spot_pnl, dec("-2.5"));
    }

    #[test]
    fn decodes_numbers_without_float_rounding() {
        // 19 significant digits: an f64 would round this.
        let point: PnlPoint =
            serde_json::from_str(r#"{"timestamp":1,"trade_pnl":1234567.123456789012}"#).unwrap();
        assert_eq!(point.trade_pnl.to_string(), "1234567.123456789012");
    }
}

mod position_funding {
    use super::*;

    fn recorded() -> PositionFunding {
        let page: Page<PositionFunding> =
            serde_json::from_str(include_str!("fixtures/funding.json")).unwrap();
        page.items.into_iter().next().unwrap()
    }

    #[test]
    fn keeps_its_time_market_and_side() {
        let funding = recorded();
        assert_eq!(
            (funding.timestamp, funding.market_id, funding.position_side),
            (1798027200, 0, PositionSide::Long)
        );
    }

    #[test]
    fn keeps_a_market_other_than_the_first() {
        let funding: PositionFunding =
            serde_json::from_str(r#"{"funding_id":7,"market_id":36}"#).unwrap();
        assert_eq!((funding.funding_id, funding.market_id), (7, 36));
    }

    #[test]
    fn keeps_the_sign_of_a_paid_amount() {
        assert_eq!(recorded().change, dec("-0.000012"));
    }
}

mod trades {
    use super::*;

    #[tokio::test]
    async fn requests_perp_and_spot_fills_after_the_cursor() {
        let (client, server) = serve(vec![include_str!("fixtures/trades.json")]).await;

        client.trades(46671, Some("abc=")).await.unwrap();

        assert_eq!(
            server.await.unwrap(),
            [
                "GET /api/v1/trades?account_index=46671&market_type=perp%2Cspot&sort_by=trade_id&limit=100&cursor=abc%3D HTTP/1.1"
            ]
        );
    }

    #[tokio::test]
    async fn returns_every_fill_of_the_page() {
        let (client, _server) = serve(vec![include_str!("fixtures/trades.json")]).await;
        let page = client.trades(46671, Some("abc=")).await.unwrap();
        assert_eq!(page.items.len(), 2, "{page:?}");
    }

    #[tokio::test]
    async fn returns_no_fills_for_an_empty_list() {
        let (client, _server) = serve(vec![r#"{"code":200,"trades":[]}"#]).await;
        let page = client.trades(1, None).await.unwrap();
        assert!(page.items.is_empty(), "{page:?}");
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

    /// The result and request lines when Lighter sends the same cursor twice.
    async fn repeat_cursor() -> (Result<Vec<Account>, Error>, Vec<String>) {
        let page = r#"{"code":200,"accounts":[{"account_index":134}],"next_cursor":"a"}"#;
        let (client, server) = serve(vec![page, page]).await;
        let result = client
            .accounts_by_l1_address("0x1111111111111111111111111111111111111111")
            .await;
        (result, server.await.unwrap())
    }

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
    async fn is_empty_when_lighter_does_not_know_the_address() {
        let unknown = r#"{"code":21100,"message":"account not found"}"#;
        let (client, _server) = serve(vec![unknown]).await;
        let result = client.accounts_by_l1_address("0xabc").await;
        assert_matches!(result.as_deref(), Ok([]));
    }

    #[tokio::test]
    async fn fails_when_a_later_page_says_account_not_found() {
        let page = r#"{"code":200,"accounts":[{"account_index":134}],"next_cursor":"a"}"#;
        let unknown = r#"{"code":21100,"message":"account not found"}"#;
        let (client, _server) = serve(vec![page, unknown]).await;
        let result = client.accounts_by_l1_address("0xabc").await;
        assert_matches!(result, Err(Error::Api { code: 21100, .. }));
    }

    #[tokio::test]
    async fn requests_the_next_page_with_the_cursor() {
        let (_, requests) = repeat_cursor().await;
        assert!(requests[1].contains("&cursor=a"), "{requests:?}");
    }

    #[tokio::test]
    async fn fails_when_a_cursor_repeats() {
        let (result, _) = repeat_cursor().await;
        assert_matches!(result, Err(Error::Decode(_)));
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
