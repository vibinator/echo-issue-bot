//! What players attach: links, and files that are kept privately on this server. And reading the text in screenshots.
use crate::db::{Evidence, evidence, in_memory};
use crate::net::HTTP;
use crate::util::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::time::Duration;
use url::Url;

/// What a report says when it was nothing but links: there are no words to compare, so it never joins another issue by itself.
pub const ONLY_LINKS: &str = "(see the attached links)";
const MAX_REPORT_FILES: usize = 15;
static DIR: LazyLock<PathBuf> = LazyLock::new(|| env("EVIDENCE_DIR").unwrap_or("data/evidence".into()).into());
/// 10 MB is what Discord lets the bot send back in one message.
pub static MAX_MB: LazyLock<f64> = LazyLock::new(|| env_num("EVIDENCE_MAX_MB", 10.0));

pub fn emoji(kind: &str) -> &'static str { match kind { "image" => "🖼️", "video" => "🎥", "log" => "📄", "link" => "🔗", _ => "📎" } }
fn urls() -> &'static regex::Regex { re!(r#"(?i)https?://[^\s<>"'`]+"#) }
fn clean(raw: &str) -> &str { raw.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']) }
/// Up to `max` different links in a text.
pub fn links_in(text: &str, max: usize) -> Vec<String> {
    let mut out = vec![];
    for m in urls().find_iter(text) {
        if let Ok(u) = Url::parse(clean(m.as_str())) && !out.contains(&u.to_string()) { out.push(u.to_string()); }
        if out.len() >= max { break; }
    }
    out
}
/// Take the links out of what a player wrote: everyone sees the text, links only they and the developers.
pub fn take_links(text: &str) -> (String, Vec<String>) {
    let links = links_in(text, 5);
    let rest = urls().replace_all(text, |m: &regex::Captures| {
        let url = clean(&m[0]);
        if links_in(url, 1).first().is_some_and(|u| links.contains(u)) { m[0][url.len()..].to_string() } else { m[0].to_string() }
    });
    let rest = re!(r"[ \t]{2,}").replace_all(&rest, " ").trim().to_string();
    (if links.is_empty() || re!("(?i)[a-z0-9]").is_match(&rest) { rest } else { ONLY_LINKS.into() }, links)
}
fn kind_of_file(name: &str, mime: &str) -> &'static str {
    let (n, t) = (name.to_lowercase(), mime.to_lowercase());
    let ends = |l: &[&str]| l.iter().any(|e| n.ends_with(e));
    if t.starts_with("image/") || ends(&[".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]) { "image" }
    else if t.starts_with("video/") || ends(&[".mp4", ".mov", ".webm", ".mkv", ".avi"]) { "video" }
    else if t.starts_with("text/") || ends(&[".log", ".txt", ".json", ".yml", ".yaml", ".csv", ".dmp", ".dump", ".zip", ".7z", ".rar"]) { "log" } else { "file" }
}
fn kind_of_link(url: &str) -> &'static str {
    let Ok(u) = Url::parse(url) else { return "link" };
    let (host, path) = (u.host_str().unwrap_or_default().trim_start_matches("www.").to_string(), u.path().to_lowercase());
    let on = |l: &[&str]| l.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")));
    let ends = |l: &[&str]| l.iter().any(|e| path.ends_with(e));
    if on(&["youtube.com", "youtu.be", "streamable.com", "medal.tv", "twitch.tv", "vimeo.com"]) || ends(&[".mp4", ".mov", ".webm"]) { "video" }
    else if on(&["imgur.com", "prnt.sc", "gyazo.com", "prntscr.com"]) || ends(&[".png", ".jpg", ".jpeg", ".gif", ".webp"]) { "image" }
    else if on(&["pastebin.com", "gist.github.com", "hastebin.com"]) || ends(&[".log", ".txt"]) { "log" } else { "link" }
}
fn link_name(url: &str) -> String {
    let Ok(u) = Url::parse(url) else { return cut(url, 40).into() };
    trunc(&format!("{}{}", u.host_str().unwrap_or_default().trim_start_matches("www."), if u.path() == "/" { "" } else { u.path() }), 40)
}

// ---------- stored files ----------
fn used(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| match e.metadata() { Ok(m) if m.is_dir() => used(&e.path()), Ok(m) => m.len(), _ => 0 }).sum()
}
/// All stored files together, measured again at most every 10 minutes.
async fn used_now() -> i64 {
    static BYTES: AtomicI64 = AtomicI64::new(0);
    static UNTIL: AtomicI64 = AtomicI64::new(0);
    if now() >= UNTIL.load(Relaxed) {
        BYTES.store(tokio::task::spawn_blocking(|| used(&DIR)).await.unwrap_or(0) as i64, Relaxed);
        UNTIL.store(now() + 600_000, Relaxed);
    }
    BYTES.load(Relaxed)
}
/// Download one attachment into the private folder. Programs and scripts are never kept: developers open these files.
async fn save(report: i64, n: usize, f: &Value) -> Result<String, String> {
    let (name, url) = (f["filename"].as_str().unwrap_or("file"), f["url"].as_str().unwrap_or_default());
    let max = *MAX_MB * 1_048_576.0;
    let size = f["size"].as_f64().unwrap_or(0.0);
    let u = Url::parse(url).map_err(|e| e.to_string())?;
    let host = u.host_str().unwrap_or_default().to_lowercase();
    let ours = ["discordapp.com", "discordapp.net", "discord.com", "discordcdn.com"].iter().any(|h| host == *h || host.ends_with(&format!(".{h}")));
    let test = cfg!(feature = "testing") && host == "127.0.0.1";
    if !(ours && u.scheme() == "https" || test) { return Err("not a Discord attachment".into()); }
    if re!(r"(?i)\.(exe|dll|msi|bat|cmd|com|scr|ps1|psm1|vbs|vbe|js|jse|wsf|jar|lnk|hta|reg|apk|sh|appimage|iso|dmg)$").is_match(name) { return Err("file type not allowed".into()); }
    if size > max { return Err("too large".into()); }
    if used_now().await as f64 + size > env_num("EVIDENCE_MAX_TOTAL_MB", 5000.0) * 1_048_576.0 { return Err("storage full".into()); }
    let mut r = HTTP.get(u.clone()).timeout(Duration::from_secs(90)).send().await.map_err(|e| if e.is_timeout() { "timeout".into() } else { e.without_url().to_string() })?;
    if r.url().host_str() != u.host_str() { return Err("not a Discord attachment".into()); } // sent on to somewhere else
    if !r.status().is_success() { return Err(format!("download failed ({})", r.status().as_u16())); }
    let mut data = vec![];
    while let Some(c) = r.chunk().await.map_err(|e| e.without_url().to_string())? {
        data.extend_from_slice(&c);
        if data.len() as f64 > max { return Err("too large".into()); }
    }
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let rel = format!("{report}/{n}-{}", &safe[safe.len().saturating_sub(80)..]);
    let to = DIR.join(&rel);
    tokio::fs::create_dir_all(to.parent().unwrap()).await.map_err(|e| e.to_string())?;
    tokio::fs::write(&to, &data).await.map_err(|e| e.to_string())?;
    Ok(rel)
}
/// Never outside the folder, whatever the database says.
fn stored(rel: &str) -> Option<PathBuf> { Path::new(rel).components().all(|c| matches!(c, std::path::Component::Normal(_))).then(|| DIR.join(rel)) }
pub fn size_of(rel: &str) -> Option<u64> { Some(std::fs::metadata(stored(rel)?).ok()?.len()) }
pub async fn read(rel: &str) -> Option<Vec<u8>> { tokio::fs::read(stored(rel)?).await.ok() }
pub fn remove_all(report: i64) { let _ = std::fs::remove_dir_all(DIR.join(report.to_string())); }

#[derive(Default)]
pub struct Saved { pub n: usize, pub failed: Vec<(String, String)> }
/// Save a report's links and files. Nothing is posted in Discord.
pub async fn attach(issue: i64, user: &str, report: i64, links: &[String], files: &[Value]) -> Saved {
    let mut out = Saved::default();
    let already = evidence::for_report(report).len();
    for l in links.iter().take(MAX_REPORT_FILES.saturating_sub(already)) { evidence::add(issue, report, user, kind_of_link(l), &link_name(l), l, None, false); out.n += 1; }
    let already = already + out.n;
    for (n, f) in files.iter().enumerate() {
        let name = f["filename"].as_str().unwrap_or("file");
        let done = if already + n >= MAX_REPORT_FILES { Err("too many files".into()) } else { save(report, already + n, f).await };
        match done {
            Ok(rel) => {
                let kind = kind_of_file(name, f["content_type"].as_str().unwrap_or_default());
                evidence::add(issue, report, user, kind, name, "", Some(&rel), kind == "image" && crate::trello::images());
                out.n += 1;
            }
            Err(why) => out.failed.push((name.into(), why)),
        }
    }
    out
}
pub fn failure(why: &str) -> String {
    match why {
        "too large" => format!("it's over the {} MB limit", *MAX_MB),
        "file type not allowed" => "programs and scripts can't be attached – paste a link or zip it".into(),
        "storage full" => "the bot's evidence storage is full – tell a developer".into(),
        "too many files" => "this report already has the maximum number of attachments".into(),
        "not a Discord attachment" => "it didn't come from Discord".into(),
        "timeout" => "the download took too long".into(),
        w => match w.strip_prefix("download failed (") { Some(n) => format!("Discord wouldn't let the bot download it (error {n}"), None => format!("the download failed ({})", trunc(w, 80)) },
    }
}

// ---------- the text in screenshots ----------
/// Width x height from the file's first bytes, 0 when unknown: a small file can unpack to a gigantic picture.
fn pixels(b: &[u8]) -> u64 {
    let be16 = |p: usize| b.get(p..p + 2).map_or(0, |x| u64::from(x[0]) << 8 | u64::from(x[1]));
    if b.len() > 24 && b.starts_with(&[0x89, b'P', b'N', b'G']) { return (be16(16) << 16 | be16(18)) * (be16(20) << 16 | be16(22)); }
    if b.len() > 26 && b.starts_with(b"BM") { let n = |p: usize| u64::from(i32::from_le_bytes(b[p..p + 4].try_into().unwrap()).unsigned_abs()); return n(18) * n(22); }
    if b.len() > 30 && b.starts_with(b"RIFF") && &b[8..16] == b"WEBPVP8X" { let n = |p: usize| 1 + (u64::from(b[p]) | u64::from(b[p + 1]) << 8 | u64::from(b[p + 2]) << 16); return n(24) * n(27); }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut p = 2;
        while p + 9 < b.len() {
            if b[p] != 0xff { p += 1; continue; }
            if (0xc0..=0xcf).contains(&b[p + 1]) && ![0xc4, 0xc8, 0xcc].contains(&b[p + 1]) { return be16(p + 5) * be16(p + 7); }
            p += 2 + be16(p + 2) as usize;
        }
    }
    0
}
/// From tesseract's table of words: the readable lines, or nothing when it was mostly guessing (a photo, not text).
fn readable(tsv: &str) -> String {
    let (mut lines, mut last, mut sure, mut n) = (Vec::<String>::new(), String::new(), 0.0, 0.0);
    for l in tsv.lines().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        let (Some(word), Some(conf)) = (c.get(11), c.get(10).and_then(|x| x.parse::<f64>().ok())) else { continue };
        if conf < 0.0 || word.trim().is_empty() { continue; }
        sure += conf; n += 1.0;
        let line = c[1..5].join(".");
        if line == last { let l = lines.last_mut().unwrap(); l.push(' '); l.push_str(word); } else { lines.push(word.to_string()); last = line; }
    }
    if n == 0.0 || sure / n < 30.0 { return String::new(); }
    let good = |l: &String| { let n = l.chars().count(); n >= 3 && l.chars().filter(|c| c.is_alphanumeric()).count() * 2 >= n };
    cut(&lines.into_iter().filter(good).collect::<Vec<_>>().join("\n"), 2000).to_string()
}
/// None: reading isn't possible here (switched off, or the program is missing), so it can be tried again later.
async fn read_image(data: Vec<u8>) -> Option<String> {
    use tokio::io::AsyncWriteExt;
    static ONE: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default); // one at a time: it is heavy and a NAS is small
    static WARNED: AtomicBool = AtomicBool::new(false);
    if env("OCR").as_deref() == Some("off") { return None; }
    let px = pixels(&data);
    if data.len() > 10 << 20 || px == 0 || px > 25_000_000 { return Some(String::new()); }
    let _turn = ONE.lock().await;
    let run = async {
        // A program of its own: it uses no memory at all between screenshots.
        let mut p = tokio::process::Command::new(env("TESSERACT").unwrap_or("tesseract".into())).args(["stdin", "stdout", "-l", "eng", "tsv"]).env("OMP_THREAD_LIMIT", "1")
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true).spawn()?;
        let mut to = p.stdin.take().unwrap();
        let (_, out) = tokio::join!(async move { let _ = to.write_all(&data).await; }, p.wait_with_output());
        out
    };
    match tokio::time::timeout(Duration::from_secs(60), run).await {
        Ok(Ok(o)) if o.status.success() => Some(readable(&String::from_utf8_lossy(&o.stdout))),
        other => {
            let why = match other { Err(_) => "timed out".into(), Ok(Err(e)) => e.to_string(), Ok(Ok(o)) => format!("it stopped with {}", o.status) };
            if !WARNED.swap(true, Relaxed) { eprintln!("Screenshot text reading is unavailable ({why}). Reports still work normally."); }
            None
        }
    }
}
/// The text in a report's screenshots (the first four; each is read once, and forgotten together with the file).
pub async fn read_screenshots(report: i64) -> String {
    let mut found = vec![];
    let images: Vec<Evidence> = evidence::for_report(report).into_iter().filter(|r| r.kind == "image" && re!(r"(?i)\.(png|jpe?g|bmp|webp)$").is_match(&r.name)).collect();
    for r in images.into_iter().filter(|r| r.path.is_some()).take(4) {
        let text = match r.ocr_text { Some(t) => t, None => {
            let t = match read(r.path.as_deref().unwrap()).await { Some(d) => match read_image(d).await { Some(t) => t, None => continue }, None => String::new() };
            evidence::set_ocr(r.id, &t);
            t
        } };
        if !text.is_empty() { found.push(text); }
    }
    cut(&found.join("\n"), 3000).to_string()
}

// ---------- backups ----------
/// A copy of the database (safe while the bot is running). The newest 168 are kept: a week of hours.
pub fn backup() -> Result<String, String> {
    use crate::db::BACKUP_DIR;
    std::fs::create_dir_all(&*BACKUP_DIR).map_err(|e| e.to_string())?;
    let file = BACKUP_DIR.join(format!("issues-{}.db", iso(now()).replace([':', '.'], "-")));
    crate::db::conn().execute("VACUUM main INTO ?", [file.to_string_lossy()]).map_err(|e| e.to_string())?;
    let mut all: Vec<_> = std::fs::read_dir(&*BACKUP_DIR).map_err(|e| e.to_string())?.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "db")).collect();
    all.sort();
    for old in all.iter().take(all.len().saturating_sub(168)) { let _ = std::fs::remove_file(old); }
    Ok(file.to_string_lossy().into())
}
/// Every hour, if anything was written since the last one.
pub fn maybe_backup() -> Option<Result<String, String>> {
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let Some(last) = crate::db::newest_backup().and_then(|b| time(&crate::db::BACKUP_DIR.join(b))) {
        if last.elapsed().is_ok_and(|e| e < Duration::from_secs(55 * 60)) { return None; }
        let db = &*crate::db::DB_PATH;
        if !in_memory() && ![db.clone(), format!("{db}-wal")].iter().any(|f| time(Path::new(f)).is_some_and(|t| t > last)) { return None; }
    }
    Some(backup())
}
