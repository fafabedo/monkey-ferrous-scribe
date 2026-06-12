mod error;
mod handlers;
mod models;
mod s3;
mod supabase;
mod worker;

use std::{net::SocketAddr, sync::Arc};

use axum::{Router, routing::{get, post}};
use tokio::sync::mpsc;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use handlers::{import_start, import_status, export_start};
use worker::{JobMessage, run_worker};

#[derive(Clone)]
pub struct AppState {
    pub supabase: Arc<supabase::Client>,
    pub s3: Arc<s3::Client>,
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
    let s3 = Arc::new(s3::Client::from_env().await);

    // In-process job queue — 1 000 rows max means a small buffer is fine.
    let (job_tx, job_rx) = mpsc::channel::<JobMessage>(64);

    tokio::spawn(run_worker(job_rx, Arc::clone(&supabase), Arc::clone(&s3)));

    let state = AppState { supabase, s3, job_tx };

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/import", post(import_start))
        .route("/import/status", get(import_status))
        .route("/export", post(export_start))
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
