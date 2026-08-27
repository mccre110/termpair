pub mod names;
pub mod server;

use std::net::SocketAddr;
use std::path::PathBuf;

use rand::rngs::OsRng;
use rand::Rng;

pub fn random_string(n: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = OsRng;
    (0..n)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

/// Bind a TermPair HTTP server on `host:port` (port `0` selects an ephemeral port).
/// Returns the bound address and a task handle that serves until aborted.
pub async fn start_http_server(
    host: &str,
    port: u16,
    static_dir: Option<PathBuf>,
    theme: &str,
) -> Result<(SocketAddr, tokio::task::JoinHandle<std::io::Result<()>>), String> {
    let terminals = server::terminal::new_terminals();
    let app = server::create_app(terminals, static_dir, theme);

    let addr = format!("{host}:{port}");
    let sock_addr = tokio::net::lookup_host(&addr)
        .await
        .map_err(|e| format!("cannot resolve {addr} — {e}"))?
        .next()
        .ok_or_else(|| format!("no addresses found for {addr}"))?;

    let listener = tokio::net::TcpListener::bind(sock_addr)
        .await
        .map_err(|e| {
            if port == 0 {
                format!("failed to bind {addr} — {e}")
            } else {
                format!("port {port} is already in use")
            }
        })?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("failed to read bound address — {e}"))?;

    let handle = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    Ok((bound, handle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn http_get(addr: SocketAddr, path: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.expect("write");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.expect("read");
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[tokio::test]
    async fn start_http_server_binds_ephemeral_port_and_pings() {
        let (addr, handle) = start_http_server("127.0.0.1", 0, None, "termpair")
            .await
            .expect("start server");
        assert_ne!(addr.port(), 0);
        let body = http_get(addr, "/ping").await;
        assert!(body.contains("pong"), "unexpected response: {body}");
        handle.abort();
    }
}
