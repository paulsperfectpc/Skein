use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tracing::{info, warn};

use skein_core::config::jetstream_file_store_bytes;

pub struct NatsSidecar {
    child: Child,
    pub url: String,
    pub config_path: PathBuf,
}

impl NatsSidecar {
    /// Spawns a local `nats-server` with JetStream, mandatory token auth, and optional ChaCha20 encryption at rest.
    pub async fn start(
        data_dir: &Path,
        nats_url: &str,
        nats_token: &str,
        js_encryption_key: Option<&str>,
    ) -> Result<Self> {
        let port = parse_port_from_url(nats_url).unwrap_or(4222);
        let store_dir = data_dir.join("nats-jetstream");
        std::fs::create_dir_all(&store_dir)?;

        let max_file_store = jetstream_file_store_bytes();
        let config_path = data_dir.join("nats-server.conf");
        let escaped_tok = nats_token.replace('\\', "\\\\").replace('"', "\\\"");
        let enc_block = match js_encryption_key.filter(|k| !k.trim().is_empty()) {
            Some(k) => {
                let esc = k.trim().replace('\\', "\\\\").replace('"', "\\\"");
                format!("  cipher: chacha\n  key: \"{esc}\"\n")
            }
            None => String::new(),
        };
        let conf = format!(
            "# Managed by Skein Hub — auto-generated\n\
             listen: 127.0.0.1:{port}\n\
             max_payload: 4MB\n\
             authorization {{\n\
               token: \"{escaped_tok}\"\n\
             }}\n\
             jetstream {{\n\
               store_dir: \"{}\"\n\
               {enc_block}\
               max_memory_store: 256MB\n\
               max_file_store: {max_file_store}\n\
             }}\n",
            store_dir.display().to_string().replace('\\', "/")
        );
        std::fs::write(&config_path, conf)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600));
        }

        let bin = find_nats_server_bin()?;
        info!("starting managed nats-server ({}) on 127.0.0.1:{port}", bin.display());
        let child = Command::new(&bin)
            .arg("-c")
            .arg(&config_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("spawning nats-server from {}", bin.display()))?;

        // Wait until TCP port accepts connections (up to 5s)
        let addr = format!("127.0.0.1:{port}");
        let mut ready = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(&addr).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !ready {
            warn!("nats-server did not accept connections on {addr} within 5s");
        }

        Ok(Self {
            child,
            url: format!("nats://127.0.0.1:{port}"),
            config_path,
        })
    }
}

impl Drop for NatsSidecar {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find_nats_server_bin() -> Result<PathBuf> {
    if let Ok(explicit) = std::env::var("SKEIN_NATS_BIN") {
        let p = PathBuf::from(explicit);
        if p.exists() {
            return Ok(p);
        }
    }
    let candidates = [
        "nats-server",
        "/opt/homebrew/bin/nats-server",
        "/usr/local/bin/nats-server",
        "/usr/bin/nats-server",
    ];
    for c in candidates {
        if Command::new(c)
            .arg("-v")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
        {
            return Ok(PathBuf::from(c));
        }
    }
    bail!("nats-server binary not found on PATH; install with `brew install nats-server` or pass --no-nats")
}

fn parse_port_from_url(url: &str) -> Option<u16> {
    let trimmed = url
        .strip_prefix("nats://")
        .or_else(|| url.strip_prefix("tls://"))
        .unwrap_or(url);
    let host_port = trimmed.split('/').next()?;
    let port_str = host_port.rsplit(':').next()?;
    port_str.parse().ok()
}
