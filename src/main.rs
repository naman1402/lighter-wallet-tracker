use std::error::Error;

use lighter_wallet_tracker::api::{self, App};
use lighter_wallet_tracker::data::lighter::{Client, MAINNET_API, MAINNET_WS};
use lighter_wallet_tracker::tracker::Tracker;
use tokio::net::TcpListener;

/// Local only: the API has no authentication. Pass another address as the first argument.
const BIND: &str = "127.0.0.1:8080";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let bind = std::env::args().nth(1).unwrap_or_else(|| BIND.to_owned());
    let client = Client::new(MAINNET_API)?;
    let tracker = Tracker::start(client.clone(), MAINNET_WS);
    let listener = TcpListener::bind(&bind).await?;
    println!("listening on http://{}", listener.local_addr()?);

    let app = App::new(client, tracker.clone());
    let shutdown = async move {
        let _ = tokio::signal::ctrl_c().await;
        tracker.shutdown().await;
    };
    Ok(api::serve(listener, app, shutdown).await?)
}
