use pd_agent::{
    files::FileService,
    pty_mgr::PtyManager,
    rtc::select_lan_ip,
    server::{AppState, build_router, load_rustls_config, make_tls_nodelay_acceptor},
};

use anyhow::Result;
use clap::{Parser, Subcommand};
use pd_crypto::{AuditLog, Keystore, PairingManager, RateLimiter};
use pd_hal::{initialize_hal, sys::SystemController};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
#[cfg(not(unix))]
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

#[derive(Parser)]
#[command(name = "pocketdesk-agent", version, about = "Zero-Trust Remote Access & Management Host Daemon")]
struct Cli {
    #[arg(long, default_value = "8443")]
    port: u16,

    #[arg(long, default_value = "0.0.0.0")]
    bind: String,

    #[arg(long)]
    data_dir: Option<PathBuf>,

    #[arg(long)]
    client_dist: Option<PathBuf>,

    #[arg(long, help = "Run in background daemon mode")]
    daemon: bool,

    #[arg(long, help = "Mint and display a one-time QR/PIN pairing session on startup")]
    pair_on_start: bool,

    #[arg(long, help = "Use headless synthetic video test pattern instead of interactive portal prompt")]
    headless_video: bool,

    #[arg(long, help = "Allow Wayland xdg-desktop-portal interactive consent dialog on startup (enabled by default)")]
    allow_portal_prompt: bool,

    #[arg(long, help = "Skip Wayland xdg-desktop-portal consent dialog on startup")]
    no_portal_prompt: bool,

    #[arg(long, help = "Automatically start a Cloudflare Quick Tunnel (trycloudflare.com) for LTE/5G access")]
    cloudflare: bool,

    #[arg(long, help = "Public HTTPS URL (e.g. Cloudflare Tunnel) included in QR endpoints")]
    public_url: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate a one-time QR code & 6-digit PIN for pairing a smartphone
    Pair {
        #[arg(long, default_value = "120")]
        ttl_secs: i64,
    },
    /// List currently paired trusted mobile devices
    Devices,
    /// Revoke trust for a paired device ID
    Revoke { device_id: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Install str0m crypto provider & rustls ring crypto provider once at startup
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    str0m::crypto::from_feature_flags().install_process_default();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "pd_agent=info,pd_hal=info,pd_crypto=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    let sock_path = data_dir.join("control.sock");

    if let Some(cmd) = cli.command {
        return handle_cli_command(cmd, &data_dir, &sock_path, cli.port).await;
    }

    let host_name = hostname_string();
    let lan_ip = select_lan_ip();
    let extra_sans = vec![lan_ip.to_string()];
    let ks = Keystore::open_or_init(&data_dir, &host_name, &extra_sans)?;
    let rustls_cfg = load_rustls_config(&ks).await?;
    let audit = AuditLog::open(data_dir.join("audit.jsonl"))?;

    let allow_portal = cli.allow_portal_prompt || (!cli.headless_video && !cli.no_portal_prompt);
    let hal = initialize_hal(cli.headless_video, allow_portal).await;
    let fs_root = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                PathBuf::from("C:\\")
            } else {
                PathBuf::from("/")
            }
        });

    let state = Arc::new(AppState {
        keystore: RwLock::new(ks),
        pairing: Mutex::new(PairingManager::new()),
        rate_limiter: Mutex::new(RateLimiter::new(
            Duration::from_secs(60),
            5,
            Duration::from_secs(30),
        )),
        audit,
        hal,
        sys: SystemController::new(),
        pty: PtyManager::new(),
        files: FileService::new(fs_root),
    });

    let mut public_urls: Vec<String> = Vec::new();
    if let Some(ref u) = cli.public_url {
        let trimmed = u.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() {
            public_urls.push(trimmed);
        }
    }
    let mut _cf_guard: Option<tokio::process::Child> = None;
    if cli.cloudflare {
        match start_cloudflare_quick_tunnel(cli.port).await {
            Ok((cf_url, child)) => {
                info!(url = %cf_url, "Cloudflare Quick Tunnel active (works over mobile LTE/5G without Wi-Fi)");
                public_urls.insert(0, cf_url);
                _cf_guard = Some(child);
            }
            Err(e) => {
                warn!(error = %e, "failed to start cloudflared quick tunnel; continuing with LAN endpoint");
            }
        }
    }

    if cli.pair_on_start {
        print_new_pairing_session(&state, cli.port, 300, &public_urls).await?;
    }

    // Spawn local 0600 Unix IPC (or localhost control.port on Windows) so `pocketdesk-agent pair` works live
    let state_ipc = Arc::clone(&state);
    let sock_clone = sock_path.clone();
    let data_dir_ipc = data_dir.clone();
    let port_for_ipc = cli.port;
    let public_for_ipc = public_urls.clone();
    tokio::spawn(async move {
        let _ = run_local_admin_ipc(state_ipc, data_dir_ipc, sock_clone, port_for_ipc, public_for_ipc).await;
    });

    let dist_dir = cli.client_dist.or_else(|| {
        let candidate = PathBuf::from("client/dist");
        candidate.exists().then_some(candidate)
    });

    let app = build_router(Arc::clone(&state), dist_dir).await;
    let bind_addr: SocketAddr = format!("{}:{port}", cli.bind, port = cli.port).parse()?;

    info!(
        %bind_addr,
        lan_url = %format!("https://{lan_ip}:{}", cli.port),
        input = state.hal.input.backend_name(),
        video = state.hal.capture.encoder_name(),
        "PocketDesk Host Agent listening (TLS 1.3 + WebRTC)"
    );

    axum_server::bind(bind_addr)
        .acceptor(make_tls_nodelay_acceptor(rustls_cfg))
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;

    Ok(())
}

async fn handle_cli_command(
    cmd: Commands,
    data_dir: &PathBuf,
    sock_path: &PathBuf,
    port: u16,
) -> Result<()> {
    match cmd {
        Commands::Pair { ttl_secs } => {
            if let Ok(Some(resp)) = request_live_pair_via_ipc(data_dir, sock_path, ttl_secs).await {
                println!("\n{}", resp["qr_ascii"].as_str().unwrap_or(""));
                println!("=== POCKETDESK ONE-TIME PAIRING ===");
                println!("Scan QR with your phone camera to open & auto-pair without typing.");
                println!("Auto-Link : {}", resp["pairing_uri"].as_str().unwrap_or(""));
                println!("PIN       : {} (manual fallback)", resp["pin"].as_str().unwrap_or(""));
                println!("SPKI Pin  : {}", resp["spki_sha256"].as_str().unwrap_or(""));
                println!("Expires   : {ttl_secs}s\n");
                return Ok(());
            }
            warn!("daemon not running on {}; printing offline preview only (start daemon with --pair-on-start for live pairing)", sock_path.display());
            let ks = Keystore::open_or_init(data_dir, &hostname_string(), &[])?;
            let mut pm = PairingManager::new();
            let lan_ip = select_lan_ip();
            let view = pm.create_session(
                ks.host_id(),
                ks.host_name(),
                vec![format!("https://{lan_ip}:{port}")],
                ks.spki_sha256(),
                &ks.host_ed25519_pub_b64()?,
                ttl_secs,
            );
            println!("\n{}\nPIN: {}\nURI: {}\n", view.qr_ascii, view.pin, view.pairing_uri);
            Ok(())
        }
        Commands::Devices => {
            let ks = Keystore::open_or_init(data_dir, &hostname_string(), &[])?;
            let devs = ks.list_devices();
            if devs.is_empty() {
                println!("No paired devices.");
            } else {
                for d in devs {
                    println!("{} | {} | pub={}...", d.device_id, d.device_name, &d.ed25519_pub_b64[..12]);
                }
            }
            Ok(())
        }
        Commands::Revoke { device_id } => {
            let mut ks = Keystore::open_or_init(data_dir, &hostname_string(), &[])?;
            if ks.revoke_device(&device_id)? {
                println!("Revoked device {device_id}");
            } else {
                println!("Device {device_id} not found");
            }
            Ok(())
        }
    }
}

async fn print_new_pairing_session(
    state: &AppState,
    port: u16,
    ttl_secs: i64,
    public_urls: &[String],
) -> Result<()> {
    let view = mint_pairing_view(state, port, ttl_secs, public_urls).await?;
    println!("\n{}", view.qr_ascii);
    println!("=== POCKETDESK ONE-TIME PAIRING ===");
    println!("Scan QR with your phone camera to open & auto-pair without typing.");
    println!("Auto-Link : {}", view.pairing_uri);
    println!("PIN       : {} (manual fallback)", view.pin);
    println!("SPKI Pin  : {}", view.payload.spki_sha256);
    println!("Endpoints : {:?}\n", view.payload.endpoints);
    Ok(())
}

async fn mint_pairing_view(
    state: &AppState,
    port: u16,
    ttl_secs: i64,
    public_urls: &[String],
) -> Result<pd_crypto::PairingSessionView> {
    let ks = state.keystore.read().await;
    let lan_ip = select_lan_ip();
    let mut endpoints: Vec<String> = public_urls.to_vec();
    endpoints.push(format!("https://{lan_ip}:{port}"));
    endpoints.push(format!("https://127.0.0.1:{port}"));
    let view = state.pairing.lock().await.create_session(
        ks.host_id(),
        ks.host_name(),
        endpoints,
        ks.spki_sha256(),
        &ks.host_ed25519_pub_b64()?,
        ttl_secs,
    );
    Ok(view)
}

async fn start_cloudflare_quick_tunnel(port: u16) -> Result<(String, tokio::process::Child)> {
    let mut child = tokio::process::Command::new("cloudflared")
        .args([
            "tunnel",
            "--url",
            &format!("https://127.0.0.1:{port}"),
            "--no-tls-verify",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(8);
    if let Some(stderr) = child.stderr.take() {
        let tx_err = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(url) = extract_trycloudflare_url(&line) {
                    let _ = tx_err.send(url).await;
                }
            }
        });
    }
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(url) = extract_trycloudflare_url(&line) {
                    let _ = tx.send(url).await;
                }
            }
        });
    }

    let url = tokio::time::timeout(Duration::from_secs(18), rx.recv())
        .await
        .map_err(|_| anyhow::anyhow!("timed out waiting for trycloudflare.com URL"))?
        .ok_or_else(|| anyhow::anyhow!("cloudflared exited before publishing tunnel URL"))?;
    Ok((url, child))
}

fn extract_trycloudflare_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let url: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-'))
        .collect();
    if url.contains(".trycloudflare.com") {
        Some(url.trim_end_matches('/').to_string())
    } else {
        None
    }
}

async fn request_live_pair_via_ipc(
    data_dir: &PathBuf,
    sock_path: &PathBuf,
    ttl_secs: i64,
) -> Result<Option<serde_json::Value>> {
    let req = serde_json::json!({ "op": "pair", "ttl_secs": ttl_secs }).to_string();
    #[cfg(unix)]
    {
        let _ = data_dir;
        let Ok(mut stream) = UnixStream::connect(sock_path).await else {
            return Ok(None);
        };
        stream.write_all(req.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let resp: serde_json::Value = serde_json::from_str(&line)?;
        return Ok(Some(resp));
    }
    #[cfg(not(unix))]
    {
        let _ = sock_path;
        let port_file = data_dir.join("control.port");
        let Ok(port_str) = std::fs::read_to_string(&port_file) else {
            return Ok(None);
        };
        let Ok(ipc_port) = port_str.trim().parse::<u16>() else {
            return Ok(None);
        };
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", ipc_port)).await else {
            return Ok(None);
        };
        stream.write_all(req.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let resp: serde_json::Value = serde_json::from_str(&line)?;
        Ok(Some(resp))
    }
}

async fn handle_ipc_conn<S>(state_conn: Arc<AppState>, stream: S, port: u16, pub_clone: Vec<String>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader);
    let mut line = String::new();
    if lines.read_line(&mut line).await.is_ok() {
        if let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) {
            if req["op"] == "pair" {
                let ttl = req["ttl_secs"].as_i64().unwrap_or(120);
                if let Ok(view) = mint_pairing_view(&state_conn, port, ttl, &pub_clone).await {
                    let resp = serde_json::json!({
                        "pin": view.pin,
                        "pairing_uri": view.pairing_uri,
                        "qr_ascii": view.qr_ascii,
                        "spki_sha256": view.payload.spki_sha256,
                    })
                    .to_string();
                    let _ = writer.write_all(resp.as_bytes()).await;
                    let _ = writer.write_all(b"\n").await;
                }
            }
        }
    }
}

async fn run_local_admin_ipc(
    state: Arc<AppState>,
    data_dir: PathBuf,
    sock_path: PathBuf,
    port: u16,
    public_urls: Vec<String>,
) -> Result<()> {
    #[cfg(unix)]
    {
        let _ = data_dir;
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path)?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let state_conn = Arc::clone(&state);
            let pub_clone = public_urls.clone();
            tokio::spawn(handle_ipc_conn(state_conn, stream, port, pub_clone));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = sock_path;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let ipc_port = listener.local_addr()?.port();
        std::fs::create_dir_all(&data_dir)?;
        std::fs::write(data_dir.join("control.port"), ipc_port.to_string())?;
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let state_conn = Arc::clone(&state);
            let pub_clone = public_urls.clone();
            tokio::spawn(handle_ipc_conn(state_conn, stream, port, pub_clone));
        }
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("PocketDesk");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile).join(".pocketdesk");
        }
        return PathBuf::from("C:\\ProgramData\\PocketDesk");
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join("Library/Application Support/pocketdesk");
        }
        return PathBuf::from("/var/lib/pocketdesk");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("pocketdesk");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".local/share/pocketdesk");
        }
        PathBuf::from("/var/lib/pocketdesk")
    }
}

fn hostname_string() -> String {
    if let Ok(s) = std::fs::read_to_string("/etc/hostname") {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(v) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").output() {
        if out.status.success() {
            let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !t.is_empty() {
                return t;
            }
        }
    }
    "pocketdesk-host".into()
}
