//! Thin wrapper around `dc-tool-ip`.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct DcTool {
    pub exe: PathBuf,
    pub ip: String,
}

/// Ask dcload-ip to restart itself (its `RBOT` command). This clears dcload's
/// "program running" state after a target program hangs, which otherwise
/// makes dcload silently ignore every later execute. `dc-tool-ip -r` cannot
/// do this: it sends on a socket that is only set up by the version
/// handshake, so the packet never leaves the host.
pub fn send_reboot(ip: &str) -> Result<()> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0")?;
    let mut pkt = Vec::with_capacity(12);
    pkt.extend_from_slice(b"RBOT");
    pkt.extend_from_slice(&[0u8; 8]);
    // dcload v2 answers on any UDP port; 53535 is dc-tool's default, 31313 legacy.
    for port in [53535u16, 31313] {
        sock.send_to(&pkt, (ip, port)).with_context(|| format!("sending RBOT to {ip}:{port}"))?;
    }
    std::thread::sleep(Duration::from_secs(2));
    Ok(())
}

impl DcTool {
    /// Finds `dc-tool-ip` via `$DC_TOOL`, the toolchain in `ACCUCAST_DEPS`, or `$PATH`. The
    /// console's address is `ip` or `$DC_IP`; there is no default.
    pub fn locate(ip: Option<String>) -> Result<Self> {
        let Some(ip) = ip.or_else(|| std::env::var("DC_IP").ok().filter(|s| !s.is_empty())) else {
            bail!("no Dreamcast address: pass --ip or set DC_IP to the console's IP");
        };
        if let Ok(p) = std::env::var("DC_TOOL") {
            return Ok(Self { exe: p.into(), ip });
        }
        let local = accucast_core::deps_dir().join("toolchains/dc/bin/dc-tool-ip");
        if local.exists() {
            return Ok(Self { exe: local, ip });
        }
        Ok(Self { exe: "dc-tool-ip".into(), ip })
    }

    /// Upload and execute `elf`, streaming console output, and wait for the
    /// program to exit (dcload returns when the target calls `exit()`).
    pub fn run_elf(&self, elf: &Path, timeout: Duration) -> Result<String> {
        tracing::info!("dc-tool-ip -t {} -x {}", self.ip, elf.display());
        let mut child = Command::new(&self.exe)
            .args(["-t", &self.ip, "-x"])
            .arg(elf)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| format!("spawning {}", self.exe.display()))?;

        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stdout.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                use std::io::Write;
                let _ = std::io::stdout().write_all(&chunk[..n]);
                buf.extend_from_slice(&chunk[..n]);
            }
            String::from_utf8_lossy(&buf).into_owned()
        });

        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if start.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                // The target program is presumably hung; get dcload back.
                if let Err(e) = send_reboot(&self.ip) {
                    tracing::warn!("could not reset dcload: {e:#}");
                }
                bail!("dc-tool-ip timed out after {timeout:?} (dcload reset sent)");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let out = reader.join().unwrap_or_default();
        if !status.success() {
            bail!("dc-tool-ip exited with {status}");
        }
        Ok(out)
    }
}
