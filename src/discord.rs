//! Talking to Discord: requests (with its rate limits), what is known about channels and roles, and answering clicks.
use crate::net::HTTP;
use crate::util::{env, env_num, now, sleep, strs};
use futures_util::future::LocalBoxFuture;
use reqwest::Method;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;

#[derive(Debug, Clone, Default)]
pub struct Fail {
    /// Discord's own error number (50013 = Missing Permissions…), 0 when there is none.
    pub code: i64,
    pub status: u16,
    pub msg: String,
    /// Permissions the bot lacks, as Discord's settings call them.
    pub missing: Vec<&'static str>,
    /// Discord allows no more renames of this thread for this many ms.
    pub limited_ms: u64,
    /// The person has already been told.
    pub done: bool,
    /// Discord could not be reached at all.
    pub net: bool,
}
impl Fail { pub fn new(msg: impl Into<String>) -> Self { Fail { msg: msg.into(), ..Default::default() } } }
impl std::fmt::Display for Fail { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str(&self.msg) } }
pub type R<T = ()> = Result<T, Fail>;
pub struct File { pub name: String, pub data: Vec<u8> }

static API: LazyLock<String> = LazyLock::new(|| env("DISCORD_API").unwrap_or("https://discord.com/api/v10".into()));
static TOKEN: LazyLock<String> = LazyLock::new(|| env("DISCORD_TOKEN").unwrap_or_default());

#[derive(Default)]
struct Guild { name: String, roles: HashMap<String, u64>, mine: Vec<String>, owner: String }
#[derive(Default)]
struct State { app: String, me: String, channels: HashMap<String, Value>, guilds: HashMap<String, Guild>, wait: HashMap<String, i64>, dms: HashMap<String, String> }
thread_local! { static S: RefCell<State> = RefCell::default(); }

pub fn me() -> String { S.with_borrow(|s| s.me.clone()) }
pub fn app() -> String { S.with_borrow(|s| s.app.clone()) }
pub fn set_me(app: &str, me: &str) { S.with_borrow_mut(|s| { s.app = app.into(); s.me = me.into(); }) }
pub fn guild_name(id: &str) -> Option<String> { S.with_borrow(|s| s.guilds.get(id).map(|g| g.name.clone())) }

// ---------- requests ----------
/// "PATCH /channels/123/messages/456" shares its limit with the other messages of channel 123.
fn bucket(m: &Method, path: &str) -> String {
    let p: Vec<&str> = path.split('?').next().unwrap().split('/').collect();
    let mut out = m.to_string();
    for (n, x) in p.iter().enumerate() { out += "/"; out += if n > 2 && x.bytes().all(|b| b.is_ascii_digit()) { ":id" } else { x }; }
    out
}
pub async fn call(m: Method, path: &str, body: Option<Value>) -> R<Value> { call_with(m, path, body, vec![]).await }
pub async fn call_with(m: Method, path: &str, body: Option<Value>, files: Vec<File>) -> R<Value> {
    let quick = path.starts_with("/interactions/"); // these have no limit, and have to be on time
    let key = if quick { String::new() } else { bucket(&m, path) };
    // Only a few renames per thread are allowed every 10 minutes. Don't wait for those (nothing else would happen): the caller tries again later.
    let channel = m == Method::PATCH && path.starts_with("/channels/") && !path.contains("/messages/");
    let too_long = |ms: i64| channel && ms > env_num("LONGEST_WAIT_MS", 5000.0) as i64;
    let limited = |ms: i64| Err(Fail { status: 429, limited_ms: ms as u64, msg: "rate limited".into(), ..Default::default() });
    let mut tries = 0;
    loop {
        if !quick {
            loop {
                let wait = S.with_borrow(|s| [&key[..], "*"].iter().filter_map(|k| s.wait.get(*k)).max().copied().unwrap_or(0)) - now();
                if wait <= 0 { break; }
                if too_long(wait) { return limited(wait); }
                sleep(wait as u64).await;
            }
        }
        let mut r = HTTP.request(m.clone(), format!("{}{path}", *API)).timeout(std::time::Duration::from_secs(if files.is_empty() { 15 } else { 60 }));
        if !quick && !path.starts_with("/webhooks/") { r = r.header("Authorization", format!("Bot {}", *TOKEN)); }
        if files.is_empty() { if let Some(b) = &body { r = r.json(b); } }
        else {
            let mut b = body.clone().unwrap_or(json!({}));
            b["attachments"] = files.iter().enumerate().map(|(n, f)| json!({ "id": n.to_string(), "filename": f.name })).collect();
            let mut form = reqwest::multipart::Form::new().text("payload_json", b.to_string());
            for (n, f) in files.iter().enumerate() { form = form.part(format!("files[{n}]"), reqwest::multipart::Part::bytes(f.data.clone()).file_name(f.name.clone())); }
            r = r.multipart(form);
        }
        tries += 1;
        let res = match r.send().await {
            Ok(r) => r,
            Err(e) => {
                if e.is_connect() && tries < 4 { sleep(300 * tries).await; continue; } // it never got there, so it can't happen twice
                return Err(Fail { net: true, msg: format!("{m} to Discord failed: {}", root(&e)), ..Default::default() });
            }
        };
        let status = res.status().as_u16();
        let head = |n: &str| res.headers().get(n).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<f64>().ok());
        if head("x-ratelimit-remaining") == Some(0.0) && let Some(s) = head("x-ratelimit-reset-after") {
            let at = now() + (s * 1000.0) as i64 + 50;
            S.with_borrow_mut(|st| { if st.wait.len() > 500 { let t = now(); st.wait.retain(|_, v| *v > t); } st.wait.insert(key.clone(), at); });
        }
        if status == 429 {
            let v: Value = res.json().await.unwrap_or_default();
            let ms = (v["retry_after"].as_f64().unwrap_or(1.0) * 1000.0) as u64 + 50;
            if too_long(ms as i64) { return limited(ms as i64); }
            if tries > 6 { return Err(Fail { status, msg: "rate limited".into(), ..Default::default() }); }
            if v["global"] == true { S.with_borrow_mut(|s| s.wait.insert("*".into(), now() + ms as i64)); }
            sleep(ms).await;
            continue;
        }
        if status >= 500 && tries < 4 && !quick { sleep(500 * tries).await; continue; }
        let text = res.text().await.unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status < 400 { return Ok(v); }
        let mut msg = v["message"].as_str().map_or_else(|| format!("Discord answered {status}"), String::from);
        if !v["errors"].is_null() { msg += &format!(" {}", v["errors"]); }
        return Err(Fail { code: v["code"].as_i64().unwrap_or(0), status, msg, ..Default::default() });
    }
}
fn root(e: &reqwest::Error) -> String {
    let mut s: &dyn std::error::Error = e;
    while let Some(n) = s.source() { s = n; }
    s.to_string()
}
/// Nothing the bot sends may ping anyone by accident (an issue can be called "@everyone fix this"), unless a message asks for it.
fn quiet(mut p: Value) -> Value {
    if p["allowed_mentions"].is_null() { p["allowed_mentions"] = json!({ "parse": [] }); }
    p
}
pub fn text(t: impl Into<String>) -> Value { json!({ "content": t.into() }) }

// ---------- channels ----------
/// Only what the bot uses is kept: a big server's channel list would be megabytes.
fn slim(c: &Value) -> Value {
    let meta = &c["thread_metadata"];
    let mut o = json!({ "id": c["id"], "type": c["type"], "guild_id": c["guild_id"], "name": c["name"], "parent_id": c["parent_id"] });
    if !meta.is_null() { o["archived"] = meta["archived"].clone(); o["locked"] = meta["locked"].clone(); }
    if let Some(l) = c["permission_overwrites"].as_array() { o["perms"] = l.iter().map(|p| json!([p["id"], num(&p["allow"]), num(&p["deny"])])).collect(); }
    o
}
fn num(v: &Value) -> u64 { v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0) }
fn keep(c: &Value) -> Value {
    let o = slim(c);
    if let Some(id) = c["id"].as_str() { S.with_borrow_mut(|s| s.channels.insert(id.into(), o.clone())); }
    o
}
pub async fn channel(id: &str, force: bool) -> R<Value> {
    if !force && let Some(c) = S.with_borrow(|s| s.channels.get(id).cloned()) { return Ok(c); }
    match call(Method::GET, &format!("/channels/{id}"), None).await {
        Ok(c) => Ok(keep(&c)),
        Err(e) => { if e.code == 10003 { S.with_borrow_mut(|s| s.channels.remove(id)); } Err(e) }
    }
}
pub async fn send(ch: &str, p: Value) -> R<Value> {
    let r = call(Method::POST, &format!("/channels/{ch}/messages"), Some(quiet(p))).await;
    if r.is_ok() { S.with_borrow_mut(|s| if let Some(c) = s.channels.get_mut(ch) && c["archived"] == true { c["archived"] = json!(false); }); } // writing in a thread opens it
    r
}
pub async fn edit(ch: &str, msg: &str, p: Value) -> R<Value> { call(Method::PATCH, &format!("/channels/{ch}/messages/{msg}"), Some(quiet(p))).await }
pub async fn delete_msg(ch: &str, msg: &str) -> R { call(Method::DELETE, &format!("/channels/{ch}/messages/{msg}"), None).await.map(|_| ()) }
pub async fn delete_channel(ch: &str) -> R { call(Method::DELETE, &format!("/channels/{ch}"), None).await?; S.with_borrow_mut(|s| s.channels.remove(ch)); Ok(()) }
/// Change a thread: { name } | { archived } | { locked }.
pub async fn patch(ch: &str, change: Value) -> R { keep(&call(Method::PATCH, &format!("/channels/{ch}"), Some(change)).await?); Ok(()) }
pub async fn messages(ch: &str, query: &str) -> R<Vec<Value>> { Ok(call(Method::GET, &format!("/channels/{ch}/messages?{query}"), None).await?.as_array().cloned().unwrap_or_default()) }
pub async fn new_thread(ch: &str, name: &str) -> R<Value> { Ok(keep(&call(Method::POST, &format!("/channels/{ch}/threads"), Some(json!({ "name": name, "type": 11, "auto_archive_duration": 1440 }))).await?)) }
pub async fn dm(user: &str, p: Value) -> R {
    let known = S.with_borrow(|s| s.dms.get(user).cloned());
    let ch = match known { Some(c) => c, None => {
        let c = call(Method::POST, "/users/@me/channels", Some(json!({ "recipient_id": user }))).await?["id"].as_str().unwrap_or_default().to_string();
        S.with_borrow_mut(|s| { if s.dms.len() > 2000 { s.dms.clear(); } s.dms.insert(user.into(), c.clone()) });
        c
    } };
    send(&ch, p).await.map(|_| ())
}

// ---------- permissions ----------
const NAMES: [(u64, &str); 8] = [(1 << 10, "View Channel"), (1 << 11, "Send Messages"), (1 << 14, "Embed Links"), (1 << 16, "Read Message History"), (1 << 35, "Create Public Threads"), (1 << 38, "Send Messages in Threads"), (1 << 34, "Manage Threads"), (1 << 5, "Manage Server")];
pub const FOR_THREADS: u64 = 1 << 10 | 1 << 35 | 1 << 38 | 1 << 16;
pub const FOR_PANEL: u64 = 1 << 10 | 1 << 11 | 1 << 14 | 1 << 16;
/// Which of these the bot lacks in a channel. Empty when it can't be worked out.
pub fn missing(ch: &Value, wanted: u64) -> Vec<&'static str> {
    S.with_borrow(|s| {
        let g = ch["guild_id"].as_str().unwrap_or_default();
        let (Some(guild), Some(over)) = (s.guilds.get(g), ch["perms"].as_array()) else { return vec![] };
        if guild.owner == s.me || guild.mine.is_empty() { return vec![]; }
        let mut have = guild.mine.iter().map(String::as_str).chain([g]).filter_map(|r| guild.roles.get(r)).fold(0, |a, b| a | b);
        if have & 8 != 0 { return vec![]; }
        let get = |id: &str| over.iter().find(|o| o[0] == id).map_or((0, 0), |o| (o[1].as_u64().unwrap_or(0), o[2].as_u64().unwrap_or(0)));
        let (a, d) = get(g);
        have = have & !d | a;
        let (a, d) = guild.mine.iter().map(|r| get(r)).fold((0, 0), |x, y| (x.0 | y.0, x.1 | y.1));
        have = have & !d | a;
        let (a, d) = get(&s.me);
        have = have & !d | a;
        NAMES.iter().filter(|(bit, _)| wanted & bit != 0 && have & bit == 0).map(|x| x.1).collect()
    })
}

/// Keep up with what Discord says changes. Returns the server whose permissions may have changed.
pub fn on_event(kind: &str, d: &Value) -> Option<String> {
    let id = d["id"].as_str().unwrap_or_default().to_string();
    let gid = d["guild_id"].as_str().unwrap_or_default().to_string();
    match kind {
        "GUILD_CREATE" => {
            let me = me();
            let roles = d["roles"].as_array().into_iter().flatten().map(|r| (r["id"].as_str().unwrap_or_default().to_string(), num(&r["permissions"]))).collect();
            let mine = d["members"].as_array().into_iter().flatten().find(|m| m["user"]["id"] == me.as_str()).map(|m| strs(&m["roles"]).into_iter().map(String::from).collect()).unwrap_or_default();
            S.with_borrow_mut(|s| {
                s.guilds.insert(id.clone(), Guild { name: d["name"].as_str().unwrap_or_default().into(), roles, mine, owner: d["owner_id"].as_str().unwrap_or_default().into() });
                for c in d["channels"].as_array().into_iter().chain(d["threads"].as_array()).flatten() {
                    let mut o = slim(c);
                    o["guild_id"] = json!(id);
                    if let Some(c) = c["id"].as_str() { s.channels.insert(c.into(), o); }
                }
            });
        }
        "GUILD_UPDATE" => S.with_borrow_mut(|s| if let Some(g) = s.guilds.get_mut(&id) { g.name = d["name"].as_str().unwrap_or_default().into(); }),
        "GUILD_DELETE" if d["unavailable"] != true => S.with_borrow_mut(|s| { s.guilds.remove(&id); s.channels.retain(|_, c| c["guild_id"] != id.as_str()); }),
        "CHANNEL_CREATE" | "THREAD_CREATE" | "THREAD_UPDATE" => { keep(d); }
        "CHANNEL_UPDATE" => { keep(d); return Some(gid); }
        "CHANNEL_DELETE" | "THREAD_DELETE" => S.with_borrow_mut(|s| { s.channels.remove(&id); }),
        "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
            S.with_borrow_mut(|s| if let Some(g) = s.guilds.get_mut(&gid) { g.roles.insert(d["role"]["id"].as_str().unwrap_or_default().into(), num(&d["role"]["permissions"])); });
            return Some(gid);
        }
        "GUILD_MEMBER_UPDATE" if d["user"]["id"] == me().as_str() => { // only sent about the bot itself
            S.with_borrow_mut(|s| if let Some(g) = s.guilds.get_mut(&gid) { g.mine = strs(&d["roles"]).into_iter().map(String::from).collect(); });
            return Some(gid);
        }
        _ => {}
    }
    None
}
/// Is `id` this channel or the category it is in? (Its permissions can come from there.)
pub fn is_or_holds(id: &str, ch: &str) -> bool { id == ch || S.with_borrow(|s| s.channels.get(ch).is_some_and(|c| c["parent_id"] == id)) }

// ---------- building messages ----------
pub const GREY: u8 = 2;
pub const BLUE: u8 = 1;
pub const GREEN: u8 = 3;
pub const RED: u8 = 4;
pub fn row(c: Vec<Value>) -> Value { json!({ "type": 1, "components": c }) }
pub fn btn(id: impl Into<String>, label: impl Into<String>, emoji: &str) -> Value { btn_in(GREY, id, label, emoji) }
pub fn btn_in(style: u8, id: impl Into<String>, label: impl Into<String>, emoji: &str) -> Value { json!({ "type": 2, "custom_id": id.into(), "label": label.into(), "emoji": { "name": emoji }, "style": style }) }
pub fn off_if(mut b: Value, off: bool) -> Value { b["disabled"] = json!(off); b }
pub fn link(url: &str, label: &str, emoji: &str) -> Value { json!({ "type": 2, "style": 5, "url": url, "label": label, "emoji": { "name": emoji } }) }
pub fn menu(id: impl Into<String>, placeholder: impl Into<String>, options: Vec<Value>) -> Value { row(vec![json!({ "type": 3, "custom_id": id.into(), "placeholder": placeholder.into(), "options": options })]) }
pub fn opt(value: impl Into<String>, label: impl Into<String>, emoji: &str, description: &str) -> Value {
    let mut o = json!({ "value": value.into(), "label": label.into() });
    if !emoji.is_empty() { o["emoji"] = json!({ "name": emoji }); }
    if !description.is_empty() { o["description"] = json!(description); }
    o
}
pub fn chosen(mut o: Value, yes: bool) -> Value { o["default"] = json!(yes); o }
pub fn field(name: impl Into<String>, value: impl Into<String>, inline: bool) -> Value { json!({ "name": name.into(), "value": value.into(), "inline": inline }) }
/// A whole screen: the parts that aren't there are cleared.
pub fn screen(content: impl Into<String>, embeds: Vec<Value>, components: Vec<Value>) -> Value { json!({ "content": content.into(), "embeds": embeds, "components": components }) }

// ---------- a click, menu choice, form or command ----------
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Button, Select, ChannelSelect, Form, Command, Other }
pub struct Scan { pub report: i64, pub text: String, pub kind: String }
pub struct Click {
    pub raw: Value, pub id: RefCell<String>, pub kind: Cell<Kind>, pub user: String, pub guild: String, pub at: i64,
    answered: Cell<bool>,
    /// Work on developer threads: starts once the click has been answered.
    pub after: RefCell<Vec<(i64, LocalBoxFuture<'static, ()>)>>,
    /// Screenshots to read once the answer has been sent.
    pub scan: RefCell<Option<Scan>>,
}
pub type I = Rc<Click>;
const EPH: u64 = 64;
impl Click {
    pub fn new(raw: Value) -> I {
        let kind = match (raw["type"].as_u64(), raw["data"]["component_type"].as_u64()) { (Some(2), _) => Kind::Command, (Some(5), _) => Kind::Form, (Some(3), Some(2)) => Kind::Button, (Some(3), Some(3)) => Kind::Select, (Some(3), Some(8)) => Kind::ChannelSelect, _ => Kind::Other };
        let t = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let user = if raw["member"].is_null() { &raw["user"] } else { &raw["member"]["user"] };
        Rc::new(Click { id: RefCell::new(t(&raw["data"]["custom_id"])), kind: Cell::new(kind), user: t(&user["id"]), guild: t(&raw["guild_id"]), at: now(), answered: Cell::new(false), after: RefCell::default(), scan: RefCell::default(), raw })
    }
    pub fn id(&self) -> String { self.id.borrow().clone() }
    /// The n-th part of the button's id, as a number (0 when it isn't one).
    pub fn num(&self, n: usize) -> i64 { self.id.borrow().split(':').nth(n).and_then(|x| x.parse().ok()).unwrap_or(0) }
    pub fn is(&self, k: Kind) -> bool { self.kind.get() == k }
    pub fn values(&self) -> Vec<String> { strs(&self.raw["data"]["values"]).into_iter().map(String::from).collect() }
    pub fn pick(&self) -> String { self.values().into_iter().next().unwrap_or_default() }
    pub fn channel(&self) -> &str { self.raw["channel_id"].as_str().unwrap_or_default() }
    pub fn content(&self) -> &str { self.raw["message"]["content"].as_str().unwrap_or_default() }
    pub fn message_id(&self) -> &str { self.raw["message"]["id"].as_str().unwrap_or_default() }
    pub fn from_message(&self) -> bool { !self.raw["message"].is_null() }
    /// Is it on a message only this person sees?
    pub fn hidden(&self) -> bool { self.raw["message"]["flags"].as_u64().unwrap_or(0) & EPH != 0 }
    /// The ids of every button and menu on the message.
    pub fn on_message(&self) -> Vec<&str> { self.raw["message"]["components"].as_array().into_iter().flatten().flat_map(|r| r["components"].as_array().into_iter().flatten()).filter_map(|c| c["custom_id"].as_str()).collect() }
    pub fn has_role(&self, role: &str) -> bool { !role.is_empty() && strs(&self.raw["member"]["roles"]).contains(&role) }
    pub fn manages_server(&self) -> bool { num(&self.raw["member"]["permissions"]) & (1 << 5 | 1 << 3) != 0 }
    pub fn name(&self) -> String {
        let (m, u) = (&self.raw["member"], if self.raw["member"].is_null() { &self.raw["user"] } else { &self.raw["member"]["user"] });
        [&m["nick"], &u["global_name"], &u["username"]].iter().find_map(|v| v.as_str()).unwrap_or_default().trim().to_string()
    }
    /// A box of a submitted form. None when the form doesn't have it.
    fn input(&self, name: &str) -> Option<&Value> {
        self.raw["data"]["components"].as_array()?.iter().map(|c| if c["component"].is_null() { &c["components"][0] } else { &c["component"] }).find(|c| c["custom_id"] == name)
    }
    pub fn field(&self, name: &str) -> String { self.input(name).and_then(|c| c["value"].as_str()).unwrap_or_default().trim().to_string() }
    pub fn field_pick(&self, name: &str) -> Option<String> { self.input(name)?["values"][0].as_str().map(String::from) }
    pub fn uploads(&self) -> Vec<Value> { self.input("files").map(|c| strs(&c["values"]).into_iter().map(|id| self.raw["data"]["resolved"]["attachments"][id].clone()).filter(|v| !v.is_null()).collect()).unwrap_or_default() }

    async fn callback(&self, kind: u8, data: Option<Value>) -> R {
        let mut b = json!({ "type": kind });
        if let Some(d) = data { b["data"] = d; }
        let path = format!("/interactions/{}/{}/callback", self.raw["id"].as_str().unwrap_or_default(), self.token());
        call(Method::POST, &path, Some(b)).await?;
        self.answered.set(true);
        Ok(())
    }
    fn token(&self) -> &str { self.raw["token"].as_str().unwrap_or_default() }
    /// A new message only this person sees.
    pub async fn reply(&self, p: Value) -> R { self.callback(4, Some(private(p))).await }
    pub async fn say(&self, t: impl Into<String>) -> R { self.reply(text(t)).await }
    pub async fn update(&self, p: Value) -> R { self.callback(7, Some(quiet(p))).await }
    /// Replace the private menu the click came from, or open a new private message from a public one.
    pub async fn show(&self, p: Value) -> R { if self.hidden() { self.update(p).await } else { self.reply(p).await } }
    pub async fn defer_update(&self) -> R { self.callback(6, None).await }
    pub async fn defer_reply(&self) -> R { self.callback(5, Some(json!({ "flags": EPH }))).await }
    pub async fn defer(&self) -> R { if self.hidden() { self.defer_update().await } else { self.defer_reply().await } }
    pub async fn form(&self, m: Value) -> R { self.callback(9, Some(m)).await }
    pub async fn edit(&self, p: Value) -> R { self.edit_with(p, vec![]).await }
    pub async fn edit_with(&self, p: Value, files: Vec<File>) -> R { call_with(Method::PATCH, &format!("/webhooks/{}/{}/messages/@original", self.app(), self.token()), Some(quiet(p)), files).await.map(|_| ()) }
    pub async fn follow_up(&self, p: Value, files: Vec<File>) -> R { call_with(Method::POST, &format!("/webhooks/{}/{}", self.app(), self.token()), Some(private(p)), files).await.map(|_| ()) }
    fn app(&self) -> &str { self.raw["application_id"].as_str().unwrap_or_default() }
    /// Say why it failed, however far it got.
    pub async fn tell(&self, t: String) { let _ = if self.answered.get() { self.follow_up(text(t), vec![]).await } else { self.say(t).await }; }
    pub fn later(&self, issue: i64, work: impl Future<Output = ()> + 'static) { self.after.borrow_mut().push((issue, Box::pin(work))); }
}
fn private(p: Value) -> Value { let mut p = quiet(p); p["flags"] = json!(EPH); p }

// ---------- forms ----------
#[derive(Default)]
pub struct Box_<'a> { pub long: bool, pub max: usize, pub min: usize, pub required: bool, pub placeholder: &'a str, pub value: &'a str }
fn text_box(id: &str, b: &Box_) -> Value {
    let mut o = json!({ "type": 4, "custom_id": id, "style": if b.long { 2 } else { 1 }, "max_length": if b.max == 0 { 100 } else { b.max }, "required": b.required });
    if !b.placeholder.is_empty() { o["placeholder"] = json!(b.placeholder); }
    // A text shorter than the minimum ("(me too)") would make Discord refuse to open the form at all.
    if !b.value.is_empty() { let v = crate::util::cut(b.value, if b.max == 0 { 100 } else { b.max }); o["value"] = json!(v); if b.min > 0 { o["min_length"] = json!(b.min.min(crate::util::len16(v))); } }
    else if b.min > 0 { o["min_length"] = json!(b.min); }
    o
}
pub fn labelled(label: &str, description: &str, component: Value) -> Value {
    let mut o = json!({ "type": 18, "label": label, "component": component });
    if !description.is_empty() { o["description"] = json!(description); }
    o
}
pub fn ask(id: &str, label: &str, description: &str, b: Box_) -> Value { labelled(label, description, text_box(id, &b)) }
/// The older layout, with the label in the box itself.
pub fn input(id: &str, label: &str, b: Box_) -> Value { let mut t = text_box(id, &b); t["label"] = json!(label); row(vec![t]) }
pub fn modal(id: impl Into<String>, title: impl Into<String>, components: Vec<Value>) -> Value { json!({ "custom_id": id.into(), "title": title.into(), "components": components }) }
