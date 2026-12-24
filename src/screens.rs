//! The screens and forms people see after pressing a button.
use crate::db::{Article, Filter, Issue, Report, articles, decisions, evidence, issues, kb_stats, prefs, reports, seen, settings, watchers};
use crate::discord::*;
use crate::files::MAX_MB;
use crate::kb::{Answer, Hint, KB, article_text};
use crate::render::*;
use crate::service::{pct, related, worked_on};
use crate::similarity::{INSTALL_CATEGORY, categories, rank_docs};
use crate::util::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

// ---------- who may do what ----------
pub fn is_dev(i: &Click) -> bool { i.manages_server() || i.has_role(&settings::of(&i.guild).dev_role_id.unwrap_or_default()) }
/// `@everyone` (its id is the server's id) restricts nobody: Discord leaves it out of a member's list of role ids.
pub fn reporter_role(g: &str) -> Option<String> { settings::of(g).reporter_role_id.or(env("REPORTER_ROLE_ID")).filter(|r| r != g) }
pub fn article_role(g: &str) -> Option<String> { settings::of(g).article_role_id.or(env("ARTICLE_ROLE_ID")) }
pub fn can_report(i: &Click) -> bool { reporter_role(&i.guild).is_none_or(|r| i.has_role(&r)) || is_dev(i) }
pub fn can_edit_articles(i: &Click) -> bool { is_dev(i) || i.has_role(&article_role(&i.guild).unwrap_or_default()) }
pub fn viewer(i: &Click) -> Viewer { Viewer { dev: is_dev(i), report: can_report(i), article: can_edit_articles(i), user: i.user.clone() } }
/// An issue's card for this person, keeping the Back button of the menu it was opened from.
pub fn card(i: &Click, it: &Issue) -> Value {
    let back = i.on_message().into_iter().find(|c| ["browse", "dev:board"].contains(c) || c.starts_with("bfp:"));
    issue_card(it, back, Some(&viewer(i)))
}
pub fn version_label() -> String { format!("v{}{}", env!("CARGO_PKG_VERSION"), option_env!("BUILD_SHA").map(|b| format!(" ({})", &b[..b.len().min(7)])).unwrap_or_default()) }

const LONG: Box_ = Box_ { long: true, max: 0, min: 0, required: false, placeholder: "", value: "" };
const SHORT: Box_ = Box_ { long: false, ..LONG };

// ---------- the panel and its forms ----------
pub const REPO: &str = "https://github.com/vibinator/echo-issue-bot/blob/main";
pub fn privacy_url() -> String { env("PRIVACY_URL").unwrap_or(format!("{REPO}/PRIVACY.md")) }
pub fn terms_url() -> String { env("TERMS_URL").unwrap_or(format!("{REPO}/TERMS.md")) }
pub fn panel(g: &str) -> Value {
    let list = issues::list(g);
    let count = |st: &[&str]| list.iter().filter(|x| st.contains(&x.status.as_str())).count();
    let own = articles::list(g).iter().filter(|a| !a.draft).count();
    let description = format!("Something not working? Let the developers know here.\n\n⚠️ **This bot is only for bugs** in the game, servers or website. It can't help with install issues, but **🔧 Install help** opens the install guides.\n\n\
📝 **Report a problem** – fill in one short form. If we know a fix, you'll see it before the report is sent.\n\n📋 **Known issues** – see or search what has already been reported and how it's going.\n• **{}** new – not started yet\n• **{}** being fixed\n• **{}** closed – fixed, can't reproduce or won't fix\n\n\
📌 **My issues** – follow your reports, see what the developers changed (🔴 = changed since you last looked), and add details.\n\n\
📚 **Quick fixes** – browse the answers to common problems (the ones that match are also shown when you report a problem).\n• **{}** built-in answers\n• **{own}** written by the team\n\n⚙️ **Settings** – turn update messages on or off, read the privacy notice and terms of use, or delete your data.\n\n🔒 _Only you can see what you open here._", count(&["new"]), count(&["in_progress"]), count(&["fixed", "cannot_reproduce", "wont_fix"]), KB.len());
    json!({ "embeds": [{ "color": 0x5865f2, "title": "Echo VR – Problem Tracker", "footer": { "text": format!("Bot {}", version_label()) }, "description": description }],
        "components": [row(vec![btn_in(BLUE, "report", "Report a problem", "📝"), btn("install", "Install help", "🔧"), btn("browse", "Known issues", "📋"), btn("mine", "My issues", "📌"), btn("kb:browse", "Quick fixes", "📚")]), row(vec![btn("settings", "Settings", "⚙️")])] })
}
pub const AREAS: [(&str, &str, &str, &str); 4] = [("Client", "The game itself (Client)", "🎮", "Graphics, sound, controls, menus, crashes"), ("Servers", "Servers", "📡", "Lag, high ping, getting disconnected"), ("Backend", "Backend", "⚙️", "Login, matchmaking, parties, friends"), ("Website", "Website", "🌐", "Something wrong on echovrce.com")];
fn platform_box(v: &str) -> Value { ask("platform", "Headset / platform (optional)", "", Box_ { max: 60, value: v, placeholder: if v.is_empty() { "e.g. Quest 3 via Link, Rift S, Index" } else { "" }, ..SHORT }) }
fn version_box(v: &str) -> Value { ask("version", "When did you last update / Version Number", "Optional", Box_ { max: 60, value: v, placeholder: if v.is_empty() { "e.g. 0.13.14, or last week" } else { "" }, ..SHORT }) }
fn links_box() -> Value { ask("links", "Links: screenshots, logs, videos (optional)", "YouTube, Imgur, Pastebin… up to 5. Only you and the developers can open them.", Box_ { max: 1000, placeholder: "https://…  (one per line)", ..LONG }) }
fn files_box() -> Value { labelled("Upload images, logs or videos (optional)", &if crate::trello::images() { format!("Up to 5, {} MB each. Only you and the developers see them; images also go on their Trello board.", *MAX_MB) } else { format!("Up to 5 files, {} MB each. Only you and developers can open them. Big videos: use a link.", *MAX_MB) }, json!({ "type": 19, "custom_id": "files", "min_values": 0, "max_values": 5, "required": false })) }
/// Everything in one go. Discord allows five fields, so links are pasted into the description and taken out again.
pub fn report_form() -> Value {
    let mut areas: Vec<Value> = AREAS.iter().map(|a| opt(a.0, a.1, a.2, a.3)).collect();
    areas.push(opt("unsure", "Not sure", "❓", "The developers will work it out"));
    modal("report:bug", "Report a problem", vec![
        ask("text", "What went wrong?", "Links stay private: only you and the developers can open them.", Box_ { max: 1000, required: true, min: 15, placeholder: "What happened, when, and how often? You can paste links here too.", ..LONG }),
        labelled("What is affected?", "Not sure? That's fine, pick the last one.", json!({ "type": 3, "custom_id": "area", "placeholder": "Pick one", "required": true, "options": areas })),
        platform_box(""), version_box(""), files_box()])
}
pub fn me_too_form(it: &Issue) -> Value { modal(format!("plus:{}", it.id), format!("I have this too · #{}", it.id), vec![ask("text", "Anything to add? (optional)", "", Box_ { max: 1000, ..LONG }), platform_box(""), version_box(""), links_box(), files_box()]) }
pub fn edit_form(r: &Report) -> Value {
    let v = |x: &Option<String>| x.clone().unwrap_or_default();
    let plain = |mut f: Value| { if let Some(o) = f["component"].as_object_mut() { o.shift_remove("placeholder"); } f };
    modal(format!("edit:{}", r.id), format!("Edit your report · #{}", r.issue_id), vec![ask("text", "What went wrong?", "", Box_ { max: 1000, required: true, min: 15, value: &r.text, ..LONG }), plain(platform_box(&v(&r.platform))), plain(version_box(&v(&r.version))), links_box(), files_box()])
}
pub fn evidence_form(r: &Report) -> Value { modal(format!("addevr:{}", r.id), "Add screenshots, logs or video", vec![links_box(), files_box()]) }
pub fn note_form(it: &Issue) -> Value { modal(format!("note:{}", it.id), format!("Send Response to Requester · #{}", it.id), vec![input("text", "Response to requester (empty = remove)", Box_ { max: 900, value: it.note().unwrap_or(""), placeholder: "Shown on the issue, and sent as a message to everyone who reported or follows it.", ..LONG })]) }
pub fn fixed_form(it: &Issue) -> Value {
    modal(format!("fixed:{}", it.id), format!("Mark fixed · #{}", it.id), vec![input("version", "Fixed in version (optional)", Box_ { max: 40, placeholder: "e.g. 0.13.15", value: it.fixed_version.as_deref().unwrap_or(""), ..SHORT }),
        input("text", "Response to requester (optional)", Box_ { max: 900, value: it.note().unwrap_or(""), placeholder: "Shown on the issue and sent to everyone who reported or follows it.", ..LONG })])
}
pub fn title_form(it: &Issue) -> Value {
    let mut c = vec![ask("title", "Title", "What players see in Known issues and on the board – say what goes wrong.", Box_ { max: 150, required: true, min: 5, value: &it.title, ..SHORT })];
    if it.kind != "install" {
        let o: Vec<Value> = categories().filter(|c| *c != INSTALL_CATEGORY).chain(["Other"]).map(|c| chosen(opt(c, c, "", ""), c == it.category)).collect();
        c.push(labelled("Category", "Leave as is to keep the current one.", json!({ "type": 3, "custom_id": "category", "required": false, "options": o })));
    }
    modal(format!("retitle:{}", it.id), format!("Edit #{}", it.id), c)
}
pub fn install_help() -> Value {
    let g = [("Standalone (no PC)", "🥽", "https://echovrce.com/install/standalone-quest", "install straight on your Quest"), ("Standalone (with PC)", "🔌", "https://echovrce.com/install/standalone-pcvr", "install on your Quest using a PC"), ("PCVR", "🖥️", "https://echovrce.com/install/pc-install", "install and play on your PC")];
    screen(format!("**🔧 Need help installing Echo VR?** Pick the guide for how you play:\n{}\n\n_If the website opens on its home page, press **Install Guide** there._", g.iter().map(|x| format!("{} **{}** – {}", x.1, x.0, x.3)).collect::<Vec<_>>().join("\n")), vec![], vec![row(g.iter().map(|x| link(x.2, x.0, x.1)).collect())])
}

// ---------- reporting ----------
pub fn already_fixed(it: &Issue) -> Value {
    let v = it.fixed_version.as_deref();
    let mut f = vec![field("Fixed in", v.map_or("The next update".into(), |v| format!("`{v}` (or newer)")), true)];
    if let Some(n) = it.note() { f.push(field("💬 Note from the developers", trunc(n, 1000), false)); }
    screen(format!("✅ **This looks like a problem that has already been fixed.**\n{}\nYour report has **not** been sent yet.", v.map_or("Check if it still happens after the next update.".into(), |v| format!("Update to version `{v}` (or newer) and check if it still happens."))),
        vec![json!({ "color": 0x2ecc71, "title": trunc(&format!("✅ Already fixed: #{} · {}", it.id, it.title), 256), "fields": f })],
        vec![row(vec![btn_in(GREEN, format!("fxok:{}", it.id), "That fixed it", "🎉"), btn(format!("fxsend:{}", it.id), "Still happening – send my report", "📝")])])
}
pub fn hint(title: String, h: &Hint, max: usize) -> Value { json!({ "color": 0xfee75c, "title": title, "description": trunc(&h.fix, max), "footer": { "text": format!("Source: {}", h.source) } }) }
pub fn quick_fixes(l: &[Hint]) -> Value {
    let one = l.len() == 1;
    let mut b = vec![btn_in(BLUE, "fxsend:fixes", "Send my report", "📝")];
    b.extend(l.iter().enumerate().map(|(n, h)| btn_in(GREEN, format!("faqok:bug:{}", h.id), if one { "That fixed it".into() } else { format!("Fix {} worked", n + 1) }, "✅")));
    screen(format!("💡 **{}.** Give {} a try first.\n⚠️ **Your report has not been sent yet** – if this doesn't help, press **Send my report**.", if one { "This may fix it" } else { "One of these may fix it" }, if one { "it" } else { "them" }),
        l.iter().enumerate().map(|(n, h)| hint(format!("{}{}", if one { "💡 ".into() } else { format!("{}. ", n + 1) }, trunc(&h.title, 200)), h, 1600)).collect(), vec![row(b)])
}
fn players(n: i64) -> String { format!("{n} player{}", s(n)) }
/// "Is it one of these?" – the player knows best.
pub fn same_menu(report: i64, l: &[Issue], placeholder: &str) -> Value {
    menu(format!("same:{report}"), placeholder, l.iter().map(|i| opt(i.id.to_string(), trunc(&format!("#{} {}", i.id, i.title), 100), status(&i.status).emoji, &trunc(&format!("{} · {} · {}", status(&i.status).label, i.category, players(i.reporters)), 100))).collect())
}
pub fn same_pick(r: &Report, l: &[Issue]) -> Value {
    let back = row(vec![btn(format!("trk:{}", r.issue_id), "Back", "⬅️")]);
    if l.is_empty() { return screen("There are no other issues to choose from yet.", vec![], vec![back]); }
    screen(format!("**Is your problem the same as one of these?** The most similar ones come first. Pick one to read it – nothing changes until you confirm.\n> {}", trunc(&squash(&r.text), 300)), vec![], vec![same_menu(r.id, l, "Pick an issue to read it…"), back])
}
/// What the picked issue is about, before anything is moved.
pub fn same_preview(r: &Report, it: &Issue) -> Value {
    let mut f = vec![field("Status", status_line(it), true), field("Players affected", reports::stats(it.id).1.to_string(), true)];
    if let Some(n) = it.note() { f.push(field("💬 Note from the developers", trunc(n, 1000), false)); }
    let mut e = json!({ "color": status(&it.status).color, "title": trunc(&format!("#{} · {}", it.id, it.title), 256), "fields": f });
    if let Some(x) = reports::earliest(it.id).filter(|x| !x.text.is_empty()) { e["description"] = json!(trunc(&x.text, 1000)); }
    screen(format!("**Is this the same problem as yours?** If so, your report is added to it, so the developers see everything in one place.{}", if it.status == "fixed" { "\n⚠️ This one is marked fixed. Say yes only if it still happens to you: that reopens it." } else { "" }), vec![e],
        vec![row(vec![btn_in(GREEN, format!("sameok:{}:{}", r.id, it.id), "Yes, same problem", "✅"), btn(format!("samepick:{}", r.id), "No, show the list", "↩️")])])
}

// ---------- known issues ----------
pub struct View { pub s: String, pub c: String, pub o: String, pub p: i64, pub q: String }
impl View { pub fn new(s: &str, c: &str, o: &str) -> Self { View { s: s.into(), c: c.into(), o: o.into(), p: 0, q: String::new() } } }
pub fn search_form(state: &str, q: &str) -> Value { modal(format!("bfq:{state}"), "Search known issues", vec![ask("q", "What are you looking for?", "Leave empty to see everything again.", Box_ { max: 40, value: q, placeholder: "e.g. microphone, #12", ..SHORT })]) }
/// Issues that contain every word; if there are none, the ones that come closest (true).
fn search(g: &str, list: Vec<Issue>, q: &str) -> (Vec<Issue>, bool) {
    let mut docs = issues::docs(g, None, 0);
    let texts: HashMap<i64, String> = docs.iter().map(|d| (d.id, d.text.to_lowercase())).collect();
    let ql = q.to_lowercase();
    let words: Vec<&str> = ql.split_whitespace().collect();
    let has = |i: &Issue, w: &str| if re!(r"^#\d+$").is_match(w) { w == format!("#{}", i.id) } else {
        format!("#{} {} {} {} ", i.id, i.title, i.category, i.note().unwrap_or("")).to_lowercase().contains(w) || texts.get(&i.id).is_some_and(|t| t.contains(w))
    };
    let exact: Vec<Issue> = list.iter().filter(|i| words.iter().all(|w| has(i, w))).cloned().collect();
    if !exact.is_empty() { return (exact, false); }
    let of: HashMap<i64, Issue> = list.into_iter().map(|i| (i.id, i)).collect();
    docs.retain(|d| of.contains_key(&d.id));
    for d in &mut docs { d.parts.clear(); d.text = format!("{} {}", of[&d.id].title, d.text); }
    (rank_docs(q, &docs).into_iter().filter(|r| r.2 > 0 && r.1 >= 0.1).map(|r| of[&r.0].clone()).collect(), true)
}
fn issue_option(it: &Issue, likely: bool) -> Value {
    opt(it.id.to_string(), trunc(&format!("#{} {}", it.id, it.title), 100), status(&it.status).emoji, &trunc(&format!("{}{} · {} · {} · {} players", if likely { "⭐ Likely duplicate · " } else { "" }, priority(&it.priority).label, status(&it.status).label, it.category, it.reporters), 100))
}
pub fn browse(i: &Click, v: &View) -> Value {
    let some = |x: &str| (x != "-").then(|| x.to_string());
    let (st, cat) = (some(&v.s).filter(|s| s != "open"), some(&v.c));
    let owner = match v.o.as_str() { "me" => Some(i.user.clone()), "unassigned" => Some("none".into()), _ => None };
    let mut list = issues::filtered(&i.guild, Filter { status: st.as_deref(), category: cat.as_deref(), owner: owner.as_deref() });
    if v.s == "open" { list.retain(|i| is_open(&i.status)); }
    let mut close = false;
    if !v.q.is_empty() { (list, close) = search(&i.guild, list, &v.q); }
    let (page, pages) = page_of(v.p, list.len(), 25);
    let shown: Vec<&Issue> = list.iter().skip(page * 25).take(25).collect();
    let tail = if v.q.is_empty() { String::new() } else { format!("|{}", v.q) };
    let pick = |id: String, hold: &str, cur: &str, o: Vec<Value>| menu(id, hold, o.into_iter().map(|o| { let on = o["value"] == cur; chosen(o, on) }).collect());
    let mut a = vec![opt("open", "Open issues", "📂", ""), opt("-", "Any status", "", "")];
    a.extend(STATUSES.iter().map(|s| opt(s.key, s.label, s.emoji, "")));
    let b: Vec<Value> = [opt("-", "Any category", "", "")].into_iter().chain(categories().chain(["Other"]).map(|c| opt(c, c, "", ""))).collect();
    let mut rows = vec![pick(format!("bfs:{}|{}{tail}", v.c, v.o), "Show: status", &v.s, a), pick(format!("bfc:{}|{}{tail}", v.s, v.o), "Show: category", &v.c, b)];
    if is_dev(i) { rows.push(pick(format!("bfo:{}|{}{tail}", v.s, v.c), "Show: who's on it", &v.o, vec![opt("-", "Anyone", "", ""), opt("unassigned", "Nobody yet", "🙈", ""), opt("me", "Assigned to me", "🙌", "")])); }
    if !shown.is_empty() { rows.push(menu(format!("bfv:{}|{}|{}|{page}{tail}", v.s, v.c, v.o), "Pick an issue to open…", shown.iter().map(|i| issue_option(i, false)).collect())); }
    let go = |p: i64| format!("bfp:{}|{}|{}|{p}{tail}", v.s, v.c, v.o);
    let mut nav = if pages > 1 { vec![off_if(btn(go(page as i64 - 1), "Previous", "⬅️"), page == 0), off_if(btn(go(page as i64 + 1), "Next", "➡️"), page + 1 >= pages)] } else { vec![] };
    nav.push(btn(format!("bfq:{}|{}|{}{tail}", v.s, v.c, v.o), "Search", "🔎"));
    if !v.q.is_empty() { nav.push(btn("browse", "Clear search", "✖️")); }
    rows.push(row(nav));
    let looked = if v.q.is_empty() { String::new() } else { format!("🔎 **“{}”** – {}", v.q, if close && !list.is_empty() { "nothing has all of those words, but these come close. " } else { "" }) };
    let n = list.len();
    let content = if n > 0 {
        format!("{looked}**{n}** {}{} found{}{}. Pick one to see the details.{}", if v.s == "open" { "open issue" } else { "issue" }, s(n as i64), if close { "" } else { " – the most important and most-reported are first" },
            if pages > 1 { format!(" (page {} of {pages}, showing {}–{})", page + 1, page * 25 + 1, page * 25 + shown.len()) } else { String::new() }, if v.s == "open" { " Fixed and closed issues are hidden – change **Show: status** to see them." } else { "" })
    } else { looked + if v.q.is_empty() { "No issues match those filters. Try choosing \"Any\" in one of the menus." } else { "nothing found. Try another word, or choose \"Any\" in one of the menus." } };
    screen(content, vec![], rows)
}

// ---------- my issues ----------
pub fn mine(i: &Click) -> Value {
    let mut tags: Vec<(i64, &str)> = vec![];
    for id in reports::by_user(&i.guild, &i.user).iter().map(|r| r.issue_id) { if !tags.iter().any(|t| t.0 == id) { tags.push((id, "📝 Your report")); } }
    for id in watchers::for_user(&i.guild, &i.user) { if !tags.iter().any(|t| t.0 == id) { tags.push((id, "🔔 Following")); } }
    let mut l: Vec<(bool, Issue, &str)> = tags.into_iter().filter_map(|(id, t)| issues::get(id).map(|i| (i, t))).map(|(it, t)| (seen::unread(&it, &i.user), it, t)).collect();
    l.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated_at.cmp(&a.1.updated_at)));
    l.truncate(25);
    let off = prefs::dm_off(&i.user);
    let dms = row(vec![btn("settings", "Settings", "⚙️")]);
    if l.is_empty() { return screen("You haven't sent or followed any reports yet. Press **Report a problem** on the panel, or 🔔 **Follow** on any issue to get updates.", vec![], vec![dms]); }
    let unread = l.iter().filter(|x| x.0).count();
    let options = l.iter().map(|(new, it, tag)| opt(it.id.to_string(), trunc(&format!("{}#{} {}", if *new { "🔴 " } else { "" }, it.id, it.title), 100), status(&it.status).emoji, &trunc(&format!("{}{tag} · {} · {}", if *new { "Changed since you looked · " } else { "" }, status(&it.status).label, priority(&it.priority).label), 100))).collect();
    screen(format!("**📌 My issues** ({}) – pick one to see how it's going, add details or edit it.{}\nUpdate messages: **{}** – change this in **Settings**.", l.len(), if unread > 0 { format!("\n🔴 **{unread}** changed since you last looked (a new status or a note from the developers) – marked below.") } else { String::new() }, if off { "off 🔕" } else { "on 🔔" }),
        vec![], vec![menu("mine_view", "Open one…", options), dms])
}
/// One person's view of an issue: its status, their report, the history, and what they can do.
pub fn track(i: &Click, it: &Issue) -> Value {
    seen::mark(it.id, &i.user);
    let (st, pr) = (status(&it.status), priority(&it.priority));
    let own = reports::latest_by(it.id, &i.user);
    let (total, users) = reports::stats(it.id);
    let files = own.as_ref().map_or(0, |r| evidence::for_report(r.id).len());
    let mut f = vec![field("Status", status_line(it), true), field("Priority", format!("{} {}", pr.emoji, pr.label), true), field("Who's on it", it.owner_id.as_ref().map_or("_nobody yet_".into(), |o| person(o, &it.guild_id)), true), field("Players affected", users.to_string(), true)];
    if let Some(r) = &own {
        let meta: String = [&r.platform, &r.version].into_iter().flatten().map(|x| format!(" · {x}")).collect();
        f.push(field(format!("Your report{}{meta}{}", if r.edited_at.is_some() { " (edited)" } else { "" }, if files > 0 { format!(" · 📎 {files}") } else { String::new() }), trunc(&r.text, 1000), false));
    }
    if let Some(n) = it.note() { f.push(field("💬 Note from the developers", trunc(n, 1024), false)); }
    f.push(field("📜 Timeline", timeline(it.id, false, 8), false));
    let mut rows = vec![];
    let mut nav = vec![btn("mine:back", "Back", "⬅️")];
    if let Some(r) = &own {
        let mut b = vec![btn(format!("edit:{}", r.id), "Edit my report", "✏️"), btn(format!("addevr:{}", r.id), "Add screenshots / logs", "📎")];
        if files > 0 { b.push(btn(format!("evview:{}", r.id), format!("My attachments ({files})"), "🖼️")); }
        b.push(btn(format!("wd:{}", r.id), "Withdraw", "🗑️"));
        rows.push(row(b));
        if total > 1 { nav.push(btn(format!("splitask:{}", r.id), "Make it a separate issue", "↩️")); }
        if total > 1 || !worked_on(it) { nav.push(btn(format!("samepick:{}", r.id), "Same as another issue", "🔗")); }
    } else {
        let on = watchers::has(it.id, &i.user);
        nav.push(btn(format!("follow:{}", it.id), if on { "Unfollow" } else { "Follow" }, if on { "🔕" } else { "🔔" }));
    }
    rows.push(row(nav));
    screen("", vec![json!({ "color": st.color, "title": trunc(&format!("{} #{} · {}", pr.emoji, it.id, it.title), 256), "fields": f })], rows)
}

// ---------- merging, removing, duplicates ----------
pub fn merge_menu(it: &Issue) -> Option<Value> {
    let score: HashMap<i64, f64> = related(it, 100, 0.0).into_iter().collect();
    let of = |i: &Issue| score.get(&i.id).copied().unwrap_or(0.0);
    let mut l: Vec<Issue> = issues::list(&it.guild_id).into_iter().filter(|x| x.id != it.id).collect();
    l.sort_by(|a, b| of(b).total_cmp(&of(a)));
    (!l.is_empty()).then(|| screen(format!("Merge **#{} – {}** into which issue? You'll be asked to confirm before anything changes. ⭐ marks issues that look alike.", it.id, trunc(&it.title, 80)), vec![],
        vec![menu(format!("mergeto:{}", it.id), "Choose the issue to keep…", l.iter().take(25).map(|x| issue_option(x, of(x) >= 0.12)).collect())]))
}
pub fn confirm_merge(a: &Issue, b: &Issue) -> Value {
    let st = status(&b.status);
    let told = if b.status == "new" { String::new() } else { format!("\n• Everyone who reported #{} is messaged that it is **{}**{}", a.id, st.label, b.fixed_version.as_ref().filter(|_| b.status == "fixed").map(|v| format!(" in `{v}`")).unwrap_or_default()) };
    screen(format!("**Merge #{0} into #{1}?**\n🗑️ **#{0}** – {2} _({3}, {4})_\n➜ ✅ **#{1}** – {5} _({6}, {7})_\n• #{0}'s reports, attachments and followers move to #{1}; #{0} disappears from Known issues and its developer thread is archived{told}\n• This can't be undone (a single report can still be split out again later).",
        a.id, b.id, trunc(&a.title, 80), players(reports::stats(a.id).1), status(&a.status).label, trunc(&b.title, 80), players(reports::stats(b.id).1), st.label), vec![],
        vec![row(vec![btn_in(RED, format!("mergeok:{}:{}", a.id, b.id), "Yes, merge them", "🔀"), btn(format!("mergeno:{}", a.id), "Pick another issue", "↩️"), btn("mergecancel", "Cancel", "✖️")])])
}
pub fn confirm_remove(it: &Issue, r: &Report) -> Value {
    let others = reports::stats(it.id).0 - 1;
    let ev = evidence::for_report(r.id).len() as i64;
    screen(format!("**Remove this report from #{} – {}?**\n> {}\nBy {} · <t:{}:f>{}\n{}\nThe reporter is not messaged. This can't be undone.", it.id, trunc(&it.title, 80), trunc(&squash(&r.text), 300), if r.user_id == "0" { "a removed user".into() } else { format!("<@{}>", r.user_id) }, r.created_at / 1000,
        if ev > 0 { format!(" · {ev} attachment{} (deleted with it)", s(ev)) } else { String::new() }, if others > 0 { format!("The issue stays, with {others} other report{}.", s(others)) } else { format!("⚠️ **It is the only report, so the whole issue #{} is deleted with it** – status, note and history included.", it.id) }), vec![],
        vec![row(vec![btn_in(RED, format!("rmok:{}:{}", it.id, r.id), if others > 0 { "Yes, remove it" } else { "Yes, delete the issue" }, "🗑️"), btn(format!("rmpick:{}", it.id), "Pick another report", "↩️"), btn("rmcancel", "Cancel", "✖️")])])
}
pub async fn duplicates(i: &Click, skipped: &HashSet<(i64, i64)>) -> Value {
    let l: Vec<_> = crate::service::duplicate_review(&i.guild).await.into_iter().filter(|p| !skipped.contains(&(p.a, p.b))).collect();
    let back = btn("dev:menu", "Developer menu", "⬅️");
    let Some((p, a, b)) = l.first().and_then(|p| Some((p, issues::get(p.a)?, issues::get(p.b)?))) else { return screen("🎉 Nothing left to review – no issues look like duplicates right now.", vec![], vec![row(vec![back])]) };
    let sum = |it: &Issue, tag: &str| {
        let last = reports::for_issue(it.id).first().map(|r| format!("\n> {}", trunc(&squash(&r.text), 300))).unwrap_or_default();
        json!({ "color": status(&it.status).color, "title": trunc(&format!("{tag} · #{} {}", it.id, it.title), 256), "description": format!("{} · {} · {}{last}", it.category, status(&it.status).label, players(reports::stats(it.id).1)) })
    };
    screen(format!("**Are these two the same problem?** ({} pair{} to review · {})\n**Merge** combines them, **Keep separate** remembers they're different, **Skip** decides later.", l.len(), s(l.len() as i64), if p.meaning > p.score { "described differently, but they seem to mean the same".into() } else { format!("the wording is about {}% alike", pct(p.score)) }),
        vec![sum(&a, "A"), sum(&b, "B")], vec![row(vec![btn_in(GREEN, format!("dupm:{}:{}", p.a, p.b), "Merge", "🔀"), btn(format!("dupk:{}:{}", p.a, p.b), "Keep separate", "↔️"), btn(format!("dups:{}:{}", p.a, p.b), "Skip", "⏭️"), back])])
}
pub fn keep_separate(g: &str, a: i64, b: i64) { decisions::keep_separate(g, a, b); }

// ---------- settings, and the developer tools ----------
/// Everyone's own settings. Developers and article editors also find their tools here; the public panel shows nothing of them.
pub fn my_settings(i: &Click) -> Value {
    let off = prefs::dm_off(&i.user);
    let mut rows = vec![row(vec![if off { btn("dm:toggle", "Turn update messages on", "🔔") } else { btn("dm:toggle", "Turn update messages off", "🔕") }, btn("legal:privacy", "Data & privacy", "🔒"), btn("legal:terms", "Terms of use", "📜"), btn_in(RED, "legal:erase", "Delete my data", "🗑️")])];
    if is_dev(i) { rows.push(row(vec![btn_in(BLUE, "dev:menu", "Developer tools", "🛠️")])); } else if can_edit_articles(i) { rows.push(row(vec![btn_in(BLUE, "dev:articles", "Knowledge articles", "📚")])); }
    let (sign, state, what) = if off { ("🔕", "off", "The bot doesn't message you.") } else { ("🔔", "on", "The bot messages you when something changes on an issue you reported or follow.") };
    screen(format!("**⚙️ Settings**\n\n{sign} **Update messages: {state}**\n{what}\n\n🔒 **Your data**\nSee what is stored and who can see it, or delete everything you sent."), vec![], rows)
}
pub const DEV_TOOLS: [(&str, &str, &str, &str); 4] = [("dev:digest", "Preview the weekly digest", "📊", "It is posted in the developer hub every week"), ("dev:export", "Export CSV", "📤", "All issues and reports as spreadsheet files"), ("dev:backup", "Back up now", "💾", "Save a copy of the database"), ("dev:threads", "Process previous issues into threads", "🧵", "Make missing threads and refresh the existing ones")];
pub const ART_MORE: [(&str, &str, &str, &str); 2] = [("art:test", "Test matching", "🧪", "See what a player would be shown for a sentence"), ("art:all:0", "View all knowledge", "📖", "Your articles and the built-in answers together")];
pub const CARD_MORE: [&str; 10] = ["merge", "rmrep", "retitle", "mkart", "lkart", "history", "plus", "follow", "editmine", "addev"];
fn more(id: &str, hold: &str, l: &[(&str, &str, &str, &str)]) -> Value { menu(id, hold, l.iter().map(|x| opt(x.0, x.1, x.2, x.3)).collect()) }
pub fn dev_menu(g: &str) -> Value {
    let days = settings::of(g).stale_days;
    let list = issues::list(g);
    let quiet: HashSet<i64> = list.iter().filter(|x| x.status == "in_progress" && x.updated_at < now() - days * 86_400_000).map(|x| x.id).collect();
    let fresh = list.iter().filter(|x| x.status == "new").count();
    let urgent = list.iter().filter(|x| is_open(&x.status) && ["critical", "high"].contains(&x.priority.as_str())).count();
    let waiting = issues::follow_ups(g).iter().filter(|x| !quiet.contains(x)).count();
    let mut l = vec![];
    if fresh > 0 { l.push(format!("🆕 **{fresh}** new issue{} not started yet", s(fresh as i64))); }
    if !quiet.is_empty() { l.push(format!("⏳ **{}** quiet for {days}+ days", quiet.len())); }
    if waiting > 0 { l.push(format!("💬 **{waiting}** where a player wrote again after your last reply")); }
    if urgent > 0 { l.push(format!("🔴 **{urgent}** open with high or critical priority")); }
    let trello = crate::trello::trouble().map(|(t, e)| format!("\n🔌 **Trello has not been syncing** since <t:{}:R>, and nothing is lost: it catches up once this is solved.\n> {}", t / 1000, trunc(&e, 300))).unwrap_or_default();
    screen(format!("**🛠️ Developer menu** · bot {} – only you can see this.\n{}{trello}", version_label(), if l.is_empty() { "✅ Nothing needs attention right now.".into() } else { format!("⚠️ **Needs attention:** {}", l.join(" · ")) }), vec![], vec![
        row(vec![btn_in(if fresh + quiet.len() + waiting > 0 { RED } else { GREY }, "dev:board", if fresh > 0 { format!("Board ({fresh} new)") } else { "Board".into() }, "📌"), btn("dev:dups", "Review duplicates", "🔍"), btn("dev:articles", "Knowledge articles", "📚"), btn("dev:settings", "Bot settings", "⚙️"), btn("settings", "Back", "⬅️")]),
        more("dev:tools", "More tools…", &DEV_TOOLS)])
}
pub fn article_menu() -> Value { screen("**📚 Knowledge article editor** – only you can see this. You can create, edit, disable and delete the answers players are shown, and see how well they work.", vec![], vec![row(vec![btn_in(BLUE, "dev:articles", "Knowledge articles", "📚")])]) }
pub fn settings_screen(g: &str) -> Value {
    let c = settings::of(g);
    let role = |r: Option<String>, none: &str| r.map_or(none.into(), |r| format!("<@&{r}>"));
    let pick = |id: &str, hold: &str, cur: f64, l: &[(&str, f64, &str)]| menu(id, hold, l.iter().map(|x| chosen(opt(x.1.to_string(), x.0, "", x.2), (x.1 - cur).abs() < 0.001)).collect());
    let mut hub = json!({ "type": 8, "custom_id": "set_devch", "placeholder": "Developer hub: live board, alerts, digest, issue threads (developers only)", "channel_types": [0], "min_values": 0, "max_values": 1 });
    if let Some(h) = &c.dev_channel_id { hub["default_values"] = json!([{ "id": h, "type": "channel" }]); }
    screen(format!("**⚙️ Bot settings** – pick a value from any menu below; it saves straight away.\n• Grouping: reports are grouped when they're at least **{}% alike**\n• Quiet issues: flagged after **{} days** without activity\n• Pause between a player's reports: **{}**\n\
• Who can send reports: {} _(change with `/setup`)_ · developers can change an issue's status\n• Who can edit knowledge articles: developers{} _(editor role: `/setup article_role:`)_\n• Closed issues are {} _(change with `/setup retention_days:`)_\n• Automatic merging: {}\n\
• Developer hub (live board, alerts, weekly digest and one thread per open issue – keep it developers-only): {}",
        pct(c.threshold), c.stale_days, if c.cooldown_sec > 0 { format!("{} seconds", c.cooldown_sec) } else { "none".into() }, role(reporter_role(g), "_everyone_"), article_role(g).map(|r| format!(" and <@&{r}>")).unwrap_or_default(),
        if c.retention_days > 0 { format!("deleted after **{} days** without activity", c.retention_days) } else { "**kept** until deleted by hand".into() },
        if c.auto_merge != 0 { "**on** – New issues that are 80%+ alike and nobody has started on are merged every hour (the older one is kept)" } else { "**off** – duplicates are only merged by hand (Review duplicates)" },
        c.dev_channel_id.as_ref().map_or("_not set_".into(), |h| format!("<#{h}> _(clear the menu below to remove it)_"))), vec![], vec![
        pick("set_thr", "How alike must reports be to group together?", c.threshold, &[("Strict – fewer groups", 0.35, "Keeps more reports as separate issues"), ("Balanced", 0.25, "Recommended"), ("Loose – more groups", 0.18, "Groups similar reports more eagerly")]),
        pick("set_stale", "Flag issues that go quiet after…", c.stale_days as f64, &[("3 days", 3.0, ""), ("7 days", 7.0, ""), ("14 days", 14.0, ""), ("30 days", 30.0, "")]),
        pick("set_cd", "Pause between one player's reports", c.cooldown_sec as f64, &[("No pause", 0.0, ""), ("30 seconds", 30.0, ""), ("1 minute", 60.0, ""), ("5 minutes", 300.0, "")]),
        pick("set_auto", "Merge near-identical new issues automatically?", c.auto_merge as f64, &[("Off – merge duplicates by hand", 0.0, "Use Review duplicates in the Developer menu"), ("On – merge 80%+ alike New issues every hour", 1.0, "Only issues nobody has started on; the older one is kept")]), row(vec![hub])])
}

// ---------- knowledge articles ----------
fn pager(id: &str, page: usize, pages: usize) -> Option<Value> { (pages > 1).then(|| row(vec![off_if(btn(format!("{id}:{}", page as i64 - 1), "Previous", "◀️"), page == 0), off_if(btn(format!("{id}:{}", page + 1), "Next", "▶️"), page + 1 >= pages)])) }
/// Everything players may read: the server's own articles first.
pub fn readable(g: &str) -> Vec<Hint> {
    articles::published(g).iter().map(|a| Hint { id: format!("a:{}", a.id), title: a.title.clone(), fix: article_text(a), source: "Written by this server's team".into(), score: 0.0, custom: true })
        .chain(KB.iter().map(|e| Hint { id: e.key.clone(), title: e.title.into(), fix: e.fix.into(), source: e.source.into(), score: 0.0, custom: false })).collect()
}
pub fn kb_browse(i: &Click, page: i64) -> Value {
    let all = readable(&i.guild);
    let (page, pages) = page_of(page, all.len(), 25);
    let own = all.iter().filter(|e| e.custom).count();
    let mut rows = vec![menu(format!("kbv:{page}"), "Pick a problem to read the fix…", all.iter().skip(page * 25).take(25).map(|e| opt(e.id.clone(), trunc(&e.title, 100), if e.custom { "📚" } else { "💡" }, if e.custom { "Written by this server's team" } else { "Built-in answer" })).collect())];
    rows.extend(pager("kbp", page, pages));
    let mut b = vec![btn_in(BLUE, "report", "Report a problem", "📝")];
    if can_edit_articles(i) { b.push(btn("dev:articles", "Manage articles", "🛠️")); }
    rows.push(row(b));
    screen(format!("**📚 Knowledge articles** – {} quick fixes for common problems: **{own}** written by this server's team (📚) and **{}** built-in (💡).{}\nPick one to read the fix. If none fits, press **Report a problem**.", all.len(), all.len() - own, page_text(page, pages)), vec![], rows)
}
fn page_text(page: usize, pages: usize) -> String { if pages > 1 { format!(" Page {} of {pages}.", page + 1) } else { String::new() } }
pub fn kb_show(h: &Hint, page: i64) -> Value { screen("", vec![hint(format!("💡 {}", trunc(&h.title, 250)), h, 4000)], vec![row(vec![btn(format!("kbp:{page}"), "Back to the list", "⬅️"), btn("report", "Didn't help – report a problem", "📝")])]) }
#[derive(Default)]
pub struct Draft { pub title: String, pub symptoms: String, pub phrases: String, pub body: String, pub link: String }
pub fn article_form(id: Option<i64>, d: &Draft) -> Value {
    modal(format!("art:save:{}", id.map_or("new".into(), |i| i.to_string())), if id.is_some() { "Edit article" } else { "New knowledge article" }, vec![
        input("title", "Article title", Box_ { max: 100, required: true, value: &d.title, ..SHORT }),
        input("symptoms", "How players describe it (one per line)", Box_ { max: 1000, required: true, value: &d.symptoms, placeholder: "game crashes when I join\nblack screen after the logo", ..LONG }),
        input("phrases", "Exact error text (optional, one per line)", Box_ { max: 500, value: &d.phrases, ..LONG }),
        input("body", "The answer / fix players should try", Box_ { max: 1500, required: true, value: &d.body, ..LONG }), input("link", "Link for more info (optional)", Box_ { max: 200, value: &d.link, ..SHORT })])
}
pub fn may_delete(i: &Click, a: &Article) -> bool { is_dev(i) || a.created_by.as_ref() == Some(&i.user) }
fn doing(g: &str, key: &str) -> Value { let x = kb_stats::get(g, key); field("How it's doing", format!("Viewed {}× · ✅ fixed it {}× · 🙅 not their problem {}× · 📝 sent a report anyway {}×", x.shown, x.helped, x.denied, x.filed), false) }
pub fn article_view(a: &Article, may_delete: bool) -> Value {
    let mut f = vec![field("Matches players who write", trunc(&a.symptoms, 1024), false)];
    if let Some(p) = a.phrases.as_ref().filter(|p| !p.is_empty()) { f.push(field("Always matches this exact text", trunc(p, 1024), false)); }
    f.extend([field("Answer players see", trunc(&article_text(a), 1024), false), doing(&a.guild_id, &format!("a:{}", a.id))]);
    let mut e = json!({ "color": if a.draft { 0x3498db } else if a.enabled { 0xfee75c } else { 0x95a5a6 }, "title": format!("📚 {}{}", trunc(&a.title, 240 - 40), if a.draft { " (draft – players can't see it yet)" } else if a.enabled { "" } else { " (disabled)" }), "fields": f });
    if a.draft { e["footer"] = json!({ "text": format!("Proposed from the fix for issue #{}. Check the wording, then press Publish.", a.source_issue_id.map_or("?".into(), |i| i.to_string())) }); }
    let id = |k: &str| format!("art:{k}:{}", a.id);
    let mut b = vec![btn(id("edit"), "Edit", "✏️"), if a.draft { btn_in(GREEN, id("tog"), "Publish", "✅") } else { btn(id("tog"), if a.enabled { "Disable" } else { "Enable" }, if a.enabled { "⏸️" } else { "▶️" }) }];
    if may_delete { b.push(btn(id("del"), "Delete", "🗑️")); }
    b.push(btn("art:back", "Back", "⬅️"));
    screen("", vec![e], vec![row(b)])
}
pub fn articles_screen(g: &str, page: i64) -> Value {
    let all = articles::list(g);
    let (page, pages) = page_of(page, all.len(), 25);
    let l: Vec<&Article> = all.iter().skip(page * 25).take(25).collect();
    let mut rows = vec![];
    if !l.is_empty() { rows.push(menu("art_pick", if pages > 1 { format!("Open an article… ({}–{} of {})", page * 25 + 1, page * 25 + l.len(), all.len()) } else { "Open an article…".into() }, l.iter().map(|a| { let x = kb_stats::get(g, &format!("a:{}", a.id)); opt(a.id.to_string(), trunc(&a.title, 100), "", &trunc(&format!("{} · shown {} · helped {} · denied {}", if a.enabled { "on" } else { "off" }, x.shown, x.helped, x.denied), 100)) }).collect())); }
    let drafts = articles::drafts(g).len();
    let mut b = vec![btn_in(GREEN, "art:new", "New article", "➕")];
    if drafts > 0 { b.push(btn_in(BLUE, "art:drafts", format!("Drafts to review ({drafts})"), "📝")); }
    b.extend([btn("art:stats", "Results", "📊"), btn("dev:menu", "Developer menu", "⬅️")]);
    rows.extend([row(b), more("art:more", "More…", &ART_MORE)]);
    rows.extend(pager("art:page", page, pages));
    screen(format!("**📚 Knowledge articles** – {} of your own, plus {} built-in answers.{}\nBefore anyone sends a report, they see a list of known problems (your articles first, and the closest matches to what they typed are moved to the top, even with typos). **Results** shows which answers actually help, and **More… → Test matching** shows what a player would see for a sample sentence.", all.len(), KB.len(), page_text(page, pages)), vec![], rows)
}
/// Your own articles (also the disabled ones), then the built-in answers.
pub fn all_knowledge(g: &str, page: i64) -> Value {
    let own = articles::list(g);
    let all: Vec<(String, &str, Option<&Article>)> = own.iter().map(|a| (a.id.to_string(), a.title.as_str(), Some(a))).chain(KB.iter().map(|e| (e.key.clone(), e.title, None))).collect();
    let (page, pages) = page_of(page, all.len(), 10);
    let l: Vec<_> = all.iter().skip(page * 10).take(10).collect();
    let what = |a: &Option<&Article>| match a { None => "built-in answer", Some(a) if a.draft => "your article · draft", Some(a) if !a.enabled => "your article · off", _ => "your article" };
    let mut rows = vec![menu("art_pick", format!("Open an article… ({}–{} of {})", page * 10 + 1, page * 10 + l.len(), all.len()), l.iter().map(|e| opt(e.0.clone(), trunc(e.1, 100), if e.2.is_some() { "📚" } else { "💡" }, what(&e.2))).collect())];
    rows.extend(pager("art:all", page, pages));
    rows.push(row(vec![btn("art:back", "Back", "⬅️")]));
    let lines = l.iter().map(|e| match e.2 { None => format!("💡 {}", trunc(e.1, 90)), Some(a) => format!("📚 **{}**{}", trunc(e.1, 90), if a.draft { " _(draft)_" } else if a.enabled { "" } else { " _(disabled)_" }) }).collect::<Vec<_>>().join("\n");
    screen("", vec![json!({ "color": 0xfee75c, "title": format!("📖 All knowledge – {} of your own, {} built-in{}", own.len(), KB.len(), if pages > 1 { format!(" · page {} of {pages}", page + 1) } else { String::new() }), "description": lines, "footer": { "text": "📚 = your article (editable) · 💡 = built-in answer (read-only)" } })], rows)
}
pub fn built_in_view(g: &str, e: &Answer) -> Value {
    let at = articles::list(g).len() + KB.iter().position(|x| x.key == e.key).unwrap_or(0);
    screen("", vec![json!({ "color": 0x5865f2, "title": format!("💡 {}", trunc(e.title, 240)), "fields": [field("Answer players see", trunc(e.fix, 1024), false), doing(g, &e.key)], "footer": { "text": format!("Built-in answer – it can't be edited. Source: {}", e.source) } })], vec![row(vec![btn(format!("art:all:{}", at / 10), "Back", "⬅️")])])
}
pub fn drafts_screen(g: &str) -> Value {
    let l = articles::drafts(g);
    let mut rows = vec![];
    if !l.is_empty() { rows.push(menu("art_pick", "Open a draft to review…", l.iter().take(25).map(|a| opt(a.id.to_string(), trunc(&a.title, 100), "", &format!("from the fix for issue #{}", a.source_issue_id.unwrap_or(0)))).collect())); }
    rows.push(row(vec![btn("art:back", "Back", "⬅️")]));
    screen(if l.is_empty() { "🎉 No drafts waiting – every proposed answer has been reviewed." } else { "**📝 Drafts to review** – answers proposed from issues that were marked fixed. Players can't see them until you press **Publish**. Open one to edit the wording, publish it, or delete it." }, vec![], rows)
}
pub fn article_stats(g: &str) -> Value {
    let l = kb_stats::for_guild(g).iter().filter(|x| x.shown > 0).take(15).map(|x| format!("**{}** — viewed {}× · ✅ {} · 🙅 {} · 📝 {}{}", trunc(&answer_title(&x.article_id), 60), x.shown, x.helped, x.denied, x.filed, if is_weak(x) { " ⚠️ not helping" } else { "" })).collect::<Vec<_>>().join("\n");
    let n = weak_answers(g).len();
    let it = if n == 1 { "it" } else { "them" };
    let advice = if n > 0 { format!("⚠️ **{n} answer{} may need a rewrite** – most people who see {it} say it's not their problem or still send a report. Make the \"how players describe it\" text more specific, or switch {it} off.\n\n", s(n as i64)) } else { String::new() };
    screen("", vec![json!({ "color": 0x5865f2, "title": "📊 How suggestions are doing", "description": trunc(&(advice + if l.is_empty() { "_No answers have been viewed yet._" } else { &l }), 4000), "footer": { "text": "✅ = \"That fixed it\" · 🙅 = \"That's not my problem\" · 📝 = \"Didn't help – send a report\"" } })], vec![row(vec![btn("art:back", "Back", "⬅️")])])
}

// ---------- data & privacy (the full texts are PRIVACY.md and TERMS.md) ----------
fn contact(g: &str) -> String { settings::of(g).dev_role_id.map_or("a server moderator".into(), |r| format!("a member of <@&{r}> in this server")) }
pub fn privacy(g: &str) -> Value {
    let days = settings::of(g).retention_days;
    let trello = crate::trello::enabled();
    let d = format!("This community tool helps developers collect, group and fix problems with Echo VR. It is run by this server, not by Discord.\n\n**What is stored (in this server)**\n• Your Discord user ID and the issues you report or follow\n• What you write: description, what is affected, headset/platform, last update / version number\n• Links you add, and files you upload (screenshots, logs, video) – these are saved privately on the server that runs this bot, **not** posted in any channel\n• When you reported or edited, your name in this server (saved only if you report), your DM preference, and each issue's status history\n\n\
**Why:** to group and fix problems, show you progress, and DM you when an issue you reported or follow changes. Nothing else.\n\n**Who can see it:** anyone in the server who opens **Known issues** can see the issue title, the text of its reports and your name. **Your attachments and links are visible only to you (the person who sent the report) and the developers**, and the bot checks that each time they are opened. Text in screenshots is read by the bot itself, on its own server (never sent to an outside service), to suggest known fixes; that text is stored with the screenshot, is visible only to you and the developers, and is deleted with it. Developers also see a CSV export that includes user IDs.\n\n\
{}**Not done:** no selling{}, no ads, no third-party analytics, no AI training. Matching uses simple word similarity run on our own server.\n\n**How long:** until you erase it or developers delete it{}.\n\n**Your choices:** ✏️ edit or 🗑️ withdraw a report under **My issues**; 🔕 turn DMs off in **Settings**; or erase everything below.\n\n\
⚠️ **Don't submit** passwords, tokens, payment details or other people's personal info. Logs can contain your Windows user name or IP address – remove it before uploading.\n\nQuestions or requests: ask {}.",
        if trello { format!("**Trello:** game bugs (not install issues) are copied to the developers' Trello board: the title, status, category, number of players, **what players wrote (with headset and version) and answered**, and **the Discord username and user ID of whoever reported it first**. {}\n\n", if crate::trello::images() { "**Images you attach** are put on it too; other files and links are not." } else { "Not attachments or links." }) } else { String::new() }, if trello { "" } else { " or sharing" },
        if days > 0 { format!("; closed issues are deleted automatically after **{days} days** without activity") } else { String::new() }, contact(g));
    screen("", vec![json!({ "color": 0x5865f2, "title": "🔒 Data & privacy", "description": d, "footer": { "text": "Not affiliated with or endorsed by Discord." } })], vec![row(vec![link(&privacy_url(), "Full policy", "📄"), btn("legal:terms", "Terms of use", "📜"), btn_in(RED, "legal:erase", "Delete my data", "🗑️"), btn("settings", "Settings", "⚙️")])])
}
pub fn terms(g: &str) -> Value {
    screen("", vec![json!({ "color": 0x5865f2, "title": "📜 Terms of use", "description": format!("By sending a report or using this tool you agree to:\n\n• Report real problems with Echo VR, in good faith. No spam, jokes, advertising or repeated duplicate reports.\n• Follow [Discord's Terms of Service](https://discord.com/terms) and [Community Guidelines](https://discord.com/guidelines). No hateful, sexual, harassing, illegal or malicious content, and no links to malware or scams.\n• Only upload files you own or may share, with personal information removed.\n• Accept that developers may edit, merge, reprioritise, close or remove issues and reports, and may restrict access to anyone who misuses the tool.\n• Understand that reports are visible to people who can see the issue channel, and that sending a report is not a promise of a fix or a reply.\n\nThis is a community-run tool provided as is. It is not made or endorsed by Discord. See the **Data & privacy** notice for how your information is handled.\n\nQuestions: ask {}.", contact(g)) })],
        vec![row(vec![link(&terms_url(), "Full terms", "📄"), btn("legal:privacy", "Data & privacy", "🔒")])])
}
pub fn erase() -> Value { screen("**Delete all my data in this server?**\nThis removes your reports, attachments you uploaded, follows and settings. If yours is the only report on an issue developers have already worked on, the issue stays but your details are removed from it. This can't be undone. DMs already sent can't be recalled.", vec![], vec![row(vec![btn_in(RED, "legal:eraseok", "Yes, delete my data", "🗑️"), btn("legal:privacy", "Cancel", "✖️").as_object().map(|o| { let mut o = o.clone(); o.shift_remove("emoji"); Value::Object(o) }).unwrap()])]) }
