//! The one HTTP client.
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

#[allow(deprecated)] // small and pure enough to build anywhere; the newer default needs a C toolchain per platform
pub fn provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> { std::sync::Arc::new(rustls::crypto::ring::default_provider()) }

pub static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    let roots = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect::<rustls::RootCertStore>();
    let tls = rustls::ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().expect("TLS").with_root_certificates(roots).with_no_client_auth();
    reqwest::Client::builder().tls_backend_preconfigured(tls).user_agent("DiscordBot (https://github.com/vibinator/echo-issue-bot, 2.0)")
        .connect_timeout(Duration::from_secs(10)).pool_idle_timeout(Duration::from_secs(70)).pool_max_idle_per_host(2).build().expect("HTTP client")
});
/// Download to a file in pieces, never more than `max` bytes.
pub async fn download(url: &str, to: &Path, max: u64) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut r = HTTP.get(url).timeout(Duration::from_secs(600)).send().await.map_err(|e| e.without_url().to_string())?;
    if !r.status().is_success() { return Err(format!("download failed ({})", r.status().as_u16())); }
    let mut f = tokio::fs::File::create(to).await.map_err(|e| e.to_string())?;
    let mut got = 0;
    while let Some(c) = r.chunk().await.map_err(|e| e.without_url().to_string())? {
        got += c.len() as u64;
        if got > max { return Err("too large".into()); }
        f.write_all(&c).await.map_err(|e| e.to_string())?;
    }
    f.flush().await.map_err(|e| e.to_string())
}
