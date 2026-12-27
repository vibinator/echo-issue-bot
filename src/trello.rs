//! Keeps game bugs and a Trello board in step (optional; free Trello accounts work).
//! Discord -> Trello: everything about a bug. Trello -> Discord: its status (a person moves, ticks or archives the card), its title (a person
//! renames it) and replies to players (a comment that starts with !reply). Once a minute the bugs are compared with their cards and only the
//! differences are sent. Install issues are never sent.
use crate::db::{Card, Issue, Reply, Report, cards, evidence, events, issues, prefs, replies, reports, settings};
use crate::net::HTTP;
use crate::render::is_open;
use crate::service::username;
use crate::util::*;
use futures_util::FutureExt;
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::LazyLock;

pub fn enabled() -> bool { ["TRELLO_KEY", "TRELLO_TOKEN", "TRELLO_BOARD_ID"].iter().all(|k| env(k).is_some()) }
/// Images players attach are put on the card as well.
pub fn images() -> bool { enabled() && env("TRELLO_IMAGES").is_none_or(|v| v.to_lowercase() != "off") }
fn two_way() -> bool { env("TRELLO_TWO_WAY").is_none_or(|v| v.to_lowercase() != "off") }
/// Which list a status belongs in; None: the card is archived.
fn list_for(status: &str) -> Option<String> {
    let (k, d) = match status { "new" => ("TRELLO_LIST_BUGS", "Discord Logged Bugs"), "in_progress" => ("TRELLO_LIST_DOING", "Doing"), "fixed" => ("TRELLO_LIST_DONE", "Done"), _ => return None };
    Some(env(k).unwrap_or(d.into()))
}
fn same(a: &str, b: &str) -> bool { a.trim().to_lowercase() == b.trim().to_lowercase() }
/// The label and section: what the player picked, else a guess.
fn area_for(it: &Issue) -> String {
    reports::area(it.id).unwrap_or_else(|| match it.category.as_str() { "Network / Lag" => "Servers", "Matchmaking / Lobby" | "Login / Account" => "Backend", _ => "Client" }.into())
}
/// "━━ CLIENT BUGS ━━" -> "client": the cards that divide a list into sections.
fn section_of(name: &str) -> Option<String> { re!(r"(?i)^[^0-9A-Za-z_]*(backend|client|server|website)s? bugs[^0-9A-Za-z_]*$").captures(name).map(|c| c[1].to_lowercase()) }

// ---------- what a card says (never links, files other than images, or developer notes) ----------
const HEAD: &str = "**From the Discord issue tracker**";
const HOW_TO_REPLY: &str = "💬 **Message the players:** start a comment with `!reply`, for example `!reply This is fixed in the next update`. Other comments stay private to the team.";
/// Whoever sent the first report ("0": erased at their request).
fn logger(it: &Issue) -> Option<String> { reports::earliest(it.id).map(|r| r.user_id).filter(|u| u != "0") }
fn name_of(id: &str) -> Option<String> { prefs::username(id).map(|n| n.replace('`', "")).filter(|n| !n.is_empty()) }
fn ref_of(it: &Issue) -> String { format!("ref {}-{}-{}", it.guild_id, it.id, it.created_at) } // finds the card again if the bot stopped before saving its id
fn card_name(it: &Issue) -> String { format!("#{} {}", it.id, squash(&it.title).trim()) }
/// The first report, then the newest ones, in the order they came in.
fn on_card(it: &Issue, max: usize) -> Vec<Report> {
    let mut l: Vec<Report> = reports::for_issue(it.id).into_iter().filter(|r| r.user_id != "0").collect();
    l.sort_by_key(|r| (r.created_at, r.id));
    if max == 0 { return vec![]; }
    if l.len() > max { let cut = l.len() - max + 1; l.drain(1..cut); }
    l
}
fn card_info(it: &Issue, max: usize) -> String {
    let mut l = vec![HEAD.to_string()];
    if two_way() { l.push(HOW_TO_REPLY.into()); }
    l.extend([String::new(), "### 📋 Details".into(), format!("- **Category:** {}", it.category), format!("- **Players affected:** {}", it.reporters)]);
    if it.status == "fixed" {
        if let Some(v) = &it.fixed_version { l.push(format!("- **Fixed in:** {v}")); }
        let n = events::confirmed(it.id);
        if n > 0 { l.push(format!("- **Players who confirmed the fix:** {n}")); }
    }
    if let Some(id) = logger(it) { l.push(format!("- **Logged by:** {}", name_of(&id).map_or(format!("Discord ID {id}"), |n| format!("`{n}` (Discord ID {id})")))); }
    let shown = on_card(it, max);
    let more = reports::stats(it.id).0 as usize - shown.len();
    if !shown.is_empty() { l.extend([String::new(), "### 📝 What players wrote".into()]); }
    for (n, r) in shown.iter().enumerate() {
        if n > 0 { l.push(String::new()); }
        let all = evidence::for_report(r.id);
        let images = all.iter().filter(|e| e.trello.as_ref().is_some_and(|t| !t.ends_with(":-"))).count();
        let files = all.len() - images;
        let about = [r.platform.clone(), r.version.as_ref().map(|v| format!("version / last update: {v}")), (images > 0).then(|| format!("{images} image{} (under Attachments)", s(images as i64))),
            (files > 0).then(|| format!("{files} {}attachment{} (open it in Discord)", if images > 0 { "other " } else { "" }, s(files as i64)))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        l.push(format!("**{}**{}", if n > 0 { format!("Report {}", n + 1) } else { "First report".into() }, if about.is_empty() { String::new() } else { format!(" · {}", squash(&about)) }));
        l.extend(r.text.replace("\r\n", "\n").split('\n').map(|x| format!("> {x}")));
    }
    if !shown.is_empty() && more > 0 { l.extend([String::new(), format!("_…and {more} more in Discord_")]); }
    l.extend([String::new(), "---".into(), String::new(), ref_of(it)]); // the empty line matters: a line directly above --- becomes a heading
    l.join("\n")
}
/// Replace only the bot's own block, so what developers wrote around it is kept. None: they removed the block, leave it alone.
pub fn merge_info(desc: &str, info: &str) -> Option<String> {
    let start = desc.find(HEAD)?;
    let m = re!(r"(?m)^ref [\w-]+").find(&desc[start..])?;
    Some(format!("{}{info}{}", &desc[..start], &desc[start + m.end()..]))
}
/// Trello refuses descriptions over 16384 characters: then show fewer reports.
fn describe(it: &Issue, wrap: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut out = None;
    for max in [10, 5, 2, 1, 0] { out = wrap(&card_info(it, max)); if out.as_ref().is_none_or(|d| len16(d) <= 16_000) { break; } }
    out
}
fn names_on(it: &Issue) -> Vec<String> { logger(it).into_iter().chain(on_card(it, 10).into_iter().map(|r| r.user_id)).collect() }

// ---------- Trello ----------
#[derive(Debug, Clone)]
pub struct Bad { status: u16, pub msg: String }
type R<T = ()> = Result<T, Bad>;
fn bad<T>(m: impl Into<String>) -> R<T> { Err(Bad { status: 0, msg: m.into() }) }
static API: LazyLock<String> = LazyLock::new(|| env("TRELLO_API").unwrap_or("https://api.trello.com/1".into()));
async fn call(m: Method, path: &str, body: Option<Value>) -> R<Value> { send(m, path, 20, |r| match body { Some(b) => r.json(&b), None => r }).await }
async fn send(m: Method, path: &str, seconds: u64, with: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> R<Value> {
    sleep(env_num("TRELLO_GAP_MS", 150.0) as u64).await; // Trello allows 100 per 10 seconds
    let at = format!("Trello {m} {}", path.split('?').next().unwrap());
    // the token goes in a header, not the address, so it can't end up in a log
    let r = HTTP.request(m, format!("{}{path}", *API)).timeout(std::time::Duration::from_secs(seconds)).header("Accept", "application/json")
        .header("Authorization", format!("OAuth oauth_consumer_key=\"{}\", oauth_token=\"{}\"", env("TRELLO_KEY").unwrap_or_default(), env("TRELLO_TOKEN").unwrap_or_default()));
    let res = with(r).send().await.map_err(|e| Bad { status: 0, msg: format!("{at}: {}", if e.is_timeout() { format!("no answer in {seconds} seconds") } else { e.without_url().to_string() }) })?;
    let status = res.status().as_u16();
    if status >= 400 {
        let why = match status { 401 => "the key or token was refused", 403 => "the token has no access to it", 404 => "not found", 429 => "too many requests, trying again later", _ => "Trello error" };
        return Err(Bad { status, msg: format!("{at}: {status} ({why})") });
    }
    Ok(res.json().await.unwrap_or(Value::Null))
}
async fn get(path: &str) -> R<Value> { call(Method::GET, path, None).await }
fn encode(t: &str) -> String { t.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect() }
async fn comment(card: &str, t: &str) -> R<Value> { call(Method::POST, &format!("/cards/{card}/actions/comments?text={}", encode(t)), None).await }

const FIELDS: &str = "name,desc,idList,idLabels,pos,closed,dueComplete";
struct Board { id: String, lists: Vec<Value>, labels: Vec<Value>, cards: Vec<Value> }
fn st<'a>(v: &'a Value, k: &str) -> &'a str { v[k].as_str().unwrap_or_default() }
async fn board_state() -> R<Value> { get(&format!("/boards/{}?fields=id,dateLastActivity", encode(&env("TRELLO_BOARD_ID").unwrap_or_default()))).await }
impl Board {
    /// `full`: with the descriptions, which are most of the data and only needed to look for a card the bot lost track of.
    async fn load(full: bool, state: Option<&Value>) -> R<Board> {
        let id = match state { Some(s) => st(s, "id").to_string(), None => st(&board_state().await?, "id").to_string() };
        let l = |v: Value| v.as_array().cloned().unwrap_or_default();
        let lists = l(get(&format!("/boards/{id}/lists?filter=open&fields=name")).await?);
        let labels = l(get(&format!("/boards/{id}/labels?limit=1000&fields=name")).await?);
        let cards = l(get(&format!("/boards/{id}/cards/all?fields={}", if full { FIELDS.to_string() } else { FIELDS.replace("desc,", "") })).await?);
        Ok(Board { id, lists, labels, cards })
    }
    fn list_id(&self, name: &str) -> R<String> {
        match self.lists.iter().find(|l| same(st(l, "name"), name)) { Some(l) => Ok(st(l, "id").into()), None => bad(format!("the Trello board has no list called \"{name}\" (rename it back, or set TRELLO_LIST_BUGS / _DOING / _DONE)")) }
    }
    fn list_name(&self, id: &str) -> &str { self.lists.iter().find(|l| st(l, "id") == id).map_or("", |l| st(l, "name")) }
    fn card(&self, id: &str) -> Option<&Value> { self.cards.iter().find(|c| !id.is_empty() && st(c, "id") == id) }
    /// Where a card goes in its list: the end of its area's section, otherwise the top.
    fn position(&self, list: &str, area: &str, except: &str) -> Value {
        let mut l: Vec<&Value> = self.cards.iter().filter(|c| st(c, "idList") == list && c["closed"] != true && st(c, "id") != except).collect();
        let pos = |c: &Value| c["pos"].as_f64().unwrap_or(0.0);
        l.sort_by(|a, b| pos(a).total_cmp(&pos(b)));
        let area = area.to_lowercase();
        let Some(mut end) = l.iter().position(|c| section_of(st(c, "name")).is_some_and(|x| x == area.trim_end_matches('s'))) else {
            return json!(if l.iter().any(|c| section_of(st(c, "name")).is_some()) { "bottom" } else { "top" });
        };
        while end + 1 < l.len() && section_of(st(l[end + 1], "name")).is_none() { end += 1; }
        if end + 1 < l.len() { json!((pos(l[end]) + pos(l[end + 1])) / 2.0) } else { json!("bottom") }
    }
    /// Developers can change the label on Trello and it stays.
    fn area_of(&self, card: &Value, it: &Issue) -> String {
        let has = strs(&card["idLabels"]);
        self.labels.iter().find(|l| ["backend", "client", "server", "servers", "website"].contains(&st(l, "name").to_lowercase().as_str()) && has.contains(&st(l, "id"))).map_or_else(|| area_for(it), |l| st(l, "name").into())
    }
    fn remember(&mut self, card: Value) {
        match self.cards.iter_mut().find(|c| c["id"] == card["id"]) {
            Some(c) => if let (Some(c), Some(n)) = (c.as_object_mut(), card.as_object()) { for (k, v) in n { c.insert(k.clone(), v.clone()); } },
            None => self.cards.push(card),
        }
    }
}

/// What people gave a card that is being replaced: its list, labels and notes. Its comments and history go.
#[derive(Clone)]
struct Kept { card: Value, before: String, after: String }
#[derive(Default)]
struct Mem { kept: HashMap<i64, Kept>, waiting: HashMap<i64, (String, i64)>, look: HashMap<String, (i64, bool)>, refused: HashMap<i64, String>, activity: Option<String>, read_at: i64, trouble: Option<(i64, String)> }
thread_local! { static M: RefCell<Mem> = RefCell::default(); static RUNNING: Cell<bool> = const { Cell::new(false) }; }

async fn create_card(b: &mut Board, it: &Issue) -> R {
    let r = ref_of(it);
    if let Some(id) = b.cards.iter().find(|c| st(c, "desc").split('\n').any(|l| l.trim() == r)).map(|c| st(c, "id").to_string()) {
        cards::save(it, &id, None);
        return update_card(b, it, &cards::get(it.id).unwrap()).await;
    }
    let kept = M.with_borrow(|m| m.kept.get(&it.id).cloned());
    let own: Vec<String> = ["new", "in_progress", "fixed"].iter().filter_map(|x| list_for(x)).collect();
    // A list of their own, such as To Do: it stays there.
    let stay = kept.as_ref().map(|k| st(&k.card, "idList").to_string()).filter(|l| { let n = b.list_name(l); !n.is_empty() && !own.iter().any(|o| same(o, n)) });
    let list = match stay { Some(l) => l, None => b.list_id(&list_for(&it.status).unwrap_or_default())? };
    let area = kept.as_ref().map_or_else(|| area_for(it), |k| b.area_of(&k.card, it));
    let labels = match &kept { Some(k) => k.card["idLabels"].clone(), None => b.labels.iter().filter(|l| same(st(l, "name"), &area)).take(1).map(|l| l["id"].clone()).collect() };
    let (name, info) = (card_name(it), card_info(it, 10));
    let (before, after) = kept.map(|k| (k.before, k.after)).unwrap_or_default();
    let desc = describe(it, |i| Some(format!("{before}{i}{after}")));
    let card = call(Method::POST, "/cards", Some(json!({ "idList": list, "name": name, "desc": desc, "idLabels": labels, "pos": b.position(&list, &area, "") }))).await?;
    M.with_borrow_mut(|m| m.kept.remove(&it.id));
    cards::save(it, st(&card, "id"), Some((&name, &info)));
    cards::told(it.id, &names_on(it));
    cards::saw(it.id, card["idList"].as_str().unwrap_or(&list), false);
    cards::archived(it.id, false);
    b.remember(card);
    Ok(())
}
/// Send only what the bot itself changed since last time, so moves, titles and labels edited on Trello are not undone.
async fn update_card(b: &mut Board, it: &Issue, row: &Card) -> R {
    let (name, info) = (card_name(it), card_info(it, 10));
    let info_changed = row.info.as_ref() != Some(&info);
    let card = match b.card(&row.card_id) { Some(c) if !info_changed || !c["desc"].is_null() => c.clone(), _ => get(&format!("/cards/{}?fields={FIELDS}", row.card_id)).await? };
    let mut p = Map::new();
    if row.name.as_ref() != Some(&name) { p.insert("name".into(), json!(name)); }
    if info_changed && let Some(d) = describe(it, |i| merge_info(st(&card, "desc"), i)) { p.insert("desc".into(), json!(d)); }
    let target = list_for(&it.status);
    let moving = row.status.as_ref().is_none_or(|x| list_for(x) != target);
    if moving {
        if (card["closed"] == true) == target.is_some() { p.insert("closed".into(), json!(target.is_none())); }
        if let Some(t) = &target {
            let id = b.list_id(t)?;
            if card["idList"] != id.as_str() { p.insert("pos".into(), b.position(&id, &b.area_of(&card, it), &row.card_id)); p.insert("idList".into(), json!(id)); } // else it is there already: moved on Trello
            if it.status != "fixed" && card["dueComplete"] == true { p.insert("dueComplete".into(), json!(false)); } // reopened: no longer ticked
        }
    }
    let list = p.get("idList").unwrap_or(&card["idList"]).as_str().unwrap_or_default().to_string();
    let ticked = p.get("dueComplete").unwrap_or(&card["dueComplete"]) == true;
    let wrote = p.contains_key("desc");
    let away = p.get("closed").and_then(Value::as_bool);
    if !p.is_empty() { let c = call(Method::PUT, &format!("/cards/{}", row.card_id), Some(Value::Object(p))).await?; b.remember(c); }
    if let Some(away) = away { cards::archived(it.id, away); } // the bot's own doing, not a person's
    if wrote { cards::told(it.id, &names_on(it)); }
    cards::save(it, &row.card_id, Some((&name, &info)));
    if moving { cards::saw(it.id, &list, ticked); }
    Ok(())
}
async fn carry_over(row: &Card) -> R {
    match get(&format!("/cards/{}?fields={FIELDS}", row.card_id)).await {
        Ok(card) => {
            let (before, after) = merge_info(st(&card, "desc"), "\0").and_then(|m| m.split_once('\0').map(|(a, b)| (a.to_string(), b.to_string()))).unwrap_or_default();
            M.with_borrow_mut(|m| m.kept.insert(row.issue_id, Kept { card, before, after }));
            Ok(())
        }
        Err(e) if e.status == 404 => Ok(()), // already gone
        Err(e) => Err(e),
    }
}
async fn delete_card(row: &Card) -> R {
    if !row.card_id.is_empty() && let Err(e) = call(Method::DELETE, &format!("/cards/{}", row.card_id), None).await && e.status != 404 { return Err(e); }
    cards::forget(row.issue_id);
    Ok(())
}

// ---------- Trello -> Discord ----------
/// The status a person asked for by moving or ticking a card.
fn asked_for(b: &Board, row: &Card, card: &Value, it: &Issue) -> Option<&'static str> {
    if card["dueComplete"] == true && !row.ticked { return Some("fixed").filter(|_| it.status != "fixed"); }
    if row.list_id.as_deref() == card["idList"].as_str() && row.archived != Some(true) { return None; } // brought back out of the archive: as if it was put in the list it is in now
    let list = b.list_name(st(card, "idList"));
    if list_for(&it.status).is_some_and(|l| same(&l, list)) { return None; } // where its status belongs anyway
    ["fixed", "in_progress", "new"].into_iter().find(|x| list_for(x).is_some_and(|l| same(&l, list))) // other lists mean nothing here
}
/// Pass on what people did on the board. It only counts once the card has stayed as it is for almost 2 minutes, because it can message players.
/// Archiving the card of an open bug marks it Fixed, and the card stays in the archive until the bug is reopened. That is never the bot's
/// own archiving, which is of closed bugs, and not a card that was archived before the bot first looked (`archived` is None).
async fn read_moves(b: &Board, guild: &str, ok: &mut bool) -> usize {
    let wait = env_num("TRELLO_WAIT_MS", 115_000.0) as i64;
    let mut n = 0;
    for row in cards::for_guild(guild) {
        let forget = || M.with_borrow_mut(|m| { m.waiting.remove(&row.issue_id); });
        let (Some(it), Some(card)) = (issues::get(row.issue_id), b.card(&row.card_id)) else { forget(); continue };
        // Changed in Discord as well since the last check: Discord wins, and update_card puts the card where it belongs.
        if row.status.as_ref().is_none_or(|x| list_for(x) != list_for(&it.status)) { forget(); continue; }
        let (list, ticked, away) = (st(card, "idList"), card["dueComplete"] == true, card["closed"] == true);
        let asked = if away { (row.archived == Some(false) && is_open(&it.status)).then_some("fixed") } else { row.list_id.as_ref().and_then(|_| asked_for(b, &row, card, &it)) };
        let Some(status) = asked else {
            forget();
            if !away && (row.list_id.as_deref() != Some(list) || ticked != row.ticked) { cards::saw(it.id, list, ticked); }
            if row.archived != Some(away) { cards::archived(it.id, away); }
            continue;
        };
        let key = format!("{status} {list} {away}");
        let since = M.with_borrow_mut(|m| { let w = m.waiting.entry(it.id).or_insert((key.clone(), now())); if w.0 != key { *w = (key, now()); } w.1 });
        if now() - since < wait { continue; }
        forget();
        match crate::app::trello_status(&it, status).await {
            Ok(()) => {
                n += 1;
                cards::saw(it.id, list, ticked);
                cards::archived(it.id, away);
                // The card stays where the person put it: as far as update_card knows this status was sent already, so it is not taken out and moved to Done.
                if away && let Some(new) = issues::get(it.id) { cards::status(it.id, &new.status); }
            }
            Err(e) => { *ok = false; eprintln!("Trello: could not change the status of issue #{}: {e}", it.id); }
        }
    }
    n
}
/// A renamed card renames the issue. If the title changed in Discord as well, Discord wins.
async fn read_names(b: &Board, guild: &str) -> usize {
    let mut n = 0;
    for row in cards::for_guild(guild) {
        let (Some(it), Some(card)) = (issues::get(row.issue_id), b.card(&row.card_id)) else { continue };
        let (mine, name) = (card_name(&it), st(card, "name"));
        if row.name.as_ref() != Some(&mine) || name == mine { continue; }
        let title = squash(&re!(r"^\s*#\d+").replace(name, "")).trim().to_string();
        if title.is_empty() || title == squash(&it.title).trim() { continue; } // only the number was changed
        crate::app::trello_title(&it, &trunc(&title, 150)).await;
        n += 1;
    }
    n
}
/// "!reply Fixed in the next update" -> the text for the players, or None if the comment is not meant for them.
pub fn reply_in(c: &str) -> Option<String> {
    let m = re!(r"(?is)^\s*\\?!reply\b[ \t]*:?(.*)$").captures(c)?;
    let t = re!(r#"\[([^\]]+)\]\((\S+?)(?:\s+"[^"]*")?\)"#).replace_all(&m[1], |c: &regex::Captures| if c[1] == c[2] { c[2].to_string() } else { format!("{} ({})", &c[1], &c[2]) }).into_owned(); // Trello writes links its own way
    Some(re!(r"\\([\\`*_{}\[\]()#+\-.!>~|])").replace_all(&t, "$1").trim().to_string())
}
/// What a player answered in Discord, as a comment. Only the first reporter is named, like everywhere on the board.
fn answer_comment(it: &Issue, r: &Reply) -> String {
    let who = Some(&r.user_id).filter(|u| logger(it).as_ref() == Some(u)).and_then(|u| name_of(u)).map_or("A player".into(), |n| format!("`{n}`"));
    let others = it.reporters - i64::from(reports::has_user(it.id, &r.user_id));
    let mut l = vec![match r.kind.as_str() {
        "reply" => format!("💬 **{who} replied:**"),
        "closed" => format!("✅ **{who} closed this bug:** it is solved for them."),
        _ => format!("👍 **{who} says it is solved for them.** It stays open for the other {}.", if others == 1 { "player".into() } else { format!("{others} players") }),
    }];
    if !r.text.is_empty() { l.push(quote(&r.text.replace('@', "@\u{200b}").replace("\r\n", "\n"))); } // or a player could notify everyone on the board with "@board"
    if r.kind == "reply" && two_way() { l.push("To answer, write a comment that starts with `!reply`.".into()); }
    l.join("\n\n")
}
async fn pass_on_answers(guild: &str) -> R<usize> {
    let mut n = 0;
    for (r, card) in replies::for_trello(guild) {
        if let Some(it) = issues::get(r.issue_id) {
            match comment(&card, &answer_comment(&it, &r)).await {
                Ok(_) => n += 1,
                Err(e) if [400, 404, 414].contains(&e.status) => eprintln!("Trello: could not put a player's answer on issue #{}: {}", r.issue_id, e.msg), // won't go better next time
                Err(e) => return Err(e),
            }
        }
        cards::told(r.issue_id, std::slice::from_ref(&r.user_id));
        replies::on_trello(r.id);
    }
    Ok(n)
}
/// Players' images, on the card of the issue they belong to now. One that is still on another card (the report was moved) is taken off there.
async fn pass_on_images(guild: &str) -> R {
    if !images() { return Ok(()); }
    let mut n = 0;
    for (e, card) in evidence::for_trello(guild) {
        if let Some((old, id)) = e.trello.as_deref().and_then(|t| t.split_once(':')) {
            if id != "-" && let Err(x) = call(Method::DELETE, &format!("/cards/{old}/attachments/{id}"), None).await && ![400, 404].contains(&x.status) { return Err(x); }
            evidence::on_trello(e.id, "");
        }
        let Some(card) = card else { continue };
        let Some(data) = crate::files::read(e.path.as_deref().unwrap_or_default()).await else { evidence::on_trello(e.id, &format!("{card}:-")); continue };
        cards::told(e.issue_id, std::slice::from_ref(&e.user_id)); // so the card goes when they erase their data
        let mime = match e.name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", "bmp" => "image/bmp", _ => "application/octet-stream" };
        let part = reqwest::multipart::Part::bytes(data).file_name(e.name.clone()).mime_str(mime).expect("a type");
        let form = reqwest::multipart::Form::new().text("name", trunc(&e.name, 200)).text("mimeType", mime).part("file", part);
        let place = match send(Method::POST, &format!("/cards/{card}/attachments"), 120, |r| r.multipart(form)).await {
            Ok(v) => { n += 1; st(&v, "id").to_string() }
            Err(x) if [400, 404, 413, 415, 422].contains(&x.status) => { eprintln!("Trello: could not put an image on issue #{}: {}", e.issue_id, x.msg); "-".into() } // won't go better next time
            Err(x) => return Err(x),
        };
        evidence::on_trello(e.id, &format!("{card}:{place}"));
    }
    if n > 0 { println!("Trello: {n} image{} added.", s(n)); }
    Ok(())
}
/// Pass on comments that start with !reply, each one once: marked as read before it is sent, because twice is worse than having to repeat it.
async fn read_replies(b: &Board, guild: &str) -> R<usize> {
    let path = format!("/boards/{}/actions?filter=commentCard&limit=1000", b.id);
    let date = |a: &Value| from_iso(st(a, "date")).unwrap_or(0);
    let Some(since) = settings::get(guild).and_then(|c| c.trello_since) else { // first time: start after the newest comment there is
        let newest = get(&path).await?.as_array().into_iter().flatten().map(date).max().unwrap_or(0);
        settings::update(guild, "trello_since", newest);
        return Ok(0);
    };
    let mut found: Vec<Value> = get(&format!("{path}&since={}", iso(since))).await?.as_array().into_iter().flatten().filter(|a| date(a) > since).cloned().collect();
    found.sort_by_key(date);
    let mut n = 0;
    for a in found {
        settings::update(guild, "trello_since", date(&a));
        let Some(t) = reply_in(st(&a["data"], "text")) else { continue };
        let Some(row) = cards::for_guild(guild).into_iter().find(|r| !r.card_id.is_empty() && a["data"]["card"]["id"] == r.card_id.as_str()) else { continue };
        let Some(it) = issues::get(row.issue_id) else { continue };
        let answer = if t.is_empty() { "⚠️ Not sent: write your message after !reply.".into() }
            else if len16(&t) > 900 { format!("⚠️ Not sent: it has {} characters and the limit is 900.", len16(&t)) }
            else { match std::panic::AssertUnwindSafe(crate::app::trello_reply(&it, &t)).catch_unwind().await {
                Ok(a) => { n += 1; a }
                Err(_) => { eprintln!("Trello: could not send the reply for issue #{}.", it.id); "⚠️ Something went wrong, so it may not have been sent. Look at the issue in Discord before you try again.".into() }
            } };
        comment(&row.card_id, &answer).await?;
    }
    Ok(n)
}
/// The first reporter's username, asked again daily (they may have changed it), or after 5 minutes if that failed.
async fn learn_names(list: &[&Issue]) {
    for it in list {
        let Some(id) = logger(it) else { continue };
        if M.with_borrow(|m| m.look.get(&id).copied()).is_some_and(|(at, failed)| now() < at && (failed || prefs::username(&id).is_some())) { continue; }
        let name = username(&id).await;
        M.with_borrow_mut(|m| m.look.insert(id.clone(), (now() + if name.is_some() { 86_400_000 } else { 300_000 }, name.is_none())));
        if let Some(n) = name && prefs::username(&id).as_ref() != Some(&n) && logger(it).as_ref() == Some(&id) { prefs::set_username(&id, &n); } // they may have erased their data meanwhile
    }
}

// ---------- the comparison ----------
/// The one server that is copied: TRELLO_GUILD_ID, else GUILD_ID, else the only one the bot is set up in.
fn guild() -> R<Option<String>> {
    if let Some(g) = env("TRELLO_GUILD_ID").or(env("GUILD_ID")) { return Ok(Some(g)); }
    let mut all = settings::all();
    if all.len() > 1 { return bad("the bot is in several servers: set TRELLO_GUILD_ID to the one to copy"); }
    Ok(all.pop().map(|c| c.guild_id))
}
fn bugs(g: &str) -> Vec<Issue> { let mut l: Vec<Issue> = issues::list(g).into_iter().filter(|i| i.kind == "bug").collect(); l.sort_by_key(|i| i.id); l }
/// Bring both sides up to date. Returns what was done, for the log.
pub async fn sync() -> R<[usize; 7]> {
    let mut done = [0; 7]; // created, updated, deleted, moved, renamed, replied, answers
    let Some(g) = guild()? else { return Ok(done) };
    let mut list = bugs(&g);
    // Removed issues first, and cards whose text must not survive in Trello's history.
    for row in cards::for_guild(&g) {
        let stays = list.iter().any(|i| i.id == row.issue_id);
        if stays && !row.replace_card { continue; }
        if stays { carry_over(&row).await?; }
        delete_card(&row).await?;
        if stays { replies::again(row.issue_id); evidence::again(row.issue_id); } // its comments and images went with it: put the players' on the new card
        done[2] += 1;
    }
    let (mut board, mut trouble) = (None, None);
    if two_way() && (cfg!(not(feature = "testing")) || env("TEST_ONE_WAY").is_none()) && cards::for_guild(&g).iter().any(|r| !r.card_id.is_empty()) {
        // One small question a minute: has anything happened on the board? Only then is it read. (And every 10 minutes, to be sure.)
        let state = board_state().await?;
        let activity = state["dateLastActivity"].as_str().map(String::from);
        let quiet = M.with_borrow(|m| activity.is_some() && activity == m.activity && now() - m.read_at < 600_000 && m.waiting.is_empty());
        if !quiet {
            M.with_borrow_mut(|m| m.activity = None); // until all of it has been dealt with
            let b = Board::load(false, Some(&state)).await?;
            let mut ok = true;
            done[3] = read_moves(&b, &g, &mut ok).await;
            done[4] = read_names(&b, &g).await;
            match read_replies(&b, &g).await { Ok(n) => done[5] = n, Err(e) => trouble = Some(e) } // the cards are still brought up to date first
            if ok && trouble.is_none() { M.with_borrow_mut(|m| { m.activity = activity; m.read_at = now(); }); }
            board = Some(b);
            list = bugs(&g);
        }
    }
    let rows: HashMap<i64, Card> = cards::for_guild(&g).into_iter().map(|r| (r.issue_id, r)).collect();
    learn_names(&list.iter().filter(|i| rows.get(&i.id).map_or(is_open(&i.status), |r| !r.card_id.is_empty())).collect::<Vec<_>>()).await;
    // Old closed bugs are not dug up: a card is only started for a bug that is still open.
    let todo: Vec<&Issue> = list.iter().filter(|i| match rows.get(&i.id) {
        None => is_open(&i.status) || (list_for(&i.status).is_some() && M.with_borrow(|m| m.kept.contains_key(&i.id))),
        Some(r) => !r.card_id.is_empty() && (r.status.as_ref() != Some(&i.status) || r.name.as_ref() != Some(&card_name(i)) || r.info.as_ref() != Some(&card_info(i, 10))),
    }).collect();
    let refusal = |i: &Issue| format!("{}\n{}\n{}", card_name(i), i.status, card_info(i, 10));
    let todo: Vec<&Issue> = todo.into_iter().filter(|i| M.with_borrow(|m| m.refused.get(&i.id).is_none_or(|x| *x != refusal(i)))).collect();
    if !todo.is_empty() {
        let mut b = if todo.iter().any(|i| !rows.contains_key(&i.id)) { Board::load(true, None).await? } else if let Some(b) = board { b } else { Board::load(false, None).await? };
        for it in todo {
            let row = rows.get(&it.id);
            let r = match row { Some(r) => update_card(&mut b, it, r).await, None => create_card(&mut b, it).await };
            match r {
                Ok(()) => done[usize::from(row.is_some())] += 1,
                Err(e) if e.status == 400 => { M.with_borrow_mut(|m| m.refused.insert(it.id, refusal(it))); eprintln!("Trello: the card of issue #{} was refused: {}", it.id, e.msg); } // one bad card must not hold up all the others
                Err(e) if e.status == 404 && row.is_some() => cards::save(it, "", None), // someone deleted it on Trello: respect that
                Err(e) => return Err(e),
            }
        }
    }
    done[6] = pass_on_answers(&g).await?;
    pass_on_images(&g).await?; // last: they are the biggest, and nothing should wait for them
    match trouble { Some(e) => Err(e), None => Ok(done) }
}
/// For the Developer menu: what is wrong, once it has lasted 5 minutes.
pub fn trouble() -> Option<(i64, String)> { M.with_borrow(|m| m.trouble.clone()).filter(|t| enabled() && now() - t.0 >= 300_000) }
/// One check. A problem is logged once, not every minute, and never affects the Discord side.
pub async fn check() {
    if !enabled() || RUNNING.replace(true) { return; }
    let _done = Running; // also after a crash, or the sync would never run again
    match sync().await {
        Ok(d) => {
            if d.iter().any(|n| *n > 0) { println!("Trello: {} card(s) added, {} updated, {} removed; from Trello: {} issue(s) moved, {} renamed, {} repl{} sent; {} answer(s) from players.", d[0], d[1], d[2], d[3], d[4], d[5], if d[5] == 1 { "y" } else { "ies" }, d[6]); }
            if M.with_borrow_mut(|m| m.trouble.take()).is_some() { println!("Trello: working again."); }
        }
        Err(e) => M.with_borrow_mut(|m| {
            if m.trouble.as_ref().is_none_or(|t| t.1 != e.msg) { eprintln!("Trello sync failed (trying again every minute): {}", e.msg); }
            m.trouble = Some((m.trouble.as_ref().map_or(now(), |t| t.0), e.msg));
        }),
    }
}
struct Running;
impl Drop for Running { fn drop(&mut self) { RUNNING.set(false); } }
