use axum::{extract::ws::WebSocketUpgrade, routing::get, Router};
use phantom_room::Service;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = Service::from_env()?.ok_or("set PHANTOM_ROOM_V2_CONFIG")?;
    let peer = hub.clone();
    let app = Router::new()
        .route(
            "/room/client",
            get(move |ws: WebSocketUpgrade| async move { hub.upgrade(ws, false) }),
        )
        .route(
            "/room/ws",
            get(move |ws: WebSocketUpgrade| async move { peer.upgrade(ws, true) }),
        );
    let port = std::env::var("PHANTOM_ROOM_PORT")
        .unwrap_or_else(|_| "8100".into())
        .parse::<u16>()?;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    eprintln!("phantom-roomd listening on {}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}
