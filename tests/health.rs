mod common;

use std::net::SocketAddr;

use axum::http::StatusCode;
use common::get;
use sqlx::PgPool;
use theca_stats::{healthcheck, router};
use tokio::net::TcpListener;

#[sqlx::test]
async fn health_answers_while_the_database_does_and_says_so_when_it_does_not(pool: PgPool) {
    let answer = get(&pool, "/health").await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, "ok");

    pool.close().await;
    assert_eq!(
        get(&pool, "/health").await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

/// A real server on a free port: the one the image's healthcheck asks.
async fn serve(pool: PgPool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(common::state(&pool)))
            .await
            .unwrap();
    });
    addr
}

async fn ask(addr: SocketAddr) -> Result<(), String> {
    tokio::task::spawn_blocking(move || healthcheck(addr).map_err(|error| error.to_string()))
        .await
        .unwrap()
}

#[sqlx::test]
async fn the_healthcheck_passes_against_a_healthy_server(pool: PgPool) {
    assert_eq!(ask(serve(pool).await).await, Ok(()));
}

#[sqlx::test]
async fn the_healthcheck_fails_when_the_database_is_gone(pool: PgPool) {
    let addr = serve(pool.clone()).await;
    assert_eq!(ask(addr).await, Ok(()));
    pool.close().await;
    let error = ask(addr).await.unwrap_err();
    assert!(error.contains("503"), "{error}");
}

#[tokio::test]
async fn the_healthcheck_fails_when_nothing_listens() {
    let free = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    };
    assert!(ask(free).await.is_err());
}
