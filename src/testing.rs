//! Only in the test build (`--features testing`): tests/ calls the bot's functions through here, one JSON line per question.
use crate::db::{issues, reports};
use crate::discord::{Click, on_event, set_me};
use crate::render::{self, Viewer};
use crate::service::{self as sv, NewReport};
use crate::util::{AHEAD, FIXED, env, env_num, sleep, strs};
use crate::{app, screens, trello};
use serde_json::{Value, json};
use std::cell::Cell;
use std::sync::atomic::Ordering::Relaxed;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

thread_local! { static HOOKS: Cell<bool> = const { Cell::new(false) }; }
/// The Trello tests watch what the bot would do on Discord instead of doing it.
pub async fn hook(v: Value) -> Option<Value> {
    if !HOOKS.get() { return None; }
    let r = crate::net::HTTP.post(format!("{}/test/hook", env("DISCORD_API")?)).json(&v).send().await.ok()?;
    if !r.status().is_success() { panic!("the hook failed"); }
    r.json().await.ok()
}
pub async fn serve() -> i32 {
    crate::db::settings::all();
    set_me("app", "bot");
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
    println!("PORT {}", l.local_addr().unwrap().port());
    while let Ok((s, _)) = l.accept().await {
        tokio::task::spawn_local(async move {
            let (r, w) = s.into_split();
            let w = std::rc::Rc::new(tokio::sync::Mutex::new(w));
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let q: Value = serde_json::from_str(&l).unwrap();
                let w = w.clone();
                tokio::task::spawn_local(async move {
                    let id = q["id"].clone();
                    let a = tokio::task::spawn_local(answer(q)).await.unwrap_or_else(|e| json!({ "error": e.to_string() }));
                    let _ = w.lock().await.write_all(format!("{}\n", json!({ "id": id, "answer": a })).as_bytes()).await;
                });
            }
        });
    }
    0
}
async fn answer(q: Value) -> Value {
    for (k, v) in q["env"].as_object().into_iter().flatten() { unsafe { match v.as_str() { Some(v) => std::env::set_var(k, v), None => std::env::remove_var(k) } } } // one thread, and nothing else reads them now
    if let Some(n) = q["ahead"].as_i64() { AHEAD.store(n, Relaxed); }
    FIXED.store(q["clock"].as_i64().unwrap_or(0), Relaxed);
    for e in q["events"].as_array().into_iter().flatten() { on_event(e[0].as_str().unwrap(), &e[1]); }
    let a = &q["args"];
    let id = |n: usize| a[n].as_i64().unwrap_or(0);
    let t = |n: usize| a[n].as_str().unwrap_or_default().to_string();
    let it = |n: usize| issues::get(id(n)).expect("an issue");
    match q["fn"].as_str().unwrap() {
        "click" => { app::handle(Click::new(a[0].clone())).await; idle().await }
        "idle" => idle().await,
        "file" => {
            let r = &a[0];
            let s = |k: &str| r[k].as_str().unwrap_or_default();
            let f = sv::file_report(&NewReport { guild: s("guildId"), user: s("userId"), text: s("text"), platform: s("platform"), version: s("version"), area: r["area"].as_str(), kind: r["kind"].as_str().unwrap_or("bug") }, r["threshold"].as_f64().unwrap_or(0.25));
            json!({ "id": f.issue.id, "reportId": f.report, "created": f.created, "reopened": f.reopened, "score": f.score })
        }
        "card" => { let v = &a[2]; let on = |k: &str| v[k] == true; render::issue_card(&it(0), a[1].as_str(), v.is_object().then(|| Viewer { dev: on("dev"), report: on("report"), article: on("article"), user: v["userId"].as_str().unwrap_or_default().into() }).as_ref()) }
        "panel" => screens::panel(&t(0)),
        "board" => render::board(&t(0), a[1].as_str()),
        "digest" => render::digest(&t(0)),
        "privacy" => screens::privacy(&t(0)),
        "talkName" => json!(sv::talk_name(&it(0))),
        "talkIntro" => sv::talk_intro(&it(0)),
        "postHistory" => json!(sv::post_history(id(0)).await),
        "talkReport" => { sv::talk_report(id(0), a[1]["label"].as_str().unwrap_or_default(), a[1]["userId"].as_str().unwrap_or_default(), a[1]["text"].as_str().unwrap_or_default(), None, None).await; Value::Null }
        "syncTalk" => { sv::sync_talk(id(0)).await; Value::Null }
        "syncCard" => { sv::sync_card(id(0)).await; Value::Null }
        "threadSay" => { sv::thread_say(id(0), &t(1)).await; Value::Null }
        "missing" => json!(sv::threads_missing(&t(0)).len()),
        "catchUp" => sv::catch_up(&t(0), a[1] == true).await.map_or(Value::Null, |r| json!({ "threads": r.threads, "histories": r.histories, "failed": r.failed, "refreshed": r.refreshed, "archived": r.archived })),
        "erase" => { let r = sv::erase_user(&t(0), &t(1)).await; json!({ "removed": r.0, "anonymised": r.1 }) }
        "merge" => json!(sv::merge_issues(id(0), id(1))),
        "purge" => { sv::purge_expired(&t(0), id(1)).await; Value::Null }
        "split" => json!(reports::get(id(0)).and_then(|r| { let old = issues::get(r.issue_id)?; sv::split_report(&r, &old) }).map(|i| i.id)),
        "nudge" => { render::nudge_owners(&t(0)).await; Value::Null }
        "autoMerge" => { sv::auto_merge(&t(0)).await; Value::Null }
        "export" => json!(render::export(&t(0)).iter().map(|f| json!({ "name": f.name, "text": String::from_utf8_lossy(&f.data) })).collect::<Vec<_>>()),
        "trelloStatus" => { let _ = app::trello_status(&it(0), render::STATUSES.iter().find(|s| s.key == t(1)).unwrap().key).await; Value::Null }
        "trelloTitle" => { app::trello_title(&it(0), &t(1)).await; Value::Null }
        "trelloReply" => json!(app::trello_reply(&it(0), &t(1)).await),
        "trelloEnabled" => json!(trello::enabled()),
        "sync" => { // like the original's syncTrello(handlers): without handlers nothing is read back from Trello
            HOOKS.set(true);
            if a[0] == true { unsafe { std::env::set_var("TEST_ONE_WAY", "1") } } else { unsafe { std::env::remove_var("TEST_ONE_WAY") } }
            if !trello::enabled() { return Value::Null; }
            match trello::sync().await { Ok(n) => json!(n), Err(e) => json!({ "error": e.msg }) }
        }
        "check" => { HOOKS.set(true); trello::check().await; Value::Null }
        "trouble" => trello::trouble().map_or(Value::Null, |x| json!({ "since": x.0, "error": x.1 })),
        "replyIn" => json!(trello::reply_in(&t(0))),
        "mergeInfo" => json!(trello::merge_info(&t(0), &t(1))),
        "archiveFixed" => { sv::archive_fixed(&t(0)).await; Value::Null }
        "boosts" => json!(render::boosts(&t(0))),
        "weak" => json!(render::weak_answers(&t(0)).into_iter().map(|w| w.1).collect::<Vec<_>>()),
        "pairs" => json!(sv::duplicate_pairs(&t(0)).iter().map(|p| json!([p.a, p.b, (p.score * 1000.0).round()])).collect::<Vec<_>>()),
        "related" => json!(sv::related(&it(0), 10, 0.1).iter().map(|p| json!([p.0, (p.1 * 1000.0).round()])).collect::<Vec<_>>()),
        "timeline" => json!(render::timeline(id(0), a[1] == true, 15)),
        "strs" => json!(strs(a)),
        f => panic!("no function {f}"),
    }
}
/// Until everything the last click started has finished (developer threads, messages to players).
async fn idle() -> Value {
    let end = crate::util::now() + env_num("IDLE_MS", 20_000.0) as i64;
    while app::busy() && crate::util::now() < end { sleep(2).await; }
    Value::Null
}
