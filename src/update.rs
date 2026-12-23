//! New versions by themselves (AUTO_UPDATE=on): a release on GitHub holds one program per kind of computer. It is downloaded, checked,
//! tried, and put in place of this one. If it can't log in twice, the previous version comes back and that release is never tried again.
use crate::db::data_dir;
use crate::net::{HTTP, download};
use crate::util::env;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn repo() -> String { env("UPDATE_REPO").unwrap_or("vibinator/echo-issue-bot".into()) }
fn asset() -> String { format!("echo-issue-bot-{}", std::env::consts::ARCH) }
fn me() -> Option<PathBuf> { std::env::current_exe().ok() }
fn old(me: &Path) -> PathBuf { me.with_extension("old") }
fn pending() -> PathBuf { data_dir().join(".update_pending.json") }
fn refused() -> PathBuf { data_dir().join(".bad_version") }
/// Put `from` in the place of the running program `to`.
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)] // a running program can't be overwritten there, only moved aside
    { let gone = to.with_extension("gone"); let _ = fs::remove_file(&gone); fs::rename(to, &gone)?; }
    fs::rename(from, to)
}
fn read(p: &Path) -> String { fs::read_to_string(p).unwrap_or_default().trim().to_string() }

pub fn confirm() { let _ = fs::remove_file(pending()); }
/// A version that was just installed gets two starts to log in. Returns true when the previous one was put back.
pub fn roll_back_if_needed() -> bool {
    let Ok(mut p) = serde_json::from_str::<Value>(&read(&pending())) else { return false };
    let tries = p["tries"].as_i64().unwrap_or(0);
    if tries < 2 { p["tries"] = json!(tries + 1); let _ = fs::write(pending(), p.to_string()); return false; }
    let _ = fs::remove_file(pending());
    let Some(me) = me().filter(|m| old(m).exists()) else { return false };
    if let Err(e) = replace(&old(&me), &me) { eprintln!("Could not go back to the previous version: {e}"); return false; }
    let v = p["version"].as_str().unwrap_or_default();
    let _ = fs::write(refused(), v);
    eprintln!("Version {v} failed to start twice – went back to the previous version.");
    true
}
/// True when a new version was installed and the bot should restart.
pub async fn check() -> bool {
    match look().await { Ok(Some(v)) => { println!("Updated to {v} – restarting as soon as nobody is using the bot."); true } Ok(None) => false, Err(e) => { eprintln!("Update check failed: {e}"); false } }
}
fn number(v: &str) -> Vec<u64> { v.trim_start_matches('v').split('.').map(|x| x.parse().unwrap_or(0)).collect() }
async fn look() -> Result<Option<String>, String> {
    let r = HTTP.get(format!("{}/repos/{}/releases/latest", env("UPDATE_API").unwrap_or("https://api.github.com".into()), repo())).header("Accept", "application/vnd.github+json").timeout(Duration::from_secs(20)).send().await.map_err(|e| e.without_url().to_string())?;
    if r.status().as_u16() == 404 { return Ok(None); } // no release yet
    if !r.status().is_success() { return Err(format!("GitHub answered {}", r.status().as_u16())); }
    let v: Value = r.json().await.map_err(|e| e.without_url().to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or_default().to_string();
    if number(&tag) <= number(env!("CARGO_PKG_VERSION")) || tag == read(&refused()) { return Ok(None); }
    let find = |n: &str| v["assets"].as_array().into_iter().flatten().find(|a| a["name"] == n).and_then(|a| a["browser_download_url"].as_str()).map(String::from);
    let (Some(bin), Some(sum)) = (find(&asset()), find(&format!("{}.sha256", asset()))) else { return Ok(None) }; // still being built
    let me = me().ok_or("where am I?")?;
    let new = me.with_extension(if cfg!(windows) { "new.exe" } else { "new" });
    let result = install(&me, &new, &bin, &sum, &tag).await;
    let _ = fs::remove_file(&new);
    result.map(|()| Some(tag))
}
async fn install(me: &Path, new: &Path, bin: &str, sum: &str, tag: &str) -> Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    let want = HTTP.get(sum).timeout(Duration::from_secs(20)).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.without_url().to_string())?.text().await.map_err(|e| e.without_url().to_string())?;
    download(bin, new, 100 << 20).await?;
    let got: String = Sha256::digest(fs::read(new).map_err(text)?).iter().map(|b| format!("{b:02x}")).collect();
    if want.split_whitespace().next().is_none_or(|w| !w.eq_ignore_ascii_case(&got)) { return Err(format!("{tag} was damaged on the way; trying again later")); }
    #[cfg(unix)]
    fs::set_permissions(new, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(text)?;
    // It has to run here before it is trusted.
    let run = tokio::process::Command::new(new).arg("--check").env("DB_PATH", ":memory:").env_remove("DISCORD_TOKEN").output();
    if !matches!(tokio::time::timeout(Duration::from_secs(30), run).await, Ok(Ok(o)) if o.status.success()) {
        let _ = fs::write(refused(), tag);
        return Err(format!("{tag} doesn't run here and was not installed"));
    }
    fs::copy(me, old(me)).map_err(text)?;
    fs::write(pending(), json!({ "version": tag, "tries": 0 }).to_string()).map_err(text)?;
    replace(new, me).map_err(|e| { confirm(); e.to_string() })
}
