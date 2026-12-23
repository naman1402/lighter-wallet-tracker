use std::collections::BTreeMap;

use lighter_wallet_tracker::core::{
    self, AccountTrade, PnlChange, PositionAction, Side, Totals, WalletPnl, exposure, merge_trades,
    normalize_address, portfolio, recent_trades, wallet_pnl,
};
use lighter_wallet_tracker::data::lighter::{
    self, Client, MarketKind, Page, PnlPoint, Resolution, Trade, TradeType,
};
use rust_decimal::Decimal;
mod support;

const DAY: i64 = 86_400;
const DEC_22: i64 = 1_797_897_600;
const DEC_23: i64 = DEC_22 + DAY;

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

async fn serve(bodies: Vec<String>) -> (Client, tokio::task::JoinHandle<Vec<String>>) {
    let (host, server) = support::serve("200 OK", bodies).await;
    (Client::new(&host).unwrap(), server)
}

#[test]
fn address_needs_prefix_and_40_hex_digits() {
    let address = "0x0e5b96226F0744DDE3AFB8225564f7B817759a71";
    let canonical = Some(address.to_lowercase());
    assert_eq!(normalize_address(address), canonical);
    assert_eq!(
        normalize_address(&address.to_uppercase()),
        canonical,
        "0X prefix"
    );
    for bad in ["", "0x", &address[2..], &address[..41], "778157"] {
        assert_eq!(normalize_address(bad), None, "{bad}");
    }
    assert_eq!(normalize_address(&address.replace('b', "g")), None);
}

#[tokio::test]
async fn invalid_address_is_rejected_without_a_request() {
    let client = Client::new("http://127.0.0.1:0").unwrap();
    let result = portfolio(&client, "0x1234").await;
    assert!(matches!(result, Err(core::Error::InvalidAddress)));
}

#[tokio::test]
async fn portfolio_combines_only_the_wallets_trading_accounts() {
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
        [format!(
            "GET /api/v1/account?by=l1_address&value={} HTTP/1.1",
            owner.to_lowercase()
        )]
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
    let sub_totals = Totals::of([&wallet.accounts[1]]);
    assert_eq!(sub_totals.perp_equity, dec("96.5"));
    assert_eq!(sub_totals.long_exposure, dec("0"));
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

#[test]
fn merged_trades_keep_both_sides_of_an_internal_fill() {
    let internal = Trade {
        kind: TradeType::Liquidation,
        ..fill(7, 10, 20, "0", "2")
    };
    let main = vec![
        fill(9, 10, 99, "2", "0"),
        internal.clone(),
        internal.clone(),
    ];
    let sub = vec![
        fill(8, 99, 20, "0", "-1"),
        internal,
        fill(1, 20, 99, "0", "0"),
    ];

    let merged = merge_trades([(10, &main), (20, &sub)], 4);

    let rows: Vec<_> = merged
        .iter()
        .map(|t| (t.trade.trade_id, t.account_index, t.side, t.action))
        .collect();
    assert_eq!(
        rows,
        [
            (9, 10, Side::Buy, Some(PositionAction::Increase)),
            (8, 20, Side::Sell, Some(PositionAction::Increase)),
            (7, 10, Side::Buy, Some(PositionAction::Open)),
            (7, 20, Side::Sell, Some(PositionAction::Close)),
        ]
    );
    assert_eq!(merged[3].trade.kind, TradeType::Liquidation);

    let own = fill(1, 10, 10, "0", "0");
    let sides: Vec<_> = merge_trades([(10, [&own])], 9)
        .iter()
        .map(|t| t.side)
        .collect();
    assert_eq!(sides.len(), 2, "one account on both sides: {sides:?}");
    assert_ne!(sides[0], sides[1]);
}

#[test]
fn position_action_follows_the_prior_signed_size() {
    let action = |trade: Trade, account| merge_trades([(account, [&trade])], 1)[0].action;
    // Taker buys 2 with this position before, and maker sells 2 with the opposite one.
    for (before, opposite, expected) in [
        ("0", "0", PositionAction::Open),
        ("1", "-1", PositionAction::Increase),
        ("-3", "3", PositionAction::Reduce),
        ("-2", "2", PositionAction::Close),
        ("-1", "1", PositionAction::Flip),
    ] {
        let trade = fill(1, 10, 20, before, opposite);
        assert_eq!(action(trade.clone(), 10), Some(expected), "taker {before}");
        assert_eq!(action(trade, 20), Some(expected), "maker {opposite}");
    }
    let unreported = Trade {
        taker_position_sign_changed: false,
        ..fill(1, 10, 20, "0", "0")
    };
    assert_eq!(action(unreported, 10), None);
}

#[tokio::test]
async fn recent_trades_ask_every_account_and_ignore_binary_options() {
    let fixture = include_str!("fixtures/trades.json").to_owned();
    let options = fixture.replace(r#""perps""#, r#""bo""#);
    let (client, server) = serve(vec![fixture, options]).await;

    let trades = recent_trades(&client, &[46671, 702384], usize::MAX)
        .await
        .unwrap();

    let paths = server.await.unwrap();
    assert!(paths[0].contains("account_index=46671&"));
    assert!(paths[1].contains("account_index=702384&"));
    let [perp, spot] = &trades[..] else {
        panic!("{trades:?}")
    };
    let row = |t: &AccountTrade| (t.account_index, t.side, t.action);
    assert_eq!(
        row(perp),
        (46671, Side::Buy, Some(PositionAction::Reduce)),
        "bought 33.15 at -3590.70"
    );
    assert_eq!(row(spot), (46671, Side::Sell, None));
}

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

#[test]
fn wallet_pnl_sums_cumulative_points_and_takes_period_differences() {
    let end = 1_798_027_600; // Asked as "now", a few seconds before the live points.
    let pnl = WalletPnl::new(linked_charts(), Resolution::Day, DEC_22 + 5, end);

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
    assert_eq!(pnl.change, Some(change));
    assert!(pnl.complete);
}

#[test]
fn live_point_is_dropped_from_a_past_period() {
    let pnl = WalletPnl::new(
        linked_charts(),
        Resolution::Day,
        DEC_22 - DAY,
        DEC_23 + 3600,
    );
    let times: Vec<_> = pnl.chart.iter().map(|p| p.timestamp).collect();
    assert_eq!(times, [DEC_22 - DAY, DEC_22, DEC_23]);
    assert!(!pnl.complete, "nothing covers the hour after the bucket");

    let aligned = WalletPnl::new(linked_charts(), Resolution::Day, DEC_22 - DAY, DEC_23);
    assert!(aligned.complete);
}

#[test]
fn period_ending_before_the_live_point_is_incomplete() {
    // A slow clock or a late retry asks for "now" 70 s before Lighter's live points.
    let pnl = WalletPnl::new(linked_charts(), Resolution::Day, DEC_22, 1_798_027_539);
    assert_eq!(pnl.chart.last().unwrap().timestamp, DEC_23);
    assert!(!pnl.complete, "the change stops at midnight");
}

#[tokio::test]
async fn one_failing_account_fails_the_wallet_query() {
    let limited = r#"{"code":23000,"message":"too many requests"}"#;
    let trades = include_str!("fixtures/trades.json");
    let (client, _) = serve(vec![trades.into(), limited.into()]).await;
    let result = recent_trades(&client, &[46671, 702384], 10).await;
    assert!(matches!(
        result,
        Err(lighter::Error::Api { code: 23000, .. })
    ));

    let pnl = include_str!("fixtures/pnl.json");
    let (client, _) = serve(vec![pnl.into(), limited.into()]).await;
    let result = wallet_pnl(&client, &[1, 2], Resolution::Day, DEC_22, DEC_23).await;
    assert!(matches!(
        result,
        Err(lighter::Error::Api { code: 23000, .. })
    ));
}

#[tokio::test]
async fn recent_trades_are_capped_at_the_newest() {
    let page = |ids: std::ops::Range<i64>, account: i64| {
        let fills: Vec<_> = ids
            .map(|id| format!(r#"{{"trade_id":{id},"market_kind":"perps","bid_account_id":{account},"ask_account_id":99}}"#))
            .collect();
        format!(r#"{{"code":200,"trades":[{}]}}"#, fills.join(","))
    };
    let (client, _) = serve(vec![page(0..80, 1), page(80..160, 2)]).await;
    let trades = recent_trades(&client, &[1, 2], usize::MAX).await.unwrap();
    let ids: Vec<_> = trades.iter().map(|t| t.trade.trade_id).collect();
    assert_eq!(ids, (60..160).rev().collect::<Vec<_>>());
}

#[test]
fn missing_points_are_neither_zero_nor_a_jump() {
    let charts = BTreeMap::from([
        (
            1,
            (0..5)
                .map(|day| point(day * DAY, "100", "0", "1"))
                .collect(),
        ),
        // Starts on day 1 and lacks day 2.
        (
            2,
            vec![
                point(DAY, "10", "0", "0"),
                point(3 * DAY, "30", "0", "5"),
                point(4 * DAY, "35", "0", "2"),
            ],
        ),
    ]);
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
    let change = pnl.change.unwrap();
    assert_eq!((change.perp, change.volume), (dec("25"), dec("11")));
    assert!(!pnl.complete, "account 2 has no baseline");
}

#[test]
fn pnl_without_two_points_is_unknown() {
    let charts = BTreeMap::from([(1, vec![]), (2, vec![point(DAY, "7", "0", "3")])]);
    let pnl = WalletPnl::new(charts, Resolution::Day, 0, DAY);
    assert_eq!(pnl.change, None);
    assert!(!pnl.complete);
}

#[tokio::test]
async fn wallet_pnl_requests_the_baseline_bucket() {
    let body = include_str!("fixtures/pnl.json").to_owned();
    let (client, server) = serve(vec![body]).await;
    let (start, end) = (DEC_22 + 5, 1_798_027_600);

    let pnl = wallet_pnl(&client, &[778157], Resolution::Day, start, end)
        .await
        .unwrap();

    let path = &server.await.unwrap()[0];
    assert!(
        path.contains(&format!("start_timestamp={DEC_22}&end_timestamp={end}")),
        "{path}"
    );
    assert_eq!(pnl.change, PnlChange::of(&pnl.accounts[&778157]));
    assert_eq!(pnl.accounts[&778157].len(), 3);

    let reversed = wallet_pnl(&client, &[], Resolution::Day, 2, 1).await;
    assert!(matches!(reversed, Err(lighter::Error::InvalidTimeRange)));
}

#[tokio::test]
async fn unknown_wallet_has_no_accounts() {
    let (client, _) = serve(vec![
        r#"{"code":21100,"message":"account not found"}"#.into(),
    ])
    .await;
    let wallet = portfolio(&client, "0xacacabccabacabcabca0123456789abcdefaaaaa")
        .await
        .unwrap();
    assert!(wallet.accounts.is_empty());
    assert!(recent_trades(&client, &[1], 0).await.unwrap().is_empty());
}

#[test]
fn complete_requires_an_unbroken_period_with_a_change() {
    for days in [vec![], vec![0], vec![0, 1], vec![0, 2]] {
        let points = days
            .into_iter()
            .map(|d| point(d * DAY, "1", "0", "1"))
            .collect();
        let pnl = WalletPnl::new(BTreeMap::from([(7, points)]), Resolution::Day, 0, 2 * DAY);
        assert!(!pnl.complete, "{:?}", pnl.chart);
    }
    assert!(!WalletPnl::new(BTreeMap::new(), Resolution::Day, 0, DAY).complete);
}
