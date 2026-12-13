//! The HTTP embedder never goes through a proxy named in the environment: a proxy would see every text it embeds
//! (ADR-0040 point 8). Its own test binary, because it sets process-wide environment variables.

use std::num::NonZeroUsize;
use std::time::Duration;

use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::embedder::Embedder;
use logseq_mcp_server::semantic::http_embedder::HttpEmbedder;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn proxy_environment_variables_are_ignored() {
    // A proxy on a closed port: a call routed through it would fail to connect. Port 1 is privileged and never bound.
    // SAFETY: this binary has one test, so no other thread reads the environment meanwhile.
    unsafe {
        for key in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            std::env::set_var(key, "http://127.0.0.1:1");
        }
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = if request.starts_with("GET /api/tags") {
                r#"{"models":[{"name":"my-model:latest","digest":"sha256-aaaa"}]}"#
            } else {
                r#"{"embeddings":[[1.0,0.0]]}"#
            };
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    let config = SemanticConfig {
        endpoint,
        model: "my-model".to_owned(),
        dimension: NonZeroUsize::new(2).map(NonZeroUsize::get),
        query_prefix: String::new(),
        document_prefix: String::new(),
        batch_size: 4,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
    };
    let embedder = HttpEmbedder::connect(&config).await.unwrap();
    assert_eq!(embedder.embed_query("alice").await.unwrap(), vec![1.0, 0.0]);
}
