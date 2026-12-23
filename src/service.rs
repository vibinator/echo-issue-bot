//! What happens to reports and issues: filing, grouping, merging, splitting, erasing; the developer threads; and messages to players.
use crate::db::{self, Issue, Report, articles, cards, decisions, events, evidence, issues, prefs, replies, reports, seen, settings, vectors, watchers};
use crate::discord::*;
use crate::embed::{self, IssueDoc};
use crate::files::{self, ONLY_LINKS};
use crate::render::{STATUSES, is_open, issue_card, status};
use crate::similarity::{detect_category, pairs, rank_docs};
use crate::util::*;
use futures_util::FutureExt;
use futures_util::future::LocalBoxFuture;
use reqwest::Method;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tokio::task::spawn_local;

pub fn lines_or(l: Vec<String>, empty: &str) -> String { if l.is_empty() { empty.into() } else { l.join("\n") } }

// ---------- one after another ----------
/// Work on the same thing (an issue's card, its thread) never runs at the same time; it is done in the order it was asked for.
pub struct Lanes(RefCell<HashMap<i64, Rc<tokio::sync::Mutex<()>>>>);
impl Lanes {
    pub async fn enter<T>(&self, key: i64, work: impl Future<Output = T>) -> T {
        let lane = self.0.borrow_mut().entry(key).or_default().clone();
        let out = { let _turn = lane.lock().await; work.await };
        if Rc::strong_count(&lane) == 2 { self.0.borrow_mut().remove(&key); }
        out
    }
}
thread_local! {
    static CARDS: Rc<Lanes> = Rc::new(Lanes(RefCell::default()));
    static THREADS: Rc<Lanes> = Rc::new(Lanes(RefCell::default()));
    static WORK: Rc<Lanes> = Rc::new(Lanes(RefCell::default()));
    static WORKING: Cell<usize> = const { Cell::new(0) };
    static SENDING: Cell<usize> = const { Cell::new(0) };
}
pub fn busy() -> bool { WORKING.get() + SENDING.get() > 0 }
/// Thread work takes several calls to Discord; nobody waits for it.
pub fn queue_work(issue: i64, work: impl Future<Output = ()> + 'static) {
    WORKING.set(WORKING.get() + 1);
    spawn_local(async move {
        let done = WORK.with(Rc::clone).enter(issue, std::panic::AssertUnwindSafe(work).catch_unwind()).await;
        if done.is_err() { eprintln!("Updating the developer thread of issue #{issue} failed."); }
        WORKING.set(WORKING.get() - 1);
    });
}
/// Wait until the work queued so far for this issue is done.
pub async fn work_done(issue: i64) { WORK.with(Rc::clone).enter(issue, async {}).await }

// ---------- filing ----------
/// The first sentence that describes the problem (greetings and "please help" are skipped).
pub fn make_title(text: &str) -> String {
    let filler = re!(r"(?i)^(hi|hello|hey|yo|hiya|heya|howdy|greetings|good (morning|afternoon|evening|day)|dear|hope|hoping|please|pls|plz|help|can (someone|anyone|somebody|you) (please )?help|i need help|need help|question|quick question|sorry|first of all|not sure if this is the right place|is this the right place|does anyone|anyone else|thanks|thank you|ty)\b");
    let mut parts = vec![String::new()];
    for line in text.trim().split('\n') {
        parts.push(String::new());
        let mut end = false;
        for c in line.chars() {
            if end && c.is_whitespace() { parts.push(String::new()); end = false; continue; }
            end = matches!(c, '.' | '!' | '?');
            parts.last_mut().unwrap().push(c);
        }
    }
    let l: Vec<String> = parts.iter().map(|p| squash(p).trim().to_string()).filter(|p| !p.is_empty()).collect();
    let dull = |s: &str| filler.is_match(s.trim_start_matches(|c: char| !c.is_ascii_alphanumeric())) || s.split(' ').count() < 3;
    trunc(l.iter().find(|s| !dull(s)).or(l.last()).map_or(text.trim(), String::as_str), 150)
}
fn priority_for(category: &str) -> &'static str { if category == "Crash / Freeze" { "high" } else { "normal" } }
fn category_for(text: &str, kind: &str) -> &'static str { detect_category(text, kind == "install") }
fn closest(text: &str, docs: &[db::Doc]) -> Option<(i64, f64)> { if text.starts_with(ONLY_LINKS) { return None; } rank_docs(text, docs).first().map(|x| (x.0, x.1)) }

pub struct NewReport<'a> { pub guild: &'a str, pub user: &'a str, pub text: &'a str, pub platform: &'a str, pub version: &'a str, pub area: Option<&'a str>, pub kind: &'a str }
pub struct Filed { pub issue: Issue, pub report: i64, pub created: bool, pub reopened: bool, pub was_fixed_in: Option<String>, pub score: f64 }
/// Put a report on the issue that is similar enough, or open a new one. Only issues of the same kind are compared.
pub fn file_report(r: &NewReport, threshold: f64) -> Filed {
    let best = closest(r.text, &issues::docs(r.guild, Some(r.kind), 0));
    if let Some((id, score)) = best.filter(|b| b.1 >= threshold) {
        let it = issues::get(id).unwrap();
        let report = reports::add(id, r.user, r.text, r.platform, r.version, r.area);
        let reopened = reopen(&it, r.user);
        return Filed { issue: issues::get(id).unwrap(), report, created: false, reopened, was_fixed_in: it.fixed_version, score };
    }
    let category = category_for(r.text, r.kind);
    let id = issues::create(r.guild, &make_title(r.text), category, priority_for(category), r.kind);
    let report = reports::add(id, r.user, r.text, r.platform, r.version, r.area);
    events::add(id, "created", Some(r.user), Some(&format!("{} · {category}", if r.kind == "install" { "Install issue" } else { "Bug" })));
    Filed { issue: issues::get(id).unwrap(), report, created: true, reopened: false, was_fixed_in: None, score: best.map_or(0.0, |b| b.1) }
}
/// Someone still has it: a "fixed" issue opens again.
pub fn reopen(it: &Issue, user: &str) -> bool {
    if it.status != "fixed" { issues::touch(it.id); return false; }
    issues::set_status(it.id, "new", None, None, false);
    events::add(it.id, "reopened", Some(user), it.fixed_version.as_ref().map(|v| format!("was fixed in {v}")).as_deref());
    true
}
/// The fixed issue this text would join, so the player can be told first.
pub fn fixed_match(guild: &str, text: &str, kind: &str, threshold: f64) -> Option<Issue> {
    closest(text, &issues::docs(guild, Some(kind), 0)).filter(|b| b.1 >= threshold).and_then(|b| issues::get(b.0)).filter(|i| i.status == "fixed")
}
/// Other issues that look similar, best first: (id, score).
pub fn related(it: &Issue, limit: usize, min: f64) -> Vec<(i64, f64)> {
    let mut docs = issues::docs(&it.guild_id, None, 0);
    let Some(at) = docs.iter().position(|d| d.id == it.id) else { return vec![] };
    let me = docs.remove(at);
    for d in &mut docs { d.parts.clear(); }
    rank_docs(&me.text, &docs).into_iter().filter(|r| r.1 >= min).take(limit).map(|r| (r.0, r.1)).collect()
}

const SUGGEST_MIN: f64 = 0.1;
/// Lower than for answers, because the player decides.
const MEANING_MIN: f64 = 0.3;
fn meaning_docs(mut list: Vec<Issue>, docs: Vec<db::Doc>) -> Vec<IssueDoc> {
    let mut texts: HashMap<i64, Vec<String>> = docs.into_iter().map(|d| (d.id, if d.parts.is_empty() { vec![d.text] } else { d.parts })).collect();
    list.sort_by_key(|i| -i.id);
    list.into_iter().map(|i| IssueDoc { texts: texts.remove(&i.id).unwrap_or_default(), id: i.id, title: i.title, kind: i.kind }).collect()
}
/// Issues a player may recognise as their own problem, alike in words or in meaning. Only suggested: nothing is moved on meaning alone.
pub async fn similar_issues(report: i64, limit: usize, all: bool) -> Vec<Issue> {
    let Some(r) = reports::get(report) else { return vec![] };
    let Some(cur) = issues::get(r.issue_id) else { return vec![] };
    let docs: Vec<db::Doc> = issues::docs(&cur.guild_id, Some(&cur.kind), r.id).into_iter().filter(|d| d.id != cur.id).collect();
    if docs.is_empty() { return vec![]; }
    let list: Vec<Issue> = issues::list(&cur.guild_id).into_iter().filter(|i| i.kind == cur.kind && i.id != cur.id).collect();
    let words: HashMap<i64, (f64, usize)> = rank_docs(&r.text, &docs).into_iter().map(|x| (x.0, (x.1, x.2))).collect();
    let meaning = embed::issue_meaning(&r.text, &meaning_docs(list.clone(), docs)).await;
    let mut out: Vec<(f64, Issue)> = list.into_iter().map(|i| {
        let w = words.get(&i.id).filter(|w| w.1 > 0 && w.0 >= SUGGEST_MIN).map_or(0.0, |w| w.0);
        let m = meaning.get(&i.id).filter(|c| **c >= MEANING_MIN).map_or(0.0, |c| c - MEANING_MIN + SUGGEST_MIN);
        (w.max(m), i)
    }).filter(|x| all || x.0 > 0.0).collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.updated_at.cmp(&a.1.updated_at)));
    out.into_iter().take(limit).map(|x| x.1).collect()
}
/// Work out the meaning of every issue once, so the first report doesn't have to wait for it.
pub async fn warm_issues(guild: &str) { embed::read_issues(&meaning_docs(issues::list(guild), issues::docs(guild, None, 0))).await; }

// ---------- moving reports ----------
/// This very report had reopened a fixed issue: without it, the issue is fixed again.
fn undo_reopen(old: &Issue, user: &str) {
    let last = events::for_issue(old.id, 1).pop();
    if !last.is_some_and(|e| e.kind == "reopened" && e.actor_id.as_deref() == Some(user)) || issues::get(old.id).is_none_or(|i| i.status != "new") { return; }
    issues::set_status(old.id, "fixed", None, old.fixed_version.as_deref(), false);
    issues::note_back(old.id);
    events::add(old.id, "status", None, Some("Back to Fixed – the report that reopened it turned out to be a different problem"));
}
/// Returns (the old issue was removed, `to` was reopened).
fn relocate(r: &Report, cur: &Issue, to: &Issue, actor: &str, detail: &str) -> (bool, bool) {
    let last = reports::stats(cur.id).0 == 1;
    reports::relocate(r.id, to.id);
    evidence::move_report(r.id, to.id);
    let reopened = reopen(to, &r.user_id);
    events::add(to.id, "rematched", Some(actor), Some(detail));
    if last { replies::move_all(cur.id, to.id); issues::delete(cur.id); }
    (last, reopened)
}
pub fn worked_on(it: &Issue) -> bool { it.status != "new" || it.owner_id.is_some() || it.dev_note.is_some() }

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Move { Same, Moved, Split, Locked }
pub struct Moved { pub how: Move, pub from: Issue, pub to: Issue, pub from_gone: bool, pub reopened: bool }
/// The player says it is the same problem as another issue. Locked: only developers may merge an issue they worked on.
pub fn join_issue(report: i64, to: i64) -> Option<Moved> {
    let r = reports::get(report)?;
    let (cur, to) = (issues::get(r.issue_id)?, issues::get(to)?);
    if to.guild_id != cur.guild_id || to.kind != cur.kind { return None; }
    let stay = |how, cur, to| Some(Moved { how, from: cur, to, from_gone: false, reopened: false });
    if to.id == cur.id { return stay(Move::Same, cur, to); }
    let only = reports::stats(cur.id).0 == 1;
    if only && worked_on(&cur) { return stay(Move::Locked, cur, to); }
    if only { watchers::move_all(cur.id, to.id); }
    let (from_gone, reopened) = relocate(&r, &cur, &to, &r.user_id, &format!("report #{} moved here from #{} – the player said it's the same problem", r.id, cur.id));
    if !from_gone { undo_reopen(&cur, &r.user_id); }
    Some(Moved { how: Move::Moved, from: cur, to: issues::get(to.id)?, from_gone, reopened })
}
fn fresh_issue(r: &Report, cur: &Issue, how: &str) -> i64 {
    let category = category_for(&r.text, &cur.kind);
    let id = issues::create(&cur.guild_id, &make_title(&r.text), category, priority_for(category), &cur.kind);
    events::add(id, "created", Some(&r.user_id), Some(&format!("{category} ({how} from #{})", cur.id)));
    id
}
/// Take a report out into its own issue. None when it is the only one there already.
pub fn split_report(r: &Report, old: &Issue) -> Option<Issue> {
    if reports::stats(old.id).0 <= 1 { return None; }
    let id = fresh_issue(r, old, "separated");
    reports::relocate(r.id, id);
    evidence::move_report(r.id, id);
    decisions::keep_separate(&old.guild_id, old.id, id); // the player said they are different: never suggest merging them again
    undo_reopen(old, &r.user_id);
    issues::get(id)
}
/// Check where a report belongs after its text changed.
pub fn rematch(r: &Report, threshold: f64) -> Option<Moved> {
    let cur = issues::get(r.issue_id)?;
    let only = reports::stats(cur.id).0 == 1;
    let docs: Vec<db::Doc> = issues::docs(&cur.guild_id, Some(&cur.kind), r.id).into_iter().filter(|d| if d.id == cur.id { !only } else { !decisions::has(&cur.guild_id, cur.id, d.id) }).collect();
    let best = closest(&format!("{} {}", r.text, r.platform.as_deref().unwrap_or("")), &docs).filter(|b| b.1 >= threshold);
    let (to, how) = match best {
        Some((id, _)) if id == cur.id || (only && worked_on(&cur)) => (cur.id, Move::Same),
        Some((id, _)) => (id, Move::Moved),
        None if only => (cur.id, Move::Same),
        None => (fresh_issue(r, &cur, "split"), Move::Split),
    };
    let to = issues::get(to)?;
    if how == Move::Same { return Some(Moved { how, from: cur, to, from_gone: false, reopened: false }); }
    let (from_gone, reopened) = relocate(r, &cur, &to, &r.user_id, &format!("report #{} {} from #{}", r.id, if how == Move::Moved { "moved here" } else { "split" }, cur.id));
    Some(Moved { how, from: cur, to: issues::get(to.id)?, from_gone, reopened })
}
/// Returns whose reports moved, so they can be told where it stands.
pub fn merge_issues(from: i64, into: i64) -> Vec<String> {
    let mut moved: Vec<String> = vec![];
    for u in reports::for_issue(from).into_iter().map(|r| r.user_id).chain(watchers::for_issue(from)) { if !moved.contains(&u) { moved.push(u); } }
    if let Some(a) = issues::get(from).and_then(|i| i.article_id) && issues::get(into).is_some_and(|i| i.article_id.is_none()) { issues::set_article(into, Some(a)); }
    reports::move_all(from, into); evidence::move_all(from, into); watchers::move_all(from, into); replies::move_all(from, into); events::move_all(from, into);
    events::add(into, "merged", None, Some(&format!("#{from} merged into this issue")));
    issues::touch(into);
    issues::delete(from);
    moved
}

// ---------- duplicates ----------
#[derive(Clone, Copy)]
pub struct Pair { pub a: i64, pub b: i64, pub score: f64, pub meaning: f64 }
type Known = Option<(String, Vec<Pair>)>;
thread_local! { static DUPS: RefCell<HashMap<String, (Known, Known)>> = RefCell::default(); }
/// Changes whenever an issue or report is added, removed or edited.
fn signature(g: &str) -> String {
    let a = db::one("SELECT COUNT(*) || '/' || COALESCE(MAX(updated_at), 0) || '/' || COALESCE(SUM(id), 0) FROM issues WHERE guild_id = ?", [g], |r| r.get::<_, String>(0)).unwrap_or_default();
    a + "/" + &db::one("SELECT COUNT(*) || '/' || COALESCE(MAX(COALESCE(r.edited_at, 0) + r.id), 0) FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ?", [g], |r| r.get::<_, String>(0)).unwrap_or_default()
}
fn both_closed(p: &Pair, by: &HashMap<i64, Issue>) -> bool { [p.a, p.b].iter().all(|i| by.get(i).is_some_and(|i| !is_open(&i.status))) }
/// Alike in words, best first.
pub fn duplicate_pairs(g: &str) -> Vec<Pair> {
    let sig = signature(g);
    let known = DUPS.with_borrow(|d| d.get(g).and_then(|d| d.0.clone()).filter(|k| k.0 == sig));
    let list = known.map(|k| k.1).unwrap_or_else(|| {
        let by: HashMap<i64, Issue> = issues::list(g).into_iter().map(|i| (i.id, i)).collect();
        let mut docs: Vec<(i64, String)> = issues::docs(g, None, 0).into_iter().map(|d| (d.id, d.text)).collect();
        docs.sort_by_key(|d| -d.0);
        docs.truncate(3000);
        let l: Vec<Pair> = pairs(&docs, 0.12).into_iter().map(|(a, b, score)| Pair { a: a.min(b), b: a.max(b), score, meaning: 0.0 }).filter(|p| !decisions::has(g, p.a, p.b) && !both_closed(p, &by)).take(500).collect();
        DUPS.with_borrow_mut(|d| d.entry(g.into()).or_default().0 = Some((sig, l.clone())));
        l
    });
    list.into_iter().filter(|p| issues::get(p.a).is_some() && issues::get(p.b).is_some() && !decisions::has(g, p.a, p.b)).collect()
}
/// What developers review: alike in words or in meaning. Merging by itself uses words only.
pub async fn duplicate_review(g: &str) -> Vec<Pair> {
    let mut out = duplicate_pairs(g);
    let sig = signature(g);
    let known = DUPS.with_borrow(|d| d.get(g).and_then(|d| d.1.clone()).filter(|k| k.0 == sig));
    let close = match known { Some(k) => k.1, None => match embed::issue_pairs(&meaning_docs(issues::list(g), issues::docs(g, None, 0)), 0.45).await {
        Some(l) => { let l: Vec<Pair> = l.into_iter().map(|(a, b, meaning)| Pair { a, b, score: 0.0, meaning }).collect(); DUPS.with_borrow_mut(|d| d.entry(g.into()).or_default().1 = Some((sig, l.clone()))); l }
        None => vec![],
    } };
    let by: HashMap<i64, Issue> = issues::list(g).into_iter().map(|i| (i.id, i)).collect();
    for p in close {
        if !by.contains_key(&p.a) || !by.contains_key(&p.b) || decisions::has(g, p.a, p.b) || both_closed(&p, &by) { continue; }
        match out.iter_mut().find(|x| x.a == p.a && x.b == p.b) { Some(x) => x.meaning = p.meaning, None => out.push(p) }
    }
    out.sort_by(|x, y| y.score.max(y.meaning).total_cmp(&x.score.max(x.meaning)));
    out
}

// ---------- the card of an older issue ----------
/// New issues post nothing in Discord; older ones still have a card that is kept up to date.
pub async fn sync_card(id: i64) {
    CARDS.with(Rc::clone).enter(id, async {
        let Some(it) = issues::get(id) else { return };
        if it.message_id.is_none() && it.thread_id.is_none() { return; }
        let card = issue_card(&it, None, None);
        let open = async |ch: &str| -> R { if channel(ch, false).await?["archived"] == true { let _ = patch(ch, json!({ "archived": false })).await; issues::set_thread_archived(id, false); } Ok(()) };
        if let (Some(ch), Some(msg)) = (&it.channel_id, &it.message_id) && open(ch).await.is_ok() && edit(ch, msg, card.clone()).await.is_ok() { return; }
        // The card can't be edited (deleted, or from an earlier bot account): put a new one in the same thread.
        if let Some(t) = &it.thread_id && open(t).await.is_ok() && let Ok(m) = send(t, card).await { issues::set_message(id, t, m["id"].as_str().unwrap_or_default()); }
    }).await;
    if let Some(g) = issues::get(id).map(|i| i.guild_id) { crate::app::refresh_board(&g); }
}
/// Say something in the issue's threads.
pub async fn thread_say(id: i64, t: &str) {
    talk_say(id, t).await;
    if let Some(th) = issues::get(id).and_then(|i| i.thread_id) { let _ = send(&th, text(t)).await; }
}
/// Remove a report's files (and, from older versions, the message that held them).
pub async fn purge_evidence(report: i64) {
    let mut gone = HashSet::new();
    for r in evidence::for_report(report) { if let (Some(c), Some(m)) = (r.channel_id, r.message_id) && gone.insert(m.clone()) { let _ = delete_msg(&c, &m).await; } }
    files::remove_all(report);
    evidence::delete_for_report(report);
}

// ---------- developer threads: one per open issue, in the hub channel; players are not in them ----------
thread_local! {
    static WARNED: RefCell<HashMap<String, i64>> = RefCell::default();
    static UNREACHABLE: RefCell<HashSet<String>> = RefCell::default();
    static LIMITED: RefCell<HashMap<String, i64>> = RefCell::default(); // thread -> the issue it should follow once Discord allows renames again
}
fn thread_warning(it: &Issue, creating: bool, e: &Fail, hub: &str) -> String {
    let retry = "and the bot makes the missing threads by itself as soon as the permissions change (or within the hour).";
    let id = it.id;
    if creating {
        let start = format!("⚠️ I couldn't create the developer thread for issue #{id}: ");
        return start + &if !e.missing.is_empty() { format!("the bot is missing **{}** in <#{hub}>. Grant them in the channel's settings (Edit Channel → Permissions → the bot's role), {retry}", e.missing.join(", ")) }
            else if e.code == 50001 { format!("Discord refused access to <#{hub}> (Missing Access). Check the bot's role isn't denied **View Channel**, **Create Public Threads** or **Send Messages in Threads** there or on its category, {retry}") }
            else if e.code == 50013 { format!("the bot needs **Create Public Threads** and **Send Messages in Threads** in <#{hub}>. Grant them, {retry}") }
            else { format!("{}. The bot tries again by itself within the hour.", trunc(&e.msg, 200)) };
    }
    let at = it.talk_thread_id.as_ref().map(|t| format!(" <#{t}>")).unwrap_or_default();
    match e.code {
        50001 => format!("ℹ️ Issue #{id} is closed, but the bot can't reach its developer thread{at} to archive it (it is in a channel the bot can no longer see, e.g. an earlier hub channel). Nothing is lost; archive or delete that thread by hand if it is still listed."),
        50013 => format!("⚠️ Issue #{id} is closed, but I couldn't archive its developer thread{at}: the bot needs **Manage Threads** in <#{hub}>."),
        _ => format!("⚠️ Issue #{id} is closed, but I couldn't archive its developer thread{at}: {}.", trunc(&e.msg, 200)),
    }
}
pub fn talk_name(it: &Issue) -> String { trunc(&format!("{} · #{} {}", status(&it.status).label, it.id, squash(&it.title)), 100) }
/// Discord allows no more renames of this thread for now: bring it in line once it does. False for any other problem.
fn retry_later(thread: &str, issue: i64, e: &Fail) -> bool {
    if e.limited_ms == 0 { return false; }
    let waiting = LIMITED.with_borrow_mut(|l| l.insert(thread.into(), issue)).is_some();
    if waiting { return true; }
    println!("Developer thread of issue #{issue}: Discord allows no more renames for now, trying again in {} s.", e.limited_ms.div_ceil(1000));
    let (thread, ms) = (thread.to_string(), e.limited_ms);
    spawn_local(async move { sleep(ms).await; if let Some(id) = LIMITED.with_borrow_mut(|l| l.remove(&thread)) { sync_talk(id).await; } });
    true
}
async fn archive(t: &str, it: &Issue, yes: bool) { if let Err(e) = patch(t, json!({ "archived": yes })).await { retry_later(t, it.id, &e); } }
async fn rename_talk(t: &Value, it: &Issue) {
    let id = t["id"].as_str().unwrap_or_default();
    if LIMITED.with_borrow_mut(|l| l.get_mut(id).map(|x| *x = it.id)).is_some() { return; } // the retry uses the newest name
    let name = talk_name(it);
    if t["name"] == name.as_str() { return; }
    let archived = t["archived"] == true;
    if archived { let _ = patch(id, json!({ "archived": false })).await; } // an archived thread can't be renamed
    if let Err(e) = patch(id, json!({ "name": name })).await { retry_later(id, it.id, &e); }
    if archived { let _ = patch(id, json!({ "archived": true })).await; }
}
fn all_closed(thread: &str) -> bool { !issues::by_talk_thread(thread).iter().any(|x| is_open(&x.status)) }
/// The first message in an issue's thread.
pub fn talk_intro(it: &Issue) -> Value {
    let st = status(&it.status);
    json!({ "content": format!("🧵 **#{} – {}**\nStatus: **{} {}**. Use the buttons to move it to another status. Notes to reporters, status changes and new activity from players are posted here by the bot. Merge it with another issue (and so its thread) only if it is the same problem. Who can see and write here is set by the permissions of this channel.", it.id, trunc(&it.title, 150), st.emoji, st.label),
        "components": [row(STATUSES.iter().filter(|x| x.key != it.status).map(|x| btn_in(if is_open(x.key) { GREEN } else { GREY }, format!("stbtn:{}:{}", it.id, x.key), x.label, x.emoji)).collect()),
            row(vec![btn_in(BLUE, format!("note:{}", it.id), "Send Response to Requester", "💬"), btn(format!("merge:{}", it.id), "Same problem as another issue…", "🔀")])] })
}
async fn open_talk(it: &Issue) -> R {
    if let Some(id) = &it.talk_thread_id && let Ok(mut t) = channel(id, false).await {
        if t["locked"] == true { let _ = patch(id, json!({ "locked": false })).await; }
        if t["archived"] == true { archive(id, it, false).await; t["archived"] = json!(false); }
        rename_talk(&t, it).await;
        return Ok(());
    }
    let hub = settings::get(&it.guild_id).and_then(|c| c.board_channel_id).ok_or(Fail::new("no-hub"))?;
    let missing = missing(&channel(&hub, false).await?, FOR_THREADS);
    if !missing.is_empty() { return Err(Fail { missing, msg: "missing permissions".into(), ..Default::default() }); }
    let t = new_thread(&hub, &talk_name(it)).await?;
    let id = t["id"].as_str().unwrap_or_default();
    issues::set_talk_thread(it.id, Some(id));
    let _ = send(id, talk_intro(it)).await;
    post_history(it.id).await;
    Ok(())
}
/// Keep the thread in step: open issues have one, a closed issue's thread is archived. Never fails.
pub fn sync_talk(id: i64) -> LocalBoxFuture<'static, ()> {
    async move {
        THREADS.with(Rc::clone).enter(id, async {
            let Some(it) = issues::get(id) else { return };
            let Some(hub) = settings::get(&it.guild_id).and_then(|c| c.board_channel_id) else { return };
            let creating = is_open(&it.status);
            let done = if creating { open_talk(&it).await } else if let Some(t) = it.talk_thread_id.as_ref().filter(|t| all_closed(t)) {
                async { let c = channel(t, true).await?; rename_talk(&c, &it).await; patch(t, json!({ "archived": true })).await }.await
            } else { Ok(()) };
            let Err(e) = done else { return };
            if let Some(t) = &it.talk_thread_id && retry_later(t, id, &e) { return; }
            eprintln!("Developer thread {} failed for issue #{id}: {e}", if creating { "create" } else { "archive" });
            if !creating && e.code == 10003 { issues::set_talk_thread(id, None); return; } // deleted: forget it
            if !creating && e.code == 50001 { if !UNREACHABLE.with_borrow_mut(|u| u.insert(it.talk_thread_id.clone().unwrap_or_default())) { return; } }
            else {
                // The bot tries again by itself, so the same cause is said at most once a day.
                let key = format!("{}|{creating}|{}|{}|{}", it.guild_id, e.missing.join(","), e.code, if e.code == 0 { &e.msg } else { "" });
                if now() - WARNED.with_borrow(|w| w.get(&key).copied().unwrap_or(0)) < 86_400_000 { return; }
                WARNED.with_borrow_mut(|w| w.insert(key, now()));
            }
            let _ = send(&hub, text(thread_warning(&it, creating, &e, &hub))).await;
        }).await;
    }.boxed_local()
}
/// Post what is already known about an issue into its thread, once.
pub async fn post_history(id: i64) -> bool {
    let Some(it) = issues::get(id).filter(|i| !i.talk_history) else { return false };
    let Some(t) = &it.talk_thread_id else { return false };
    let when = |ms: i64| format!("<t:{}:d>", ms / 1000);
    let mut lines = vec!["📜 **History so far**".to_string()];
    for (n, r) in reports::for_issue(id).iter().rev().enumerate() {
        let who = if r.user_id == "0" { "_removed user_".into() } else { format!("<@{}>", r.user_id) };
        lines.push(format!("**{}** {who} {}{}\n> {}", if n == 0 { "First reporter" } else { "Report" }, when(r.created_at), about(r.platform.as_deref(), r.version.as_deref()), trunc(&squash(&r.text), 600)));
    }
    if let Some(o) = &it.owner_id { lines.push(format!("🙌 Owner: <@{o}>")); }
    if let Some(n) = &it.dev_note { lines.push(format!("💬 **Developer note{}:** {}", if it.note().is_none() { " from before it was reopened" } else { "" }, trunc(n, 600))); }
    let ev = events::for_issue(id, 15);
    if !ev.is_empty() { lines.push(format!("**Activity**\n{}", ev.iter().rev().map(|e| format!("{} {}{}", when(e.created_at), e.kind, e.detail.as_ref().map(|d| format!(": {}", trunc(d, 120))).unwrap_or_default())).collect::<Vec<_>>().join("\n"))); }
    let mut parts = vec![String::new()];
    for l in lines {
        let p = parts.last_mut().unwrap();
        if !p.is_empty() && len16(p) + len16(&l) + 2 > 1900 { parts.push(l); } else { if !p.is_empty() { p.push_str("\n\n"); } p.push_str(&l); }
    }
    for p in parts { if let Err(e) = send(t, text(trunc(&p, 2000))).await { eprintln!("Posting thread history failed: {e}"); return false; } }
    issues::set_talk_history(id, true);
    true
}
fn about(platform: Option<&str>, version: Option<&str>) -> String {
    [platform.filter(|p| !p.is_empty()).map(String::from), version.filter(|v| !v.is_empty()).map(|v| format!("v{v}"))].into_iter().flatten().map(|x| format!(" · {x}")).collect()
}
fn button_ids(m: &Value) -> Vec<&str> { m["components"].as_array().into_iter().flatten().flat_map(|r| r["components"].as_array().into_iter().flatten()).filter_map(|c| c["custom_id"].as_str()).collect() }
/// Redraw a thread's first message if it doesn't match the issue any more.
async fn refresh_intro(t: &str, it: &Issue) -> bool {
    let Ok(l) = messages(t, "after=0&limit=1").await else { return false };
    let Some(first) = l.first() else { return false };
    if first["author"]["id"] != me().as_str() || !first["content"].as_str().unwrap_or_default().starts_with(&format!("🧵 **#{} ", it.id)) { return false; }
    let want = talk_intro(it);
    if first["content"] == want["content"] && button_ids(first) == button_ids(&want) { return false; }
    if channel(t, false).await.is_ok_and(|c| c["archived"] == true) { let _ = patch(t, json!({ "archived": false })).await; }
    edit(t, first["id"].as_str().unwrap_or_default(), want).await.is_ok()
}
#[derive(Default, Clone, Copy)]
pub struct Tidied { pub threads: usize, pub histories: usize, pub failed: usize, pub refreshed: usize, pub archived: usize }
/// Make every missing thread, post missing histories and bring all threads up to date. Nobody is notified.
pub async fn process_threads(guild: &str) -> Tidied {
    let mut out = Tidied::default();
    for x in issues::list(guild).into_iter().filter(|x| is_open(&x.status)) {
        if let Some(t) = &x.talk_thread_id && let Err(e) = channel(t, false).await && (e.code == 10003 || e.status == 404) { issues::set_talk_thread(x.id, None); issues::set_talk_history(x.id, false); } // someone deleted it: make a new one
        let had = issues::get(x.id).is_some_and(|i| i.talk_thread_id.is_some());
        sync_talk(x.id).await;
        if issues::get(x.id).is_none_or(|i| i.talk_thread_id.is_none()) { out.failed += 1; continue; }
        if !had { out.threads += 1; }
        if post_history(x.id).await { out.histories += 1; }
    }
    let mut done = HashSet::new();
    for x in issues::list(guild) {
        let Some(t) = x.talk_thread_id.clone() else { continue };
        if !done.insert(t.clone()) { continue; }
        let sharing = issues::by_talk_thread(&t);
        let it = sharing.iter().find(|s| is_open(&s.status)).unwrap_or(&x).id;
        let Ok(c) = channel(&t, true).await else { continue };
        for s in &sharing { if let Some(i) = issues::get(s.id) && refresh_intro(&t, &i).await { out.refreshed += 1; } }
        let Some(i) = issues::get(it) else { continue };
        if is_open(&i.status) { rename_talk(&c, &i).await; } else { sync_talk(it).await; if c["archived"] != true { out.archived += 1; } }
    }
    out
}
pub fn threads_missing(guild: &str) -> Vec<Issue> { issues::list(guild).into_iter().filter(|x| is_open(&x.status) && (x.talk_thread_id.is_none() || !x.talk_history)).collect() }
/// One run at a time, so a history is never posted twice. `full` also finds threads someone deleted.
pub async fn catch_up(guild: &str, full: bool) -> Option<Tidied> {
    thread_local! { static ONE: Rc<Lanes> = Rc::new(Lanes(RefCell::default())); }
    ONE.with(Rc::clone).enter(0, async {
        settings::get(guild)?.board_channel_id?;
        if !full && threads_missing(guild).is_empty() { return None; }
        let r = process_threads(guild).await;
        if r.threads + r.histories + r.failed + r.refreshed + r.archived > 0 { println!("Threads in {guild}: {} created, {} histories posted, {} failed, {} refreshed, {} archived.", r.threads, r.histories, r.failed, r.refreshed, r.archived); }
        Some(r)
    }).await
}
pub async fn talk_say(id: i64, t: &str) {
    let Some(it) = issues::get(id) else { return };
    let Some(th) = &it.talk_thread_id else { return };
    if send(th, text(t)).await.is_ok() && !is_open(&it.status) && all_closed(th) { archive(th, &it, true).await; } // writing in it opened it
}
/// A player's own words, live. Before sync_talk: a thread made just now already has this report in its history.
pub async fn talk_report(id: i64, label: &str, user: &str, body: &str, platform: Option<&str>, version: Option<&str>) {
    let body = body.trim();
    talk_say(id, &trunc(&format!("{label} <@{user}>{}{}", about(platform, version), if body.is_empty() { String::new() } else { format!("\n> {}", squash(body)) }), 1900)).await;
}
fn shared_talk(it: &Issue) -> bool { it.talk_thread_id.as_ref().is_some_and(|t| issues::by_talk_thread(t).iter().any(|x| x.id != it.id)) }
/// An issue is gone: so are its message and threads.
pub async fn remove_message(it: &Issue) {
    if let Some(t) = &it.thread_id { let _ = delete_channel(t).await; }
    if let Some(t) = it.talk_thread_id.as_ref().filter(|_| !shared_talk(it)) { let _ = delete_channel(t).await; }
    if let (Some(c), Some(m)) = (&it.channel_id, &it.message_id) { let _ = delete_msg(c, m).await; }
}
/// After a merge: the old message points to the other issue, and its threads are closed.
pub async fn retire_message(it: &Issue, into: i64) {
    if let (Some(c), Some(m)) = (&it.channel_id, &it.message_id) { let _ = edit(c, m, screen(format!("🔀 This issue was merged into **#{into}** – please continue the discussion there."), vec![], vec![])).await; }
    for t in [it.thread_id.as_ref(), it.talk_thread_id.as_ref().filter(|_| !shared_talk(it))].into_iter().flatten() {
        let _ = patch(t, json!({ "locked": true })).await;
        let _ = patch(t, json!({ "archived": true })).await;
    }
}
/// Older issues' own threads: archived 180 days after the fix.
pub async fn archive_fixed(guild: &str) {
    for it in issues::fixed_to_archive(guild, now() - 180 * 86_400_000) {
        let t = it.thread_id.unwrap_or_default();
        if channel(&t, false).await.is_ok_and(|c| c["archived"] != true) { let _ = patch(&t, json!({ "archived": true })).await; }
        issues::set_thread_archived(it.id, true);
    }
}
/// Merge issues that are 80%+ alike and that nobody has started on. The older one is kept.
pub async fn auto_merge(guild: &str) {
    for p in duplicate_pairs(guild) {
        if p.score < 0.8 { break; }
        let (Some(keep), Some(drop)) = (issues::get(p.a), issues::get(p.b)) else { continue };
        if worked_on(&keep) || worked_on(&drop) || keep.kind != drop.kind { continue; }
        retire_message(&drop, keep.id).await;
        merge_issues(drop.id, keep.id);
        let alike = pct(p.score);
        events::add(keep.id, "merged", None, Some(&format!("automatic: #{} was {alike}% alike", drop.id)));
        sync_card(keep.id).await;
        thread_say(keep.id, &format!("🔀 Issue #{} (“{}”) looked like the same problem ({alike}% alike) and was merged into this one automatically. Developers can still split a report out.", drop.id, trunc(&drop.title, 80))).await;
    }
}
pub fn pct(x: f64) -> i64 { (x * 100.0 + 0.5).floor() as i64 }

// ---------- erasing ----------
/// Delete what the bot posted about one person (their words, their name) in an issue's thread.
async fn scrub(it: &Issue, user: &str, old_title: &str) {
    let Some(t) = &it.talk_thread_id else { return };
    let history = re!(r"^(📜 \*\*History|\*\*(First reporter|Report|Activity)\*\*|🙌 Owner:|💬 \*\*Developer note)");
    if channel(t, false).await.is_ok_and(|c| c["archived"] == true) { let _ = patch(t, json!({ "archived": false })).await; }
    let (mut mine, mut before) = (vec![], String::new());
    for _ in 0..20 {
        let l = match messages(t, &format!("limit=100{before}")).await { Ok(l) => l, Err(e) => { eprintln!("Could not clean up the thread of issue #{}: {e}", it.id); return; } };
        before = l.last().map(|m| format!("&before={}", m["id"].as_str().unwrap_or_default())).unwrap_or_default();
        let n = l.len();
        mine.extend(l.into_iter().filter(|m| m["author"]["id"] == me().as_str() && !m["content"].as_str().unwrap_or_default().starts_with("🧵 ")));
        if n < 100 { break; }
    }
    let title = if old_title == it.title { String::new() } else { trunc(&squash(old_title), 80).trim_end_matches('…').to_string() };
    let (mention, says) = (format!("<@{user}>"), |m: &Value| m["content"].as_str().unwrap_or_default().to_string());
    let about = |m: &Value| { let c = says(m); c.contains(&mention) || (!title.is_empty() && c.contains(&title)) };
    let again = mine.iter().any(|m| history.is_match(&says(m)) && about(m)); // other players are in there too: post it again without this person
    for m in &mine { if about(m) || (again && history.is_match(&says(m))) { let _ = delete_msg(t, m["id"].as_str().unwrap_or_default()).await; } }
    if again { issues::set_talk_history(it.id, false); post_history(it.id).await; }
    refresh_intro(t, it).await;
    sync_talk(it.id).await; // it is named after the title; and archived again if the issue is closed
}
/// Erase everything the bot holds about one person here. An issue developers worked on keeps an empty report. Returns (removed, anonymised).
pub async fn erase_user(guild: &str, user: &str) -> (usize, usize) {
    let (mut removed, mut anonymised) = (0, 0);
    let mut on: Vec<(i64, String)> = vec![]; // every issue their text was on, with its old title
    for r in reports::by_user(guild, user) {
        let Some(it) = issues::get(r.issue_id) else { continue };
        if !on.iter().any(|x| x.0 == it.id) { on.push((it.id, it.title.clone())); }
        purge_evidence(r.id).await;
        let only = reports::stats(it.id).0 == 1;
        let first = reports::earliest(it.id).is_some_and(|f| f.id == r.id);
        if only && worked_on(&it) {
            reports::anonymize(r.id);
            issues::set_title(it.id, "Details removed at the reporter's request");
            anonymised += 1;
            continue;
        }
        reports::delete(r.id);
        removed += 1;
        if only { issues::delete(it.id); remove_message(&it).await; }
        else if first && let Some(e) = reports::earliest(it.id) { issues::set_title(it.id, &make_title(&e.text)); } // the title was their first sentence
    }
    for (id, _) in &on {
        if let Some(a) = articles::for_issue(*id).filter(|a| a.draft) { articles::delete(a.id); } // it copies text from the reports
        events::clear_titles(*id);
        vectors::forget(&format!("i:{id}"));
    }
    for id in cards::with_words_of(guild, user) { cards::replace(id); }
    replies::remove_user(guild, user); watchers::remove_user(guild, user); events::clear_actor(user); prefs::delete(user); seen::remove_user(user);
    for (id, title) in on { if let Some(it) = issues::get(id) { sync_card(id).await; scrub(&it, user, &title).await; } }
    (removed, anonymised)
}
/// Delete closed issues without activity for this many days, if the server asked for that.
pub async fn purge_expired(guild: &str, days: i64) {
    for it in issues::closed_before(guild, now() - days * 86_400_000) {
        remove_message(&it).await;
        for r in reports::for_issue(it.id) { files::remove_all(r.id); }
        reports::delete_for_issue(it.id);
        issues::delete(it.id);
    }
}

// ---------- messages to players ----------
/// Message everyone who reported or follows an issue (or only some of them). Returns how many got it.
pub async fn notify(it: Issue, message: String, only: Option<Vec<String>>, components: Vec<Value>) -> usize {
    SENDING.set(SENDING.get() + 1);
    let mut ids: Vec<String> = vec![];
    for u in reports::for_issue(it.id).into_iter().map(|r| r.user_id).chain(watchers::for_issue(it.id)) { if u != "0" && !ids.contains(&u) && only.as_ref().is_none_or(|o| o.contains(&u)) && !prefs::dm_off(&u) { ids.push(u); } }
    let (cfg, server) = (settings::of(&it.guild_id), guild_name(&it.guild_id));
    let at = match (&cfg.panel_channel_id, &cfg.panel_message_id) {
        (Some(c), Some(m)) => format!("🔗 <https://discord.com/channels/{}/{c}/{m}> – open **My issues** there for details, or **Settings** to turn these messages off.", it.guild_id),
        _ => format!("_Open **My issues** on the tracker panel{} for details, or **Settings** to turn these messages off._", server.as_ref().map(|s| format!(" in {s}")).unwrap_or_default()),
    };
    let body = json!({ "content": format!("{}{message}\n{at}", server.map(|s| format!("**{s}** · ")).unwrap_or_default()), "components": components });
    let gap = env_num("DM_GAP_MS", 150.0) as u64; // a long run of messages back to back looks like spam to Discord
    let mut sent = 0;
    for u in ids.iter().take(500) { if dm(u, body.clone()).await.is_ok() { sent += 1; } sleep(gap).await; }
    SENDING.set(SENDING.get() - 1);
    sent
}
pub fn notify_soon(it: Issue, message: String, only: Option<Vec<String>>, components: Vec<Value>) { spawn_local(notify(it, message, only, components)); }
pub async fn username(id: &str) -> Option<String> { call(Method::GET, &format!("/users/{id}"), None).await.ok()?["username"].as_str().map(String::from) }
