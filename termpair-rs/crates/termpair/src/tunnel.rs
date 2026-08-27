use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const TUNNEL_READY_TIMEOUT: Duration = Duration::from_secs(45);
const TRYCLOUDFLARE_SUFFIX: &str = ".trycloudflare.com";

pub struct CloudflareTunnel {
    child: Child,
    pub public_url: String,
}

impl Drop for CloudflareTunnel {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

pub fn cloudflared_install_hint() -> String {
    [
        "error: --tunnel requires the cloudflared CLI",
        "",
        "Install it:",
        "  macOS:   brew install cloudflared",
        "  Linux:   https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/",
        "  Windows: winget install Cloudflare.cloudflared",
        "",
        "Then re-run: termpair --tunnel",
    ]
    .join("\n")
}

pub fn find_cloudflared() -> Result<PathBuf, String> {
    if let Ok(path) = std::env::var("CLOUDFLARED") {
        let path = PathBuf::from(path);
        if path.as_os_str().is_empty() {
            return Err(cloudflared_install_hint());
        }
        return Ok(path);
    }
    which::which("cloudflared").map_err(|_| cloudflared_install_hint())
}

/// Extract a trycloudflare.com URL from a cloudflared log line.
pub fn parse_tunnel_url(line: &str) -> Option<String> {
    let start = line.find("https://").or_else(|| line.find("http://"))?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '|' | '"' | '\'' | ')' | ']' | ','))
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches(|c: char| {
        !c.is_ascii_alphanumeric() && !matches!(c, '/' | ':' | '.' | '-')
    });
    if !candidate.contains(TRYCLOUDFLARE_SUFFIX) {
        return None;
    }
    let host_end = candidate.find(TRYCLOUDFLARE_SUFFIX)? + TRYCLOUDFLARE_SUFFIX.len();
    let origin = &candidate[..host_end];
    if !origin.starts_with("https://") && !origin.starts_with("http://") {
        return None;
    }
    let host = origin
        .split_once("://")
        .map(|(_, host)| host)
        .unwrap_or(origin);
    if host.is_empty() || host.starts_with('.') || host.contains("..") {
        return None;
    }
    Some(format!("https://{host}"))
}

pub async fn start_quick_tunnel(
    local_port: u16,
    cloudflared: PathBuf,
) -> Result<CloudflareTunnel, String> {
    let origin = format!("http://127.0.0.1:{local_port}");
    let mut child = Command::new(&cloudflared)
        .args(["tunnel", "--no-autoupdate", "--url", &origin])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            format!(
                "failed to start cloudflared ({}): {e}",
                cloudflared.display()
            )
        })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "cloudflared stdout was not piped".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "cloudflared stderr was not piped".to_string())?;

    let (url_tx, mut url_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (log_tx, mut log_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    spawn_line_reader(stdout, url_tx.clone(), log_tx.clone());
    spawn_line_reader(stderr, url_tx, log_tx);

    let mut logs = Vec::new();
    let mut url_closed = false;
    let deadline = tokio::time::Instant::now() + TUNNEL_READY_TIMEOUT;
    loop {
        tokio::select! {
            biased;
            url = url_rx.recv(), if !url_closed => {
                match url {
                    Some(public_url) => {
                        return Ok(CloudflareTunnel { child, public_url });
                    }
                    None => url_closed = true,
                }
            }
            line = log_rx.recv() => {
                if let Some(line) = line {
                    if logs.len() < 40 {
                        logs.push(line);
                    }
                }
            }
            status = child.wait() => {
                match status {
                    Ok(status) => {
                        return Err(format!(
                            "cloudflared exited before the tunnel was ready ({status})\n{}",
                            format_tunnel_logs(&logs)
                        ));
                    }
                    Err(e) => {
                        return Err(format!(
                            "failed to wait for cloudflared: {e}\n{}",
                            format_tunnel_logs(&logs)
                        ));
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = child.start_kill();
                return Err(format!(
                    "timed out waiting for Cloudflare tunnel URL\n{}",
                    format_tunnel_logs(&logs)
                ));
            }
        }
    }
}

fn spawn_line_reader<R>(
    reader: R,
    url_tx: tokio::sync::mpsc::UnboundedSender<String>,
    log_tx: tokio::sync::mpsc::UnboundedSender<String>,
) where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(url) = parse_tunnel_url(&line) {
                let _ = url_tx.send(url);
            }
            let _ = log_tx.send(line);
        }
    });
}

fn format_tunnel_logs(logs: &[String]) -> String {
    if logs.is_empty() {
        return "  (no cloudflared output)".to_string();
    }
    let mut out = String::from("  cloudflared output:");
    for line in logs {
        out.push_str("\n    ");
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_banner_line() {
        let line = "2024-01-01T00:00:00Z INF |  https://random-words-here.trycloudflare.com                                      |";
        assert_eq!(
            parse_tunnel_url(line).as_deref(),
            Some("https://random-words-here.trycloudflare.com")
        );
    }

    #[test]
    fn parse_plain_https_line() {
        assert_eq!(
            parse_tunnel_url("https://abc-def-123.trycloudflare.com").as_deref(),
            Some("https://abc-def-123.trycloudflare.com")
        );
    }

    #[test]
    fn parse_http_upgrades_to_https() {
        assert_eq!(
            parse_tunnel_url("visit http://abc.trycloudflare.com now").as_deref(),
            Some("https://abc.trycloudflare.com")
        );
    }

    #[test]
    fn parse_strips_trailing_slash_and_punctuation() {
        assert_eq!(
            parse_tunnel_url("url=https://abc.trycloudflare.com/").as_deref(),
            Some("https://abc.trycloudflare.com")
        );
        assert_eq!(
            parse_tunnel_url("see https://abc.trycloudflare.com.").as_deref(),
            Some("https://abc.trycloudflare.com")
        );
    }

    #[test]
    fn parse_ignores_unrelated_urls() {
        assert_eq!(
            parse_tunnel_url("https://example.com/trycloudflare.com"),
            None
        );
        assert_eq!(parse_tunnel_url("no url here"), None);
        assert_eq!(parse_tunnel_url("https://.trycloudflare.com"), None);
    }

    #[test]
    fn parse_ignores_path_after_hostname() {
        assert_eq!(
            parse_tunnel_url("https://abc.trycloudflare.com/s/term").as_deref(),
            Some("https://abc.trycloudflare.com")
        );
    }

    #[test]
    fn install_hint_mentions_cloudflared() {
        let hint = cloudflared_install_hint();
        assert!(hint.contains("cloudflared"));
        assert!(hint.contains("  macOS:   brew install cloudflared"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_quick_tunnel_reads_url_from_mock_binary() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("termpair-cloudflared-mock-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mock = dir.join("cloudflared");
        std::fs::write(
            &mock,
            "#!/bin/sh\necho 'INF |  https://mock-words.trycloudflare.com  |' >&2\nsleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();

        let tunnel = start_quick_tunnel(9_001, mock).await.expect("mock tunnel");
        assert_eq!(tunnel.public_url, "https://mock-words.trycloudflare.com");
        let _ = std::fs::remove_dir_all(dir);
    }
}
