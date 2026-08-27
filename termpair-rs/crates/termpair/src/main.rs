mod share;
mod tunnel;

use clap::Parser;
use termpair_common::constants;

#[derive(Parser)]
#[command(
    name = "termpair",
    about = "share your terminal session securely with end-to-end encryption",
    version = constants::TERMPAIR_VERSION,
    after_long_help = "\
USAGE EXAMPLES:
  termpair                              Share with default server
  termpair --tunnel                     Share via a Cloudflare quick tunnel (no server needed)
  termpair share --tunnel               Same as --tunnel
  termpair --public                     Public session (listed, read-only, no encryption)
  termpair --host https://my-server.com Share via a custom server
  termpair --cmd bash                   Share a specific shell
  termpair --read-only                  Viewers can watch but not type

HOW IT WORKS:
  1. termpair launches your shell inside a shared terminal
  2. Terminal output is encrypted and relayed through the server via WebSocket
  3. Browsers decrypt and render the terminal in real-time
  4. The server is a blind relay — it never sees your data (private sessions)
  5. --tunnel starts a local server and exposes it with cloudflared

LINKS:
  GitHub:  https://github.com/cs01/termpair"
)]
struct TermpairArgs {
    #[arg(long, default_value_t = default_shell(), help = "command to run in the shared terminal")]
    cmd: String,
    #[arg(
        short,
        long,
        default_value_t = constants::TERMPAIR_PORT,
        help = "port the server is running on (with --tunnel: local listen port; default is a free port)"
    )]
    port: u16,
    #[arg(
        long,
        default_value = constants::TERMPAIR_HOST,
        help = "URL of the termpair server (ignored with --tunnel)"
    )]
    host: String,
    #[arg(short, long, help = "prevent browser viewers from typing")]
    read_only: bool,
    #[arg(
        short = 'b',
        long,
        help = "automatically open the share link in a browser"
    )]
    open_browser: bool,
    #[arg(
        long,
        help = "make session publicly discoverable (no encryption, read-only for viewers)"
    )]
    public: bool,
    #[arg(short, long, help = "skip confirmation prompt and start immediately")]
    yes: bool,
    #[arg(
        long,
        default_value = "300",
        help = "seconds to retry reconnecting after server disconnect (0 = disable)"
    )]
    reconnect_timeout: u64,
    #[arg(
        long,
        help = "start a local server and expose it with a Cloudflare quick tunnel (requires cloudflared)"
    )]
    tunnel: bool,
}

#[derive(Parser)]
#[command(
    name = "sharemyclaude",
    about = "share your Claude Code session live in the browser",
    version = constants::TERMPAIR_VERSION,
    after_long_help = "\
INSTALL:
  curl -fsSL https://raw.githubusercontent.com/cs01/sharemyclaude/main/install.sh | sh

USAGE EXAMPLES:
  sharemyclaude                  Private session (end-to-end encrypted, link-only access)
  sharemyclaude --public         Public session (listed on sharemyclau.de, read-only, no encryption)
  sharemyclaude -- --model sonnet                       Pass flags to claude after --
  sharemyclaude --public -- --dangerously-skip-permissions

HOW IT WORKS:
  1. sharemyclaude launches Claude Code inside a shared terminal
  2. Terminal output is encrypted and relayed through the server via WebSocket
  3. Browsers decrypt and render the terminal in real-time
  4. The server is a blind relay — it never sees your data (private sessions)

LINKS:
  Website:    https://sharemyclau.de
  GitHub:     https://github.com/cs01/sharemyclaude
  Powered by: https://github.com/cs01/termpair"
)]
struct ShareMyClaudeArgs {
    #[arg(long, help = "make session publicly listed (no encryption, read-only)")]
    public: bool,
    #[arg(short, long, help = "viewers can watch but not type")]
    read_only: bool,
    #[arg(
        short = 'b',
        long,
        help = "automatically open the share link in a browser"
    )]
    open_browser: bool,
    #[arg(
        long,
        default_value = constants::SHAREMYCLAUDE_HOST,
        help = "override server URL"
    )]
    host: String,
    #[arg(
        short,
        long,
        default_value_t = constants::SHAREMYCLAUDE_PORT,
        help = "override server port"
    )]
    port: u16,
    #[arg(short, long, help = "skip confirmation prompt and start immediately")]
    yes: bool,
    #[arg(last = true)]
    claude_args: Vec<String>,
}

fn default_shell() -> String {
    #[cfg(unix)]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "bash".to_string())
    }
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
    }
}

fn binary_name() -> String {
    std::env::args()
        .next()
        .and_then(|a| {
            std::path::Path::new(&a)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

fn argv_without_share_subcommand(mut argv: Vec<String>) -> Vec<String> {
    if argv.get(1).is_some_and(|s| s == "share") {
        argv.remove(1);
    }
    argv
}

fn parse_termpair_args() -> TermpairArgs {
    TermpairArgs::parse_from(argv_without_share_subcommand(std::env::args().collect()))
}

fn build_share_url(host: &str, port: u16) -> Result<String, String> {
    if !host.starts_with("http://") && !host.starts_with("https://") {
        return Err("host must start with either http:// or https://".into());
    }
    let is_default_port = (host.starts_with("https://") && port == 443)
        || (host.starts_with("http://") && port == 80);
    if port != 0 && !is_default_port {
        Ok(format!("{}:{}/", host.trim_end_matches('/'), port))
    } else {
        Ok(format!("{}/", host.trim_end_matches('/')))
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_share(
    cmd_parts: Vec<String>,
    url: String,
    public_url: Option<String>,
    read_only: bool,
    open_browser: bool,
    public: bool,
    yes: bool,
    reconnect_timeout: u64,
) {
    let allow_browser_control = if public { false } else { !read_only };
    let opts = share::ShareOptions {
        cmd: cmd_parts,
        url,
        public_url,
        allow_browser_control,
        open_browser,
        is_public: public,
        yes,
        reconnect_timeout,
    };
    if let Err(e) = share::broadcast_terminal(opts).await {
        eprintln!("error: {}", e);
        std::process::exit(1);
    }
}

async fn wait_for_local_server(addr: std::net::SocketAddr) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for _ in 0..50 {
        if let Ok(mut stream) = tokio::net::TcpStream::connect(addr).await {
            let req = b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
            if stream.write_all(req).await.is_ok() {
                let mut buf = [0u8; 256];
                if let Ok(n) = stream.read(&mut buf).await {
                    if std::str::from_utf8(&buf[..n])
                        .unwrap_or("")
                        .contains("pong")
                    {
                        return Ok(());
                    }
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Err("local server did not become ready".into())
}

async fn start_tunneled_server(port: u16) -> Result<(String, String, LocalTunnelGuards), String> {
    let cloudflared = tunnel::find_cloudflared()?;
    let bind_port = if port == constants::TERMPAIR_PORT {
        0
    } else {
        port
    };

    eprintln!("Starting local TermPair server...");
    let (addr, server) =
        termpair_server::start_http_server("127.0.0.1", bind_port, None, "termpair")
            .await
            .map_err(|e| format!("failed to start local server: {e}"))?;
    wait_for_local_server(addr).await?;
    eprintln!("Local server listening on http://127.0.0.1:{}", addr.port());

    eprintln!("Starting Cloudflare tunnel...");
    let tunnel = tunnel::start_quick_tunnel(addr.port(), cloudflared).await?;
    eprintln!("Tunnel ready: {}", tunnel.public_url);

    let local_url = format!("http://127.0.0.1:{}/", addr.port());
    let public_url = format!("{}/", tunnel.public_url.trim_end_matches('/'));
    Ok((local_url, public_url, LocalTunnelGuards { server, tunnel }))
}

struct LocalTunnelGuards {
    server: tokio::task::JoinHandle<std::io::Result<()>>,
    #[allow(dead_code)]
    tunnel: tunnel::CloudflareTunnel,
}

impl Drop for LocalTunnelGuards {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn run_sharemyclaude() {
    let args = ShareMyClaudeArgs::parse();

    if which::which(constants::SHAREMYCLAUDE_CMD).is_err() {
        eprintln!("error: claude not found. install Claude Code first:");
        eprintln!("  https://docs.anthropic.com/en/docs/claude-code");
        std::process::exit(1);
    }

    let mut cmd_parts = vec![constants::SHAREMYCLAUDE_CMD.to_string()];
    cmd_parts.extend(args.claude_args);
    let url = match build_share_url(&args.host, args.port) {
        Ok(url) => url,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    run_share(
        cmd_parts,
        url,
        None,
        args.read_only,
        args.open_browser,
        args.public,
        args.yes,
        300,
    )
    .await;
}

async fn run_termpair() {
    let args = parse_termpair_args();
    let cmd_parts: Vec<String> =
        shell_words::split(&args.cmd).unwrap_or_else(|_| vec![args.cmd.clone()]);

    let (_guards, url, public_url) = if args.tunnel {
        if args.host != constants::TERMPAIR_HOST {
            eprintln!("warning: --host is ignored when using --tunnel");
        }
        match start_tunneled_server(args.port).await {
            Ok((local_url, public_url, guards)) => (Some(guards), local_url, Some(public_url)),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    } else {
        match build_share_url(&args.host, args.port) {
            Ok(url) => (None, url, None),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    };

    run_share(
        cmd_parts,
        url,
        public_url,
        args.read_only,
        args.open_browser,
        args.public,
        args.yes,
        args.reconnect_timeout,
    )
    .await;
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_target(false).init();

    if binary_name() == "sharemyclaude" {
        run_sharemyclaude().await;
    } else {
        run_termpair().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn build_share_url_omits_default_https_port() {
        assert_eq!(
            build_share_url("https://example.com", 443).unwrap(),
            "https://example.com/"
        );
    }

    #[test]
    fn build_share_url_includes_non_default_port() {
        assert_eq!(
            build_share_url("http://localhost", 8000).unwrap(),
            "http://localhost:8000/"
        );
    }

    #[test]
    fn build_share_url_rejects_missing_scheme() {
        assert!(build_share_url("localhost", 8000).is_err());
    }

    #[test]
    fn help_includes_tunnel_flag() {
        let help = TermpairArgs::command().render_long_help().to_string();
        assert!(help.contains("--tunnel"));
        assert!(help.contains("cloudflared"));
    }

    #[test]
    fn strips_share_subcommand_alias() {
        let argv = argv_without_share_subcommand(
            ["termpair", "share", "--tunnel", "--yes"]
                .into_iter()
                .map(String::from)
                .collect(),
        );
        let args = TermpairArgs::parse_from(argv);
        assert!(args.tunnel);
        assert!(args.yes);
    }

    #[test]
    fn parses_tunnel_flag() {
        let args = TermpairArgs::parse_from(["termpair", "--tunnel", "--yes"]);
        assert!(args.tunnel);
        assert!(args.yes);
    }
}
