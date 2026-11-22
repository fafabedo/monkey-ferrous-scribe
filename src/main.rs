mod auth;
mod error;
mod handlers;
mod models;
mod supabase;
mod vault;
mod worker;

use std::{net::SocketAddr, sync::Arc};

use axum::{Router, middleware, routing::{get, post}};
use tokio::sync::mpsc;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use handlers::{export_start, import_start, import_status, import_upload};
use worker::{JobMessage, run_worker};

#[derive(Clone)]
pub struct AppState {
    pub supabase: Arc<supabase::Client>,
    pub job_tx: mpsc::Sender<JobMessage>,
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "monkey_ferrous_scribe=debug,tower_http=debug".into()))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let supabase = Arc::new(supabase::Client::from_env());

    let (job_tx, job_rx) = mpsc::channel::<JobMessage>(64);

    tokio::spawn(run_worker(job_rx, Arc::clone(&supabase)));

    let state = AppState { supabase, job_tx };

    // /health is public — all other routes require a valid Supabase JWT
    // (or AUTH_BYPASS=true in .env for local dev).
    let protected = Router::new()
        .route("/import", post(import_start))
        .route("/import/upload", post(import_upload))
        .route("/import/status", get(import_status))
        .route("/export", post(export_start))
        .route_layer(middleware::from_fn(auth::require_auth));

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(protected)
        .with_state(state)
        .layer(TraceLayer::new_for_http());

    let addr: SocketAddr = std::env::var("BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:4200".into())
        .parse()
        .expect("invalid BIND_ADDR");

    tracing::info!("listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
