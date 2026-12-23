//! Issue cards, the developer board and the weekly digest.
use crate::db::{self, Filter, Issue, articles, evidence, events, issues, kb_stats, prefs, replies, reports, settings, watchers};
use crate::discord::*;
use crate::kb::built_in;
use crate::service::{lines_or, related};
use crate::util::*;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct Look { pub key: &'static str, pub label: &'static str, pub emoji: &'static str, pub color: u32 }
const fn look(key: &'static str, label: &'static str, emoji: &'static str, color: u32) -> Look { Look { key, label, emoji, color } }
pub const STATUSES: [Look; 5] = [look("new", "New", "🆕", 0x95a5a6), look("in_progress", "Being fixed", "🛠️", 0xf39c12), look("fixed", "Fixed", "✅", 0x2ecc71), look("cannot_reproduce", "Can't reproduce", "❓", 0x9b59b6), look("wont_fix", "Won't fix", "🚫", 0xe74c3c)];
pub const PRIORITIES: [Look; 4] = [look("critical", "Critical", "🔴", 0), look("high", "High", "🟠", 0), look("normal", "Normal", "🟡", 0), look("low", "Low", "🟢", 0)];
pub fn status(k: &str) -> &'static Look { STATUSES.iter().find(|s| s.key == k).unwrap_or(&STATUSES[0]) }
pub fn is_status(k: &str) -> bool { STATUSES.iter().any(|s| s.key == k) }
pub fn priority(k: &str) -> &'static Look { PRIORITIES.iter().find(|s| s.key == k).unwrap_or(&PRIORITIES[2]) }
pub fn is_open(s: &str) -> bool { s == "new" || s == "in_progress" }
const DAY: i64 = 86_400_000;

/// Their name when known (a raw mention shows as a number to anyone who hasn't met them), else a mention.
pub fn person(id: &str, guild: &str) -> String {
    let n: String = prefs::name(id, guild).unwrap_or_default().chars().filter(|c| !"*_~`>|<@#:[]()".contains(*c)).collect();
    if n.trim().is_empty() { format!("<@{id}>") } else { format!("**{}**", trunc(n.trim(), 32)) }
}
pub fn status_line(it: &Issue) -> String {
    let st = status(&it.status);
    format!("{} {}{}", st.emoji, st.label, if it.status == "fixed" { it.fixed_version.as_ref().map(|v| format!(" in `{v}`")).unwrap_or_default() } else { String::new() })
}
/// What the person looking may do. None: the shared card of an older issue, where the click is checked instead.
#[derive(Clone)]
pub struct Viewer { pub dev: bool, pub report: bool, pub article: bool, pub user: String }

pub fn issue_card(it: &Issue, back: Option<&str>, viewer: Option<&Viewer>) -> Value {
    let (st, pr) = (status(&it.status), priority(&it.priority));
    let (total, users) = reports::stats(it.id);
    let list = reports::for_issue(it.id);
    let area = reports::area(it.id).map(|a| format!("{a} · ")).unwrap_or_default();
    let who = |u: &str| if u == "0" { "_removed user_".to_string() } else { person(u, &it.guild_id) };
    let first = reports::earliest(it.id).map_or("_unknown_".into(), |r| who(&r.user_id));
    let others = (users - 1).max(0);
    let mut fields = vec![
        field("Status", status_line(it), true), field("Priority", format!("{} {}", pr.emoji, pr.label), true),
        field("Type", if it.kind == "install" { "🔧 Install issue" } else { "🐞 Bug" }, true), field("Category", format!("{area}{}", it.category), true),
        field("Reported by", if others > 0 { format!("{first} + {others} other{}", s(others)) } else { first }, true),
        field("Who's on it", it.owner_id.as_ref().map_or("_Nobody yet_".into(), |o| person(o, &it.guild_id)), true),
        field("Players affected", format!("{users} ({total} report{})", s(total)), true),
    ];
    let versions = reports::versions(it.id);
    if !versions.is_empty() { fields.push(field("Game versions", trunc(&versions.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", "), 300), true)); }
    for (n, r) in list.iter().take(3).enumerate() {
        let meta = [&r.platform, &r.version].into_iter().flatten().map(|x| trunc(x, 30)).collect::<Vec<_>>().join(" · ");
        let who = format!("{}{}{}", who(&r.user_id), if meta.is_empty() { String::new() } else { format!(" _({meta})_") }, if r.edited_at.is_some() { " ✏️" } else { "" });
        fields.push(field(if n == 0 { "Latest reports" } else { "\u{200b}" }, format!("• {who}:\n{}", trunc(r.text.trim(), 1024 - len16(&who) - 4)), false));
    }
    // Attachments are private: the card only says how many there are.
    let ev = evidence::for_issue(it.id);
    if !ev.is_empty() { fields.push(field("📎 Screenshots, logs & links", format!("{} attached – only the person who sent them and the developers can open them.", ev.len()), false)); }
    let rel: Vec<String> = related(it, 3, 0.12).into_iter().filter_map(|r| issues::get(r.0)).map(|r| format!("• **#{}** {} ({})", r.id, trunc(&r.title, 60), status(&r.status).label)).collect();
    if !rel.is_empty() { fields.push(field("🔗 Possibly related", trunc(&rel.join("\n"), 600), false)); }
    if let Some(a) = it.article_id.and_then(articles::get).filter(|a| !a.draft && a.enabled) {
        fields.push(field("📚 Knowledge article", trunc(&format!("**{}**\n{}{}", trunc(&a.title, 100), trunc(&a.body, 500), a.link.map(|l| format!("\n🔗 {l}")).unwrap_or_default()), 1024), false));
    }
    if let Some(n) = it.note() { fields.push(field("💬 Note from the developers", trunc(n, 1024), false)); }
    else if viewer.is_some_and(|v| v.dev) && let Some(n) = &it.dev_note { fields.push(field("💬 Old note, from before this was reopened (players don't see it any more)", trunc(n, 1024), false)); }
    if viewer.is_some_and(|v| v.dev) && let Some(a) = replies::latest(it.id).filter(|a| !a.text.is_empty()) { // written to the developers, so other players don't see it
        fields.push(field("↩️ Latest answer from a player", trunc(&format!("{}: {}", person(&a.user_id, &it.guild_id), a.text), 1024), false));
    }
    let mut embed = json!({ "title": trunc(&format!("{} #{} · {}", pr.emoji, it.id, it.title), 256), "color": st.color, "fields": fields, "timestamp": iso(it.updated_at) });
    if it.handled_by.is_some() { embed["footer"] = json!({ "text": "Last updated by a developer" }); }

    // Few buttons, by role; everything used less often is one choice away in the "More…" menu.
    let id = it.id;
    let b = |k: &str, label: &str, emoji: &str| btn(format!("{k}:{id}"), label, emoji);
    let shared = viewer.is_none();
    let (dev, report, article) = viewer.map_or((true, true, true), |v| (v.dev, v.report, v.article));
    let reported = viewer.is_some_and(|v| reports::has_user(id, &v.user));
    let following = viewer.is_some_and(|v| watchers::has(id, &v.user));
    let player = viewer.is_none_or(|v| !v.dev);
    let own_files = viewer.is_none_or(|v| v.dev || ev.iter().any(|e| e.user_id == v.user));
    let back = back.map(|x| btn(x, "Back", "⬅️"));
    let more: Vec<Value> = [
        dev.then(|| opt("merge", "Merge into another issue…", "🔀", "Same problem as another issue")),
        dev.then(|| opt("rmrep", "Remove a report", "🗑️", "Take one player's report off this issue")),
        dev.then(|| opt("retitle", "Edit title / category", "✏️", "")),
        (dev || article).then(|| opt("mkart", "Make knowledge article", "📚", "Write a quick fix from this issue")),
        (dev || article).then(|| opt("lkart", "Link knowledge article", "🔗", "Show an existing article to its reporters")),
        (!player).then(|| opt("history", "History", "📜", "Everything that happened on this issue")),
        (!player && report && !reported).then(|| opt("plus", "I have this too", "🙋", "Add your own report to it")),
        (!player && !reported).then(|| opt("follow", if following { "Unfollow" } else { "Follow" }, if following { "🔕" } else { "🔔" }, "Messages when its status changes")),
        (shared || (!player && report && reported)).then(|| opt("editmine", "Edit my report", "✏️", "")),
        (shared || (!player && report && (reported || following))).then(|| opt("addev", "Add screenshots / logs", "📎", "")),
    ].into_iter().flatten().collect();
    let mut rows = vec![];
    if dev {
        rows.push(menu(format!("status:{id}"), "Change status (developers only)", STATUSES.iter().map(|x| chosen(opt(x.key, x.label, x.emoji, ""), x.key == it.status)).collect()));
        rows.push(menu(format!("prio:{id}"), "Change priority (developers only)", PRIORITIES.iter().map(|x| chosen(opt(x.key, x.label, x.emoji, ""), x.key == it.priority)).collect()));
    }
    if player {
        rows.push(row([
            (report && !reported).then(|| b("plus", "I have this too", "🙋")),
            (!reported).then(|| if following { b("follow", "Unfollow", "🔕") } else { b("follow", "Follow", "🔔") }),
            Some(b("history", "History", "📜")),
            (!dev && own_files).then(|| b("evall", "View attachments", "📎")),
            back.clone().filter(|_| !dev),
        ].into_iter().flatten().collect()));
    }
    if dev {
        rows.push(row([
            Some(b("assign", "Assign to me", "🙌")), Some(b("note", "Send Response to Requester", "💬")), own_files.then(|| b("evall", "View attachments", "📎")),
            it.talk_thread_id.as_ref().map(|_| b("talk", "Developer thread", "🧵")), back,
        ].into_iter().flatten().collect()));
    }
    if !more.is_empty() { rows.push(menu(format!("more:{id}"), "More…", more)); }
    json!({ "embeds": [embed], "components": rows })
}

// ---------- the board ----------
const ACTIVE: [&str; 2] = ["new", "in_progress"];
const DONE: [&str; 3] = ["fixed", "cannot_reproduce", "wont_fix"];
fn board_line(it: &Issue, stale: i64) -> String {
    format!("{}{} **#{}** {} ·{}👥{}{}", priority(&it.priority).emoji, if it.kind == "install" { "🔧" } else { "🐞" }, it.id, trunc(&squash(&it.title), 70), it.reporters,
        if is_open(&it.status) && it.updated_at < stale { " ⏳" } else { "" }, it.owner_id.as_ref().map(|o| format!(" 🙌{}", person(o, &it.guild_id))).unwrap_or_default())
}
/// Fixed issues drop off after 14 days.
fn on_board(it: &Issue) -> bool { it.status != "fixed" || it.fixed_at.unwrap_or(0) >= now() - 14 * DAY }
fn board_option(it: &Issue) -> Value {
    opt(it.id.to_string(), trunc(&format!("#{} {}", it.id, it.title), 100), status(&it.status).emoji, &trunc(&format!("{} · {} · {} players{}", priority(&it.priority).label, it.category, it.reporters, if it.owner_id.is_some() { " · assigned" } else { "" }), 100))
}
pub fn board(guild: &str, owner: Option<&str>) -> Value {
    let cfg = settings::of(guild);
    let stale = now() - cfg.stale_days * DAY;
    let list = issues::filtered(guild, Filter { owner, ..Default::default() });
    let column = |key: &str, last: bool| {
        let st = status(key);
        let items: Vec<&Issue> = list.iter().filter(|i| i.status == key && on_board(i)).collect();
        let mut shown: Vec<String> = items.iter().take(6).map(|i| board_line(i, stale)).collect();
        if items.len() > 6 { shown.push(format!("_…and {} more_", items.len() - 6)); }
        field(format!("{} {} ({})", st.emoji, st.label, items.len()), lines_or(shown, "_empty_") + &if last { String::new() } else { format!("\n{}", "─".repeat(30)) }, false)
    };
    let active = json!({ "color": 0x3498db, "title": if owner.is_some() { "🙌 Your cards" } else { "📌 Developer board" },
        "description": format!("Updated <t:{}:R> · most important first · ⏳ = quiet for {}+ days · 🙌 = who's on it", now() / 1000, cfg.stale_days),
        "fields": ACTIVE.iter().enumerate().map(|(n, s)| column(s, n == 1)).collect::<Vec<_>>() });
    let done = json!({ "color": 0x2ecc71, "title": "✔️ Finished (fixed issues stay here for 14 days)", "fields": DONE.iter().enumerate().map(|(n, s)| column(s, n == 2)).collect::<Vec<_>>() });
    let open: Vec<Value> = list.iter().filter(|i| is_open(&i.status)).take(25).map(board_option).collect();
    let mut rows = vec![];
    if !open.is_empty() { rows.push(menu("bfb", "Open a card…", open)); }
    rows.push(menu("bsec", "See everything in a section…", ACTIVE.iter().chain(&DONE).map(|k| opt(*k, status(k).label, status(k).emoji, &format!("{} cards", list.iter().filter(|i| i.status == *k && on_board(i)).count()))).collect()));
    rows.push(row(if owner.is_some() { vec![btn("board:mine", "Refresh", "🔄"), btn("board:refresh", "Show everyone's", "📌"), btn("dev:menu", "Developer menu", "⬅️")] }
        else { vec![btn("board:refresh", "Refresh", "🔄"), btn("board:mine", "Only mine", "🙌"), btn("dev:menu", "Developer menu", "⬅️")] }));
    screen("", vec![active, done], rows)
}
/// (which page to show, how many there are)
pub fn page_of(page: i64, items: usize, per: usize) -> (usize, usize) { let pages = items.div_ceil(per).max(1); (page.clamp(0, pages as i64 - 1) as usize, pages) }
pub fn section(guild: &str, key: &str, page: i64) -> Value {
    let stale = now() - settings::of(guild).stale_days * DAY;
    let st = status(key);
    let items: Vec<Issue> = issues::list(guild).into_iter().filter(|i| i.status == key && on_board(i)).collect();
    let (page, pages) = page_of(page, items.len(), 10);
    let shown: Vec<&Issue> = items.iter().skip(page * 10).take(10).collect();
    let mut rows = vec![];
    if !shown.is_empty() { rows.push(menu("bfb", "Open a card…", shown.iter().map(|i| board_option(i)).collect())); }
    rows.push(row(vec![off_if(btn(format!("bsp:{key}:{}", page as i64 - 1), "Previous", "◀️"), page == 0), off_if(btn(format!("bsp:{key}:{}", page + 1), "Next", "▶️"), page + 1 >= pages), btn("dev:board", "Back to board", "⬅️")]));
    let desc = shown.iter().map(|i| board_line(i, stale)).collect::<Vec<_>>().join("\n\n");
    screen("", vec![json!({ "color": 0x3498db, "title": format!("{} {} ({})", st.emoji, st.label, items.len()), "description": if desc.is_empty() { "_empty_".into() } else { desc },
        "footer": { "text": if pages > 1 { format!("Page {} of {pages} · most important first", page + 1) } else { "most important first".into() } } })], rows)
}
pub fn move_menu(it: &Issue) -> Value {
    screen(format!("**Move #{} – {}**\nNow in **{}**. Choose the section to move it to:", it.id, trunc(&squash(&it.title), 80), status(&it.status).label), vec![], vec![
        menu(format!("bfd:{}", it.id), "Move to…", STATUSES.iter().map(|x| chosen(opt(x.key, x.label, x.emoji, ""), x.key == it.status)).collect()), row(vec![btn("dev:board", "Back to board", "⬅️")])])
}
/// Say exactly what will happen and ask for a yes: a stray click can message real players.
pub fn confirm_move(it: &Issue, to: &str, tells: bool) -> Value {
    let (a, b) = (status(&it.status), status(to));
    screen(format!("**Move #{} – {}?**\n{} **{}**  ➜  {} **{}**{}", it.id, trunc(&squash(&it.title), 80), a.emoji, a.label, b.emoji, b.label, if tells { "\n📨 Everyone who reported or follows this issue will get a message about it." } else { "" }), vec![],
        vec![row(vec![btn_in(GREEN, format!("bmv:{}:{to}", it.id), "Yes, move it", "✅"), btn(format!("bmvback:{}", it.id), "Pick another section", "↩️"), btn("dev:board", "Cancel", "✖️")])])
}

// ---------- are the answers helping? ----------
pub fn answer_title(key: &str) -> String {
    match key.strip_prefix("a:") { Some(n) => n.parse().ok().and_then(articles::get).map(|a| a.title), None => built_in(key).map(|e| e.title.to_string()) }.unwrap_or("(deleted)".into())
}
pub fn is_weak(s: &db::Stat) -> bool { let bad = s.denied + s.filed; s.shown >= 5 && bad >= 3 && bad > s.helped }
/// Shown a lot, but mostly "not my problem" or "send a report" – worst first.
pub fn weak_answers(guild: &str) -> Vec<(db::Stat, String)> {
    let mut l: Vec<_> = kb_stats::for_guild(guild).into_iter().filter(is_weak).map(|s| { let t = answer_title(&s.article_id); (s, t) }).filter(|x| x.1 != "(deleted)").collect();
    let part = |s: &db::Stat| (s.denied + s.filed) as f64 / s.shown as f64;
    l.sort_by(|a, b| part(&b.0).total_cmp(&part(&a.0)));
    l
}

// ---------- the weekly digest ----------
pub fn digest(guild: &str) -> Value {
    let stale_days = settings::of(guild).stale_days;
    let (all, t) = (issues::list(guild), now());
    let line = |i: &Issue| format!("{} **#{}** {} · {} 👥{}", priority(&i.priority).emoji, i.id, trunc(&i.title, 55), i.reporters, i.owner_id.as_ref().map(|o| format!(" · {}", person(o, guild))).unwrap_or_default());
    let part = |name: String, l: Vec<&Issue>, max: usize, f: &dyn Fn(&Issue) -> String| {
        let mut shown = l.iter().take(max).map(|i| f(i)).collect::<Vec<_>>().join("\n");
        if l.len() > max { shown += &format!("\n…and {} more", l.len() - max); }
        field(name, if l.is_empty() { "_None_".into() } else { trunc(&shown, 1024) }, false)
    };
    let open: Vec<&Issue> = all.iter().filter(|i| is_open(&i.status)).collect();
    let fresh: Vec<&Issue> = all.iter().filter(|i| i.created_at >= t - 7 * DAY).collect();
    let fixed: Vec<&Issue> = all.iter().filter(|i| i.status == "fixed" && i.fixed_at.unwrap_or(0) >= t - 7 * DAY).collect();
    let mut top = open.clone();
    top.sort_by_key(|i| -i.reporters);
    top.truncate(5);
    let mut quiet: Vec<&Issue> = open.iter().copied().filter(|i| i.updated_at < t - stale_days * DAY).collect();
    quiet.sort_by_key(|i| i.updated_at);
    let urgent = open.iter().copied().filter(|i| i.owner_id.is_none() && ["critical", "high"].contains(&i.priority.as_str())).collect();
    let description = format!("**{}** open · **{}** new this week · **{}** fixed this week", open.len(), fresh.len(), fixed.len());
    let mut fields = vec![
        part("🆕 New this week".into(), fresh, 8, &line), part("🔥 Most-reported issues (top 5)".into(), top, 5, &line),
        part("✅ Fixed this week".into(), fixed, 8, &|i| format!("**#{}** {}{}", i.id, trunc(&i.title, 55), i.fixed_version.as_ref().map(|v| format!(" · `{v}`")).unwrap_or_default())),
        part(format!("⏳ Gone quiet – nothing for {stale_days}+ days (New or Being fixed)"), quiet, 8, &line), part("🚨 Urgent issues nobody is working on".into(), urgent, 8, &line),
    ];
    let weak = weak_answers(guild);
    if !weak.is_empty() {
        let l = weak.iter().take(4).map(|(s, t)| format!("**{}** – shown {}×, only {} said it fixed it", trunc(t, 50), s.shown, s.helped)).collect::<Vec<_>>().join("\n");
        fields.push(field("📉 Suggested answers that aren't helping", trunc(&format!("{l}{}\nRewrite or switch them off under Settings → Developer tools → Knowledge articles → Results.", if weak.len() > 4 { format!("\n…and {} more", weak.len() - 4) } else { String::new() }), 700), false));
    }
    json!({ "color": 0x5865f2, "title": "📊 Weekly issue digest", "description": description, "fields": fields, "timestamp": iso(t) })
}
/// Remind each developer of their issues that have gone quiet.
pub async fn nudge_owners(guild: &str) {
    let days = settings::of(guild).stale_days;
    let mut by: Vec<(String, Vec<Issue>)> = vec![];
    for i in issues::list(guild) {
        if !is_open(&i.status) || i.updated_at >= now() - days * DAY { continue; }
        let Some(o) = i.owner_id.clone() else { continue };
        match by.iter_mut().find(|x| x.0 == o) { Some(x) => x.1.push(i), None => by.push((o, vec![i])) }
    }
    let server = guild_name(guild).unwrap_or("your server".into());
    for (owner, mut l) in by {
        if prefs::dm_off(&owner) { continue; }
        l.sort_by_key(|i| i.updated_at);
        let n = l.len();
        let lines = l.iter().take(10).map(|i| format!("• **#{}** {} – {}, quiet for {} days", i.id, trunc(&squash(&i.title), 70), status(&i.status).label, (now() - i.updated_at) / DAY)).collect::<Vec<_>>().join("\n");
        let _ = dm(&owner, text(format!("⏳ **{n} issue{} you're on {} gone quiet** in **{server}** (nothing for {days}+ days):\n{lines}{}\nOpen **Settings → Developer tools → Board** to move them along, or hand them to someone else. This reminder comes once a week.",
            s(n as i64), if n == 1 { "has" } else { "have" }, if n > 10 { format!("\n…and {} more", n - 10) } else { String::new() }))).await;
    }
}

// ---------- history ----------
pub fn timeline(issue: i64, actors: bool, limit: i64) -> String {
    let l = events::for_issue(issue, limit);
    if l.is_empty() { return "_No activity yet._".into(); }
    let name = |k: &str| match k { "created" => "🆕 Reported", "status" => "🔄 Status", "priority" => "⚑ Priority", "owner" => "🙌 Owner", "merged" => "🔀 Merged", "article" => "📚 Article", "reopened" => "⚠️ Reopened",
        "confirmed" => "👍 Fix confirmed by a player", "solved" => "👍 Solved for a player", "rematched" => "🔁 Report moved", "edited" => "✏️ Edited", _ => "" };
    trunc(&l.iter().map(|e| format!("<t:{}:d> {}{}{}", e.created_at / 1000, if name(&e.kind).is_empty() { &e.kind } else { name(&e.kind) }, e.detail.as_ref().map(|d| format!(": {}", trunc(d, 80))).unwrap_or_default(),
        e.actor_id.as_ref().filter(|_| actors).map(|a| format!(" — <@{a}>")).unwrap_or_default())).collect::<Vec<_>>().join("\n"), 1024)
}

// ---------- the CSV export ----------
pub fn export(guild: &str) -> [File; 2] {
    // Cells starting with = + - @ are prefixed so spreadsheets don't run what a player wrote as a formula.
    let esc = |v: &str| {
        let v = if v.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{v}") } else { v.to_string() };
        if v.contains(['"', ',', '\r', '\n']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v }
    };
    let csv = |name: &str, head: &str, rows: Vec<Vec<String>>| File { name: name.into(), data: format!("\u{feff}{}", std::iter::once(head.to_string()).chain(rows.iter().map(|r| r.iter().map(|c| esc(c)).collect::<Vec<_>>().join(","))).collect::<Vec<_>>().join("\r\n")).into_bytes() };
    let o = |v: &Option<String>| v.clone().unwrap_or_default();
    [
        csv("issues.csv", "id,title,area,category,status,priority,owner_id,fixed_version,affected_players,versions,dev_note,created,updated,fixed", issues::list(guild).iter().map(|i| vec![i.id.to_string(), i.title.clone(), o(&reports::area(i.id)), i.category.clone(), i.status.clone(), i.priority.clone(), o(&i.owner_id), o(&i.fixed_version), i.reporters.to_string(), reports::versions(i.id).join("; "), o(&i.dev_note), iso(i.created_at), iso(i.updated_at), i.fixed_at.map(iso).unwrap_or_default()]).collect()),
        csv("reports.csv", "id,issue_id,issue_title,user_id,platform,version,text,created", reports::for_guild(guild).iter().map(|(r, t)| vec![r.id.to_string(), r.issue_id.to_string(), t.clone(), r.user_id.clone(), o(&r.platform), o(&r.version), r.text.clone(), iso(r.created_at)]).collect()),
    ]
}

/// What players' reactions teach the matcher (after 5 views, never more than 20% up or down).
pub fn boosts(guild: &str) -> HashMap<String, f64> {
    kb_stats::for_guild(guild).into_iter().filter(|s| s.shown >= 5).map(|s| { let k = 1.0 + 0.2 * ((s.helped - s.denied) as f64 / s.shown as f64).clamp(-1.0, 1.0); (s.article_id, k) }).collect()
}
