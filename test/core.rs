use std::assert_matches;
use std::collections::BTreeMap;

use lighter_wallet_tracker::core::{
    self, FillPnl, PnlChange, PositionAction, Side, Totals, WalletPnl, exposure, merge_trades,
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
    fn lowercases_the_digits_and_the_prefix() {
        for address in [ADDRESS, &ADDRESS.to_uppercase()] {
            assert_eq!(normalize_address(address).as_deref(), Some(CANONICAL));
        }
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

    #[tokio::test]
    async fn rejects_an_invalid_address_without_a_request() {
        let result = portfolio(&offline_client(), "0x1234").await;
        assert_matches!(result, Err(core::Error::InvalidAddress));
    }

    /// A main account and a subaccount served twice, next to a pool and another owner's account.
    #[tokio::test]
    async fn covers_only_the_trading_accounts_of_the_wallet() {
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

        assert_eq!(
            server.await.unwrap(),
            [
                "GET /api/v1/account?by=l1_address&value=0x0e5b96226f0744dde3afb8225564f7b817759a71 HTTP/1.1"
            ]
        );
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
        let sub = Totals::of([&wallet.accounts[1]]);
        assert_eq!(
            (sub.perp_equity, sub.long_exposure),
            (dec("96.5"), dec("0"))
        );
        let positions: Vec<_> = wallet
            .positions()
            .map(|(account, p)| (account, p.market_id, exposure(p)))
            .collect();
        assert_eq!(positions, [(10, 0, dec("3200")), (20, 0, dec("-800"))]);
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

    #[test]
    fn keeps_the_newest_fills_of_all_accounts_without_counting_repeats() {
        let main = [9, 9].map(|id| fill(id, 10, 99, "2", "0"));
        let sub = [
            fill(1, 20, 99, "0", "0"),
            fill(3, 20, 99, "0", "0"),
            fill(8, 99, 20, "0", "-1"),
        ];

        let merged = merge_trades([(20, &sub[..]), (10, &main[..])], None, 3);

        let rows: Vec<_> = merged
            .iter()
            .map(|t| (t.trade.trade_id, t.account_index, t.side))
            .collect();
        assert_eq!(
            rows,
            [(9, 10, Side::Buy), (8, 20, Side::Sell), (3, 20, Side::Buy)]
        );
    }

    #[test]
    fn keeps_both_sides_of_a_liquidation_between_two_accounts() {
        let internal = Trade {
            kind: TradeType::Liquidation,
            ..fill(7, 10, 20, "0", "2")
        };

        let merged = merge_trades([(10, [&internal]), (20, [&internal])], None, 9);

        let rows: Vec<_> = merged
            .iter()
            .map(|t| (t.account_index, t.side, t.action, t.trade.kind))
            .collect();
        let (open, close) = (PositionAction::Open, PositionAction::Close);
        assert_eq!(
            rows,
            [
                (10, Side::Buy, Some(open), TradeType::Liquidation),
                (20, Side::Sell, Some(close), TradeType::Liquidation),
            ]
        );
    }

    #[test]
    fn keeps_both_sides_when_one_account_trades_with_itself() {
        let own = fill(1, 10, 10, "0", "0");
        let merged = merge_trades([(10, [&own])], None, 9);
        let sides: Vec<_> = merged.iter().map(|t| t.side).collect();
        assert_eq!(sides, [Side::Buy, Side::Sell]);
    }

    #[test]
    fn takes_realized_pnl_from_the_right_side_of_each_copy() {
        let sale = Trade {
            ask_account_pnl: Some(dec("0.08")),
            ..fill(1, 10, 20, "-2", "2")
        };
        let purchase = Trade {
            bid_account_pnl: Some(dec("-0.05")),
            ask_account_pnl: None,
            ..sale.clone()
        };
        let rows = merge_trades(
            [(10, [&sale, &purchase]), (20, [&purchase, &sale])],
            None,
            9,
        );
        assert_eq!(rows[0].realized_pnl, Some(dec("-0.05")));
        assert_eq!(FillPnl::of(&rows).confirmed, Some(dec("0.03")));
    }

    #[test]
    fn pending_closes_stay_distinct_from_zero_pnl_on_an_open() {
        let close = fill(3, 10, 99, "-2", "0");
        let open = fill(2, 10, 99, "0", "0");
        let rows = merge_trades([(10, [&close, &open])], None, 2);
        assert_eq!(FillPnl::of(&rows[..1]).confirmed, None);
        let pnl = FillPnl::of(&rows);
        assert_eq!((pnl.confirmed, pnl.pending), (Some(Decimal::ZERO), 1));
    }

    /// All at one timestamp, with a trade between both accounts and one of an account with itself.
    #[test]
    fn pages_of_any_size_join_without_skipping_or_repeating_a_row() {
        let [newest, internal, own, oldest] = [(9, 20, 99), (8, 10, 20), (7, 10, 10), (6, 99, 10)]
            .map(|(id, buyer, seller)| fill(id, buyer, seller, "0", "0"));
        let fills = [
            (20, vec![&newest, &internal]),
            (10, vec![&internal, &own, &oldest]),
        ];
        let all = merge_trades(fills.clone(), None, 9);
        assert_eq!(all.len(), 6);

        for size in 1..=all.len() {
            let mut paged = Vec::new();
            let mut before = None;
            loop {
                let page = merge_trades(fills.clone(), before, size);
                let Some(last) = page.last() else { break };
                before = Some((last.trade.trade_id, last.account_index, last.side));
                paged.extend(page);
            }
            assert_eq!(paged, all, "pages of {size}");
        }
    }
}

mod position_action {
    use super::*;

    #[test]
    fn follows_the_prior_signed_size_of_taker_and_maker() {
        // Signed size before the taker buys 2, the opposite before the maker sells 2, and the action of both.
        for (taker, maker, expected) in [
            ("0", "0", PositionAction::Open),
            ("1", "-1", PositionAction::Increase),
            ("-3", "3", PositionAction::Reduce),
            ("-2", "2", PositionAction::Close),
            ("-1", "1", PositionAction::Flip),
        ] {
            let trade = fill(1, 10, 20, taker, maker);
            let merged = merge_trades([(10, [&trade]), (20, [&trade])], None, 2);
            let actions: Vec<_> = merged.iter().map(|t| t.action).collect();
            assert_eq!(actions, [Some(expected); 2], "taker held {taker}");
        }
    }

    #[test]
    fn of_a_buying_maker_follows_the_makers_prior_size() {
        // The bid is the maker here: short 2 before buying 2, while the selling taker was long 1.
        let trade = Trade {
            is_maker_ask: false,
            ..fill(1, 10, 20, "1", "-2")
        };
        let merged = merge_trades([(10, [&trade])], None, 1);
        assert_eq!(merged[0].action, Some(PositionAction::Close));
    }

    #[test]
    fn is_unknown_when_the_prior_position_is_unreported() {
        let unreported = Trade {
            taker_position_sign_changed: false,
            ..fill(1, 10, 20, "0", "0")
        };
        let merged = merge_trades([(10, [&unreported])], None, 1);
        assert_eq!(merged[0].action, None);
    }
}

mod recent_trades {
    use super::*;

    #[tokio::test]
    async fn labels_the_fills_of_every_account_without_binary_options() {
        let fixture = include_str!("fixtures/trades.json").to_owned();
        // The second account's perp fill is a binary option instead.
        let options = fixture.replace(r#""perps""#, r#""bo""#);
        let (client, server) = serve(vec![fixture, options]).await;

        let trades = recent_trades(&client, &[46671, 702384], usize::MAX)
            .await
            .unwrap();

        let rows: Vec<_> = trades
            .iter()
            .map(|t| (t.account_index, t.trade.market_kind, t.side, t.action))
            .collect();
        // Bought 33.15 at -3590.70, and a spot fill has no position to act on.
        let reduce = Some(PositionAction::Reduce);
        assert_eq!(FillPnl::of(&trades).confirmed, Some(dec("0.008147")));
        assert_eq!(
            rows,
            [
                (46671, MarketKind::Perps, Side::Buy, reduce),
                (46671, MarketKind::Spot, Side::Sell, None)
            ]
        );
        let requests = server.await.unwrap();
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

    #[test]
    fn sums_the_accounts_up_to_the_live_point() {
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
        // Volume is per point, so the baseline's belongs to the time before the period.
        let change = PnlChange {
            perp: dec("5.792111"),
            spot: dec("-0.07"),
            volume: dec("4357.141926"),
        };
        assert_eq!((pnl.change, pnl.complete), (Some(change), true));
    }

    #[test]
    fn past_period_is_complete_only_when_it_ends_on_a_bucket_boundary() {
        for (end, complete) in [
            (DEC_23, true),
            (DEC_23 + 30, false),
            (DEC_23 + 3600, false),
            (BEFORE_LIVE, false),
        ] {
            let pnl = linked_pnl(DEC_22 - DAY, end);
            let times: Vec<_> = pnl.chart.iter().map(|p| p.timestamp).collect();
            assert_eq!(
                (&times[..], pnl.complete),
                (&[DEC_22 - DAY, DEC_22, DEC_23][..], complete),
                "ending {} s after the boundary",
                end - DEC_23
            );
        }
    }

    #[test]
    fn period_ending_on_a_boundary_leaves_out_the_trading_after_it() {
        let points = vec![
            point(0, "100", "0", "9"),
            point(3600, "110", "0", "20"),
            point(3610, "70", "0", "500"),
        ];
        let pnl = WalletPnl::new(BTreeMap::from([(1, points)]), Resolution::Hour, 0, 3600);
        let change = pnl.change.unwrap();
        assert_eq!(
            (change.perp, change.volume, pnl.complete),
            (dec("10"), dec("20"), true)
        );
    }

    #[test]
    fn counts_an_account_from_its_first_point_and_skips_times_it_lacks() {
        let every_day = (0..5).map(|day| point(day * DAY, "100", "0", "1"));
        let without_days_0_and_2 = vec![
            point(DAY, "10", "0", "0"),
            point(3 * DAY, "30", "0", "5"),
            point(4 * DAY, "35", "0", "2"),
        ];
        let charts = BTreeMap::from([(1, every_day.collect()), (2, without_days_0_and_2)]);

        let pnl = WalletPnl::new(charts, Resolution::Day, 0, 4 * DAY);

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
        let change = PnlChange {
            perp: dec("25"),
            spot: zero,
            volume: dec("11"),
        };
        assert_eq!((pnl.change, pnl.complete), (Some(change), false));
    }

    #[test]
    fn is_unknown_without_an_account_that_has_two_points() {
        let too_few = BTreeMap::from([(1, vec![]), (2, vec![point(DAY, "7", "0", "3")])]);
        for charts in [BTreeMap::new(), too_few] {
            let pnl = WalletPnl::new(charts, Resolution::Day, 0, DAY);
            assert_eq!((pnl.change, pnl.complete), (None, false), "{pnl:?}");
        }
    }

    #[test]
    fn is_incomplete_when_the_only_account_lacks_a_day() {
        for days in [vec![], vec![0], vec![0, 1], vec![0, 2], vec![1, 2]] {
            let points = days.iter().map(|d| point(d * DAY, "1", "0", "1")).collect();
            let charts = BTreeMap::from([(7, points)]);
            let pnl = WalletPnl::new(charts, Resolution::Day, 0, 2 * DAY);
            assert!(!pnl.complete, "only days {days:?} of 0 to 2");
        }
    }

    #[test]
    fn is_incomplete_when_one_account_is_stale_beside_a_fresh_one() {
        let until = |live| [0, 3600, live].map(|t| point(t, "1", "0", "0")).to_vec();
        let charts = BTreeMap::from([(1, until(3700)), (2, until(4005))]);
        let pnl = WalletPnl::new(charts, Resolution::Hour, 0, 4000);
        assert!(!pnl.complete, "account 1 ends 300 s early");
    }

    #[tokio::test]
    async fn requests_from_the_baseline_bucket_and_clips_to_the_period() {
        let (client, server) = serve(vec![include_str!("fixtures/pnl.json")]).await;

        let pnl = wallet_pnl(&client, &[778157], Resolution::Day, DEC_22 + 5, NOW)
            .await
            .unwrap();

        let request = server.await.unwrap().remove(0);
        let period = format!("start_timestamp={DEC_22}&end_timestamp={NOW}");
        assert!(request.contains(&period), "{request}");
        let points = &pnl.accounts[&778157];
        assert_eq!(points.len(), 3, "{points:?}");
        assert_eq!(pnl.change, PnlChange::of(points));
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
