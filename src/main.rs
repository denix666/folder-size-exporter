mod config;
mod metrics;
mod scan;

#[cfg(test)]
mod tests;

use std::{
    io,
    net::SocketAddr,
    path::Path,
    sync::{Arc, RwLock},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use gethostname::gethostname;

use config::Config;
use metrics::Metrics;
use scan::Scanner;

type SharedMetrics = Arc<RwLock<Metrics>>;

fn collect(config: Config, scanner: Scanner, metrics: SharedMetrics) -> io::Result<()> {
    loop {
        metrics
            .write()
            .map_err(|_| io::Error::other("Metrics state lock is poisoned"))?
            .start_scan();
        let started = Instant::now();
        let result = scanner.scan();
        let duration = started.elapsed();
        if config.debug || result.errors > 0 {
            eprintln!(
                "Scan completed in {duration:?}: {} entries, {} directories reported, {} errors, {} disappeared entries",
                result.entries,
                result.folders.len(),
                result.errors,
                result.disappeared_entries,
            );
        }
        for error in &result.error_samples {
            eprintln!("Scan error: {error}");
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        metrics
            .write()
            .map_err(|_| io::Error::other("Metrics state lock is poisoned"))?
            .finish_scan(&result, duration, timestamp);
        thread::sleep(Duration::from_secs(config.loop_interval));
    }
}

async fn render_metrics(
    State(metrics): State<SharedMetrics>,
) -> Result<impl IntoResponse, (StatusCode, &'static str)> {
    let body = metrics
        .read()
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "Metrics state unavailable"))?
        .render();
    Ok((
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    ))
}

async fn run() -> io::Result<()> {
    let config = Config::load(Path::new("/etc/folder-size-exporter/config.json"))?;
    let scanner = Scanner::new(&config)?;
    let hostname = gethostname().to_string_lossy().into_owned();
    let metrics = Arc::new(RwLock::new(Metrics::new(&hostname)));
    let router = Router::new()
        .route(&config.metrics_path, get(render_metrics))
        .with_state(Arc::clone(&metrics));
    let addr = SocketAddr::from((config.bind, config.port));
    eprintln!("Starting version: {}", env!("CARGO_PKG_VERSION"));
    eprintln!("Starting server at: http://{addr}{}", config.metrics_path);
    let worker = tokio::task::spawn_blocking(move || collect(config, scanner, metrics));
    tokio::select! {
        result = axum_server::Server::bind(addr).serve(router.into_make_service()) => {
            result?;
            Err(io::Error::other("HTTP server stopped unexpectedly"))
        }
        result = worker => {
            result.map_err(io::Error::other)??;
            Err(io::Error::other("Scan worker stopped unexpectedly"))
        }
    }
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("folder-size-exporter: {error}");
        // Exit immediately: a detached blocking worker may be sleeping between scans.
        std::process::exit(1);
    }
}
