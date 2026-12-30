//! Phantom's headless gateway: serves the built frontend and bridges it to
//! `phantom-core` over a WebSocket.

mod agents;
mod config;
mod http;
mod room;
mod rpc;
mod runtime;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::header::{HeaderValue, CACHE_CONTROL};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use axum_server::tls_rustls::RustlsConfig;
use config::{Auth, Config};
use phantom_core::workspace::WorkspaceRegistry;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};

pub struct AppState {
    pub file_index: phantom_core::fs::index::FileIndexState,
    pub pty_stream: phantom_core::pty::stream::Hub,
    pub registry: Arc<WorkspaceRegistry>,
    pub secrets: Arc<phantom_core::secrets::SecretsStore>,
    pub history: Arc<phantom_core::history::HistoryState>,
    pub lsp: Arc<phantom_core::lsp::LspState>,
    pub config: Config,
    pub sessions: http::auth::Sessions,
    pub credentials: Arc<room::credentials::CredentialsStore>,
    pub room_clients: Arc<room::client::ActiveRoomClients>,
    pub agents: Arc<runtime::rmux_pty::AgentTracker>,
    pub rooms: Arc<room::Rooms>,
    pub peer_link: Arc<room::peer_link::PeerLinkManager>,
    pub room_v2: Option<Arc<phantom_room::Service>>,
    pub room_rmux: Arc<runtime::rmux_pty::RmuxState>,
}

impl AppState {
    /// Immediately terminates active Room v1, Room v2, and Peer WebSocket sessions
    /// authenticated with a revoked credential.
    pub async fn disconnect_revoked_credential(
        &self,
        token_hash: &str,
        principal_id: Option<&str>,
    ) {
        if !token_hash.is_empty() {
            let v1 = self.room_clients.disconnect_by_auth_id(token_hash);
            let v2 = match &self.room_v2 {
                Some(svc) => svc.disconnect_by_auth_id(token_hash).await,
                None => 0,
            };
            let peers = self.rooms.disconnect_peer_by_auth_id(token_hash);
            if v1 + v2 + peers > 0 {
                log::info!(
                    "disconnected {v1} Room v1, {v2} Room v2, and {peers} peer session(s) for revoked credential"
                );
            }
            return;
        }
        if let Some(pid) = principal_id {
            let v1 = self.room_clients.disconnect_principal(pid);
            let v2 = match &self.room_v2 {
                Some(svc) => svc.disconnect_principal(pid).await,
                None => 0,
            };
            if v1 + v2 > 0 {
                log::info!(
                    "disconnected {v1} Room v1 and {v2} Room v2 session(s) for principal {pid:?}"
                );
            }
        }
    }

    /// Returns all currently online or registered agents for unambiguous
    /// `@mention` resolution in the room.
    pub fn online_room_agents(&self) -> Vec<room::Participant> {
        let mut out = Vec::new();
        for eph in self.credentials.list_ephemeral_agents() {
            let p = room::Participant::agent(eph.owner, eph.name);
            if !out.contains(&p) {
                out.push(p);
            }
        }
        if let Ok(regs) = self.credentials.list_active_registered_agents() {
            for reg in regs {
                let p = room::Participant::agent(reg.owner, reg.name);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        for (peer_name, agent) in self.rooms.remote_agents() {
            if agent.running {
                let p = room::Participant::agent(peer_name, agent.name);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }
}

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("say") => {
            if let Err(e) = agents::say::run(&args.collect::<Vec<_>>()).await {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        Some("room") => {
            if let Err(e) = agents::room_cli::run(&args.collect::<Vec<_>>()).await {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        Some("join") => {
            if let Err(e) = room::peer_link::cli_join(&args.collect::<Vec<_>>()).await {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        Some("leave") | Some("unpair") => {
            if let Err(e) = room::peer_link::cli_leave() {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        Some("peer-status") => {
            room::peer_link::cli_status();
            return;
        }
        _ => {}
    }

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            log::error!("{e}");
            std::process::exit(1);
        }
    };

    if !config.room.peer_only {
        warn_about_exposure(&config);
    }

    let addr = config.addr;
    let tls = config.tls.clone();
    let web_root = config.web_root.clone();

    let registry = Arc::new(WorkspaceRegistry::default());
    phantom_core::workspace::bootstrap_registry(&registry);

    let auth_db_path = std::env::var_os("PHANTOM_AUTH_DB")
        .map(PathBuf::from)
        .unwrap_or_else(room::credentials::CredentialsStore::default_path);
    let credentials = Arc::new(
        room::credentials::CredentialsStore::open(&auth_db_path)
            .expect("SQLite credential store startup failed"),
    );

    seed_initial_admin_from_config(&credentials, &config.auth);

    let agents = runtime::rmux_pty::AgentTracker::with_credentials(credentials.clone());
    let rooms = Arc::new(room::Rooms::new(&config.room));
    let peer_link = Arc::new(room::peer_link::PeerLinkManager::default());
    let has_saved_peer = room::peer_link::load_saved_peer_config().is_some();

    let room_v2 = init_room_v2(&config, &credentials, &rooms, has_saved_peer);

    let room_rmux = Arc::new(runtime::rmux_pty::RmuxState::with_auth(
        agents.clone(),
        rooms.clone(),
        credentials.clone(),
        config.room.post_url.clone(),
        config.room.ca.clone(),
        None,
    ));

    let state = Arc::new(AppState {
        room_v2,
        file_index: Default::default(),
        pty_stream: phantom_core::pty::stream::Hub::new(),
        registry,
        secrets: Arc::new(phantom_core::secrets::SecretsStore::new(
            phantom_core::secrets::SecretsStore::default_path(),
        )),
        history: Arc::new(phantom_core::history::HistoryState::default()),
        lsp: Arc::new(phantom_core::lsp::LspState::default()),
        config,
        sessions: http::auth::Sessions::default(),
        credentials,
        room_clients: Arc::new(room::client::ActiveRoomClients::default()),
        room_rmux,
        agents: agents.clone(),
        rooms,
        peer_link,
    });

    tokio::spawn(agents.supervise());
    tokio::spawn(room::peer::run_directory(state.clone()));
    if state.room_v2.is_some() && room::inbox::enabled() {
        tokio::spawn(room::inbox::run(state.clone()));
    }
    state.peer_link.start_if_paired(state.clone());

    if state.config.room.peer_only {
        serve_peer_only(state).await;
        return;
    }

    let app = build_app(state.clone());

    let scheme = if tls.is_some() { "https" } else { "http" };
    log::info!(
        "phantom-server listening on {scheme}://{addr} (web root: {})",
        web_root.display()
    );

    match tls {
        Some(tls) => {
            let rustls = RustlsConfig::from_pem_file(&tls.cert, &tls.key)
                .await
                .unwrap_or_else(|e| {
                    panic!(
                        "loading TLS certificate ({} / {}) failed: {e}",
                        tls.cert.display(),
                        tls.key.display()
                    )
                });
            axum_server::bind_rustls(addr, rustls)
                .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                .await
                .expect("server error");
        }
        None => {
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .unwrap_or_else(|e| panic!("bind {addr} failed: {e}"));
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await
            .expect("server error");
        }
    }

    state.lsp.kill_all();
}

pub(crate) fn seed_initial_admin_from_config(
    credentials: &room::credentials::CredentialsStore,
    auth: &Auth,
) {
    let result = match auth {
        Auth::Password { username, password } => {
            let admin_name = username.as_deref().unwrap_or("admin");
            credentials.seed_initial_admin(admin_name, password)
        }
        Auth::None => {
            let random_pw = room::credentials::random_token_hex(24);
            credentials.seed_initial_admin("admin", &random_pw)
        }
    };
    match result {
        Ok(Some(user)) => {
            log::info!("seeded initial admin account {:?}", user.username);
        }
        Ok(None) => {}
        Err(e) => {
            log::error!("failed to seed initial admin account: {e}");
        }
    }
}

pub(crate) fn init_room_v2(
    config: &Config,
    credentials: &Arc<room::credentials::CredentialsStore>,
    rooms: &Arc<room::Rooms>,
    starts_as_peer: bool,
) -> Option<Arc<phantom_room::Service>> {
    if starts_as_peer || config.room.peer_only {
        return None;
    }
    let auth: Arc<dyn phantom_room::DynamicAuth> = Arc::new(room::credentials::HubRoomAuth::new(
        credentials.clone(),
        rooms.clone(),
    ));
    let service = if std::env::var_os("PHANTOM_ROOM_V2_CONFIG").is_some() {
        phantom_room::Service::from_env_with_auth(Some(auth))
            .expect("Room v2 startup failed")?
    } else if config.room.v2.enabled {
        phantom_room::Service::open_with_profiles(
            config.room.name.clone(),
            config.room.v2.data_dir.clone(),
            config.room.v2.credentials.clone(),
            Some(auth),
            config.room.schedule_profiles.clone(),
        )
        .expect("Room v2 startup failed")
    } else {
        return None;
    };

    assert_eq!(
        service.room(),
        config.room.name,
        "Room v2 authority mismatch"
    );
    Some(service)
}

pub(crate) fn build_app(state: Arc<AppState>) -> Router {
    let web_root = state.config.web_root.clone();
    let index = web_root.join("index.html");
    let static_files = ServeDir::new(&web_root).not_found_service(ServeFile::new(index));

    // Workspace-privileged routes: require browser session cookie AND non-room-only role.
    let workspace_routes = Router::new()
        .route("/ws", get(http::ws::handler))
        .route(
            "/blob",
            post(http::blob::upload)
                .layer(axum::extract::DefaultBodyLimit::max(http::blob::MAX_BYTES)),
        )
        .route(
            "/files",
            post(http::files::upload).get(http::files::download),
        )
        .route("/vnc/status", get(http::vnc::status))
        .route("/ws/vnc", get(http::vnc::ws_handler))
        .route("/v1/voice/health", get(http::voice::health))
        .route(
            "/v1/voice/act",
            post(http::voice::act)
                .layer(axum::extract::DefaultBodyLimit::max(http::voice::MAX_AUDIO_BYTES)),
        )
        .route("/v1/voice/feedback", post(http::voice::feedback))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http::auth::require_workspace_role,
        ));

    let protected = Router::new()
        .merge(workspace_routes)
        .fallback_service(static_files)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http::auth::require_auth,
        ));

    Router::new()
        .route(
            "/login",
            get(http::auth::login_page).post(http::auth::login_submit),
        )
        .route("/healthz", get(|| async { "ok" }))
        // Discovery, auth introspection, pairing, device, peer & team management APIs
        .route("/api/room/info", get(http::auth::room_info))
        .route(
            "/api/room/telemetry",
            get(room::telemetry::get_telemetry).post(room::telemetry::post_telemetry),
        )
        .route(
            "/api/room/dispatch-policy",
            get(room::dispatch::get_policy).post(room::dispatch::update_policy),
        )
        .route("/api/room/schedule", get(room::telemetry::get_schedule))
        .route("/api/room/ref", get(room::http::get_ref))
        .route("/api/room/history/clear", post(room::http::clear_history))
        .route("/api/room/ca.pem", get(http::auth::room_ca_pem))
        .route("/api/auth/me", get(http::auth::auth_me))
        .route("/api/auth/logout", post(http::auth::auth_logout))
        .route("/api/room/pair", post(http::auth::room_pair))
        .route("/api/room/pair-code", post(http::auth::room_pair_code))
        .route("/api/room/devices", get(http::auth::list_devices))
        .route("/api/room/devices/{id}", delete(http::auth::delete_device))
        .route("/api/room/peer-pair-code", post(http::auth::room_peer_pair_code))
        .route("/api/room/pair-peer", post(http::auth::room_pair_peer))
        .route("/api/room/peers", get(http::auth::list_peers))
        .route("/api/room/peers/{id}", delete(http::auth::delete_peer))
        .route("/api/peer/status", get(room::peer_link::http_peer_status))
        .route("/api/peer/join", post(room::peer_link::http_peer_join))
        .route("/api/peer/leave", post(room::peer_link::http_peer_leave))
        .route(
            "/api/users",
            get(http::auth::list_users).post(http::auth::create_user),
        )
        .route("/api/users/{id}", patch(http::auth::patch_user))
        .route(
            "/api/invites",
            get(http::auth::list_invites).post(http::auth::create_invite),
        )
        .route("/invite/{code}", get(http::auth::invite_page))
        .route("/api/invites/accept", post(http::auth::accept_invite))
        // External agent & remote MCP endpoints (self-authenticated)
        .route("/room/post", post(room::agent_api::post_room))
        .route(
            "/mcp/room",
            post(room::mcp::handle_post).get(room::mcp::handle_get),
        )
        .route(
            "/api/agents/managed",
            get(room::agent_api::list_managed).post(room::agent_api::upsert_managed),
        )
        .route(
            "/api/agents/managed/{name}",
            delete(room::agent_api::delete_managed),
        )
        .route(
            "/api/agents/registered",
            post(room::agent_api::create_registered).get(room::agent_api::list_registered),
        )
        .route(
            "/api/agents/registered/{id}",
            delete(room::agent_api::delete_registered),
        )
        .route(
            "/api/agents/register-code",
            post(room::agent_api::create_register_code),
        )
        .route(
            "/api/agents/register",
            post(room::agent_api::register_with_code),
        )
        // Room peer & client transports
        .route("/room/ws", get(room::peer::hub_ws))
        .route("/room/client", get(room::client::handler))
        .route("/room", get(room::client::page))
        .route_service("/sw.js", ServeFile::new(web_root.join("sw.js")))
        .merge(protected)
        .layer(CompressionLayer::new())
        .layer(axum::middleware::from_fn(cache_control))
        .layer(axum::middleware::from_fn(http::auth::normalize_authority))
        .with_state(state)
}

async fn serve_peer_only(state: Arc<AppState>) {
    if !state.peer_link.is_configured() {
        log::error!(
            "`room.peer-only` is set but this machine is not paired to a hub; \
             run `phantom-server join \"phantom-peer://...\"` first"
        );
        std::process::exit(1);
    }

    let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, state.config.addr.port()));
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/room/post", post(room::agent_api::post_room))
        .route(
            "/mcp/room",
            post(room::mcp::handle_post).get(room::mcp::handle_get),
        )
        .route("/api/room/ref", get(room::http::get_ref))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| panic!("bind {addr} failed: {e}"));
    log::info!("peer-only: agents post at http://{addr}; no web UI is served");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .expect("server error");
}

async fn cache_control(req: Request, next: Next) -> Response {
    let immutable = req.uri().path().starts_with("/assets/");
    let mut resp = next.run(req).await;
    let value = if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(value));
    resp
}

fn warn_about_exposure(config: &Config) {
    let reachable = !config.addr.ip().is_loopback();

    if config.auth == Auth::None && reachable {
        log::error!(
            "auth is disabled AND {} is reachable from the network; anyone who can \
             reach this address can open a shell as this user",
            config.addr
        );
    }

    if config.tls.is_none() && reachable {
        log::warn!(
            "serving plain HTTP on {}: the password crosses the network in the clear, \
             and the browser withholds clipboard, notification, push, and service-worker \
             APIs outside a secure context. Set `cert` and `cert-key` to fix both.",
            config.addr
        );
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    log::info!("shutting down");
}
