//! Matching by meaning, next to matching by words. The model runs on a thread of its own, only when there is something new to read:
//! what it makes of a text is kept on disk, and it leaves memory when nobody needed it for a while.
//! If it can't be used (no internet on the first start, EMBEDDINGS=off), everything here returns nothing and words decide.
use crate::db::{self, Article, data_dir, vectors};
use crate::kb::KB;
use crate::model::{Model, dot};
use crate::util::{cut, env, len16};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::sync::{Mutex, mpsc};
use std::time::Duration;
use tokio::sync::oneshot;

type Vecs = Vec<Vec<f32>>;
struct Job { texts: Vec<String>, back: oneshot::Sender<Vecs> }
static READY: AtomicBool = AtomicBool::new(false);
static FAILED_AT: AtomicI64 = AtomicI64::new(0);
static THREAD: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);
const IDLE: Duration = Duration::from_secs(120); // loading it takes a fraction of a second
const ISSUE_WAIT: Duration = Duration::from_secs(4); // the player is waiting: after this, words alone decide (the rest is ready next time)
const MAX_ISSUES: usize = 300; // the newest ones
// Every cut-off was tuned on an older model. This one scores the same texts higher and closer together, so its scores are put on that scale.
fn near(a: &[f32], b: &[f32]) -> f64 { (2.09 * f64::from(dot(a, b)) - 1.055).clamp(0.0, 1.0) }

pub fn off() -> bool { env("EMBEDDINGS").is_some_and(|v| ["off", "0", "false", "no"].contains(&v.to_lowercase().as_str())) }
pub fn ready() -> bool { READY.load(Relaxed) }
fn folder() -> PathBuf { env("EMBED_CACHE_DIR").map(PathBuf::from).unwrap_or(if db::in_memory() { std::env::temp_dir().join("evr-models") } else { data_dir().join("models") }) }
fn file() -> PathBuf { folder().join("mdbr-leaf-mt.bin") }

/// Make sure the model is on disk and works (downloaded once, about 90 MB, kept as 23 MB). Never fails loudly.
pub async fn warm() -> bool {
    if off() { return false; }
    if ready() { return true; }
    if crate::util::now() - FAILED_AT.load(Relaxed) < 3_600_000 { return false; }
    match prepare().await {
        Ok(()) => { READY.store(true, Relaxed); println!("Meaning-based matching is on (mdbr-leaf-mt)."); true }
        Err(e) => { FAILED_AT.store(crate::util::now(), Relaxed); eprintln!("Meaning-based matching is off ({e}); matching by words only."); false }
    }
}
async fn prepare() -> Result<(), String> {
    let to = file();
    if !to.exists() {
        std::fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
        let (weights, vocab) = (folder().join("weights.tmp"), folder().join("vocab.tmp"));
        for (name, f) in [("model.safetensors", &weights), ("vocab.txt", &vocab)] {
            crate::net::download(&format!("https://huggingface.co/MongoDB/mdbr-leaf-mt/resolve/{}/{name}", crate::model::REVISION), f, 120 << 20).await?;
        }
        let made = { let (w, v) = (weights.clone(), vocab.clone()); tokio::task::spawn_blocking(move || Model::convert(&w, &v, &to)).await };
        for f in [weights, vocab] { let _ = std::fs::remove_file(f); }
        made.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    }
    ask(vec!["ready".into()]).await.map(|_| ())
}
/// Ask the model; starts its thread when it is asleep.
async fn ask(texts: Vec<String>) -> Result<Vecs, String> {
    let (back, answer) = oneshot::channel();
    {
        let mut t = THREAD.lock().unwrap_or_else(|e| e.into_inner());
        let job = match t.as_ref() { Some(tx) => tx.send(Job { texts, back }).err().map(|e| e.0), None => Some(Job { texts, back }) };
        if let Some(job) = job {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(job);
            std::thread::Builder::new().name("model".into()).spawn(move || work(rx)).map_err(|e| e.to_string())?;
            *t = Some(tx);
        }
    }
    match tokio::time::timeout(Duration::from_secs(20), answer).await { Ok(Ok(v)) => Ok(v), Ok(Err(_)) => Err("the model stopped".into()), Err(_) => Err("the model took too long".into()) }
}
fn work(jobs: mpsc::Receiver<Job>) {
    let model = match Model::load(&file()) { Ok(m) => m, Err(e) => { eprintln!("The language model can't be read ({e}); it is downloaded again next time."); let _ = std::fs::remove_file(file()); return; } };
    while let Ok(j) = jobs.recv_timeout(IDLE) {
        if j.back.is_closed() { continue; } // nobody is waiting any more
        let _ = j.back.send(j.texts.iter().map(|t| model.embed(t)).collect());
    }
}

/// The vectors of an issue ("i:5"), article ("a:12") or built-in answer ("kb:gpu_hang"): from disk; only new texts are read.
async fn vecs(key: &str, lines: &[String]) -> Result<Vecs, String> {
    let sigs: Vec<String> = lines.iter().map(|l| Sha1::digest(format!("leaf-rs1\n{l}")).iter().take(8).map(|b| format!("{b:02x}")).collect()).collect();
    let sig = sigs.join(",");
    let mut had: HashMap<String, Vec<f32>> = HashMap::new();
    let old = vectors::get(key);
    if let Some((s, blob)) = &old {
        let n = s.split(',').count();
        let size = blob.len() / 4 / n;
        for (k, s) in s.split(',').enumerate() { had.insert(s.into(), blob[k * size * 4..(k + 1) * size * 4].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()); }
    }
    let fresh: Vec<usize> = (0..lines.len()).filter(|&n| !had.contains_key(&sigs[n])).collect();
    if !fresh.is_empty() {
        let made = ask(fresh.iter().map(|&n| lines[n].clone()).collect()).await?;
        for (n, v) in fresh.into_iter().zip(made) { had.insert(sigs[n].clone(), v); }
    }
    let out: Vecs = sigs.iter().map(|s| had[s].clone()).collect();
    if old.is_none_or(|(s, _)| s != sig) { vectors::set(key, &sig, &out.iter().flatten().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()); }
    Ok(out)
}
fn tidy(lines: impl Iterator<Item = String>, max: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in lines { let l = l.trim().to_string(); if len16(&l) >= 3 && !out.contains(&l) { out.push(l); } }
    out.truncate(max);
    out
}

#[derive(Clone)]
pub struct IssueDoc { pub id: i64, pub title: String, pub texts: Vec<String>, pub kind: String }
fn issue_lines(d: &IssueDoc) -> Vec<String> { tidy(std::iter::once(d.title.clone()).chain(d.texts.iter().take(8).map(|t| cut(t, 300).to_string())), 9) }

async fn query(text: &str) -> Result<Vec<f32>, String> {
    thread_local! { static LAST: std::cell::RefCell<Vec<(String, Vec<f32>)>> = const { std::cell::RefCell::new(vec![]) }; }
    let key = cut(text.trim(), 600).to_string();
    if let Some(v) = LAST.with_borrow(|l| l.iter().find(|x| x.0 == key).map(|x| x.1.clone())) { return Ok(v); }
    let v = ask(vec![key.clone()]).await?.pop().ok_or("no answer")?;
    LAST.with_borrow_mut(|l| { if l.len() >= 20 { l.remove(0); } l.push((key, v.clone())); });
    Ok(v)
}
/// How close in meaning `text` is to each issue (newest first). Empty when the model isn't ready.
pub async fn issue_meaning(text: &str, docs: &[IssueDoc]) -> HashMap<i64, f64> {
    if !ready() { tokio::task::spawn_local(warm()); return HashMap::new(); }
    let work = async {
        let q = query(text).await?;
        let mut out = HashMap::new();
        for d in docs.iter().take(MAX_ISSUES) {
            let lines = issue_lines(d);
            if lines.is_empty() { continue; }
            out.insert(d.id, vecs(&format!("i:{}", d.id), &lines).await?.iter().map(|v| near(v, &q)).fold(0.0, f64::max));
        }
        Ok::<_, String>(out)
    };
    match tokio::time::timeout(ISSUE_WAIT, work).await { Ok(Ok(m)) => m, Ok(Err(e)) => { eprintln!("Meaning-based matching failed for one request: {e}"); HashMap::new() } Err(_) => HashMap::new() }
}
/// Read every issue that wasn't read yet, however long it takes: nobody is waiting for this.
pub async fn read_issues(docs: &[IssueDoc]) {
    for d in docs.iter().take(MAX_ISSUES) {
        let lines = issue_lines(d);
        if !lines.is_empty() && let Err(e) = vecs(&format!("i:{}", d.id), &lines).await { eprintln!("Reading the issues stopped ({e}); the rest is read when it is needed."); return; }
    }
}
/// Pairs of issues (of one kind) that mean much the same, closest first. None when the model isn't ready.
pub async fn issue_pairs(docs: &[IssueDoc], min: f64) -> Option<Vec<(i64, i64, f64)>> {
    if !ready() { tokio::task::spawn_local(warm()); return None; }
    let mut all = vec![];
    for d in docs.iter().take(MAX_ISSUES) {
        let lines = issue_lines(d);
        if lines.is_empty() { continue; }
        match vecs(&format!("i:{}", d.id), &lines).await { Ok(mut v) => { v.truncate(4); all.push((d.id, &d.kind, v)); } Err(e) => { eprintln!("Comparing issues by meaning failed: {e}"); return None; } }
    }
    let mut out = vec![];
    for x in 0..all.len() {
        if x % 20 == 19 { tokio::task::yield_now().await; } // let clicks be answered in between
        for y in x + 1..all.len() {
            if all[x].1 != all[y].1 { continue; }
            let best = all[x].2.iter().flat_map(|v| all[y].2.iter().map(move |w| near(v, w))).fold(0.0, f64::max);
            if best >= min { out.push((all[x].0.min(all[y].0), all[x].0.max(all[y].0), best)); }
        }
    }
    out.sort_by(|a, b| b.2.total_cmp(&a.2));
    Some(out)
}
/// How close in meaning `text` is to each answer ("a:12", "kb:id"). Empty when the model isn't ready.
pub async fn answers(text: &str, articles: &[Article], learned: &HashMap<i64, String>) -> HashMap<String, f64> {
    if !ready() { tokio::task::spawn_local(warm()); return HashMap::new(); }
    if len16(text.trim()) < 4 { return HashMap::new(); }
    let work = async {
        let q = query(text).await?;
        let mut out = HashMap::new();
        let lines = |title: &str, symptoms: &str, learned: &str| {
            let l: Vec<char> = learned.trim().chars().take(1200).collect();
            tidy(std::iter::once(title.to_string()).chain(symptoms.split('\n').map(String::from)).chain(l.chunks(300).map(|c| c.iter().collect())), 14)
        };
        let mut todo: Vec<(String, Vec<String>)> = KB.iter().map(|e| (e.key.clone(), lines(e.title, e.symptoms, ""))).collect();
        todo.extend(articles.iter().map(|a| (format!("a:{}", a.id), lines(&a.title, &a.symptoms, learned.get(&a.id).map(String::as_str).unwrap_or("")))));
        for (id, l) in todo { let s = vecs(&id, &l).await?.iter().map(|v| near(v, &q)).fold(0.0, f64::max); out.insert(id, s); }
        Ok::<_, String>(out)
    };
    work.await.unwrap_or_else(|e| { eprintln!("Meaning-based matching failed for one request: {e}"); HashMap::new() })
}
