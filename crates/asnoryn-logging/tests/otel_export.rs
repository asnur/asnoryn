//! Its own test binary: `init_with_tracing` installs the process-wide logger.
#![cfg(feature = "otel")]

use std::time::Duration;

use asnoryn_logging::{Format, LoggingConfig, TracingConfig, init_with_tracing};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Accepts one OTLP request and returns its request line and body size.
async fn fake_collector(listener: TcpListener) -> (String, usize) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];

    let header_end = loop {
        let n = socket.read(&mut buf).await.unwrap();
        request.extend_from_slice(&buf[..n]);
        if let Some(pos) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head = String::from_utf8_lossy(&request[..header_end]).to_string();
    let content_length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .unwrap_or(0);

    while request.len() - header_end < content_length {
        let n = socket.read(&mut buf).await.unwrap();
        request.extend_from_slice(&buf[..n]);
    }

    socket
        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
        .await
        .unwrap();

    let request_line = head.lines().next().unwrap_or_default().to_string();
    (request_line, content_length)
}

#[tokio::test(flavor = "multi_thread")]
async fn exports_spans_and_shuts_down_inside_runtime() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let collector = tokio::spawn(fake_collector(listener));

    let logging = LoggingConfig {
        level: "info".to_string(),
        format: Format::Compact,
    };
    let tracing = TracingConfig {
        enabled: true,
        endpoint,
        timeout_secs: 5,
        service_name: "otel-test".to_string(),
        ..Default::default()
    };
    let tracer = init_with_tracing(&logging, &tracing).unwrap();
    assert!(tracer.is_enabled());

    tracing::info_span!("work").in_scope(|| tracing::info!("inside the span"));

    // Called on a runtime worker thread on purpose: the exporter must not panic here.
    tracer.shutdown().unwrap();

    let (request_line, body_len) = tokio::time::timeout(Duration::from_secs(5), collector)
        .await
        .expect("collector received the spans")
        .unwrap();
    assert!(
        request_line.starts_with("POST /v1/traces "),
        "{request_line}"
    );
    assert!(body_len > 0);
}
