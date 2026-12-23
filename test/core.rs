use std::assert_matches;
use std::collections::BTreeMap;

use lighter_wallet_tracker::core::{
    self, PnlChange, Portfolio, PositionAction, Side, Totals, WalletPnl, exposure, merge_trades,
    normalize_address, portfolio, recent_trades, wallet_pnl,
};
use lighter_wallet_tracker::data::lighter::{
    self, Client, MarketKind, Page, PnlPoint, Resolution, Trade, TradeType,
};
use rust_decimal::Decimal;
mod support;
use support::serve;

const RATE_LIMITED: &str = r#"{"code":23000,"message":"too many requests"}"#;

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

/// For queries that must not send a request: connecting to port 0 fails.
fn offline_client() -> Client {
    Client::new("http://127.0.0.1:0").unwrap()
}

/// A perp fill of size 2 where `buyer` takes from `seller`.
fn fill(trade_id: i64, buyer: i64, seller: i64, buyer_before: &str, seller_before: &str) -> Trade {
    Trade {
        trade_id,
        market_kind: MarketKind::Perps,
        size: dec("2"),
        bid_account_id: buyer,
        ask_account_id: seller,
        is_maker_ask: true,
        taker_position_size_before: dec(buyer_before),
        taker_position_sign_changed: dec(buyer_before).is_zero(),
        maker_position_size_before: dec(seller_before),
        maker_position_sign_changed: dec(seller_before).is_zero(),
        ..Trade::default()
    }
}

mod normalize_address {
    use super::*;

    const ADDRESS: &str = "0x0e5b96226F0744DDE3AFB8225564f7B817759a71";
    const CANONICAL: &str = "0x0e5b96226f0744dde3afb8225564f7b817759a71";

    #[test]
    fn lowercases_a_mixed_case_address() {
        assert_eq!(normalize_address(ADDRESS).as_deref(), Some(CANONICAL));
    }

    #[test]
    fn accepts_an_uppercase_prefix() {
        let address = ADDRESS.to_uppercase();
        assert_eq!(normalize_address(&address).as_deref(), Some(CANONICAL));
    }

    #[test]
    fn rejects_anything_but_a_prefix_and_40_hex_digits() {
        let not_hex = ADDRESS.replace('b', "g");
        for bad in ["", "0x", &ADDRESS[2..], &ADDRESS[..41], "778157", &not_hex] {
            assert_eq!(normalize_address(bad), None, "{bad:?}");
        }
    }
}

mod portfolio {
    use super::*;

    /// A main account and a subaccount served twice, next to a pool and another owner's account.
    /// Returns the request lines too.
    async fn linked_wallet() -> (Portfolio, Vec<String>) {
        let owner = "0x0e5b96226F0744DDE3AFB8225564f7B817759a71";
        let sub = format!(
            r#"{{"account_index":20,"account_type":1,"l1_address":"{owner}","collateral":"100","available_balance":"60",
                "total_asset_value":"96.5",
                "positions":[{{"market_id":0,"symbol":"ETH","sign":-1,"position":"0.5","position_value":"800","unrealized_pnl":"-3.5"}}],
                "assets":[{{"asset_id":2,"symbol":"LIT","balance":"1.5"}},{{"asset_id":3,"symbol":"USDC","margin_balance":"100"}}]}}"#
        );
        let main = format!(
            r#"{{"account_index":10,"account_type":0,"l1_address":"{owner}","collateral":"1000","available_balance":"400",
                "total_asset_value":"1010",
                "positions":[{{"market_id":0,"symbol":"ETH","sign":1,"position":"2","position_value":"3200","unrealized_pnl":"10"}},
                             {{"market_id":1,"symbol":"BTC","sign":1,"position":"0.000","position_value":"-0.00"}}],
                "assets":[{{"asset_id":3,"symbol":"USDC","balance":"25","locked_balance":"5","margin_balance":"1000","margin_mode":"disabled"}},
                          {{"asset_id":2,"symbol":"LIT","balance":"2","locked_balance":"1"}},{{"asset_id":1,"symbol":"ETH","balance":"0.00"}}]}}"#
        );
        let pool = format!(
            r#"{{"account_index":30,"account_type":2,"l1_address":"{owner}","total_asset_value":"9999"}}"#
        );
        let foreign = r#"{"account_index":40,"account_type":0,"l1_address":"0x1111111111111111111111111111111111111111","total_asset_value":"9999"}"#;
        let (client, server) = serve(vec![format!(
            r#"{{"code":200,"accounts":[{sub},{main},{pool},{foreign},{sub}]}}"#
        )])
        .await;
        let wallet = portfolio(&client, owner).await.unwrap();
        (wallet, server.await.unwrap())
    }

    #[tokio::test]
    async fn rejects_an_invalid_address_without_a_request() {
        let result = portfolio(&offline_client(), "0x1234").await;
        assert_matches!(result, Err(core::Error::InvalidAddress));
    }

    #[tokio::test]
    async fn requests_the_lowercase_address_once() {
        let (_, requests) = linked_wallet().await;
        assert_eq!(
            requests,
            [
                "GET /api/v1/account?by=l1_address&value=0x0e5b96226f0744dde3afb8225564f7b817759a71 HTTP/1.1"
            ]
        );
    }

    #[tokio::test]
    async fn totals_cover_only_the_wallets_trading_accounts() {
        let (wallet, _) = linked_wallet().await;
        assert_eq!(
            wallet.totals,
            Totals {
                perp_equity: dec("1106.5"),
                collateral: dec("1100"),
                available_balance: dec("460"),
                unrealized_pnl: dec("6.5"),
                long_exposure: dec("3200"),
                short_exposure: dec("-800"),
            }
        );
    }

    #[tokio::test]
    async fn totals_of_one_account_leave_out_the_others() {
        let (wallet, _) = linked_wallet().await;
        let sub = Totals::of([&wallet.accounts[1]]);
        assert_eq!(
            (sub.perp_equity, sub.long_exposure),
            (dec("96.5"), dec("0"))
        );
    }

    #[tokio::test]
    async fn positions_are_the_open_ones_with_their_account() {
        let (wallet, _) = linked_wallet().await;
        let positions: Vec<_> = wallet
            .positions()
            .map(|(account, p)| (account, p.market_id, exposure(p)))
            .collect();
        assert_eq!(positions, [(10, 0, dec("3200")), (20, 0, dec("-800"))]);
    }

    #[tokio::test]
    async fn assets_are_summed_by_id_without_empty_ones() {
        let (wallet, _) = linked_wallet().await;
        let assets: Vec<_> = wallet
            .assets
            .iter()
            .map(|a| (&*a.symbol, a.balance, a.locked_balance, a.margin_balance))
            .collect();
        assert_eq!(
            assets,
            [
                ("LIT", dec("3.5"), dec("1"), dec("0")),
                ("USDC", dec("25"), dec("5"), dec("1100"))
            ]
        );
    }

    #[tokio::test]
    async fn has_no_accounts_for_an_unknown_wallet() {
        let (client, _server) =
            serve(vec![r#"{"code":21100,"message":"account not found"}"#]).await;
        let wallet = portfolio(&client, "0xacacabccabacabcabca0123456789abcdefaaaaa")
            .await
            .unwrap();
        assert!(wallet.accounts.is_empty(), "{wallet:?}");
    }
}

mod merge_trades {
    use super::*;

    /// A liquidation of account 20 that account 10 of the same wallet bought.
    fn internal_liquidation() -> Trade {
        Trade {
            kind: TradeType::Liquidation,
            ..fill(7, 10, 20, "0", "2")
        }
    }

    #[test]
    fn sorts_the_fills_of_all_accounts_newest_first() {
        let main = [fill(9, 10, 99, "2", "0")];
        let sub = [fill(1, 20, 99, "0", "0"), fill(8, 99, 20, "0", "-1")];

        let merged = merge_trades([(20, &sub[..]), (10, &main[..])], 9);

        let rows: Vec<_> = merged
            .iter()
            .map(|t| (t.trade.trade_id, t.account_index, t.side))
            .collect();
        assert_eq!(
            rows,
            [(9, 10, Side::Buy), (8, 20, Side::Sell), (1, 20, Side::Buy)]
        );
    }

    #[test]
    fn keeps_both_sides_of_a_fill_between_two_accounts() {
        let internal = internal_liquidation();

        let merged = merge_trades([(10, [&internal]), (20, [&internal])], 9);

        let rows: Vec<_> = merged
            .iter()
            .map(|t| (t.account_index, t.side, t.action))
            .collect();
        assert_eq!(
            rows,
            [
                (10, Side::Buy, Some(PositionAction::Open)),
                (20, Side::Sell, Some(PositionAction::Close)),
            ]
        );
    }

    #[test]
    fn keeps_both_sides_when_one_account_trades_with_itself() {
        let own = fill(1, 10, 10, "0", "0");
        let merged = merge_trades([(10, [&own])], 9);
        let sides: Vec<_> = merged.iter().map(|t| t.side).collect();
        assert_eq!(sides, [Side::Buy, Side::Sell]);
    }

    #[test]
    fn keeps_the_copy_of_a_fill_that_carries_realized_pnl() {
        let streamed = fill(1, 10, 20, "-2", "0");
        let from_rest = Trade {
            bid_account_pnl: Some(dec("-0.05")),
            ..streamed.clone()
        };
        let merged = merge_trades([(10, [&streamed, &from_rest])], 9);
        assert_eq!(merged[0].trade.bid_account_pnl, Some(dec("-0.05")));
    }

    #[test]
    fn keeps_the_liquidation_kind() {
        let merged = merge_trades([(20, [&internal_liquidation()])], 9);
        assert_eq!(merged[0].trade.kind, TradeType::Liquidation);
    }

    #[test]
    fn lists_a_repeated_fill_once() {
        let internal = internal_liquidation();
        let merged = merge_trades([(10, [&internal, &internal])], 9);
        assert_eq!(merged.len(), 1, "{merged:?}");
    }

    #[test]
    fn keeps_the_newest_up_to_the_limit_without_counting_repeats() {
        let fills = [1, 8, 9, 9].map(|id| fill(id, 10, 99, "0", "0"));
        let merged = merge_trades([(10, &fills)], 2);
        let ids: Vec<_> = merged.iter().map(|t| t.trade.trade_id).collect();
        assert_eq!(ids, [9, 8]);
    }
}

mod position_action {
    use super::*;

    /// Signed size before a taker buys 2, the opposite size before the maker sells 2, and the action.
    const CASES: [(&str, &str, PositionAction); 5] = [
        ("0", "0", PositionAction::Open),
        ("1", "-1", PositionAction::Increase),
        ("-3", "3", PositionAction::Reduce),
        ("-2", "2", PositionAction::Close),
        ("-1", "1", PositionAction::Flip),
    ];

    #[test]
    fn of_a_taker_follows_its_prior_signed_size() {
        for (taker, maker, expected) in CASES {
            let merged = merge_trades([(10, [&fill(1, 10, 20, taker, maker)])], 1);
            assert_eq!(merged[0].action, Some(expected), "taker held {taker}");
        }
    }

    #[test]
    fn of_a_maker_follows_its_prior_signed_size() {
        for (taker, maker, expected) in CASES {
            let merged = merge_trades([(20, [&fill(1, 10, 20, taker, maker)])], 1);
            assert_eq!(merged[0].action, Some(expected), "maker held {maker}");
        }
    }

    #[test]
    fn of_a_buying_maker_follows_the_makers_prior_size() {
        // The bid is the maker here: short 2 before buying 2, while the selling taker was long 1.
        let trade = Trade {
            is_maker_ask: false,
            ..fill(1, 10, 20, "1", "-2")
        };
        let merged = merge_trades([(10, [&trade])], 1);
        assert_eq!(merged[0].action, Some(PositionAction::Close));
    }

    #[test]
    fn is_unknown_when_the_prior_position_is_unreported() {
        let unreported = Trade {
            taker_position_sign_changed: false,
            ..fill(1, 10, 20, "0", "0")
        };
        let merged = merge_trades([(10, [&unreported])], 1);
        assert_eq!(merged[0].action, None);
    }
}

mod recent_trades {
    use super::*;

    /// Trades of two accounts, where the second one's perp fill is a binary option instead.
    /// Returns the request lines too.
    async fn two_accounts() -> (Vec<core::AccountTrade>, Vec<String>) {
        let fixture = include_str!("fixtures/trades.json").to_owned();
        let options = fixture.replace(r#""perps""#, r#""bo""#);
        let (client, server) = serve(vec![fixture, options]).await;
        let trades = recent_trades(&client, &[46671, 702384], usize::MAX)
            .await
            .unwrap();
        (trades, server.await.unwrap())
    }

    #[tokio::test]
    async fn requests_every_account() {
        let (_, requests) = two_accounts().await;
        let asked: Vec<_> = requests
            .iter()
            .map(|r| r.split('&').next().unwrap())
            .collect();
        assert_eq!(
            asked,
            [
                "GET /api/v1/trades?account_index=46671",
                "GET /api/v1/trades?account_index=702384",
            ]
        );
    }

    #[tokio::test]
    async fn leaves_out_binary_options() {
        let (trades, _) = two_accounts().await;
        let kinds: Vec<_> = trades
            .iter()
            .map(|t| (t.account_index, t.trade.market_kind))
            .collect();
        assert_eq!(
            kinds,
            [(46671, MarketKind::Perps), (46671, MarketKind::Spot)]
        );
    }

    #[tokio::test]
    async fn labels_a_buy_against_a_larger_short_as_reducing_it() {
        let (trades, _) = two_accounts().await;
        // Bought 33.15 at -3590.70.
        assert_eq!(
            (trades[0].side, trades[0].action),
            (Side::Buy, Some(PositionAction::Reduce))
        );
    }

    #[tokio::test]
    async fn gives_a_spot_fill_a_side_but_no_action() {
        let (trades, _) = two_accounts().await;
        assert_eq!((trades[1].side, trades[1].action), (Side::Sell, None));
    }

    #[tokio::test]
    async fn fails_when_one_account_is_rate_limited() {
        let trades = include_str!("fixtures/trades.json");
        let (client, _server) = serve(vec![trades, RATE_LIMITED]).await;
        let result = recent_trades(&client, &[46671, 702384], 10).await;
        assert_matches!(result, Err(lighter::Error::Api { code: 23000, .. }));
    }

    #[tokio::test]
    async fn returns_only_the_newest_100_across_accounts() {
        let page = |ids: std::ops::Range<i64>, account: i64| {
            let fills: Vec<_> = ids
                .map(|id| format!(r#"{{"trade_id":{id},"market_kind":"perps","bid_account_id":{account},"ask_account_id":99}}"#))
                .collect();
            format!(r#"{{"code":200,"trades":[{}]}}"#, fills.join(","))
        };
        let (client, _server) = serve(vec![page(0..80, 1), page(80..160, 2)]).await;
        let trades = recent_trades(&client, &[1, 2], usize::MAX).await.unwrap();
        let ids: Vec<_> = trades.iter().map(|t| t.trade.trade_id).collect();
        assert_eq!(ids, (60..160).rev().collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn sends_no_request_for_a_limit_of_zero() {
        let trades = recent_trades(&offline_client(), &[1], 0).await.unwrap();
        assert!(trades.is_empty(), "{trades:?}");
    }
}

mod wallet_pnl {
    use super::*;

    const DAY: i64 = 86_400;
    const DEC_22: i64 = 1_797_897_600;
    const DEC_23: i64 = DEC_22 + DAY;
    /// Asked as "now", a few seconds before the live points.
    const NOW: i64 = 1_798_027_600;
    /// A slow clock or a late retry asks for "now" 70 s before Lighter's live points.
    const BEFORE_LIVE: i64 = 1_798_027_539;

    fn point(timestamp: i64, perp: &str, spot: &str, volume: &str) -> PnlPoint {
        PnlPoint {
            timestamp,
            trade_pnl: dec(perp),
            trade_spot_pnl: dec(spot),
            volume: dec(volume),
        }
    }

    /// Timestamp, perp and spot PnL, volume.
    fn rows(chart: &[PnlPoint]) -> Vec<(i64, Decimal, Decimal, Decimal)> {
        chart
            .iter()
            .map(|p| (p.timestamp, p.trade_pnl, p.trade_spot_pnl, p.volume))
            .collect()
    }

    /// Mainnet charts of one wallet, 22 and 23 December 2026.
    fn linked_charts() -> BTreeMap<i64, Vec<PnlPoint>> {
        let main: Page<PnlPoint> = serde_json::from_str(include_str!("fixtures/pnl.json")).unwrap();
        BTreeMap::from([
            (778157, main.items),
            (
                281474976368144,
                vec![
                    point(DEC_22 - DAY, "0.004054", "0.29", "0"),
                    point(DEC_22, "425.141753", "-424.71", "421.785122"),
                    point(DEC_23, "0.009914", "2.43", "3059.154598"),
                    point(1_798_027_607, "0.009914", "2.43", "0"),
                ],
            ),
        ])
    }

    fn linked_pnl(start: i64, end: i64) -> WalletPnl {
        WalletPnl::new(linked_charts(), Resolution::Day, start, end)
    }

    /// Account 1 has every day. Account 2 starts on day 1 and lacks day 2.
    fn gapped_pnl() -> WalletPnl {
        let charts = BTreeMap::from([
            (
                1,
                (0..5)
                    .map(|day| point(day * DAY, "100", "0", "1"))
                    .collect(),
            ),
            (
                2,
                vec![
                    point(DAY, "10", "0", "0"),
                    point(3 * DAY, "30", "0", "5"),
                    point(4 * DAY, "35", "0", "2"),
                ],
            ),
        ]);
        WalletPnl::new(charts, Resolution::Day, 0, 4 * DAY)
    }

    /// One account without points and one with a single point.
    fn pnl_without_two_points() -> WalletPnl {
        let charts = BTreeMap::from([(1, vec![]), (2, vec![point(DAY, "7", "0", "3")])]);
        WalletPnl::new(charts, Resolution::Day, 0, DAY)
    }

    /// Queries one account over HTTP and returns the request line too.
    async fn queried_pnl() -> (WalletPnl, String) {
        let (client, server) = serve(vec![include_str!("fixtures/pnl.json")]).await;
        let pnl = wallet_pnl(&client, &[778157], Resolution::Day, DEC_22 + 5, NOW)
            .await
            .unwrap();
        (pnl, server.await.unwrap().remove(0))
    }

    #[test]
    fn chart_sums_the_cumulative_points_of_all_accounts() {
        let pnl = linked_pnl(DEC_22 + 5, NOW);
        assert_eq!(
            rows(&pnl.chart),
            [
                (DEC_22, dec("-2.550486"), dec("0"), dec("3787.487213")),
                (DEC_23, dec("3.674528"), dec("-0.07"), dec("3325.151263")),
                (
                    1_798_027_609,
                    dec("3.241625"),
                    dec("-0.07"),
                    dec("1031.990663")
                ),
            ]
        );
    }

    #[test]
    fn change_is_the_difference_from_the_baseline() {
        let pnl = linked_pnl(DEC_22 + 5, NOW);
        // Volume is per point, so the baseline's belongs to the time before the period.
        let change = PnlChange {
            perp: dec("5.792111"),
            spot: dec("-0.07"),
            volume: dec("4357.141926"),
        };
        assert_eq!(pnl.change, Some(change));
    }

    #[test]
    fn is_complete_when_the_live_point_covers_the_end() {
        let pnl = linked_pnl(DEC_22 + 5, NOW);
        assert!(pnl.complete, "{pnl:?}");
    }

    #[test]
    fn chart_of_a_past_period_drops_the_live_point() {
        let pnl = linked_pnl(DEC_22 - DAY, DEC_23 + 3600);
        let times: Vec<_> = pnl.chart.iter().map(|p| p.timestamp).collect();
        assert_eq!(times, [DEC_22 - DAY, DEC_22, DEC_23]);
    }

    #[test]
    fn is_incomplete_when_a_past_period_ends_mid_bucket() {
        let pnl = linked_pnl(DEC_22 - DAY, DEC_23 + 3600);
        assert!(!pnl.complete, "nothing covers the last hour: {pnl:?}");
    }

    #[test]
    fn is_complete_when_a_past_period_ends_on_a_bucket_boundary() {
        let pnl = linked_pnl(DEC_22 - DAY, DEC_23);
        assert!(pnl.complete, "{pnl:?}");
    }

    #[test]
    fn chart_stops_at_the_last_bucket_when_the_period_ends_before_the_live_point() {
        let pnl = linked_pnl(DEC_22, BEFORE_LIVE);
        assert_eq!(pnl.chart.last().unwrap().timestamp, DEC_23);
    }

    #[test]
    fn is_incomplete_when_the_period_ends_before_the_live_point() {
        let pnl = linked_pnl(DEC_22, BEFORE_LIVE);
        assert!(!pnl.complete, "the change stops at midnight: {pnl:?}");
    }

    #[test]
    fn chart_leaves_out_times_a_running_account_lacks() {
        let pnl = gapped_pnl();
        let zero = dec("0");
        assert_eq!(
            rows(&pnl.chart),
            [
                (0, dec("100"), zero, dec("1")),
                (DAY, dec("110"), zero, dec("1")),
                (3 * DAY, dec("130"), zero, dec("7")),
                (4 * DAY, dec("135"), zero, dec("3")),
            ]
        );
    }

    #[test]
    fn change_counts_an_account_from_its_first_point() {
        let change = PnlChange {
            perp: dec("25"),
            spot: dec("0"),
            volume: dec("11"),
        };
        assert_eq!(gapped_pnl().change, Some(change));
    }

    #[test]
    fn is_incomplete_when_an_account_has_no_baseline() {
        let pnl = gapped_pnl();
        assert!(!pnl.complete, "{pnl:?}");
    }

    #[test]
    fn change_is_unknown_when_no_account_has_two_points() {
        assert_eq!(pnl_without_two_points().change, None);
    }

    #[test]
    fn is_incomplete_when_no_account_has_two_points() {
        let pnl = pnl_without_two_points();
        assert!(!pnl.complete, "{pnl:?}");
    }

    #[test]
    fn is_incomplete_when_the_only_account_lacks_a_day() {
        for days in [vec![], vec![0], vec![0, 1], vec![0, 2]] {
            let points = days.iter().map(|d| point(d * DAY, "1", "0", "1")).collect();
            let charts = BTreeMap::from([(7, points)]);
            let pnl = WalletPnl::new(charts, Resolution::Day, 0, 2 * DAY);
            assert!(!pnl.complete, "only days {days:?} of 0 to 2");
        }
    }

    /// Hourly points of one account, as (timestamp, cumulative perp PnL, volume).
    fn hourly(points: &[(i64, &str, &str)], start: i64, end: i64) -> WalletPnl {
        let points = points
            .iter()
            .map(|&(t, pnl, volume)| point(t, pnl, "0", volume));
        let charts = BTreeMap::from([(1, points.collect())]);
        WalletPnl::new(charts, Resolution::Hour, start, end)
    }

    #[test]
    fn period_ending_on_a_boundary_leaves_out_the_trading_after_it() {
        let later = [(0, "100", "9"), (3600, "110", "20"), (3610, "70", "500")];
        let pnl = hourly(&later, 0, 3600);
        let change = pnl.change.unwrap();
        assert_eq!(
            (change.perp, change.volume, pnl.complete),
            (dec("10"), dec("20"), true)
        );
    }

    #[test]
    fn is_incomplete_when_a_past_period_ends_seconds_after_a_boundary() {
        let pnl = hourly(&[(0, "1", "0"), (3600, "2", "1")], 0, 3630);
        assert!(!pnl.complete, "30 s after the last point are not covered");
    }

    #[test]
    fn is_incomplete_when_one_account_is_stale_beside_a_fresh_one() {
        let stale = vec![
            point(0, "1", "0", "0"),
            point(3600, "1", "0", "0"),
            point(3700, "1", "0", "0"),
        ];
        let fresh = vec![
            point(0, "1", "0", "0"),
            point(3600, "1", "0", "0"),
            point(4005, "1", "0", "0"),
        ];
        let charts = BTreeMap::from([(1, stale), (2, fresh)]);
        let pnl = WalletPnl::new(charts, Resolution::Hour, 0, 4000);
        assert!(!pnl.complete, "account 1 ends 300 s early");
    }

    #[test]
    fn is_incomplete_when_only_the_baseline_is_missing() {
        let pnl = hourly(&[(3600, "1", "0"), (7200, "2", "1")], 0, 7200);
        assert!(!pnl.complete);
    }

    #[test]
    fn is_incomplete_without_accounts() {
        let pnl = WalletPnl::new(BTreeMap::new(), Resolution::Day, 0, DAY);
        assert!(!pnl.complete, "{pnl:?}");
    }

    #[tokio::test]
    async fn requests_from_the_baseline_bucket() {
        let (_, request) = queried_pnl().await;
        let period = format!("start_timestamp={DEC_22}&end_timestamp={NOW}");
        assert!(request.contains(&period), "{request}");
    }

    #[tokio::test]
    async fn keeps_only_the_points_inside_the_period() {
        let (pnl, _) = queried_pnl().await;
        let points = &pnl.accounts[&778157];
        assert_eq!(points.len(), 3, "{points:?}");
    }

    #[tokio::test]
    async fn change_of_a_single_account_is_that_accounts_change() {
        let (pnl, _) = queried_pnl().await;
        assert_eq!(pnl.change, PnlChange::of(&pnl.accounts[&778157]));
    }

    #[tokio::test]
    async fn rejects_a_reversed_period() {
        let result = wallet_pnl(&offline_client(), &[], Resolution::Day, 2, 1).await;
        assert_matches!(result, Err(lighter::Error::InvalidTimeRange));
    }

    #[tokio::test]
    async fn fails_when_one_account_is_rate_limited() {
        let (client, _server) = serve(vec![include_str!("fixtures/pnl.json"), RATE_LIMITED]).await;
        let result = wallet_pnl(&client, &[1, 2], Resolution::Day, DEC_22, DEC_23).await;
        assert_matches!(result, Err(lighter::Error::Api { code: 23000, .. }));
    }
}
