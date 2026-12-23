//! What happens when someone presses, picks or submits something; and everything the bot does by itself.
use crate::db::{self, Article, Evidence, Issue, Report, articles, cards, events, evidence, issues, kb_stats, prefs, replies, reports, settings, vectors, watchers};
use crate::discord::*;
use crate::files::{self, Saved};
use crate::kb::{Ask, Hint, article_text, built_in, suggest};
use crate::render::*;
use crate::screens::{self, *};
use crate::service::*;
use crate::similarity::{INSTALL_CATEGORY, categories};
use crate::util::*;
use crate::{embed, trello};
use futures_util::FutureExt;
use futures_util::future::join_all;
use reqwest::Method;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use tokio::task::spawn_local;

// ---------- what is only remembered while the bot runs ----------
#[derive(Clone)]
struct Draft_ { text: String, platform: String, version: String, area: Option<String>, links: Vec<String>, files: Vec<Value>, shown: Vec<String>, install: bool }
impl Draft_ { fn kind(&self) -> &'static str { if self.install { "install" } else { "bug" } } }
#[derive(Default)]
struct Mem {
    counted: HashMap<String, i64>,          // reactions to answers: one per person, answer and hour, so nobody can steer the ranking
    filing: HashSet<String>,                // whose report is being sent: a second click meanwhile would slip past the pause
    held: HashMap<String, (Draft_, i64)>,   // reports waiting on "this may fix it", for 30 minutes
    skipped: HashMap<String, HashSet<(i64, i64)>>,
    replied: HashMap<String, i64>,          // so nobody can flood the developers
    pinged: HashMap<String, i64>,
    panel_due: HashSet<String>, panel_shown: HashMap<String, String>, board_due: HashMap<String, u64>, threads_due: HashMap<String, u64>,
}
thread_local! {
    static M: RefCell<Mem> = RefCell::default();
    static ANSWERING: Cell<usize> = const { Cell::new(0) };
    static LAST_CLICK: Cell<i64> = const { Cell::new(0) };
}
fn mem<T>(f: impl FnOnce(&mut Mem) -> T) -> T { M.with_borrow_mut(f) }
pub fn busy() -> bool { ANSWERING.get() > 0 || crate::service::busy() }
/// Nothing going on, and nobody has pressed anything for a minute.
pub fn quiet() -> bool { !busy() && now() - LAST_CLICK.get() > 60_000 }

// ---------- when something fails ----------
/// Why, and what to do about it, in plain words.
pub fn explain(e: &Fail) -> (String, &'static str) {
    let (why, fix) = match e.code {
        50013 => ("the bot isn't allowed to do that in this channel", "Ask a server admin to give the bot these permissions there: View Channel, Send Messages, Embed Links, Read Message History."),
        50001 => ("the bot can't see that channel", "Ask a server admin to let the bot view the channel (and its threads)."),
        10003 | 10004 | 10008 => ("the channel or message it needed has been deleted", "Ask an admin to run `/setup` again to put things back."),
        10062 | 40060 => ("this menu expired or was already used", "Press the button on the panel again to start over."),
        50035 => ("Discord rejected part of what was sent (something was too long or in the wrong format)", "Try again with shorter text, or tell a developer."),
        _ if e.status == 429 || e.limited_ms > 0 => ("Discord is asking the bot to slow down", "Wait a few seconds and try again."),
        _ if e.net => ("the bot couldn't reach Discord for a moment (a network problem)", "Try again in a minute."),
        _ if e.msg.contains("disk is full") || e.msg.contains("No space left") => ("the server the bot runs on is out of disk space", "Tell a developer so they can free up space."),
        _ if e.msg.starts_with("SQLITE") => ("the bot's database had a problem", "Try again in a moment. If it keeps happening, tell a developer."),
        _ => return (format!("of an unexpected problem ({})", trunc(&if e.msg.is_empty() { "no details".into() } else { squash(&e.msg) }, 160)), "Try again; if it keeps happening, tell a developer and share this message."),
    };
    (why.into(), fix)
}
pub fn error_message(e: &Fail) -> String { let (why, fix) = explain(e); format!("⚠️ That didn't work because {why}. {fix}") }
/// The person has been told already; nothing more to do.
fn done() -> Fail { Fail { done: true, ..Default::default() } }
async fn stop<T>(i: &Click, t: impl Into<String>) -> R<T> { i.say(t).await?; Err(done()) }

/// A click, choice, form or command. Whatever goes wrong in here, the bot carries on.
pub async fn handle(i: I) {
    ANSWERING.set(ANSWERING.get() + 1);
    LAST_CLICK.set(now());
    let r = AssertUnwindSafe(Box::pin(answer(&i))).catch_unwind().await;
    ANSWERING.set(ANSWERING.get() - 1);
    let e = match r {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e).filter(|e| !e.done),
        Err(p) => Some(Fail::new(p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or("crash".into()))),
    };
    if let Some(e) = &e {
        eprintln!("{:?} {} failed because {}: {} {}", i.kind.get(), i.id(), explain(e).0, e.code, e.msg);
        if e.code == 10062 { eprintln!("  Answered too late: {} ms after the bot received it. A short time here means the network to Discord is slow.", now() - i.at); } // nothing left to answer
        else { i.tell(error_message(e)).await; }
    }
    // The change itself is saved even if the answer failed, so the developer threads follow either way.
    for (issue, work) in i.after.take() { queue_work(issue, work); }
    if e.is_none() && let Some(s) = i.scan.take() { scan_screenshots(&i, s).await; }
}

// ---------- checks that answer by themselves when it isn't allowed ----------
async fn dev(i: &Click, what: &str) -> R { if is_dev(i) { Ok(()) } else { stop(i, format!("🔒 This is for developers only – only developers can {what}.")).await } }
async fn may_report(i: &Click) -> R {
    if can_report(i) { return Ok(()); }
    stop(i, format!("🔒 Sending reports is limited to members with the <@&{}> role. You can still browse issues and read the answers.", reporter_role(&i.guild).unwrap_or_default())).await
}
async fn may_edit_articles(i: &Click) -> R {
    if can_edit_articles(i) { return Ok(()); }
    stop(i, match article_role(&i.guild) { Some(r) => format!("🔒 Knowledge articles can only be changed by developers and members with the <@&{r}> role."), None => "🔒 Knowledge articles can only be changed by developers.".into() }).await
}
async fn load(i: &Click, id: i64) -> R<Issue> {
    match issues::get(id).filter(|x| x.guild_id == i.guild) { Some(x) => Ok(x), None => stop(i, format!("Issue #{id} isn't available any more – it may have been merged into another issue or removed.")).await }
}
/// The report named in the button, if it is this person's own.
async fn own_report(i: &Click) -> R<(Report, Issue)> {
    match reports::get(i.num(1)).filter(|r| r.user_id == i.user).and_then(|r| issues::get(r.issue_id).map(|it| (r, it))).filter(|x| x.1.guild_id == i.guild) { Some(x) => Ok(x), None => stop(i, "You can only change your own reports.").await }
}
/// The pause between one player's reports, against spam.
async fn no_pause(i: &Click) -> R {
    let cd = settings::of(&i.guild).cooldown_sec;
    if cd == 0 || is_dev(i) { return Ok(()); }
    let left = (reports::last_by(&i.guild, &i.user).unwrap_or(0) + cd * 1000 - now() + 999) / 1000;
    if left <= 0 { return Ok(()); }
    stop(i, format!("⏳ Hang on a moment – you can send another report in {left} second{}. (This pause stops spam.)", s(left))).await
}
struct Filing(String);
impl Drop for Filing { fn drop(&mut self) { mem(|m| m.filing.remove(&self.0)); } }
async fn one_at_a_time(i: &Click) -> R<Filing> {
    if mem(|m| m.filing.insert(i.user.clone())) { Ok(Filing(i.user.clone())) } else { stop(i, "⏳ Your report is still being sent – one moment.").await }
}
/// The name this person uses in this server. Only kept when they send a report or take an issue.
fn remember_name(i: &Click) { let n = i.name(); let n = cut(&n, 40); if !n.is_empty() && prefs::name(&i.user, &i.guild).as_deref() != Some(n) { prefs::set_name(&i.user, &i.guild, n); } }
fn count(i: &Click, answer: &str, field: &'static str) {
    let key = format!("{}|{}|{answer}|{field}", i.guild, i.user);
    if mem(|m| m.counted.get(&key).is_some_and(|t| *t > now())) { return; }
    mem(|m| m.counted.insert(key, now() + 3_600_000));
    kb_stats::bump(&i.guild, answer, field);
}

// ---------- the panel, the live board and alerts ----------
/// Redraw the public panel in a few seconds (a burst of reports is one edit), if it changed.
pub fn refresh_panel(g: &str) {
    if !mem(|m| m.panel_due.insert(g.into())) { return; }
    let g = g.to_string();
    spawn_local(async move {
        sleep(env_num("PANEL_DELAY_MS", 5000.0) as u64).await;
        mem(|m| m.panel_due.remove(&g));
        draw_panel(&g).await;
    });
}
async fn draw_panel(g: &str) {
    let Some((ch, msg)) = settings::get(g).and_then(|c| Some((c.panel_channel_id?, c.panel_message_id?))) else { return };
    let p = panel(g);
    let key = p.to_string();
    if mem(|m| m.panel_shown.get(g) == Some(&key)) { return; }
    match edit(&ch, &msg, p).await { Ok(_) => mem(|m| { m.panel_shown.insert(g.into(), key); }), Err(e) => eprintln!("Could not refresh the panel in {g}: {e}") }
}
/// A few seconds after the last change.
pub fn refresh_board(g: &str) {
    if settings::get(g).is_none_or(|c| c.board_message_id.is_none()) { return; }
    let turn = mem(|m| { let t = m.board_due.entry(g.into()).or_default(); *t += 1; *t });
    let g = g.to_string();
    spawn_local(async move {
        sleep(env_num("BOARD_DELAY_MS", 3000.0) as u64).await;
        if mem(|m| m.board_due.get(&g) != Some(&turn)) { return; }
        let Some((ch, msg)) = settings::get(&g).and_then(|c| Some((c.board_channel_id?, c.board_message_id?))) else { return };
        match edit(&ch, &msg, board(&g, None)).await {
            Err(e) if e.code == 10003 => { settings::update(&g, "board_channel_id", None::<String>); settings::update(&g, "board_message_id", None::<String>); }
            Err(e) if e.code == 10008 => { let _ = post_board(&g, &ch).await; } // only the message was deleted: the threads still need the hub
            _ => {}
        }
    });
}
async fn post_board(g: &str, ch: &str) -> R {
    let old = settings::of(g);
    let id = send(ch, board(g, None)).await?["id"].as_str().unwrap_or_default().to_string(); // first: if this fails, nothing has changed
    if let (Some(c), Some(m)) = (old.board_channel_id, old.board_message_id) { let _ = delete_msg(&c, &m).await; }
    settings::update(g, "board_channel_id", ch);
    settings::update(g, "board_message_id", id);
    Ok(())
}
/// Make this channel the developer hub. Returns how many threads were made.
async fn apply_hub(g: &str, ch: &str) -> R<usize> {
    post_board(g, ch).await?;
    settings::update(g, "dev_channel_id", ch);
    settings::update(g, "last_digest", now());
    Ok(process_threads(g).await.threads)
}
/// The issue's thread if it has one that can be reached, else the hub. (Then the hub shows one thread instead of a thread and a message.)
async fn dev_place(id: i64, hub: &str) -> (String, bool) {
    if let Some(t) = issues::get(id).and_then(|i| i.talk_thread_id) && channel(&t, false).await.is_ok() { return (t, true); }
    (hub.into(), false)
}
/// Tell the developers about a new or reopened issue. The role is only pinged when it is urgent, and at most once every 10 minutes.
async fn alert(id: i64, reopened: bool) {
    let Some(it) = issues::get(id) else { return };
    let cfg = settings::of(&it.guild_id);
    let Some(hub) = cfg.dev_channel_id else { return };
    let gap = (env_num("ROLE_PING_GAP_MIN", 10.0) * 60_000.0) as i64;
    let role = cfg.dev_role_id.filter(|_| (reopened || ["critical", "high"].contains(&it.priority.as_str())) && mem(|m| now() - m.pinged.get(&it.guild_id).copied().unwrap_or(0) >= gap));
    if role.is_some() { mem(|m| m.pinged.insert(it.guild_id.clone(), now())); }
    let pr = priority(&it.priority);
    let p = json!({ "content": format!("{}{} #{} · {} {} · {}", role.as_ref().map(|r| format!("<@&{r}> ")).unwrap_or_default(), if reopened { "⚠️ **Reopened**" } else { "🆕 **New issue**" }, it.id, pr.emoji, pr.label, trunc(&squash(&it.title), 150)),
        "components": [row(vec![btn_in(BLUE, format!("alert:open:{}", it.id), "Open card", "📋")])], "allowed_mentions": role.map_or(json!({ "parse": [] }), |r| json!({ "roles": [r] })) });
    if let Err(e) = send(&dev_place(id, &hub).await.0, p).await { eprintln!("Could not alert the developers: {e}"); }
}

// ---------- known answers ----------
async fn fitting(g: &str, text: &str, max: usize, bug: bool, boost: bool) -> Vec<Hint> {
    let (list, learned) = (articles::published(g), articles::learned(g));
    let meaning = embed::answers(text, &list, &learned).await;
    suggest(text, &Ask { articles: &list, learned, max, bug, boost: if boost { boosts(g) } else { HashMap::new() }, meaning })
}
/// Surer than for the hints after a report: nearly every weaker match was wrong, and this one makes the player stop.
const FIX_MIN: f64 = 0.3;
/// Shown with the confirmation: the article developers linked to the issue, and the team's own answers that fit.
async fn article_hints(i: &Click, it: &Issue, text: &str, already: &[String]) -> Vec<Value> {
    let mut l: Vec<Hint> = it.article_id.and_then(articles::get).filter(|a| a.enabled && !a.draft).map(|a| Hint { id: format!("a:{}", a.id), title: a.title.clone(), fix: article_text(&a), source: "Linked to this issue by the developers".into(), score: 1.0, custom: true }).into_iter().collect();
    for h in fitting(&i.guild, text, 3, it.kind == "bug", true).await { if h.custom && !l.iter().any(|x| x.id == h.id) { l.push(h); } }
    l.retain(|h| !already.contains(&h.id)); // not the ones they just said didn't help
    l.truncate(2);
    for h in &l { count(i, &h.id, "shown"); }
    l.iter().map(|h| hint(format!("📚 Might help while you wait: {}", trunc(&h.title, 200)), h, 4000)).collect()
}
/// Read the text in the screenshots just sent; if it fits a known fix, tell the player privately.
async fn scan_screenshots(i: &Click, s: Scan) {
    let found = files::read_screenshots(s.report).await;
    if found.is_empty() { return; }
    let l = fitting(&i.guild, &format!("{}\n{}", s.text, cut(&found, 800)), 3, s.kind == "bug", true).await;
    if l.is_empty() { return; }
    for h in &l { count(i, &h.id, "shown"); }
    let p = json!({ "content": format!("🔎 **I read the text in your screenshot** and found {} that may help while the developers look at your report:", if l.len() == 1 { "a known fix" } else { "some known fixes" }),
        "embeds": l.iter().map(|h| hint(format!("💡 {}", trunc(&h.title, 250)), h, if l.len() > 1 { 1700 } else { 4000 })).collect::<Vec<_>>() });
    if let Err(e) = i.follow_up(p, vec![]).await { eprintln!("Reading the screenshot failed: {e}"); }
}

// ---------- reporting ----------
async fn open_report(i: &Click) -> R {
    if settings::get(&i.guild).is_none() { return i.say("This isn't ready yet – a server admin needs to run `/setup` first.").await; }
    may_report(i).await?;
    no_pause(i).await?;
    i.form(report_form()).await
}
fn count_line(n: usize) -> String { format!("{n} attachment{0}/link{0}", s(n as i64)) }
fn fail_note(ev: &Saved) -> String {
    if ev.failed.is_empty() { return String::new(); }
    format!("\n⚠️ Couldn't save {}.{}", ev.failed.iter().map(|(n, w)| format!("**{}** ({})", trunc(n, 40), files::failure(w))).collect::<Vec<_>>().join(", "), if ev.failed.iter().any(|f| f.1 == "too large") { " For big videos, paste a link instead." } else { "" })
}
fn links_of(i: &Click) -> Vec<String> { files::links_in(&i.field("links"), 5) }
/// "in `1.2`; reporter is on `1.1`"
fn was_fixed(fixed: Option<&str>, who: &str, version: &str) -> String { fixed.map(|v| format!(" (it was fixed in `{v}`{})", if version.is_empty() { String::new() } else { format!("; {who} on `{version}`") })).unwrap_or_default() }
fn see(id: i64) -> Value { btn(format!("trk:{id}"), "See how it's going", "📌") }

async fn submit(i: &Click, d: Draft_) -> R {
    remember_name(i);
    let f = file_report(&NewReport { guild: &i.guild, user: &i.user, text: &d.text, platform: &d.platform, version: &d.version, area: d.area.as_deref(), kind: d.kind() }, settings::of(&i.guild).threshold);
    let id = f.issue.id;
    let ev = files::attach(id, &i.user, f.report, &d.links, &d.files).await;
    if ev.n > 0 { i.scan.replace(Some(Scan { report: f.report, text: d.text.clone(), kind: d.kind().into() })); }
    sync_card(id).await;
    let Some(it) = issues::get(id) else { return i.edit(screen("⚠️ Your report was removed again while it was being sent.", vec![], vec![])).await };
    let (alike_pct, created, reopened, was, user) = (pct(f.score), f.created, f.reopened, f.was_fixed_in.clone(), i.user.clone());
    let (text, platform, version) = (d.text.clone(), d.platform.clone(), d.version.clone());
    i.later(id, async move {
        if reopened { thread_say(id, &format!("⚠️ Reopened by a new report{}.", was_fixed(was.as_deref(), "reporter is", &version))).await; }
        if !created { talk_report(id, &format!("➕ New report added ({alike_pct}% alike){}:", if reopened { ", reopened it" } else { "" }), &user, &text, Some(&platform), Some(&version)).await; }
        sync_talk(id).await;
        if !created { thread_say(id, &format!("➕ Another player's report was added to this issue (it looked about {alike_pct}% alike).")).await; }
        if created || reopened { alert(id, reopened).await; }
    });
    refresh_panel(&i.guild);
    let place = it.channel_id.as_ref().map(|c| format!(" You can follow the discussion in <#{c}>.")).unwrap_or_default();
    let tail = format!("{}{}\nYou'll get a message when its status changes. See everything under **My issues**.", if ev.n > 0 { format!("\n📎 Saved {} with your report – only you and the developers can see them.", count_line(ev.n)) } else { String::new() }, fail_note(&ev));
    let mut hints = article_hints(i, &it, &d.text, &d.shown).await;
    let alike = similar_issues(f.report, 5, false).await;
    if f.created {
        return i.edit(screen(format!("✅ **Thanks – your report has been sent!**\nIt's now {} **#{id}** ({}).{place}{tail}{}", if it.kind == "install" { "🔧 install issue" } else { "🐞 issue" }, it.category, if alike.is_empty() { "" } else { "\n\n👀 **Is it the same problem as one of these?** Pick it below to check. If none fits, you're done." }), hints,
            if alike.is_empty() { vec![] } else { vec![same_menu(f.report, &alike, "Same problem as one of these?")] })).await;
    }
    // It was put on an issue that already exists: say so, and offer to take it out again.
    let st = status(&it.status);
    let mut fields = vec![field("How alike", format!("About **{alike_pct}%**"), true), field("Status", format!("{} {}", st.emoji, st.label), true), field("Players affected", reports::stats(id).1.to_string(), true)];
    if let Some(n) = &it.dev_note { fields.push(field("💬 Note from the developers", trunc(n, 1000), false)); }
    let mut embeds = vec![json!({ "color": 0xf39c12, "title": trunc(&format!("🔗 Similar issue found: #{id} · {}", it.title), 256), "description": "Your report looked like this issue that someone already reported, so it was **added to it** instead of creating a duplicate.", "fields": fields })];
    embeds.append(&mut hints);
    let mut rows = vec![row(vec![see(id), btn_in(RED, format!("split:{}", f.report), "Make it a separate issue", "↩️")])];
    if !alike.is_empty() { rows.push(same_menu(f.report, &alike, "Or is it really one of these?")); }
    i.edit(screen(format!("🔗 **We found a similar issue, so your report was added to it.**\nNothing more to do – you'll be messaged when it moves. If that's not the same problem, {}press **Make it a separate issue**.{}{place}{tail}", if alike.is_empty() { "" } else { "pick the right one from the list, or " },
        if f.reopened { "\n⚠️ That issue had been marked fixed, so it has been reopened for the developers to look at again." } else { "" }), embeds, rows)).await
}
async fn report_form_sent(i: &Click) -> R {
    may_report(i).await?;
    let (text, mut links) = files::take_links(&i.field("text"));
    for l in links_of(i) { if links.len() < 5 && !links.contains(&l) { links.push(l); } }
    // report:install: a form that was still open from before there was one form
    let d = Draft_ { text, links, install: i.id() == "report:install", platform: i.field("platform"), version: i.field("version"), area: i.field_pick("area").filter(|a| AREAS.iter().any(|x| x.0 == a)), files: i.uploads(), shown: vec![] };
    no_pause(i).await?;
    let _one = one_at_a_time(i).await?;
    i.defer().await?;
    let hold = |d: Draft_| mem(|m| { m.held.insert(i.user.clone(), (d, now() + 1_800_000)); });
    // Already fixed, or a known answer: show that first. They can still send it.
    if let Some(it) = fixed_match(&i.guild, &d.text, d.kind(), settings::of(&i.guild).threshold) { hold(d); return i.edit(already_fixed(&it)).await; }
    let fixes: Vec<Hint> = if d.install { vec![] } else { fitting(&i.guild, &d.text, 3, true, true).await.into_iter().filter(|h| h.score >= FIX_MIN).collect() };
    if !fixes.is_empty() {
        for h in &fixes { count(i, &h.id, "shown"); }
        hold(Draft_ { shown: fixes.iter().map(|h| h.id.clone()).collect(), ..d });
        return i.edit(quick_fixes(&fixes)).await;
    }
    submit(i, d).await
}
async fn send_held(i: &Click) -> R {
    may_report(i).await?;
    if !mem(|m| m.held.get(&i.user).is_some_and(|h| h.1 >= now())) { return i.update(screen("That took a while, so your report was not kept. Open **Report a problem** to start again.", vec![], vec![])).await; }
    no_pause(i).await?;
    let _one = one_at_a_time(i).await?;
    let Some((d, _)) = mem(|m| m.held.remove(&i.user)) else { return Ok(()) };
    i.defer().await?;
    for h in &d.shown { count(i, h, "filed"); }
    submit(i, d).await
}
async fn me_too_sent(i: &Click) -> R {
    may_report(i).await?;
    let it = load(i, i.num(1)).await?;
    if reports::has_user(it.id, &i.user) { return i.say("You've already added your report to this issue. 👍").await; }
    no_pause(i).await?;
    let _one = one_at_a_time(i).await?;
    i.defer_reply().await?;
    remember_name(i);
    let (text, platform, version) = (i.field("text"), i.field("platform"), i.field("version"));
    let r = reports::add(it.id, &i.user, if text.is_empty() { "(me too)" } else { &text }, &platform, &version, None);
    let ev = files::attach(it.id, &i.user, r, &links_of(i), &i.uploads()).await;
    if ev.n > 0 { i.scan.replace(Some(Scan { report: r, text: text.clone(), kind: it.kind.clone() })); }
    let reopened = reopen(&it, &i.user);
    sync_card(it.id).await;
    let (id, user, was) = (it.id, i.user.clone(), it.fixed_version.clone());
    i.later(id, async move {
        if reopened { thread_say(id, &format!("⚠️ Reopened by another report{}.", was_fixed(was.as_deref(), "reporter is", &version))).await; }
        talk_report(id, "➕ **I have this too**:", &user, &text, Some(&platform), Some(&version)).await;
        sync_talk(id).await;
        if reopened { alert(id, true).await; }
    });
    refresh_panel(&i.guild);
    i.edit(text_only(format!("✅ **Thanks – your report was added to #{id}.**{}{}\nYou'll get a message when its status changes. See everything under **My issues**.", if ev.n > 0 { format!("\n📎 Saved {} with it – only you and the developers can see them.", count_line(ev.n)) } else { String::new() }, fail_note(&ev)))).await
}
fn text_only(t: String) -> Value { screen(t, vec![], vec![]) }
async fn edited_sent(i: &Click, editing: bool) -> R {
    let (r, it) = own_report(i).await?;
    may_report(i).await?;
    i.defer().await?; // replaces the card in My issues when it was opened from there
    let mut links = links_of(i);
    if editing {
        let (text, more) = files::take_links(&i.field("text"));
        links.extend(more.into_iter().filter(|l| !evidence::for_report(r.id).iter().any(|e| e.url == *l)));
        reports::update(r.id, &text, &i.field("platform"), &i.field("version"));
    }
    let ev = files::attach(it.id, &i.user, r.id, &links, &i.uploads()).await;
    let Some(r) = reports::get(r.id) else { return Err(Fail::new("the report was removed meanwhile")) };
    if ev.n > 0 { i.scan.replace(Some(Scan { report: r.id, text: r.text.clone(), kind: it.kind.clone() })); }
    issues::touch(it.id);
    sync_card(it.id).await;
    let added = if ev.n > 0 { format!(" and added {}", count_line(ev.n)) } else { String::new() };
    let label = if editing { format!("✏️ **Report edited**{added}:") } else { format!("📎 **Evidence added**{}:", if ev.n > 0 { format!(" ({})", ev.n) } else { String::new() }) };
    if editing || ev.n > 0 { talk_report(it.id, &label, &i.user, if editing { &r.text } else { "" }, r.platform.as_deref(), r.version.as_deref()).await; }
    let what = if editing { format!("Your report was updated{added}.") } else if ev.n > 0 { format!("Saved {} with your report – only you and the developers can see them.", count_line(ev.n)) } else { "Nothing new was added.".into() };
    i.edit(screen(format!("✅ {what}{}\nIf your new details change what the problem is, press **Recalculate match** and I'll check whether your report belongs with a different issue.", fail_note(&ev)), vec![],
        vec![row(vec![btn_in(BLUE, format!("rematch:{}", r.id), "Recalculate match", "🔄"), see(it.id)])])).await
}

// ---------- the player says where their report belongs ----------
async fn split_it(i: &Click) -> R {
    let (r, before) = own_report(i).await?;
    i.defer_update().await?;
    work_done(before.id).await; // a just-sent report may still be getting its developer thread
    let Some(new) = split_report(&r, &before) else { return i.edit(screen(format!("ℹ️ Yours is the only report on **#{0}**, so it is already its own issue – nothing to separate.", before.id), vec![], vec![row(vec![see(before.id)])])).await };
    sync_card(before.id).await;
    let (old, id) = (before.id, new.id);
    i.later(id, async move {
        sync_talk(old).await;
        sync_talk(id).await; // a new issue: it gets its own thread
        thread_say(id, &format!("↩️ This report was separated from #{old} because it's a different problem.")).await;
        alert(id, false).await;
    });
    refresh_panel(&i.guild);
    i.edit(screen(format!("✅ **Done – your report is now its own issue, #{id}.** It was taken out of #{old}, so the two are no longer linked. You'll get updates for #{id}."), vec![], vec![row(vec![see(id)])])).await
}
async fn same_as(i: &Click, key: &str) -> R {
    let (r, _) = own_report(i).await?;
    i.defer_update().await?;
    if key == "samepick" { return i.edit(same_pick(&r, &similar_issues(r.id, 25, true).await)).await; }
    let to = issues::get(if key == "sameok" { i.num(2) } else { i.pick().parse().unwrap_or(0) }).filter(|t| t.guild_id == i.guild);
    if let Some(t) = &to && key == "same" { return i.edit(same_preview(&r, t)).await; }
    work_done(r.issue_id).await;
    let Some(m) = to.and_then(|t| join_issue(r.id, t.id)) else {
        let mut p = same_pick(&r, &similar_issues(r.id, 25, true).await);
        p["content"] = json!("That issue is no longer available. Pick another one, or leave your report as it is.");
        return i.edit(p).await;
    };
    let (from, to) = (m.from.id, m.to.id);
    match m.how {
        Move::Same => return i.edit(screen(format!("👍 Your report is already part of **#{to}**."), vec![], vec![row(vec![see(to)])])).await,
        Move::Locked => return i.edit(screen(format!("The developers are already working on your report as **#{from}**, so it can't be moved. They can merge the two if it's the same problem."), vec![], vec![row(vec![see(from)])])).await,
        _ => {}
    }
    if m.from_gone { retire_message(&m.from, to).await; } else { sync_card(from).await; }
    sync_card(to).await;
    let (reopened, r2) = (m.reopened, r.clone());
    i.later(to, async move {
        thread_say(to, &format!("🔗 A player said their report (#{from}) is the same problem, so it was added here.{}", if reopened { " That reopened this issue." } else { "" })).await;
        sync_talk(to).await;
        talk_report(to, &format!("🔗 Report moved here from #{from} by the player:"), &r2.user_id, &r2.text, r2.platform.as_deref(), r2.version.as_deref()).await;
        if reopened { alert(to, true).await; }
    });
    refresh_panel(&i.guild);
    let mut b = vec![see(to)];
    if reports::stats(to).0 > 1 { b.push(btn(format!("splitask:{}", r.id), "Undo – make it separate", "↩️")); }
    let st = status(&m.to.status);
    i.edit(screen(format!("✅ **Thanks – your report is now part of #{to} – {}.**{}{}\nYou'll get a message when it changes.", trunc(&m.to.title, 80), if m.from_gone { format!(" #{from} was removed, so there is no duplicate.") } else { String::new() },
        if m.reopened { "\n⚠️ That issue had been marked fixed, so it has been reopened for the developers to look at again.".into() } else { format!("\nStatus: {} {}.", st.emoji, st.label) }), vec![], vec![row(b)])).await
}
async fn rematch_it(i: &Click) -> R {
    let (r, _) = own_report(i).await?;
    i.defer_update().await?;
    work_done(r.issue_id).await;
    let Some(m) = rematch(&r, settings::of(&i.guild).threshold) else { return Err(Fail::new("the issue was removed meanwhile")) };
    let (from, to, title) = (m.from.id, m.to.id, trunc(&m.to.title, 80));
    if m.how == Move::Same { return i.edit(screen(format!("🔄 I checked again, and your report still fits best with **#{to} – {title}**. Nothing needs to change."), vec![], vec![row(vec![see(to)])])).await; }
    if m.from_gone { retire_message(&m.from, to).await; } else { sync_card(from).await; }
    sync_card(to).await;
    let (moved, reopened) = (m.how == Move::Moved, m.reopened);
    i.later(to, async move {
        sync_talk(to).await;
        thread_say(to, &if moved { format!("🔁 A report was re-matched here from #{from} after its details changed.") } else { format!("✂️ A report was split out of #{from} after its details changed.") }).await;
        if !moved || reopened { alert(to, reopened).await; }
    });
    refresh_panel(&i.guild);
    i.edit(screen(format!("{}{}", if moved { format!("🔁 With your new details, your report fits **#{to} – {title}** better, so I moved it there.") } else { format!("✂️ Your new details no longer match **#{from}**, so your report is now its own issue, **#{to}**.") },
        if reopened { "\n⚠️ That issue had been marked fixed, so it was reopened for the developers." } else { "" }), vec![], vec![row(vec![see(to)])])).await
}
/// Withdrawing the only report deletes the issue, and with it what the developers did on it.
async fn can_withdraw(i: &Click, it: &Issue) -> R {
    if reports::stats(it.id).0 != 1 || !worked_on(it) { return Ok(()); }
    stop(i, format!("The developers are already working on **#{}** and yours is the only report, so it can't be withdrawn. If it no longer applies, ask a developer to close it.", it.id)).await
}
/// Returns true when it was the last report, so the issue went with it.
async fn drop_report(it: &Issue, r: &Report) -> bool {
    work_done(it.id).await;
    purge_evidence(r.id).await;
    reports::delete(r.id);
    if !reports::has_user(it.id, &r.user_id) { replies::remove_from(it.id, &r.user_id); }
    if reports::stats(it.id).0 == 0 {
        let it = issues::get(it.id).unwrap_or(it.clone());
        issues::delete(it.id);
        remove_message(&it).await;
        refresh_board(&it.guild_id);
        refresh_panel(&it.guild_id);
        return true;
    }
    cards::replace(it.id); // its card carried the text
    vectors::forget(&format!("i:{}", it.id));
    sync_card(it.id).await;
    false
}

// ---------- status, notes, merging ----------
fn news(status: &str, t: &str) -> Option<String> {
    Some(match status {
        "in_progress" => format!("🛠️ The developers have started working on **{t}**."),
        "fixed" => format!("✅ Good news – **{t}** is now fixed!"),
        "cannot_reproduce" => format!("❓ The developers couldn't make **{t}** happen on their side. More details can help: open **My issues** on the panel, then choose **Edit my report** or **Add screenshots / logs**."),
        "wont_fix" => format!("🚫 The developers have decided not to fix **{t}**."),
        _ => return None,
    })
}
fn news_of(it: &Issue) -> Option<String> {
    let n = news(&it.status, &format!("#{} – {}", it.id, trunc(&it.title, 120)))?;
    Some(format!("{n}{}{}", it.fixed_version.as_ref().filter(|_| it.status == "fixed").map(|v| format!("\nUpdate to version `{v}` (or newer) to get the fix.")).unwrap_or_default(), it.dev_note.as_ref().map(|n| format!("\n{}", quote(n))).unwrap_or_default()))
}
/// From a click the thread work waits for the answer; from Trello it starts right away.
fn then(i: Option<&Click>, id: i64, work: impl Future<Output = ()> + 'static) { match i { Some(i) => i.later(id, work), None => queue_work(id, work) } }
#[derive(Default)]
struct Extra { version: String, note: Option<String> }
async fn change_status(i: Option<&Click>, it: &Issue, to: &'static str, x: Extra) -> Issue {
    let user = i.map(|i| i.user.clone());
    let id = it.id;
    issues::set_status(id, to, user.as_deref(), Some(&x.version), true);
    if let Some(n) = &x.note { issues::set_note(id, Some(n.as_str()).filter(|n| !n.is_empty()), user.as_deref()); }
    let Some(new) = issues::get(id) else { return it.clone() };
    sync_card(id).await;
    if to == it.status { then(i, id, sync_talk(id)); return new; } // pressing something in an archived thread opened it: archive it again
    let st = status(to);
    let ver = new.fixed_version.as_ref().filter(|_| to == "fixed").map(|v| format!(" (fixed in `{v}`)")).unwrap_or_default();
    events::add(id, "status", user.as_deref(), Some(&format!("{} → {}{ver}{}", status(&it.status).label, st.label, if user.is_some() { "" } else { " (on Trello)" })));
    let who = user.as_ref().map_or("Someone on Trello".into(), |u| format!("<@{u}>"));
    then(i, id, async move {
        thread_say(id, &format!("{} {who} set the status to **{}**{ver}.", st.emoji, st.label)).await;
        sync_talk(id).await;
        if to == "fixed" { propose_article(id, user).await; }
    });
    if let Some(n) = news_of(&new) {
        let fixed = to == "fixed";
        let ask = if fixed { vec![row(vec![btn_in(GREEN, format!("dmok:{id}"), "Yes, it's fixed", "👍"), btn(format!("dmno:{id}"), "Still broken", "⚠️")])] } else { vec![] };
        notify_soon(new.clone(), format!("{n}{}", if fixed { "\n\n**Is it fixed for you?**" } else { "" }), None, ask);
    }
    refresh_panel(&new.guild_id);
    new
}
/// The key of a status as it is written in the code, if it exists.
fn status_key(k: &str) -> Option<&'static str> { STATUSES.iter().map(|s| s.key).find(|s| *s == k) }
/// Someone moved or ticked the card on Trello: the same as the status buttons.
pub async fn trello_status(it: &Issue, to: &'static str) -> Result<(), String> {
    #[cfg(feature = "testing")]
    if let Some(v) = crate::testing::hook(json!(["move", it.id, to])).await { return if v == true { Ok(()) } else { Err("refused".into()) }; }
    AssertUnwindSafe(change_status(None, it, to, Extra::default())).catch_unwind().await.map(|_| ()).map_err(|_| "a problem with the database".into())
}
pub async fn trello_title(it: &Issue, title: &str) {
    #[cfg(feature = "testing")]
    if let Some(_) = crate::testing::hook(json!(["rename", it.id, title])).await { return; }
    issues::set_title(it.id, title);
    let change = format!("title “{}” → “{}”", trunc(&it.title, 60), trunc(title, 60));
    events::add(it.id, "edited", None, Some(&format!("{change} (on Trello)")));
    sync_card(it.id).await;
    let id = it.id;
    queue_work(id, async move { talk_say(id, &format!("✏️ Someone on Trello changed the {change}.")).await; sync_talk(id).await; });
    refresh_panel(&it.guild_id);
}
/// A !reply comment. Returns the comment to answer with.
pub async fn trello_reply(it: &Issue, t: &str) -> String {
    #[cfg(feature = "testing")]
    if let Some(v) = crate::testing::hook(json!(["reply", it.id, t])).await { return v.as_str().unwrap_or_default().into(); }
    if it.dev_note.as_deref() == Some(t) { return "ℹ️ This is already the current reply, so nobody was messaged again.".into(); }
    issues::set_note(it.id, Some(t), None);
    let Some(new) = issues::get(it.id) else { return "⚠️ Not sent: this issue was just removed.".into() };
    sync_card(it.id).await;
    let (id, say) = (it.id, format!("💬 Someone on Trello replied to the players: {}", trunc(t, 900)));
    queue_work(id, async move { talk_say(id, &say).await; });
    refresh_panel(&it.guild_id);
    let n = notify(new.clone(), note_dm(&new, t), None, vec![note_buttons(&new, can_close(&new))]).await;
    format!("✅ {}. It is also shown on the issue in Discord.", if n > 0 { format!("Sent to {n} player{}", s(n as i64)) } else { "Saved, but nobody was messaged (their messages are off or closed)".into() })
}
async fn do_merge(from: &Issue, into: &Issue) {
    work_done(from.id).await;
    retire_message(from, into.id).await;
    let told = merge_issues(from.id, into.id);
    sync_card(into.id).await;
    refresh_panel(&into.guild_id);
    let Some(it) = issues::get(into.id) else { return };
    // The other issue already has an answer: these players haven't heard it yet.
    if let Some(n) = news_of(&it).filter(|_| !told.is_empty()) { notify_soon(it.clone(), format!("🔀 Your report was merged into #{}, which is already known.\n{n}", it.id), Some(told), vec![]); }
    let id = into.id;
    let say = format!("🔀 Issue #{} (“{}”) was merged into this one.", from.id, trunc(&from.title, 80));
    queue_work(id, async move { thread_say(id, &say).await; });
}
/// A fix with a note becomes a draft article, for a person to check.
async fn propose_article(id: i64, by: Option<String>) {
    let Some(it) = issues::get(id) else { return };
    let Some(note) = it.dev_note.as_deref().map(str::trim).filter(|n| !n.is_empty()) else { return };
    if articles::for_issue(id).is_some() { return; }
    let mut l = vec![it.title.clone()];
    l.extend(reports::for_issue(id).iter().take(3).map(|r| trunc(&squash(&r.text), 200)));
    l.extend(evidence::for_issue(id).iter().flat_map(|e| e.ocr_text.as_deref().unwrap_or("").lines()).filter(|l| re!("(?i)error|fail|exception|cannot|can't|unable|crash|denied|invalid").is_match(l)).take(3).map(|l| trunc(l, 150)));
    let body = format!("{note}{}", it.fixed_version.as_ref().map(|v| format!("\n\n_Fixed in version {v} – update to it if you haven't._")).unwrap_or_default());
    let n = articles::add(&it.guild_id, articles::New { title: &trunc(&it.title, 100), symptoms: &trunc(&l.join("\n"), 1000), body: &trunc(&body, 1500), created_by: by.as_deref(), draft: true, source: Some(id), ..Default::default() });
    let (Some(hub), Some(a)) = (settings::of(&it.guild_id).dev_channel_id, articles::get(n)) else { return };
    let (place, thread) = dev_place(id, &hub).await;
    let p = json!({ "content": format!("📝 **A knowledge article was proposed** from the fix for issue #{id}. Players won't see it until it's published."),
        "embeds": [{ "color": 0x3498db, "title": format!("📚 {}", trunc(&a.title, 240)), "fields": [field("Matches players who write", trunc(&a.symptoms, 1024), false), field("Answer players would see", trunc(&a.body, 1024), false)] }],
        "components": [row(vec![btn_in(GREEN, format!("art:dpub:{n}"), "Publish", "✅"), btn(format!("art:drev:{n}"), "Review / edit", "✏️"), btn(format!("art:ddis:{n}"), "Discard", "🗑️")])] });
    if let Err(e) = send(&place, p).await { eprintln!("Could not propose an article for issue {id}: {e}"); }
    if thread { sync_talk(id).await; } // writing in it opened it: archive it again
}

// ---------- the buttons under the bot's private messages ----------
fn note_dm(it: &Issue, t: &str) -> String { format!("💬 The developers left a note on **#{} – {}**:\n{}", it.id, trunc(&it.title, 120), quote(&trunc(t, 900))) }
fn can_close(it: &Issue) -> bool { is_open(&it.status) }
fn note_buttons(it: &Issue, solved: bool) -> Value {
    let mut b = vec![btn_in(BLUE, format!("dmre:{}", it.id), "Reply", "💬")];
    if solved { b.push(btn(format!("dmcl:{}", it.id), if reports::stats(it.id).1 > 1 { "It's solved for me" } else { "It's solved – close it" }, "✅")); }
    row(b)
}
async fn in_dm(i: &Click) -> R {
    let id = i.id();
    let key = id.split(':').next().unwrap_or_default();
    if !["dmok", "dmno", "dmre", "dmcl"].contains(&key) { return i.say("This only works inside a server, not in private messages.").await; }
    let outcome = |line: &str| json!({ "content": format!("{}\n\n{line}", trunc(i.content(), 1700)), "components": [] }); // the message stays, without its buttons
    let Some(it) = issues::get(i.num(1)).filter(|x| reports::has_user(x.id, &i.user) || watchers::has(x.id, &i.user)) else { return i.update(outcome("_This issue is no longer available._")).await };
    if key == "dmre" || key == "dmcl" { return answer_note(i, &it, key == "dmcl").await; }
    if it.status != "fixed" {
        return i.update(outcome(&if is_open(&it.status) { "👍 Thanks! This issue is already open again, so the developers know.".into() } else { format!("_The developers have since changed this to **{}**._", status(&it.status).label) })).await;
    }
    if key == "dmok" { events::add(it.id, "confirmed", Some(&i.user), None); return i.update(outcome("👍 **Thanks, glad it works!**")).await; }
    if i.is(Kind::Button) {
        let hold = it.fixed_version.as_ref().map_or("e.g. 0.13.14".into(), |v| trunc(&format!("The fix is in {v}"), 100));
        return i.form(modal(format!("dmno:{}", it.id), format!("Still broken · #{}", it.id), vec![ask("text", "What still goes wrong? (optional)", "The issue is opened again and the developers are told.", Box_ { long: true, max: 1000, ..Default::default() }),
            ask("version", "Your version number (optional)", "", Box_ { max: 60, placeholder: &hold, ..Default::default() })])).await;
    }
    i.defer_update().await?;
    let (text, version, id, user) = (i.field("text"), i.field("version"), it.id, i.user.clone());
    reports::add(id, &user, if text.is_empty() { "(still broken after the fix)" } else { &text }, "", &version, None);
    issues::set_status(id, "new", None, None, false);
    events::add(id, "reopened", Some(&user), Some(&format!("still broken{}", it.fixed_version.as_ref().map(|v| format!(" (was fixed in {v})")).unwrap_or_default())));
    sync_card(id).await;
    let was = it.fixed_version.clone();
    i.later(id, async move {
        thread_say(id, &format!("⚠️ Reopened: a player says it is still broken{}.", was_fixed(was.as_deref(), "they are", &version))).await;
        if !text.is_empty() { talk_report(id, "⚠️ **Still broken**:", &user, &text, None, Some(&version)).await; }
        sync_talk(id).await;
        alert(id, true).await;
    });
    refresh_panel(&it.guild_id);
    i.edit(outcome("⚠️ **Thanks – the issue is open again and the developers have been told.** You'll get a message when it changes.")).await
}
async fn answer_note(i: &Click, it: &Issue, closing: bool) -> R {
    // Someone who only follows it, or has it together with others, can't close it.
    let others = reports::for_issue(it.id).iter().any(|r| r.user_id != i.user) || !reports::has_user(it.id, &i.user);
    let said = |line: String, c: Vec<Value>| json!({ "content": trunc(&format!("{}\n\n{line}", trunc(i.content(), 1250)), 2000), "components": c });
    if closing && !can_close(it) { return i.update(said(format!("_This is already closed (**{}**)._", status(&it.status).label), vec![note_buttons(it, false)])).await; }
    if i.is(Kind::Button) {
        return i.form(if !closing { modal(format!("dmre:{}", it.id), format!("Reply to the developers · #{}", it.id), vec![ask("text", "Your reply", "Only the developers can read this.", Box_ { long: true, max: 500, min: 2, required: true, ..Default::default() })]) }
            else { modal(format!("dmcl:{}", it.id), format!("{} · #{}", if others { "Solved for me" } else { "Close this bug" }, it.id), vec![ask("text", "What solved it? (optional)", if others { "Other players still have this problem, so the bug stays open for them." } else { "Press Submit to close the bug." }, Box_ { long: true, max: 500, placeholder: "e.g. reinstalling, the latest update", ..Default::default() })]) }).await;
    }
    let text = i.field("text");
    if !closing {
        if mem(|m| m.replied.get(&i.user).is_some_and(|t| now() - t < 20_000)) { return i.say(format!("⏳ One moment – please wait a few seconds between replies. Yours was not sent:\n{}", quote(&text))).await; }
        mem(|m| m.replied.insert(i.user.clone(), now()));
    }
    i.defer_update().await?;
    let (close, id, user) = (closing && !others, it.id, i.user.clone());
    replies::add(id, &user, if close { "closed" } else if closing { "solved" } else { "reply" }, &text); // Trello gets it with the next check
    if close {
        issues::set_status(id, "fixed", None, None, false);
        events::add(id, "status", Some(&user), Some(&format!("{} → Fixed (closed by the player who reported it)", status(&it.status).label)));
        let following: Vec<String> = watchers::for_issue(id).into_iter().filter(|u| *u != user).collect();
        if !following.is_empty() { notify_soon(it.clone(), format!("✅ **#{id} – {}** was closed by the player who reported it: it is solved for them.", trunc(&it.title, 120)), Some(following), vec![]); }
    } else if closing { events::add(id, "solved", Some(&user), None); } else { issues::touch(id); }
    sync_card(id).await;
    let (label, body) = (if close { "✅ **Closed by the player, solved for them**:" } else if closing { "👍 **Solved for this player**:" } else { "💬 **Reply from a player**:" }, text.clone());
    i.later(id, async move { talk_report(id, label, &user, &body, None, None).await; sync_talk(id).await; });
    refresh_panel(&it.guild_id);
    let q = if text.is_empty() { String::new() } else { format!("\n{}", quote(&text)) };
    i.edit(if close { said(format!("✅ **Thanks – the bug is closed.** If it comes back, report it again.{q}"), vec![]) }
        else if closing { said(format!("👍 **Thanks, the developers know it's solved for you.** It stays open for the other players.{q}"), vec![note_buttons(it, false)]) }
        else { said(format!("↩️ **You replied:**{q}"), vec![note_buttons(it, can_close(it))]) }).await
}

// ---------- attachments, for the person who sent them and for developers ----------
async fn send_evidence(i: &Click, rows: Vec<Evidence>, heading: String) -> R {
    const LIMIT: u64 = 9 << 20; // what safely fits in one message
    if rows.is_empty() { return i.say("There are no attachments yet.").await; }
    i.defer_reply().await?;
    let (mut lines, mut batches, mut size, mut n, mut last) = (vec![heading], vec![Vec::<&Evidence>::new()], 0, 0, None);
    for r in &rows {
        if r.report_id != last { last = r.report_id; lines.push(format!("\n**Report #{}** – sent by {}", last.unwrap_or(0), if r.user_id == "0" { "a removed user".into() } else { format!("<@{}>", r.user_id) })); }
        let e = files::emoji(&r.kind);
        let Some(path) = &r.path else { lines.push(format!("• {e} {}", r.url)); continue };
        let name = trunc(&r.name, 80);
        match files::size_of(path) {
            None => lines.push(format!("• {e} {name} _(file is no longer available)_")),
            Some(b) if b > LIMIT => lines.push(format!("• {e} {name} _({:.1} MB – too big to show here)_", b as f64 / 1_048_576.0)),
            Some(_) if n >= 30 => lines.push(format!("• {e} {name} _(not shown – too many files at once; open one report at a time)_")),
            Some(b) => {
                if batches.last().unwrap().len() >= 10 || size + b > LIMIT { batches.push(vec![]); size = 0; }
                batches.last_mut().unwrap().push(r);
                size += b;
                n += 1;
                lines.push(format!("• {e} {name} _(attached)_"));
                if let Some(t) = r.ocr_text.as_ref().filter(|t| !t.is_empty()) { lines.push(format!("  🔎 _Text read from the image:_ {}", trunc(&squash(t), 220))); }
            }
        }
    }
    for (k, b) in batches.iter().enumerate() {
        let mut f = vec![]; // read only now, so never everything in memory at once
        for r in b { if let Some(data) = files::read(r.path.as_deref().unwrap_or_default()).await { f.push(File { name: r.name.clone(), data }); } }
        if k == 0 { i.edit_with(text_only(trunc(&lines.join("\n"), 1900)), f).await?; } else if !f.is_empty() { i.follow_up(json!({}), f).await?; }
    }
    Ok(())
}

// ---------- /setup ----------
pub fn commands() -> Value {
    let o = |kind: u8, name: &str, d: &str| json!({ "type": kind, "name": name, "description": d });
    let need = |mut v: Value| { v["required"] = json!(true); v };
    let mut ch = need(o(7, "issues_channel", "Channel for the control panel"));
    ch["channel_types"] = json!([0]);
    let mut days = o(4, "retention_days", "Delete closed issues after this many days of no activity (0 = keep them)");
    days["min_value"] = json!(0);
    days["max_value"] = json!(3650);
    json!([{ "name": "setup", "description": "Set up the issue tracker and post its control panel in this channel (admins)", "type": 1, "default_member_permissions": "32",
        "options": [ch, need(o(8, "dev_role", "Developer role – can manage issues and use the Developer menu")), o(8, "reporter_role", "Only this role can send reports (leave empty to keep the current setting)"),
            o(8, "article_role", "Can create, edit and delete knowledge articles without being a developer"), days, o(5, "auto_merge", "Automatically merge open issues that are almost identical (80%+ alike)")] }])
}
async fn setup(i: &Click) -> R {
    if !i.manages_server() { return i.say("🔒 Only members with the **Manage Server** permission can run `/setup`.").await; }
    let g = &i.guild;
    let opt = |n: &str| i.raw["data"]["options"].as_array().into_iter().flatten().find(|o| o["name"] == n).map(|o| o["value"].clone());
    let id = |n: &str| opt(n).and_then(|v| v.as_str().map(String::from));
    let (Some(ch), Some(role)) = (id("issues_channel"), id("dev_role")) else { return i.say("Please pick a channel and a developer role.").await };
    if role == *g || id("article_role").as_ref() == Some(g) { return i.say("⚠️ `@everyone` can't be the developer or article-editor role – that would give every member those tools. Please pick a real role.").await; }
    i.defer_reply().await?;
    let prev = settings::get(g);
    if let Err(e) = files::backup() { eprintln!("Backup before /setup failed: {e}"); }
    settings::set(g, &ch, &role);
    if let Some(r) = id("reporter_role") { settings::update(g, "reporter_role_id", r); }
    if let Some(r) = id("article_role") { settings::update(g, "article_role_id", r); }
    if let Some(n) = opt("retention_days").and_then(|v| v.as_i64()) { settings::update(g, "retention_days", n); }
    if let Some(b) = opt("auto_merge").and_then(|v| v.as_bool()) { settings::update(g, "auto_merge", i64::from(b)); }
    let msg = send(&ch, panel(g)).await?["id"].as_str().unwrap_or_default().to_string(); // the new panel first, then remove the old one
    if let Some((c, m)) = prev.and_then(|p| Some((p.panel_channel_id?, p.panel_message_id?))) { let _ = delete_msg(&c, &m).await; }
    settings::update(g, "panel_channel_id", &ch);
    settings::update(g, "panel_message_id", msg);
    let lacks = match channel(&ch, false).await { Ok(c) => missing(&c, FOR_PANEL), Err(_) => vec![] };
    let readded = articles::restore();
    seed(g);
    let (a, b, c) = db::summary(g);
    let mut l = vec![format!("✅ **All set!** The control panel is posted in <#{ch}>."), "• Nothing else is ever posted there: issues are opened from **Known issues**, and everything players open from the panel is private to them".into(),
        format!("• Developers: <@&{role}> (and anyone with Manage Server) – they can change an issue's status and use the Developer menu"),
        format!("• Who can send reports: {}", reporter_role(g).map_or("everyone".into(), |r| format!("<@&{r}>"))),
        format!("• Who can edit knowledge articles: developers{}", article_role(g).map_or(" (add a separate editor role with `/setup article_role:`)".into(), |r| format!(" and <@&{r}>")))];
    if a + c > 0 { l.push(format!("♻️ Existing data found and kept: **{a}** issue{}, **{b}** report{}, **{c}** knowledge article{}{}{}.", s(a), s(b), s(c), db::RESTORED_FROM.get().map(|f| format!(" (restored from backup `{f}`)")).unwrap_or_default(), if readded > 0 { format!(" – **{readded}** re-added from the saved articles file") } else { String::new() })); }
    if !lacks.is_empty() { l.push(format!("⚠️ **The bot is missing permissions in <#{ch}>:** {}. Please grant them in the channel's permission settings.", lacks.join(", "))); }
    l.push("\nNext: press **⚙️ Settings → 🛠️ Developer tools → Bot settings** and pick a developers-only channel as the **developer hub** – the live board, new-issue alerts, the weekly digest and one thread per open issue go there.".into());
    i.edit(text_only(l.join("\n"))).await
}
/// Starter articles for answers that change often: added once per server, so a deleted one never comes back.
fn seed(g: &str) {
    let Some(cfg) = settings::get(g) else { return };
    let mut done: Vec<String> = cfg.seeded_articles.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let have: Vec<String> = articles::list(g).iter().map(|a| a.title.to_lowercase()).collect();
    let before = done.len();
    for x in DATA["starters"].as_array().into_iter().flatten() {
        let t = |k: &str| x[k].as_str().unwrap_or_default();
        if done.iter().any(|d| d == t("id")) { continue; }
        if !have.contains(&t("title").to_lowercase()) { articles::add(g, articles::New { title: t("title"), symptoms: t("symptoms"), body: t("body"), ..Default::default() }); }
        done.push(t("id").into());
    }
    if done.len() > before { settings::update(g, "seeded_articles", json!(done).to_string()); }
}

// ---------- every button, menu, form and command ----------
async fn answer(i: &Click) -> R {
    if i.guild.is_empty() { return in_dm(i).await; }
    // A choice in a "More…" menu is the same as pressing the button it names.
    let mut id = i.id();
    if i.is(Kind::Select) && (id == "dev:tools" || id == "art:more" || id.starts_with("more:")) {
        let v = i.pick();
        let known = match id.as_str() { "dev:tools" => DEV_TOOLS.iter().any(|t| t.0 == v), "art:more" => ART_MORE.iter().any(|t| t.0 == v), _ => CARD_MORE.contains(&v.as_str()) };
        if !known { return i.defer_update().await; }
        id = match id.strip_prefix("more:") { Some(n) => format!("{v}:{n}"), None => v };
        i.id.replace(id.clone());
        i.kind.set(Kind::Button);
    }
    let (key, rest) = id.split_once(':').unwrap_or((&id, ""));
    let (g, kind) = (i.guild.as_str(), i.kind.get());
    use Kind::*;
    match (kind, key) {
        (Command, _) => setup(i).await,

        // ----- reporting -----
        (Button, "report") => open_report(i).await,
        (_, "install") => i.show(install_help()).await,
        (_, "rtype" | "rform" | "faq" | "faqp" | "faqno") => if rest.starts_with("install") { i.show(install_help()).await } else { open_report(i).await }, // on messages from before there was one form
        (Button, "faqok") => {
            count(i, rest.split_once(':').map_or("", |x| x.1), "helped");
            mem(|m| m.held.remove(&i.user));
            i.update(screen("Great, glad that helped! 🎉 No report was needed.", vec![], vec![])).await
        }
        (Form, "report") => report_form_sent(i).await,
        (Button, "fxok") => { mem(|m| m.held.remove(&i.user)); i.update(screen("Great, glad that is sorted! 🎉 No report was needed.", vec![], vec![])).await }
        (Button, "fxsend") => send_held(i).await,
        (Button, "keep") => {
            let (_, it) = own_report(i).await?;
            i.update(text_only(format!("👍 Great – your report stays with **#{} – {}**. You'll get a message when its status changes. (Changed your mind? Open **My issues** and choose **Make it a separate issue**.)", it.id, trunc(&it.title, 80)))).await
        }
        (Button, "splitask") => {
            let (r, it) = own_report(i).await?;
            let (n, others) = (it.id, (reports::stats(it.id).1 - 1).max(1));
            i.update(screen(format!("**Take your report out of #{n} – {} and make it its own issue?**\nOnly do this if your problem is really different from what the other {} reported.\n• Your report (with its attachments) becomes a new issue; #{n} stays for the others\n• The two count as different problems from then on – the developers won't be asked to merge them again\n• You stop getting progress messages for #{n} (you can still **Follow** it)", trunc(&it.title, 80), if others == 1 { "player".into() } else { format!("{others} players") }),
                vec![], vec![row(vec![btn_in(RED, format!("split:{}", r.id), "Yes, separate it", "↩️"), btn(format!("trk:{n}"), "No, keep it together", "👍")])])).await
        }
        (Button, "split") => split_it(i).await,
        (Select, "same") | (Button, "samepick" | "sameok") => same_as(i, key).await,

        // ----- reading the answers -----
        (Button, "kb") => i.show(kb_browse(i, 0)).await,
        (Button, "kbp") => i.update(kb_browse(i, i.num(1))).await,
        (Select, "kbv") => { let v = i.pick(); let h = readable(g).into_iter().find(|h| h.id == v); i.update(match h { Some(h) => kb_show(&h, i.num(1)), None => kb_browse(i, i.num(1)) }).await }

        // ----- known issues -----
        (Button, "browse") => i.show(browse(i, &View::new("open", "-", "-"))).await,
        (Select, "bfs" | "bfc" | "bfo") | (Button, "bfp") | (_, "bfq") => {
            let p: Vec<&str> = rest.split('|').collect();
            let at = |n: usize| p.get(n).copied().unwrap_or("-");
            let pick = i.pick();
            let (mut v, q) = match key { "bfs" => (View::new(&pick, at(0), at(1)), 2), "bfc" => (View::new(at(0), &pick, at(1)), 2), "bfo" => (View::new(at(0), at(1), &pick), 2), "bfp" => (View::new(at(0), at(1), at(2)), 4), _ => (View::new(at(0), at(1), at(2)), 3) };
            v.q = p.get(q).unwrap_or(&"").to_string();
            if key == "bfp" { v.p = at(3).parse().unwrap_or(0); }
            if key == "bfq" {
                if kind == Button { return i.form(search_form(&format!("{}|{}|{}", v.s, v.c, v.o), &v.q)).await; }
                v.q = squash(&re!("[|`*]").replace_all(&i.field("q"), " ")).trim().into();
                if !v.q.is_empty() && v.s == "open" { v.s = "-".into(); } // a search also finds what is already fixed
                return i.show(browse(i, &v)).await;
            }
            i.update(browse(i, &v)).await
        }
        (Button, "bfn") => i.defer_update().await,
        (Select, "bfv") => {
            let it = load(i, i.pick().parse().unwrap_or(0)).await?;
            i.update(issue_card(&it, Some(&if rest.is_empty() { "browse".into() } else { format!("bfp:{rest}") }), Some(&viewer(i)))).await
        }
        (Button, "alert") => { dev(i, "open this issue").await?; let it = load(i, i.num(2)).await?; i.reply(issue_card(&it, None, Some(&viewer(i)))).await }

        // ----- the board -----
        (Select, "bfb") => { dev(i, "use the board").await?; let it = load(i, i.pick().parse().unwrap_or(0)).await?; i.show(issue_card(&it, Some("dev:board"), Some(&viewer(i)))).await }
        (Select, "bfm") => { dev(i, "move cards").await?; let it = load(i, i.pick().parse().unwrap_or(0)).await?; i.show(move_menu(&it)).await }
        (Select, "bfd") => {
            dev(i, "move cards").await?;
            let it = load(i, i.num(1)).await?;
            let to = i.pick();
            if to == it.status || !is_status(&to) { return i.update(board(g, None)).await; }
            if to == "fixed" { return i.form(fixed_form(&it)).await; } // the form asks for the version, so it is the confirmation too
            i.update(confirm_move(&it, &to, news(&to, "").is_some())).await
        }
        (Button, "bmv") => {
            dev(i, "move cards").await?;
            let it = load(i, i.num(1)).await?;
            let Some(to) = status_key(id.rsplit(':').next().unwrap_or("")).filter(|t| *t != "fixed" && *t != it.status) else { return i.update(board(g, None)).await };
            i.defer_update().await?;
            change_status(Some(i), &it, to, Extra::default()).await;
            i.edit(board(g, None)).await
        }
        (Button, "bmvback") => { dev(i, "move cards").await?; let it = load(i, i.num(1)).await?; i.update(move_menu(&it)).await }
        (Select, "bsec") => { dev(i, "use the board").await?; i.show(section(g, status(&i.pick()).key, 0)).await }
        (Button, "bsp") => { dev(i, "use the board").await?; i.update(section(g, status(rest.split(':').next().unwrap_or("")).key, i.num(2))).await }
        (Button, "board") => {
            dev(i, "use the board").await?;
            if rest == "refresh" && !i.hidden() && settings::of(g).board_message_id.as_deref() == Some(i.message_id()) { return i.update(board(g, None)).await; } // the live board itself
            i.show(board(g, (rest == "mine").then_some(i.user.as_str()))).await
        }

        // ----- an issue's card: status, priority, owner, title -----
        (Select, "status") | (Button, "stbtn") => {
            dev(i, "change an issue's status").await?;
            let it = load(i, i.num(1)).await?;
            let Some(to) = status_key(&if kind == Select { i.pick() } else { id.rsplit(':').next().unwrap_or("").into() }) else { return i.say("That status no longer exists. Open the issue again to see the current choices.").await };
            if to == "fixed" && it.status != "fixed" { return i.form(fixed_form(&it)).await; }
            i.defer_update().await?;
            if kind == Button && to == it.status { return Ok(()); }
            let new = change_status(Some(i), &it, to, Extra::default()).await;
            i.edit(if kind == Button || it.talk_thread_id.as_deref() == Some(i.channel()) { talk_intro(&new) } else { card(i, &new) }).await // in the thread the first message stays the control
        }
        (Form, "fixed") => {
            dev(i, "change an issue's status").await?;
            let it = load(i, i.num(1)).await?;
            let from = i.from_message();
            if from { i.defer_update().await?; } else { i.defer_reply().await?; }
            let new = change_status(Some(i), &it, "fixed", Extra { version: i.field("version"), note: Some(i.field("text")) }).await;
            i.edit(if i.on_message().iter().any(|c| c.starts_with("bfd:")) { board(g, None) } else if !from { text_only(format!("Marked #{} fixed.", it.id)) } else if it.talk_thread_id.as_deref() == Some(i.channel()) { talk_intro(&new) } else { card(i, &new) }).await
        }
        (Select, "prio") => {
            dev(i, "change priority").await?;
            let it = load(i, i.num(1)).await?;
            let to = priority(&i.pick());
            i.defer_update().await?;
            if to.key != it.priority { issues::set_priority(it.id, to.key, &i.user); events::add(it.id, "priority", Some(&i.user), Some(&format!("{} → {}", priority(&it.priority).label, to.label))); }
            redraw(i, &it).await
        }
        (Button, "assign") => {
            dev(i, "take issues").await?;
            let it = load(i, i.num(1)).await?;
            i.defer_update().await?;
            remember_name(i);
            let mine = it.owner_id.as_ref() == Some(&i.user);
            issues::set_owner(it.id, if mine { None } else { Some(&i.user) });
            events::add(it.id, "owner", Some(&i.user), Some(if mine { "unassigned" } else { "took the issue" }));
            if !mine { let (n, t) = (it.id, format!("🙌 <@{}> took this issue{}.", i.user, it.owner_id.as_ref().map(|o| format!(" (from <@{o}>)")).unwrap_or_default())); i.later(n, async move { thread_say(n, &t).await }); }
            redraw(i, &it).await
        }
        (Button, "retitle") => { dev(i, "edit the title or category").await?; let it = load(i, i.num(1)).await?; i.form(title_form(&it)).await }
        (Form, "retitle") => {
            dev(i, "edit the title or category").await?;
            let it = load(i, i.num(1)).await?;
            let title = squash(&i.field("title")).trim().to_string();
            let cat = i.field_pick("category").filter(|c| it.kind != "install" && c != INSTALL_CATEGORY && (c == "Other" || categories().any(|x| x == c))).unwrap_or(it.category.clone());
            let mut l = vec![];
            if !title.is_empty() && title != it.title { issues::set_title(it.id, &title); l.push(format!("title “{}” → “{}”", trunc(&it.title, 60), trunc(&title, 60))); }
            if cat != it.category { issues::set_category(it.id, &cat); l.push(format!("category {} → {cat}", it.category)); }
            let from = i.from_message();
            if from { i.defer_update().await?; } else { i.defer_reply().await?; }
            if !l.is_empty() {
                events::add(it.id, "edited", Some(&i.user), Some(&l.join("; ")));
                sync_card(it.id).await;
                let (n, t) = (it.id, format!("✏️ <@{}> changed the {}.", i.user, l.join(" and the ")));
                i.later(n, async move { talk_say(n, &t).await; sync_talk(n).await; }); // the thread is named after the title
                refresh_panel(g);
            }
            let new = issues::get(it.id).unwrap_or(it);
            i.edit(if from { card(i, &new) } else if l.is_empty() { text_only(format!("Nothing changed on #{}.", new.id)) } else { text_only(format!("✏️ Updated #{}: {}.", new.id, l.join("; "))) }).await
        }
        (Button, "talk") => {
            dev(i, "open the developer thread").await?;
            let it = load(i, i.num(1)).await?;
            i.say(match &it.talk_thread_id { Some(t) => format!("🧵 Developer thread for #{}: <#{t}>\nPlayers are not in it. Notes you write on the issue, status changes and new player activity are posted there.", it.id), None => "This issue has no developer thread (they are made for New / Being fixed issues once a **Developer hub** is set in ⚙️ Bot settings).".into() }).await
        }
        (Button, "note") => { dev(i, "add notes").await?; let it = load(i, i.num(1)).await?; i.form(note_form(&it)).await }
        (Form, "note") => {
            dev(i, "add notes").await?;
            let it = load(i, i.num(1)).await?;
            i.defer_reply().await?;
            let t = i.field("text");
            let new = !t.is_empty() && it.dev_note.as_ref() != Some(&t);
            if new || t.is_empty() { issues::set_note(it.id, Some(t.as_str()).filter(|t| !t.is_empty()), Some(&i.user)); sync_card(it.id).await; }
            if new && let Some(x) = issues::get(it.id) { // a note is an answer: tell the players
                let (n, say) = (it.id, format!("💬 <@{}> left a note (players were messaged): {}", i.user, trunc(&t, 900)));
                notify_soon(x.clone(), note_dm(&x, &t), None, vec![note_buttons(&x, can_close(&x))]);
                refresh_panel(g);
                i.later(n, async move { talk_say(n, &say).await });
            }
            i.edit(text_only(if new { format!("✅ Note saved on #{} and sent to everyone who reported or follows it (except people who turned messages off).", it.id) } else if t.is_empty() { format!("Note removed from #{}. Nobody was messaged.", it.id) } else { format!("Note on #{} is unchanged, so nobody was messaged.", it.id) })).await
        }

        // ----- I have this too -----
        (Button, "plus") => {
            let it = load(i, i.num(1)).await?;
            may_report(i).await?;
            if reports::has_user(it.id, &i.user) { return i.say("You've already added your report to this issue. 👍 To add more, use **My issues** → **Edit my report** or **Add screenshots / logs**.").await; }
            no_pause(i).await?;
            i.form(me_too_form(&it)).await
        }
        (Form, "plus") => me_too_sent(i).await,

        // ----- merging, and removing a report: pick, then confirm -----
        (Button, "merge" | "mergeno") => {
            dev(i, "merge issues").await?;
            let it = load(i, i.num(1)).await?;
            let Some(m) = merge_menu(&it) else { return i.say("There are no other issues to merge this one into yet.").await };
            if key == "mergeno" { i.update(m).await } else { i.reply(m).await }
        }
        (Select, "mergeto") | (Button, "mergeok") => {
            dev(i, "merge issues").await?;
            let to = if kind == Select { i.pick().parse().unwrap_or(0) } else { i.num(2) };
            let (Some(a), Some(b)) = (issues::get(i.num(1)).filter(|x| x.guild_id == g && x.id != to), issues::get(to).filter(|x| x.guild_id == g)) else { return i.update(screen("One of those issues no longer exists – nothing was merged.", vec![], vec![])).await };
            if kind == Select { return i.update(confirm_merge(&a, &b)).await; }
            i.defer_update().await?;
            do_merge(&a, &b).await;
            i.edit(text_only(format!("🔀 Merged #{0} into #{1}. Its reports and followers moved over, and #{0} is gone from Known issues.", a.id, b.id))).await
        }
        (Button, "mergecancel") => i.update(screen("Nothing was merged.", vec![], vec![])).await,
        (Button, "rmrep" | "rmpick") => {
            dev(i, "remove reports").await?;
            let it = load(i, i.num(1)).await?;
            if key == "rmpick" { i.defer_update().await?; } else { i.defer_reply().await?; }
            let mut l = reports::for_issue(it.id);
            l.truncate(25);
            let names = join_all(l.iter().map(|r| username(&r.user_id))).await;
            let o = l.iter().zip(names).map(|(r, n)| opt(r.id.to_string(), trunc(&format!("{}: {}", n.unwrap_or(r.user_id.clone()), squash(&r.text)), 100), "", &format!("Report #{} · {}", r.id, iso(r.created_at)[..16].replace('T', " ")))).collect();
            i.edit(screen(format!("Which report on **#{} – {}** should be removed? (Newest first.) You'll be asked to confirm.", it.id, trunc(&it.title, 80)), vec![], vec![menu(format!("rmsel:{}", it.id), "Choose a report to remove…", o)])).await
        }
        (Select, "rmsel") | (Button, "rmok") => {
            dev(i, "remove reports").await?;
            let r = reports::get(if kind == Select { i.pick().parse().unwrap_or(0) } else { i.num(2) });
            let (Some(it), Some(r)) = (issues::get(i.num(1)).filter(|x| x.guild_id == g), r.filter(|r| r.issue_id == i.num(1))) else { return i.update(screen("That report no longer exists – nothing was removed.", vec![], vec![])).await };
            if kind == Select { return i.update(confirm_remove(&it, &r)).await; }
            i.defer_update().await?;
            i.edit(text_only(if drop_report(&it, &r).await { format!("🗑️ Removed the report. #{} had no reports left, so the issue was deleted too.", it.id) } else { format!("🗑️ Removed report #{} from #{}.", r.id, it.id) })).await
        }
        (Button, "rmcancel") => i.update(screen("Nothing was removed.", vec![], vec![])).await,

        // ----- data & privacy -----
        (Button, "legal") => match rest {
            "privacy" => i.show(privacy(g)).await,
            "terms" => i.show(terms(g)).await,
            "erase" => i.update(erase()).await,
            "eraseok" => {
                i.defer_update().await?;
                mem(|m| { m.held.remove(&i.user); m.skipped.remove(&i.user); });
                let (a, b) = erase_user(g, &i.user).await;
                refresh_panel(g);
                refresh_board(g);
                i.edit(text_only(format!("🗑️ Done. Removed {a} report{}{}, plus your follows and settings.\nMessages you wrote yourself in Discord channels are separate – ask a moderator to remove them.", s(a as i64), if b > 0 { format!(" and removed your details from {b} issue{} developers had already worked on", s(b as i64)) } else { String::new() }))).await
            }
            _ => i.defer_update().await,
        },
        (Button, "dm") => { prefs::set_dm_off(&i.user, !prefs::dm_off(&i.user)); i.update(my_settings(i)).await }
        (Button, "settings") => i.show(my_settings(i)).await,

        // ----- attachments -----
        (Button, "evview") => {
            let r = reports::get(i.num(1)).filter(|r| issues::get(r.issue_id).is_some_and(|x| x.guild_id == g));
            let Some(r) = r.filter(|r| r.user_id == i.user || is_dev(i)) else { return i.say("You can only open the attachments of your own reports.").await };
            send_evidence(i, evidence::for_report(r.id), format!("📎 **Attachments on your report #{}** – you sent them, so only you and the developers can see these.", r.id)).await
        }
        (Button, "evall") => {
            let it = load(i, i.num(1)).await?;
            let l = evidence::for_issue(it.id);
            if is_dev(i) { return send_evidence(i, l, format!("📎 **Attachments on #{}**", it.id)).await; }
            let any = !l.is_empty();
            let own: Vec<Evidence> = l.into_iter().filter(|e| e.user_id == i.user).collect();
            if own.is_empty() { return i.say(if any { "Attachments are private: only the person who sent them and the developers can open them. You can add your own with **Add screenshots / logs**." } else { "Nobody has attached anything to this issue yet." }).await; }
            send_evidence(i, own, format!("📎 **Your attachments on #{}**", it.id)).await
        }

        // ----- my issues -----
        (Button, "mine") => if rest == "back" { i.update(mine(i)).await } else { i.show(mine(i)).await },
        (Select, "mine_view") | (Button, "trk") => { let it = load(i, if kind == Select { i.pick().parse().unwrap_or(0) } else { i.num(1) }).await?; i.update(track(i, &it)).await }
        (Button, "follow") => {
            let it = load(i, i.num(1)).await?;
            if reports::has_user(it.id, &i.user) { return i.say("You sent a report for this issue, so you already get its updates. 🔔").await; }
            let was = watchers::has(it.id, &i.user);
            if was { watchers::remove(it.id, &i.user); } else { watchers::add(it.id, &i.user); }
            let t = if was { format!("🔕 You've stopped following **#{}**.", it.id) } else { format!("🔔 You're now following **#{}** – you'll get a message when its status changes. You can find everything you follow under **My issues**.", it.id) };
            if !i.hidden() { return i.say(t).await; } // the shared card of an older issue stays as it is
            let mut p = if i.on_message().contains(&"mine:back") { track(i, &it) } else { card(i, &it) };
            p["content"] = json!(t);
            i.update(p).await
        }
        (Button, "history") => {
            let it = load(i, i.num(1)).await?;
            i.reply(json!({ "embeds": [{ "color": 0x5865f2, "title": trunc(&format!("📜 History · #{} {}", it.id, it.title), 250), "description": timeline(it.id, is_dev(i), 15) }] })).await
        }
        (Button, "editmine" | "addev") => {
            may_report(i).await?;
            let it = load(i, i.num(1)).await?;
            match reports::latest_by(it.id, &i.user) {
                Some(r) => i.form(if key == "editmine" { edit_form(&r) } else { evidence_form(&r) }).await,
                None if key == "editmine" => i.say("You haven't added a report to this issue yet – press **I have this too** first.").await,
                None => { no_pause(i).await?; i.form(me_too_form(&it)).await } // following only: the same form adds their report and saves the files with it
            }
        }
        (Button, "edit" | "addevr") => { let (r, _) = own_report(i).await?; may_report(i).await?; i.form(if key == "edit" { edit_form(&r) } else { evidence_form(&r) }).await }
        (Form, "edit" | "addevr") => edited_sent(i, key == "edit").await,
        (Button, "rematch") => rematch_it(i).await,
        (Button, "wd") => {
            let (r, it) = own_report(i).await?;
            can_withdraw(i, &it).await?;
            i.update(screen(format!("Take back your report from **#{} – {}**?{}", it.id, trunc(&it.title, 80), if reports::stats(it.id).0 == 1 { " Yours is the only report, so the issue will be removed." } else { " The issue stays open for the other players who reported it." }), vec![],
                vec![row(vec![btn_in(RED, format!("wdok:{}", r.id), "Yes, withdraw it", "🗑️"), btn(format!("trk:{}", it.id), "No, keep it", "↩️")])])).await
        }
        (Button, "wdok") => {
            let (r, it) = own_report(i).await?;
            can_withdraw(i, &it).await?; // they may have started since the question was asked
            i.defer_update().await?;
            i.edit(screen(if drop_report(&it, &r).await { "🗑️ Your report was withdrawn. Because it was the only one, the issue was removed too." } else { "🗑️ Your report was withdrawn." }, vec![], vec![])).await
        }

        // ----- knowledge articles -----
        (Button, "lkart") | (Select, "lkartto") => link_article(i).await,
        (Button, "mkart") => {
            may_edit_articles(i).await?;
            let it = load(i, i.num(1)).await?;
            let l: Vec<String> = [it.title.clone()].into_iter().chain(reports::for_issue(it.id).iter().take(3).map(|r| trunc(&squash(&r.text), 200))).collect();
            i.form(article_form(None, &Draft { title: it.title.clone(), symptoms: trunc(&l.join("\n"), 1000), body: it.dev_note.clone().unwrap_or_default(), ..Default::default() })).await
        }
        (_, "art_pick" | "art") => article(i, key, rest).await,

        // ----- the developer menu -----
        (Button, "dev") if !is_dev(i) => {
            if !["menu", "articles"].contains(&rest) { return dev(i, "use these tools").await; }
            if !can_edit_articles(i) { return if rest == "articles" { may_edit_articles(i).await } else { i.say("🔒 This button is for developers only. To get help, use **Report a problem**; to follow your reports, use **My issues**.").await }; }
            i.show(if rest == "menu" { article_menu() } else { articles_screen(g, 0) }).await
        }
        (Button, "dev") => dev_menu_choice(i, rest).await,
        (Select | ChannelSelect, "set_thr" | "set_stale" | "set_cd" | "set_auto" | "set_devch") => {
            dev(i, "change settings").await?;
            let v = i.pick();
            if key == "set_devch" { return set_hub(i, &v).await; }
            let n = v.parse::<f64>().unwrap_or(0.0);
            match key { "set_thr" => settings::update(g, "threshold", n), "set_stale" => settings::update(g, "stale_days", n as i64), "set_cd" => settings::update(g, "cooldown_sec", n as i64), _ => settings::update(g, "auto_merge", i64::from(n != 0.0)) }
            i.update(settings_screen(g)).await
        }
        (Button, "dupm" | "dupk" | "dups") => {
            dev(i, "review duplicates").await?;
            i.defer_update().await?;
            let (a, b) = (i.num(1), i.num(2));
            match (key, issues::get(a).filter(|x| x.guild_id == g), issues::get(b).filter(|x| x.guild_id == g)) {
                // Keep the one with more players (the older one when equal).
                ("dupm", Some(x), Some(y)) if a != b => { let (keep, gone) = if reports::stats(a).1 >= reports::stats(b).1 { (x, y) } else { (y, x) }; do_merge(&gone, &keep).await; }
                ("dupk", ..) => screens::keep_separate(g, a, b),
                ("dups", ..) => { mem(|m| m.skipped.entry(i.user.clone()).or_default().insert((a, b))); }
                _ => {}
            }
            i.edit(dups(i).await).await
        }
        _ => { eprintln!("Unknown button: {kind:?} {id}"); if kind == Other { Ok(()) } else { i.say("This button is from an older version of the bot. Open the panel again to use the current one.").await } }
    }
}
async fn redraw(i: &Click, it: &Issue) -> R { sync_card(it.id).await; let it = issues::get(it.id).unwrap_or(it.clone()); i.edit(card(i, &it)).await }
async fn dups(i: &Click) -> Value { let skip = mem(|m| m.skipped.get(&i.user).cloned().unwrap_or_default()); duplicates(i, &skip).await }

async fn link_article(i: &Click) -> R {
    may_edit_articles(i).await?;
    let it = load(i, i.num(1)).await?;
    if i.is(Kind::Button) {
        let mut pool = articles::published(&i.guild);
        if pool.is_empty() { return i.say("There are no published knowledge articles yet. Use **More… → Make knowledge article** on an issue to write one.").await; }
        i.defer_reply().await?;
        let text = [it.title.clone()].into_iter().chain(reports::for_issue(it.id).into_iter().take(3).map(|r| r.text)).collect::<Vec<_>>().join("\n");
        let score: HashMap<String, f64> = fitting(&i.guild, &text, 100, false, false).await.into_iter().filter(|h| h.custom).map(|h| (h.id, h.score)).collect();
        let of = |a: &Article| score.get(&format!("a:{}", a.id)).copied().unwrap_or(0.0);
        pool.sort_by(|a, b| of(b).total_cmp(&of(a)));
        let mut o: Vec<Value> = pool.iter().take(24).map(|a| chosen(opt(a.id.to_string(), trunc(&a.title, 100), "", &trunc(&format!("{}{}", if of(a) > 0.0 { "⭐ Looks related · " } else { "" }, squash(&a.body)), 100)), Some(a.id) == it.article_id)).collect();
        if it.article_id.is_some() { o.push(opt("none", "Remove the linked article", "🚫", "")); }
        return i.edit(screen(format!("Link which knowledge article to **#{} – {}**? Players who reported it are sent the answer. ⭐ marks articles that look related.", it.id, trunc(&it.title, 80)), vec![], vec![menu(format!("lkartto:{}", it.id), "Choose an article…", o)])).await;
    }
    let v = i.pick();
    if v == "none" {
        i.defer_update().await?;
        issues::set_article(it.id, None);
        events::add(it.id, "article", Some(&i.user), Some("Linked article removed"));
        sync_card(it.id).await;
        return i.edit(text_only(format!("Removed the linked article from #{}.", it.id))).await;
    }
    let Some(a) = articles::get(v.parse().unwrap_or(0)).filter(|a| a.guild_id == i.guild) else { return i.update(screen("That article no longer exists.", vec![], vec![])).await };
    if Some(a.id) == it.article_id { return i.update(screen("That article is already linked.", vec![], vec![])).await; }
    i.defer_update().await?;
    issues::set_article(it.id, Some(a.id));
    events::add(it.id, "article", Some(&i.user), Some(&trunc(&a.title, 80)));
    sync_card(it.id).await;
    notify_soon(it.clone(), format!("📚 The developers linked a knowledge article to **#{} – {}**:\n**{}**\n{}{}", it.id, trunc(&it.title, 120), trunc(&a.title, 150), quote(&trunc(&a.body, 700)), a.link.as_ref().map(|l| format!("\n🔗 {l}")).unwrap_or_default()), None, vec![]);
    i.edit(text_only(format!("🔗 Linked **{}** to #{}.", trunc(&a.title, 100), it.id))).await
}
async fn article(i: &Click, key: &str, rest: &str) -> R {
    may_edit_articles(i).await?;
    let g = i.guild.as_str();
    let gone = || screen("That article no longer exists.", vec![], vec![]);
    let own = |id: i64| articles::get(id).filter(|a| a.guild_id == i.guild);
    let view = |a: &Article| article_view(a, may_delete(i, a));
    if key == "art_pick" {
        let v = i.pick();
        if v.starts_with("kb:") { return i.update(built_in(&v).map_or_else(|| screen("That answer no longer exists.", vec![], vec![]), |e| built_in_view(g, e))).await; }
        return i.update(own(v.parse().unwrap_or(0)).map_or_else(gone, |a| view(&a))).await;
    }
    let (action, arg) = rest.split_once(':').unwrap_or((rest, ""));
    let n: i64 = arg.parse().unwrap_or(0);
    if i.is(Kind::Form) {
        if action == "testm" {
            i.defer().await?;
            let l = fitting(g, &i.field("sample"), 3, false, true).await;
            let t = if l.is_empty() { "Nothing matches that text closely, so the player would just see the full list of known problems.".into() }
                else { format!("**A player who wrote that would see these first:**\n{}", l.iter().enumerate().map(|(n, h)| format!("{}. {} **{}** — {}% match", n + 1, if h.custom { "📚" } else { "💡" }, trunc(&h.title, 80), pct(h.score))).collect::<Vec<_>>().join("\n")) };
            return i.edit(screen(t, vec![], vec![row(vec![btn("art:back", "Back", "⬅️")])])).await;
        }
        let (title, symptoms, phrases, body, link) = (i.field("title"), i.field("symptoms"), i.field("phrases"), i.field("body"), files::links_in(&i.field("link"), 1).pop());
        let new = articles::New { title: &title, symptoms: &symptoms, phrases: &phrases, body: &body, link: link.as_deref(), created_by: Some(&i.user), ..Default::default() };
        let id = if arg == "new" { articles::add(g, new) } else { if own(n).is_none() { return i.say("That article no longer exists.").await; } articles::update(n, new); n };
        refresh_panel(g);
        return i.show(own(id).map_or_else(gone, |a| view(&a))).await;
    }
    match action {
        "page" => return i.update(articles_screen(g, n)).await,
        "back" => return i.update(articles_screen(g, 0)).await,
        "drafts" => return i.update(drafts_screen(g)).await,
        "all" => return i.update(all_knowledge(g, n)).await,
        "new" => return i.form(article_form(None, &Draft::default())).await,
        "stats" => return i.update(article_stats(g)).await,
        "test" => return i.form(modal("art:testm", "Test article matching", vec![input("sample", "A sample report", Box_ { long: true, max: 1000, required: true, placeholder: "Type what a player might write…", ..Default::default() })])).await,
        _ => {}
    }
    let Some(a) = own(n) else { return i.update(gone()).await };
    let title = trunc(&a.title, 100);
    if ["del", "delok", "ddis"].contains(&action) && !may_delete(i, &a) {
        return i.say(if action == "ddis" { "🔒 You can only discard drafts you created yourself. Ask a developer to remove this one." } else { "🔒 You can only delete knowledge articles you created yourself. Ask a developer to remove this one." }).await;
    }
    refresh_panel(g);
    match action {
        "dpub" => { articles::set_enabled(n, true); i.update(text_only(format!("✅ **{title}** was published by <@{}>. Players can see it now.", i.user))).await }
        "drev" => i.reply(view(&a)).await,
        "ddis" => { articles::delete(n); i.update(text_only(format!("🗑️ The proposed article **{title}** was discarded by <@{}>.", i.user))).await }
        "edit" => i.form(article_form(Some(n), &Draft { title: a.title, symptoms: a.symptoms, phrases: a.phrases.unwrap_or_default(), body: a.body, link: a.link.unwrap_or_default() })).await,
        "view" => i.update(view(&a)).await,
        "tog" => { articles::set_enabled(n, !a.enabled); i.update(own(n).map_or_else(gone, |a| view(&a))).await }
        "del" => i.update(screen(format!("Delete **{title}**? Players will no longer be shown it."), vec![], vec![row(vec![btn_in(RED, format!("art:delok:{n}"), "Delete", "🗑️"), btn(format!("art:view:{n}"), "Cancel", "↩️")])])).await,
        "delok" => { articles::delete(n); i.update(articles_screen(g, 0)).await }
        _ => i.defer_update().await,
    }
}
async fn dev_menu_choice(i: &Click, what: &str) -> R {
    let g = i.guild.as_str();
    let cfg = settings::of(g);
    let back = || btn("dev:menu", "Developer menu", "⬅️");
    match what {
        "menu" => i.show(dev_menu(g)).await,
        "settings" => i.show(settings_screen(g)).await,
        "dups" => { i.defer().await?; i.edit(dups(i).await).await }
        "articles" => i.show(articles_screen(g, 0)).await,
        "board" => i.show(board(g, None)).await,
        "threads" => {
            let Some(hub) = cfg.board_channel_id else { return i.show(screen("Pick a **Developer hub** channel first: ⚙️ Bot settings.", vec![], vec![row(vec![back()])])).await };
            let l = threads_missing(g);
            let none = l.iter().filter(|x| x.talk_thread_id.is_none()).count();
            i.show(screen(if l.is_empty() { "✅ Every open issue has a thread and history. If you deleted some threads, press **Check and recreate** and any missing ones are made again with their history.".into() } else {
                format!("🧵 **Process {} previous issue{} into threads?**\nFor each New / Being fixed issue: {}post its history (reports, developer note, activity) into it. Players are not added and nobody is notified. This can take a few minutes.", l.len(), s(l.len() as i64), if none > 0 { format!("create its thread in <#{hub}> ({none} missing), and ") } else { String::new() })
            }, vec![], vec![row(vec![btn_in(GREEN, "dev:threadsok", if l.is_empty() { "Check and recreate" } else { "Yes, process them" }, "🧵"), back()])])).await
        }
        "threadsok" => {
            i.defer().await?;
            let r = catch_up(g, true).await.unwrap_or_default();
            let many = |n: usize| s(n as i64);
            i.edit(screen(format!("🧵 Done: **{}** thread{} created, history posted for **{}** issue{}, **{}** thread message{} brought up to date, **{}** closed thread{} archived.{}", r.threads, many(r.threads), r.histories, many(r.histories), r.refreshed, many(r.refreshed), r.archived, many(r.archived),
                if r.failed > 0 { format!("\n⚠️ {} could not get a thread – check the bot has Create Public Threads, Send Messages in Threads and Manage Threads in <#{}>, the bot tries again by itself as soon as the permissions change (or press the button again).", r.failed, cfg.board_channel_id.unwrap_or_default()) } else { String::new() }), vec![], vec![row(vec![back()])])).await
        }
        "export" => { i.defer_reply().await?; i.edit_with(text("📤 Here are your exports. They contain Discord user IDs, so keep them private."), export(g).into()).await }
        "backup" => {
            i.defer_reply().await?;
            let f = files::backup().map_err(Fail::new)?;
            i.edit(text(format!("💾 Backup saved: `{f}`\nA backup of everything (issues, reports, knowledge articles, settings) is also made every hour, and the 168 newest (one week) are kept."))).await
        }
        "digest" => {
            i.defer_reply().await?;
            match cfg.dev_channel_id {
                Some(h) => { post_digest(g, &h).await?; i.edit(text(format!("📊 The digest was posted in <#{h}>."))).await }
                None => i.edit(screen("Here's the digest. 💡 Pick a **developer hub** in ⚙️ Bot settings and it will be posted there every week.", vec![digest(g)], vec![])).await,
            }
        }
        _ => i.defer_update().await,
    }
}
async fn set_hub(i: &Click, ch: &str) -> R {
    let g = i.guild.as_str();
    i.defer_update().await?;
    if ch.is_empty() { // the menu was cleared
        let c = settings::of(g);
        if let (Some(c), Some(m)) = (c.board_channel_id, c.board_message_id) { let _ = delete_msg(&c, &m).await; }
        for k in ["dev_channel_id", "board_channel_id", "board_message_id"] { settings::update(g, k, None::<String>); }
        i.follow_up(text("🧹 Developer hub removed: no more alerts, digests, live board or new threads. Existing threads stay where they are. You can pick a channel again at any time."), vec![]).await?;
    } else if let Err(e) = apply_hub(g, ch).await {
        i.follow_up(text(format!("⚠️ I couldn't post in <#{ch}>: {} **Nothing was changed** – the previous hub setting is kept. Give the bot View Channel, Send Messages, Embed Links, Create Public Threads, Send Messages in Threads and Manage Threads there, then choose it again.", error_message(&e))), vec![]).await?;
    }
    i.edit(settings_screen(g)).await
}

// ---------- by itself ----------
async fn post_digest(g: &str, ch: &str) -> R { send(ch, json!({ "embeds": [digest(g)] })).await?; settings::update(g, "last_digest", now()); Ok(()) }
/// When the hub's permissions change, threads that could not be made before may work now. Several changes in a row cause one try.
pub fn permissions_changed(g: &str, ch: Option<&str>) {
    let Some(hub) = settings::get(g).and_then(|c| c.board_channel_id) else { return };
    if ch.is_some_and(|c| !is_or_holds(c, &hub)) { return; }
    let turn = mem(|m| { let t = m.threads_due.entry(g.into()).or_default(); *t += 1; *t });
    let g = g.to_string();
    spawn_local(async move { sleep(env_num("CATCH_UP_DELAY_MS", 5000.0) as u64).await; if mem(|m| m.threads_due.get(&g) == Some(&turn)) { catch_up(&g, false).await; } });
}
/// A job that fails (or crashes) is logged, and the others still run.
async fn job(name: &str, work: impl Future<Output = ()>) { if AssertUnwindSafe(work).catch_unwind().await.is_err() { eprintln!("{name} failed."); } }
async fn hourly() {
    const WEEK: i64 = 7 * 86_400_000;
    for c in settings::all() {
        let g = c.guild_id.as_str();
        job("The weekly digest", async {
            let Some(h) = &c.dev_channel_id else { return };
            match c.last_digest { None | Some(0) => settings::update(g, "last_digest", now()), Some(t) if now() - t >= WEEK => if let Err(e) = post_digest(g, h).await { eprintln!("Digest failed: {e}"); }, _ => {} }
        }).await;
        job("The weekly reminder", async {
            let first = c.last_nudge.unwrap_or(0) == 0; // the first time only starts the clock
            if first || now() - c.last_nudge.unwrap_or(0) >= WEEK { settings::update(g, "last_nudge", now()); if !first { nudge_owners(g).await; } }
        }).await;
        job("Archiving", archive_fixed(g)).await;
        job("Catching up on threads", async { catch_up(g, false).await; }).await;
        if c.auto_merge != 0 { job("Automatic merging", auto_merge(g)).await; }
        if c.retention_days > 0 { job("Deleting old issues", purge_expired(g, c.retention_days)).await; }
    }
    match std::panic::catch_unwind(files::maybe_backup) { Ok(Some(Ok(f))) => println!("Backup written: {f}"), Ok(Some(Err(e))) => eprintln!("Backup failed: {e}"), Ok(None) => {} Err(_) => eprintln!("Backup failed.") }
    let t = now();
    mem(|m| { m.held.retain(|_, h| h.1 >= t); m.replied.retain(|_, x| t - *x < 60_000); m.counted.retain(|_, x| *x >= t); });
}
fn every(ms: u64, first: u64, mut work: impl AsyncFnMut() + 'static) { spawn_local(async move { sleep(first).await; loop { work().await; sleep(ms).await; } }); }

/// Once, after logging in.
pub async fn start(name: String) {
    let g = env("GUILD_ID");
    let path = match &g { Some(g) => format!("/applications/{}/guilds/{g}/commands", app()), None => format!("/applications/{}/commands", app()) };
    match call(Method::PUT, &path, Some(commands())).await {
        Ok(_) => println!("Logged in as {name}; commands registered {}.", g.map_or("globally".into(), |g| format!("to server {g}"))),
        Err(e) => eprintln!("Logged in as {name}, but registering /setup failed: {e}. The bot keeps running; fix GUILD_ID / permissions and restart it."),
    }
    articles::restore();
    for c in settings::all() { seed(&c.guild_id); draw_panel(&c.guild_id).await; }
    if let Some(h) = env("HUB_CHANNEL_ID") {
        match channel(&h, true).await {
            Ok(c) => { let g = c["guild_id"].as_str().unwrap_or_default(); if settings::get(g).is_some_and(|c| c.board_channel_id.as_ref() != Some(&h)) { match apply_hub(g, &h).await { Ok(n) => println!("Developer hub set: {n} thread(s) created."), Err(e) => eprintln!("HUB_CHANNEL_ID could not be used: {e}") } } }
            Err(e) => eprintln!("HUB_CHANNEL_ID could not be used: {e}"),
        }
    }
    for c in settings::all() {
        let g = c.guild_id.clone();
        // The hub was lost although a developer channel is set (older versions did that): take it up again.
        if let (Some(d), None) = (&c.dev_channel_id, &c.board_channel_id) { match apply_hub(&g, d).await { Ok(n) => println!("Developer hub restored in {g}: {n} thread(s) created."), Err(e) => eprintln!("Could not restore the developer hub in {g}: {e}") } }
        refresh_board(&g);
        let had_seen: Vec<i64> = db::WAS_SEEN.get().into_iter().flatten().copied().collect();
        spawn_local(async move { catch_up(&g, true).await; for id in had_seen { sync_talk(id).await; } });
    }
    // Load the model and let it read everything once, so the first player doesn't wait for that.
    spawn_local(async {
        if !embed::warm().await { return; }
        for c in settings::all() { let l = articles::published(&c.guild_id); embed::answers("warm up", &l, &articles::learned(&c.guild_id)).await; warm_issues(&c.guild_id).await; }
    });
    every(3_600_000, 30_000, hourly);
    every(60_000, 60_000, async || for c in settings::all() { refresh_panel(&c.guild_id); }); // only edits when something changed
    if trello::enabled() { println!("Trello sync is on."); let gap = env_num("TRELLO_EVERY_MS", 60_000.0) as u64; every(gap, env_num("TRELLO_FIRST_MS", 10_000.0) as u64, async || job("Trello sync", trello::check()).await); }
}
