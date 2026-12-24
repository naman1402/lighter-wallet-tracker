// What the dashboard reads from the tracker API. Decimals stay strings, exactly as sent.

export type Coverage = "syncing" | "continuous" | "gap";

export type Position = {
  market_id: number;
  symbol: string;
  /** 1 long, -1 short. `position` and `position_value` carry no sign. */
  sign: number;
  position: string;
  avg_entry_price: string;
  position_value: string;
  unrealized_pnl: string;
  /** "0" when there is none. */
  liquidation_price: string;
  /** Percent: 5.00 is 20x. */
  initial_margin_fraction: string;
  /** 0 cross, 1 isolated. */
  margin_mode: number;
};

export type Asset = {
  asset_id: number;
  symbol: string;
  balance: string;
  locked_balance: string;
  margin_balance: string;
};

export type Account = {
  account_index: number;
  /** 0 main account, 1 subaccount. */
  account_type: number;
  /** 1 unified: spot balances back perp margin. */
  account_trading_mode: number;
  collateral: string;
  available_balance: string;
  total_asset_value: string;
  cross_asset_value: string;
  positions: Position[];
  assets: Asset[];
};

export type Stats = {
  cross_stats: { collateral: string; portfolio_value: string } | null;
  portfolio_value: string;
  available_balance: string;
  margin_usage: string;
  account_trading_mode: number;
};

export type TrackedAccount = {
  account: Account;
  stats: Stats | null;
  live: boolean;
  stats_live: boolean;
  trades: Coverage;
  funding: Coverage;
};

export type Wallet = {
  address: string;
  /** False until Lighter returned the account list, so no accounts means unknown. */
  resolved: boolean;
  error: string | null;
  omitted: number[];
  accounts: TrackedAccount[];
};

export type Fill = {
  account_index: number;
  side: "buy" | "sell";
  action: "open" | "increase" | "reduce" | "close" | "flip" | null;
  /** Null while unknown, which is not zero. */
  realized_pnl: string | null;
  trade: {
    trade_id: number;
    type: "trade" | "liquidation" | "deleverage" | "market-settlement" | "other";
    market_id: number;
    market_symbol: string;
    market_kind: "perps" | "spot";
    size: string;
    price: string;
    usd_amount: string;
    /** Order ID of the seller. "0" when Lighter left it out. */
    ask_id: string;
    /** Order ID of the buyer, likewise. */
    bid_id: string;
    is_maker_ask: boolean;
    /** Unix milliseconds. */
    timestamp: number;
  };
};

export type FillPage = {
  /** Newest first. */
  trades: Fill[];
  /** The tracker holds fills older than the last one here. */
  has_older: boolean;
};

export type Payment = {
  account_index: number;
  payment: {
    funding_id: number;
    /** Unix seconds. */
    timestamp: number;
    market_id: number;
    /** Negative means the account paid. */
    change: string;
    /** Fraction: 0.0001 is 0.01%. */
    rate: string;
    position_size: string;
    position_side: "long" | "short" | "other";
  };
};

export type PnlPoint = {
  /** Unix seconds. */
  timestamp: number;
  trade_pnl: string;
  trade_spot_pnl: string;
  volume: string;
};

export type PnlChange = { perp: string; spot: string; volume: string };

export type WalletPnl = {
  accounts: Record<string, PnlPoint[]>;
  chart: PnlPoint[];
  change: PnlChange | null;
  complete: boolean;
};

export type StreamTrade = Fill["trade"] & {
  bid_account_id: number;
  ask_account_id: number;
  taker_position_size_before?: string;
  maker_position_size_before?: string;
  taker_position_sign_changed?: boolean;
  maker_position_sign_changed?: boolean;
};

export type AccountDelta = {
  account: number;
  /** Null means unchanged. */
  assets: Record<string, Asset> | null;
  positions: Record<string, Position>;
  trades: Record<string, StreamTrade[]>;
  funding_histories: Record<string, unknown[]>;
};

export type Frame =
  | { type: "snapshot"; wallet: Wallet }
  | { type: "account"; data: AccountDelta }
  | { type: "stats"; account: number; stats: Stats };
