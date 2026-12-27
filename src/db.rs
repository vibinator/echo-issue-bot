//! Everything the bot remembers (SQLite). The same file and tables as the JavaScript version, so either can be started on it.
use crate::util::{DATA, env, now, strs};
use rusqlite::{Connection, OptionalExtension, Params, Row, params, params_from_iter, types::Value as Sql};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};

pub static DB_PATH: LazyLock<String> = LazyLock::new(|| env("DB_PATH").unwrap_or("data/issues.db".into()));
pub static BACKUP_DIR: LazyLock<PathBuf> = LazyLock::new(|| env("BACKUP_DIR").unwrap_or("data/backups".into()).into());
pub static RESTORED_FROM: OnceLock<String> = OnceLock::new();
/// Issues that had the removed "Seen" status when this version started.
pub static WAS_SEEN: OnceLock<Vec<i64>> = OnceLock::new();
pub fn in_memory() -> bool { *DB_PATH == ":memory:" }
pub fn data_dir() -> PathBuf {
    if in_memory() { return "data".into(); }
    Path::new(&*DB_PATH).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf()
}

static CONN: LazyLock<Mutex<Connection>> = LazyLock::new(|| Mutex::new(open()));
/// A failed click must not lock everyone out, so a poisoned lock is simply taken over.
pub fn conn() -> MutexGuard<'static, Connection> { CONN.lock().unwrap_or_else(|e| e.into_inner()) }

pub fn newest_backup() -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(&*BACKUP_DIR).ok()?.flatten().filter_map(|f| f.file_name().into_string().ok()).filter(|n| n.ends_with(".db")).collect();
    names.sort();
    names.pop()
}

fn open() -> Connection {
    if !in_memory() {
        let _ = std::fs::create_dir_all(data_dir());
        // The database file is gone (folder deleted, new volume…) but a backup survives: go on with the newest one.
        if !Path::new(&*DB_PATH).exists() && let Some(b) = newest_backup() {
            match std::fs::copy(BACKUP_DIR.join(&b), &*DB_PATH) {
                Ok(_) => { println!("Database was missing – restored from backup {b}"); let _ = RESTORED_FROM.set(b); }
                Err(e) => eprintln!("Could not restore the backup {b}: {e}"),
            }
        }
    }
    let db = Connection::open(&*DB_PATH).unwrap_or_else(|e| { eprintln!("SQLITE: could not open {}: {e}", *DB_PATH); std::process::exit(1) });
    db.set_prepared_statement_cache_capacity(200);
    let run = |sql: &str| db.execute_batch(sql).unwrap_or_else(|e| panic!("SQLITE: {e} in {}", &sql[..sql.len().min(80)]));
    if !in_memory() && env("DB_WAL").as_deref() != Some("0")
        && let Err(e) = db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;") { eprintln!("Could not enable WAL mode: {e}"); }
    run("PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA cache_size = -1024;");
    for c in strs(&DATA["creates"]) { run(c); }
    for c in DATA["columns"].as_array().unwrap() {
        let (t, col, ddl) = (c[0].as_str().unwrap(), c[1].as_str().unwrap(), c[2].as_str().unwrap());
        let have = db.prepare(&format!("SELECT 1 FROM pragma_table_info('{t}') WHERE name = '{col}'")).unwrap().exists([]).unwrap();
        if !have { run(&format!("ALTER TABLE {t} ADD COLUMN {col} {ddl}")); }
    }
    // New in 2.1. Images from before are not marked for Trello: their senders were told that images stay here.
    let lacks = |t: &str, col: &str| !db.prepare("SELECT 1 FROM pragma_table_info(?) WHERE name = ?").unwrap().exists([t, col]).unwrap();
    if lacks("evidence", "trello") { run("ALTER TABLE evidence ADD COLUMN trello TEXT"); }
    if lacks("issues", "note_old") { // how many times it was reopened since the developers' reply
        run("ALTER TABLE issues ADD COLUMN note_old INTEGER NOT NULL DEFAULT 0;
            UPDATE issues SET note_old = 1 WHERE dev_note IS NOT NULL AND status IN ('new', 'in_progress')
                AND COALESCE(dev_replied_at, 0) < (SELECT MAX(created_at) FROM events WHERE issue_id = issues.id AND kind = 'reopened')");
    }
    run("UPDATE user_prefs SET display_name = NULL WHERE display_name IS NOT NULL");
    let seen = db.prepare("SELECT id FROM issues WHERE status = 'seen'").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    let _ = WAS_SEEN.set(seen);
    run("UPDATE issues SET status = 'new' WHERE status = 'seen'; UPDATE trello_cards SET status = 'new' WHERE status = 'seen'");
    // What the language model made of each text. In a file of its own: it can always be worked out again, so it doesn't belong in backups.
    let vec = if in_memory() { ":memory:".to_string() } else { data_dir().join("vectors.db").to_string_lossy().replace('\'', "''") };
    if let Err(e) = db.execute_batch(&format!("ATTACH DATABASE '{vec}' AS vec")) {
        eprintln!("Could not open {vec} ({e}); starting without it.");
        run("ATTACH DATABASE ':memory:' AS vec");
    }
    run("CREATE TABLE IF NOT EXISTS vec.vectors (key TEXT PRIMARY KEY, sig TEXT NOT NULL, vecs BLOB NOT NULL)");
    db
}
/// Finish writing and close (at shutdown).
pub fn close() { let _ = conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"); }

// ---------- a few lines of plumbing ----------
// A database error (disk full…) ends the click it happened in with a clear message; main.rs catches it.
fn bad<T>(r: rusqlite::Result<T>, sql: &str) -> T { r.unwrap_or_else(|e| panic!("SQLITE: {e} in {}", sql.split_whitespace().take(8).collect::<Vec<_>>().join(" "))) }
pub fn run(sql: &str, p: impl Params) -> usize { let c = conn(); let mut st = bad(c.prepare_cached(sql), sql); bad(st.execute(p), sql) }
pub fn insert(sql: &str, p: impl Params) -> i64 { let c = conn(); let mut st = bad(c.prepare_cached(sql), sql); bad(st.insert(p), sql) }
pub fn all<T>(sql: &str, p: impl Params, f: impl FnMut(&Row) -> rusqlite::Result<T>) -> Vec<T> {
    let c = conn(); let mut st = bad(c.prepare_cached(sql), sql);
    bad(st.query_map(p, f).and_then(|rows| rows.collect()), sql)
}
pub fn one<T>(sql: &str, p: impl Params, f: impl FnOnce(&Row) -> rusqlite::Result<T>) -> Option<T> {
    let c = conn(); let mut st = bad(c.prepare_cached(sql), sql); bad(st.query_row(p, f).optional(), sql)
}
fn ids(sql: &str, p: impl Params) -> Vec<i64> { all(sql, p, |r| r.get(0)) }

macro_rules! rows {
    ($($name:ident { $($f:ident: $t:ty),* $(,)? })*) => { $(
        #[derive(Clone, Debug, Default)] #[allow(dead_code)] pub struct $name { $(pub $f: $t),* }
        impl $name { pub fn row(r: &Row) -> rusqlite::Result<Self> { Ok(Self { $($f: r.get(stringify!($f))?),* }) } }
    )* };
}
type S = String; type O<T> = Option<T>;
rows! {
    IssueRow { id: i64, guild_id: S, title: S, category: S, status: S, dev_note: O<S>, handled_by: O<S>, channel_id: O<S>, message_id: O<S>, created_at: i64, updated_at: i64,
        priority: S, owner_id: O<S>, fixed_version: O<S>, fixed_at: O<i64>, thread_id: O<S>, talk_thread_id: O<S>, talk_history: bool, kind: S, article_id: O<i64>, dev_replied_at: O<i64>, note_old: i64, reporters: i64 }
    Report { id: i64, issue_id: i64, user_id: S, text: S, platform: O<S>, version: O<S>, created_at: i64, edited_at: O<i64>, area: O<S> }
    Evidence { id: i64, issue_id: i64, report_id: O<i64>, user_id: S, kind: S, name: S, url: S, channel_id: O<S>, message_id: O<S>, path: O<S>, ocr_text: O<S>, trello: O<S> }
    Article { id: i64, guild_id: S, title: S, symptoms: S, phrases: O<S>, body: S, link: O<S>, enabled: bool, draft: bool, source_issue_id: O<i64>, created_by: O<S>, created_at: i64, updated_at: i64 }
    Event { id: i64, kind: S, actor_id: O<S>, detail: O<S>, created_at: i64 }
    Reply { id: i64, issue_id: i64, user_id: S, kind: S, text: S, created_at: i64 }
    Settings { guild_id: S, channel_id: O<S>, dev_role_id: O<S>, dev_channel_id: O<S>, threshold: f64, stale_days: i64, cooldown_sec: i64, last_digest: O<i64>, reporter_role_id: O<S>,
        board_channel_id: O<S>, board_message_id: O<S>, retention_days: i64, article_role_id: O<S>, panel_channel_id: O<S>, panel_message_id: O<S>, auto_merge: i64, last_nudge: O<i64>, seeded_articles: O<S>, trello_since: O<i64> }
    Card { issue_id: i64, card_id: S, name: O<S>, info: O<S>, status: O<S>, replace_card: bool, list_id: O<S>, ticked: bool, archived: O<bool> }
    Stat { article_id: S, shown: i64, helped: i64, denied: i64, filed: i64 }
}
pub type Issue = IssueRow;
impl Issue {
    /// The developers' reply, unless it is from before the issue was reopened: players have just said that it didn't help.
    pub fn note(&self) -> Option<&str> { self.dev_note.as_deref().filter(|_| self.note_old == 0) }
}

/// Text of an issue for matching: everything together, and (with more than one report) each report by itself.
#[derive(Clone, Debug, Default)]
pub struct Doc { pub id: i64, pub text: String, pub parts: Vec<String> }

pub mod settings {
    use super::*;
    pub fn get(g: &str) -> Option<Settings> { one("SELECT * FROM settings WHERE guild_id = ?", [g], Settings::row) }
    /// The settings, or the defaults when /setup has not been run.
    pub fn of(g: &str) -> Settings { get(g).unwrap_or(Settings { guild_id: g.into(), threshold: 0.25, stale_days: 7, cooldown_sec: 60, ..Default::default() }) }
    pub fn all() -> Vec<Settings> { super::all("SELECT * FROM settings", [], Settings::row) }
    pub fn set(g: &str, channel: &str, role: &str) {
        run("INSERT INTO settings (guild_id, channel_id, dev_role_id) VALUES (?, ?, ?) ON CONFLICT(guild_id) DO UPDATE SET channel_id = excluded.channel_id, dev_role_id = excluded.dev_role_id", [g, channel, role]);
    }
    /// `key` is always written in the code, never something a person typed.
    pub fn update(g: &str, key: &'static str, v: impl rusqlite::ToSql) { run(&format!("UPDATE settings SET {key} = ? WHERE guild_id = ?"), params![v, g]); }
}

const COUNT: &str = "(SELECT COUNT(DISTINCT user_id) FROM reports r WHERE r.issue_id = i.id) AS reporters";
#[derive(Default, Clone, Copy)]
pub struct Filter<'a> { pub status: Option<&'a str>, pub category: Option<&'a str>, pub owner: Option<&'a str> }
pub mod issues {
    use super::*;
    pub fn get(id: i64) -> Option<Issue> { one(&format!("SELECT i.*, {COUNT} FROM issues i WHERE id = ?"), [id], Issue::row) }
    pub fn create(guild: &str, title: &str, category: &str, priority: &str, kind: &str) -> i64 {
        insert("INSERT INTO issues (guild_id, title, category, priority, kind, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)", params![guild, title, category, priority, kind, now(), now()])
    }
    pub fn list(guild: &str) -> Vec<Issue> { filtered(guild, Filter::default()) }
    /// owner: "none" = nobody, else a user id. Most important first, then the most reported.
    pub fn filtered(guild: &str, f: Filter) -> Vec<Issue> {
        let mut sql = format!("SELECT i.*, {COUNT} FROM issues i WHERE guild_id = ?");
        let mut args = vec![guild];
        if let Some(v) = f.status { sql += " AND status = ?"; args.push(v); }
        if let Some(v) = f.category { sql += " AND category = ?"; args.push(v); }
        match f.owner { Some("none") => sql += " AND owner_id IS NULL", Some(v) => { sql += " AND owner_id = ?"; args.push(v); } None => {} }
        sql += " ORDER BY CASE priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'normal' THEN 2 ELSE 3 END, reporters DESC, updated_at DESC";
        all(&sql, params_from_iter(args), Issue::row)
    }
    /// Every issue with its reports, for matching. `without`: a report to leave out.
    pub fn docs(guild: &str, kind: Option<&str>, without: i64) -> Vec<Doc> {
        let mut out = all("SELECT i.id, i.title || ' ' || COALESCE(GROUP_CONCAT(r.text, ' '), '') AS text FROM issues i LEFT JOIN reports r ON r.issue_id = i.id AND r.id != ?1
            WHERE i.guild_id = ?2 AND (?3 IS NULL OR i.kind = ?3) GROUP BY i.id", params![without, guild, kind], |r| Ok(Doc { id: r.get(0)?, text: r.get(1)?, parts: vec![] }));
        let at: std::collections::HashMap<i64, usize> = out.iter().enumerate().map(|(n, d)| (d.id, n)).collect();
        for (id, text) in all("SELECT r.issue_id, r.text FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ?1 AND (?2 IS NULL OR i.kind = ?2) AND r.id != ?3 ORDER BY r.id DESC",
            params![guild, kind, without], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            if let Some(&n) = at.get(&id) && out[n].parts.len() < 20 { out[n].parts.push(text); }
        }
        for d in &mut out { if d.parts.len() < 2 { d.parts.clear(); } } // one report: it is the text already
        out
    }
    pub fn set_status(id: i64, status: &str, user: Option<&str>, version: Option<&str>, by_dev: bool) {
        run("UPDATE issues SET status = ?1, handled_by = COALESCE(?2, handled_by), updated_at = ?3, dev_replied_at = CASE WHEN ?4 THEN ?3 ELSE dev_replied_at END,
            note_old = note_old + (dev_note IS NOT NULL AND status = 'fixed' AND ?1 IN ('new', 'in_progress')) WHERE id = ?5", params![status, user, now(), by_dev, id]);
        if status == "fixed" { run("UPDATE issues SET fixed_at = ?, fixed_version = COALESCE(?, fixed_version) WHERE id = ?", params![now(), version.filter(|v| !v.is_empty()), id]); }
    }
    pub fn set_priority(id: i64, p: &str, user: &str) { run("UPDATE issues SET priority = ?, handled_by = ?, updated_at = ? WHERE id = ?", params![p, user, now(), id]); }
    pub fn set_article(id: i64, a: Option<i64>) { run("UPDATE issues SET article_id = ?, updated_at = ? WHERE id = ?", params![a, now(), id]); }
    pub fn set_owner(id: i64, o: Option<&str>) { run("UPDATE issues SET owner_id = ?, updated_at = ? WHERE id = ?", params![o, now(), id]); }
    pub fn set_note(id: i64, note: Option<&str>, user: Option<&str>) {
        run("UPDATE issues SET dev_note = ?1, handled_by = ?2, updated_at = ?3, note_old = 0, dev_replied_at = CASE WHEN ?1 IS NULL THEN dev_replied_at ELSE ?3 END WHERE id = ?4", params![note, user, now(), id]);
    }
    /// The reopening was a mistake.
    pub fn note_back(id: i64) { run("UPDATE issues SET note_old = MAX(note_old - 1, 0) WHERE id = ?", [id]); }
    /// Open issues where a player wrote after the developers' last reply.
    pub fn follow_ups(guild: &str) -> Vec<i64> {
        ids("SELECT i.id FROM issues i WHERE i.guild_id = ? AND i.status IN ('in_progress', 'cannot_reproduce') AND i.dev_replied_at IS NOT NULL
            AND MAX((SELECT MAX(MAX(r.created_at, COALESCE(r.edited_at, 0))) FROM reports r WHERE r.issue_id = i.id), COALESCE((SELECT MAX(created_at) FROM replies WHERE issue_id = i.id AND kind = 'reply'), 0)) > i.dev_replied_at", [guild])
    }
    pub fn set_message(id: i64, ch: &str, msg: &str) { run("UPDATE issues SET channel_id = ?, message_id = ? WHERE id = ?", params![ch, msg, id]); }
    pub fn set_title(id: i64, t: &str) { run("UPDATE issues SET title = ? WHERE id = ?", params![t, id]); }
    pub fn set_category(id: i64, c: &str) { run("UPDATE issues SET category = ? WHERE id = ?", params![c, id]); }
    pub fn closed_before(guild: &str, ts: i64) -> Vec<Issue> { all(&format!("SELECT i.*, {COUNT} FROM issues i WHERE guild_id = ? AND status IN ('fixed', 'wont_fix', 'cannot_reproduce') AND updated_at < ?"), params![guild, ts], Issue::row) }
    pub fn fixed_to_archive(guild: &str, ts: i64) -> Vec<Issue> { all(&format!("SELECT i.*, {COUNT} FROM issues i WHERE guild_id = ? AND status = 'fixed' AND thread_id IS NOT NULL AND thread_archived = 0 AND updated_at < ?"), params![guild, ts], Issue::row) }
    pub fn set_thread_archived(id: i64, v: bool) { run("UPDATE issues SET thread_archived = ? WHERE id = ?", params![v, id]); }
    /// All issues that share one developer thread.
    pub fn by_talk_thread(t: &str) -> Vec<Issue> { all(&format!("SELECT i.*, {COUNT} FROM issues i WHERE talk_thread_id = ?"), [t], Issue::row) }
    pub fn set_talk_history(id: i64, v: bool) { run("UPDATE issues SET talk_history = ? WHERE id = ?", params![v, id]); }
    pub fn set_talk_thread(id: i64, t: Option<&str>) { run("UPDATE issues SET talk_thread_id = ? WHERE id = ?", params![t, id]); }
    pub fn touch(id: i64) { run("UPDATE issues SET updated_at = ? WHERE id = ?", params![now(), id]); }
    pub fn delete(id: i64) {
        for t in ["evidence", "watchers", "events", "issue_seen", "replies"] { run(&format!("DELETE FROM {t} WHERE issue_id = ?"), [id]); }
        vectors::forget(&format!("i:{id}"));
        run("DELETE FROM issues WHERE id = ?", [id]);
    }
}
pub mod vectors {
    use super::*;
    pub fn get(key: &str) -> Option<(String, Vec<u8>)> { one("SELECT sig, vecs FROM vec.vectors WHERE key = ?", [key], |r| Ok((r.get(0)?, r.get(1)?))) }
    pub fn set(key: &str, sig: &str, v: &[u8]) { run("INSERT OR REPLACE INTO vec.vectors (key, sig, vecs) VALUES (?, ?, ?)", params![key, sig, v]); }
    pub fn forget(key: &str) { run("DELETE FROM vec.vectors WHERE key = ?", [key]); }
}
pub mod replies {
    use super::*;
    pub fn add(issue: i64, user: &str, kind: &str, text: &str) { run("INSERT INTO replies (issue_id, user_id, kind, text, created_at) VALUES (?, ?, ?, ?, ?)", params![issue, user, kind, text, now()]); }
    pub fn latest(issue: i64) -> Option<Reply> { one("SELECT * FROM replies WHERE issue_id = ? ORDER BY id DESC LIMIT 1", [issue], Reply::row) }
    /// Not yet on their Trello card, oldest first, with the card's id.
    pub fn for_trello(guild: &str) -> Vec<(Reply, String)> {
        all("SELECT r.*, c.card_id FROM replies r JOIN trello_cards c ON c.issue_id = r.issue_id WHERE c.guild_id = ? AND c.card_id != '' AND r.on_trello = 0 ORDER BY r.id", [guild], |r| Ok((Reply::row(r)?, r.get("card_id")?)))
    }
    pub fn on_trello(id: i64) { run("UPDATE replies SET on_trello = 1 WHERE id = ?", [id]); }
    /// They go on the other issue's card as well: the card they were on is deleted.
    pub fn move_all(from: i64, to: i64) { run("UPDATE replies SET issue_id = ?, on_trello = 0 WHERE issue_id = ?", [to, from]); }
    pub fn again(issue: i64) { run("UPDATE replies SET on_trello = 0 WHERE issue_id = ?", [issue]); }
    pub fn remove_from(issue: i64, user: &str) { run("DELETE FROM replies WHERE issue_id = ? AND user_id = ?", params![issue, user]); }
    pub fn remove_user(guild: &str, user: &str) { run("DELETE FROM replies WHERE user_id = ? AND issue_id IN (SELECT id FROM issues WHERE guild_id = ?)", [user, guild]); }
}
pub mod cards {
    use super::*;
    pub fn get(issue: i64) -> Option<Card> { one("SELECT * FROM trello_cards WHERE issue_id = ?", [issue], Card::row) }
    pub fn for_guild(g: &str) -> Vec<Card> { all("SELECT * FROM trello_cards WHERE guild_id = ?", [g], Card::row) }
    pub fn save(it: &Issue, card: &str, sent: Option<(&str, &str)>) {
        run("INSERT INTO trello_cards (issue_id, guild_id, card_id, name, info, status) VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(issue_id) DO UPDATE SET card_id = excluded.card_id, name = excluded.name, info = excluded.info, status = excluded.status",
            params![it.id, it.guild_id, card, sent.map(|s| s.0), sent.map(|s| s.1), sent.map(|_| &it.status)]);
    }
    pub fn saw(issue: i64, list: &str, ticked: bool) { run("UPDATE trello_cards SET list_id = ?, ticked = ? WHERE issue_id = ?", params![list, ticked, issue]); }
    /// Whether the card was in the archive when the bot last looked (NULL: not looked yet).
    pub fn archived(issue: i64, away: bool) { run("UPDATE trello_cards SET archived = ? WHERE issue_id = ?", params![away, issue]); }
    /// The status the card stands for, when nothing has to be sent for it.
    pub fn status(issue: i64, status: &str) { run("UPDATE trello_cards SET status = ? WHERE issue_id = ?", params![status, issue]); }
    /// Delete the card and start a new one: Trello keeps old titles in a card's history, so erased text needs a fresh card.
    pub fn replace(issue: i64) { run("UPDATE trello_cards SET replace_card = 1 WHERE issue_id = ? AND card_id != ''", [issue]); }
    pub fn forget(issue: i64) { run("DELETE FROM trello_cards WHERE issue_id = ?", [issue]); run("DELETE FROM trello_told WHERE issue_id = ?", [issue]); }
    /// Whose words or name were ever put on this card.
    pub fn told(issue: i64, users: &[String]) { for u in users { run("INSERT OR IGNORE INTO trello_told (issue_id, user_id) VALUES (?, ?)", params![issue, u]); } }
    pub fn with_words_of(g: &str, u: &str) -> Vec<i64> { ids("SELECT t.issue_id FROM trello_told t JOIN trello_cards c ON c.issue_id = t.issue_id WHERE c.guild_id = ? AND t.user_id = ?", [g, u]) }
}
pub mod evidence {
    use super::*;
    pub fn add(issue: i64, report: i64, user: &str, kind: &str, name: &str, url: &str, path: Option<&str>, trello: bool) {
        run("INSERT INTO evidence (issue_id, report_id, user_id, kind, name, url, path, created_at, trello) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)", params![issue, report, user, kind, name, url, path, now(), trello.then_some("")]);
    }
    /// Images that are not on the card of their issue yet, with that card (if there is one). `trello` is None: not meant for Trello,
    /// "": still to be sent, "card:attachment": where it is, "card:-": Trello didn't take it.
    pub fn for_trello(guild: &str) -> Vec<(Evidence, Option<String>)> {
        all("SELECT e.*, c.card_id AS card FROM evidence e JOIN issues i ON i.id = e.issue_id LEFT JOIN trello_cards c ON c.issue_id = e.issue_id AND c.card_id != ''
            WHERE i.guild_id = ? AND e.trello IS NOT NULL AND e.trello NOT LIKE COALESCE(c.card_id, '') || ':%' ORDER BY e.id", [guild], |r| Ok((Evidence::row(r)?, r.get("card")?)))
    }
    pub fn on_trello(id: i64, place: &str) { run("UPDATE evidence SET trello = ? WHERE id = ?", params![place, id]); }
    /// Their card was deleted: put them on the next one.
    pub fn again(issue: i64) { run("UPDATE evidence SET trello = '' WHERE issue_id = ? AND trello IS NOT NULL", [issue]); }
    pub fn for_issue(id: i64) -> Vec<Evidence> { all("SELECT * FROM evidence WHERE issue_id = ? ORDER BY report_id, id", [id], Evidence::row) }
    pub fn for_report(id: i64) -> Vec<Evidence> { all("SELECT * FROM evidence WHERE report_id = ?", [id], Evidence::row) }
    pub fn set_ocr(id: i64, t: &str) { run("UPDATE evidence SET ocr_text = ? WHERE id = ?", params![t, id]); }
    pub fn move_report(r: i64, to: i64) { run("UPDATE evidence SET issue_id = ? WHERE report_id = ?", [to, r]); }
    pub fn move_all(from: i64, to: i64) { run("UPDATE evidence SET issue_id = ? WHERE issue_id = ?", [to, from]); }
    pub fn delete_for_report(r: i64) { run("DELETE FROM evidence WHERE report_id = ?", [r]); }
}
pub mod reports {
    use super::*;
    fn some(v: &str) -> Option<&str> { Some(v).filter(|v| !v.is_empty()) }
    pub fn add(issue: i64, user: &str, text: &str, platform: &str, version: &str, area: Option<&str>) -> i64 {
        insert("INSERT INTO reports (issue_id, user_id, text, platform, version, area, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)", params![issue, user, text, some(platform), some(version), area, now()])
    }
    /// What is affected, according to the first player who said so.
    pub fn area(issue: i64) -> Option<String> { one("SELECT area FROM reports WHERE issue_id = ? AND area IS NOT NULL ORDER BY created_at, id LIMIT 1", [issue], |r| r.get(0)) }
    pub fn get(id: i64) -> Option<Report> { one("SELECT * FROM reports WHERE id = ?", [id], Report::row) }
    pub fn delete(id: i64) { run("DELETE FROM reports WHERE id = ?", [id]); }
    pub fn update(id: i64, text: &str, platform: &str, version: &str) { run("UPDATE reports SET text = ?, platform = ?, version = ?, edited_at = ? WHERE id = ?", params![text, some(platform), some(version), now(), id]); }
    pub fn by_user(g: &str, u: &str) -> Vec<Report> { all("SELECT r.* FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ? AND r.user_id = ? ORDER BY r.created_at DESC", [g, u], Report::row) }
    pub fn delete_for_issue(id: i64) { run("DELETE FROM reports WHERE issue_id = ?", [id]); }
    /// Keeps the row (so the developers' work isn't lost) but removes everything personal.
    pub fn anonymize(id: i64) { run("UPDATE reports SET user_id = '0', text = '[removed at the reporter''s request]', platform = NULL, version = NULL WHERE id = ?", [id]); }
    pub fn earliest(id: i64) -> Option<Report> { one("SELECT * FROM reports WHERE issue_id = ? ORDER BY created_at, id LIMIT 1", [id], Report::row) }
    pub fn latest_by(issue: i64, u: &str) -> Option<Report> { one("SELECT * FROM reports WHERE issue_id = ? AND user_id = ? ORDER BY created_at DESC, id DESC LIMIT 1", params![issue, u], Report::row) }
    /// Newest first.
    pub fn for_issue(id: i64) -> Vec<Report> { all("SELECT * FROM reports WHERE issue_id = ? ORDER BY created_at DESC, id DESC", [id], Report::row) }
    pub fn for_guild(g: &str) -> Vec<(Report, String)> { all("SELECT r.*, i.title AS issue_title FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ? ORDER BY r.id", [g], |r| Ok((Report::row(r)?, r.get("issue_title")?))) }
    pub fn has_user(issue: i64, u: &str) -> bool { one("SELECT 1 FROM reports WHERE issue_id = ? AND user_id = ?", params![issue, u], |_| Ok(())).is_some() }
    pub fn last_by(g: &str, u: &str) -> Option<i64> { one("SELECT MAX(r.created_at) FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ? AND r.user_id = ?", [g, u], |r| r.get(0)).flatten() }
    pub fn versions(id: i64) -> Vec<String> { all("SELECT DISTINCT version FROM reports WHERE issue_id = ? AND version IS NOT NULL ORDER BY version", [id], |r| r.get(0)) }
    pub fn move_all(from: i64, to: i64) { run("UPDATE reports SET issue_id = ? WHERE issue_id = ?", [to, from]); }
    pub fn relocate(r: i64, to: i64) { run("UPDATE reports SET issue_id = ? WHERE id = ?", [to, r]); }
    /// (reports, players)
    pub fn stats(id: i64) -> (i64, i64) { one("SELECT COUNT(*), COUNT(DISTINCT user_id) FROM reports WHERE issue_id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((0, 0)) }
}
pub mod watchers {
    use super::*;
    pub fn add(i: i64, u: &str) { run("INSERT OR IGNORE INTO watchers (issue_id, user_id) VALUES (?, ?)", params![i, u]); }
    pub fn remove(i: i64, u: &str) { run("DELETE FROM watchers WHERE issue_id = ? AND user_id = ?", params![i, u]); }
    pub fn has(i: i64, u: &str) -> bool { one("SELECT 1 FROM watchers WHERE issue_id = ? AND user_id = ?", params![i, u], |_| Ok(())).is_some() }
    pub fn for_issue(i: i64) -> Vec<String> { all("SELECT user_id FROM watchers WHERE issue_id = ?", [i], |r| r.get(0)) }
    pub fn for_user(g: &str, u: &str) -> Vec<i64> { ids("SELECT i.id FROM watchers w JOIN issues i ON i.id = w.issue_id WHERE i.guild_id = ? AND w.user_id = ?", [g, u]) }
    pub fn remove_user(g: &str, u: &str) { run("DELETE FROM watchers WHERE user_id = ? AND issue_id IN (SELECT id FROM issues WHERE guild_id = ?)", [u, g]); }
    pub fn move_all(from: i64, to: i64) {
        run("INSERT OR IGNORE INTO watchers (issue_id, user_id) SELECT ?, user_id FROM watchers WHERE issue_id = ?", [to, from]);
        run("DELETE FROM watchers WHERE issue_id = ?", [from]);
    }
}
/// When each player last opened an issue in My issues.
pub mod seen {
    use super::*;
    pub fn mark(i: i64, u: &str) { run("INSERT OR REPLACE INTO issue_seen (issue_id, user_id, seen_at) VALUES (?, ?, ?)", params![i, u, now()]); }
    pub fn remove_user(u: &str) { run("DELETE FROM issue_seen WHERE user_id = ?", [u]); }
    pub fn unread(it: &Issue, u: &str) -> bool {
        it.dev_replied_at.is_some_and(|t| t > one("SELECT seen_at FROM issue_seen WHERE issue_id = ? AND user_id = ?", params![it.id, u], |r| r.get(0)).unwrap_or(0))
    }
}
/// What happened to an issue.
pub mod events {
    use super::*;
    pub fn add(i: i64, kind: &str, actor: Option<&str>, detail: Option<&str>) { run("INSERT INTO events (issue_id, kind, actor_id, detail, created_at) VALUES (?, ?, ?, ?, ?)", params![i, kind, actor, detail, now()]); }
    /// Newest first.
    pub fn for_issue(i: i64, limit: i64) -> Vec<Event> { all("SELECT * FROM events WHERE issue_id = ? ORDER BY id DESC LIMIT ?", [i, limit], Event::row) }
    /// How many players confirmed the current fix (counted since the last status change).
    pub fn confirmed(i: i64) -> i64 {
        one("SELECT COUNT(DISTINCT COALESCE(actor_id, id)) FROM events WHERE issue_id = ?1 AND kind = 'confirmed' AND id > COALESCE((SELECT MAX(id) FROM events WHERE issue_id = ?1 AND kind = 'status'), 0)", [i], |r| r.get(0)).unwrap_or(0)
    }
    /// Old titles can be the words of someone who erased their data.
    pub fn clear_titles(i: i64) { run("UPDATE events SET detail = 'title or category' WHERE issue_id = ? AND kind = 'edited'", [i]); }
    pub fn clear_actor(u: &str) { run("UPDATE events SET actor_id = NULL WHERE actor_id = ?", [u]); }
    pub fn move_all(from: i64, to: i64) { run("UPDATE events SET issue_id = ? WHERE issue_id = ?", [to, from]); }
}
pub mod prefs {
    use super::*;
    pub fn dm_off(u: &str) -> bool { one("SELECT dm_off FROM user_prefs WHERE user_id = ?", [u], |r| r.get(0)).unwrap_or(false) }
    pub fn set_dm_off(u: &str, off: bool) { run("INSERT INTO user_prefs (user_id, dm_off) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET dm_off = excluded.dm_off", params![u, off]); }
    pub fn delete(u: &str) { for t in ["user_prefs", "user_names", "user_handles"] { run(&format!("DELETE FROM {t} WHERE user_id = ?"), [u]); } }
    pub fn username(u: &str) -> Option<String> { one("SELECT username FROM user_handles WHERE user_id = ?", [u], |r| r.get(0)) }
    pub fn set_username(u: &str, n: &str) { run("INSERT INTO user_handles (user_id, username) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET username = excluded.username", [u, n]); }
    pub fn name(u: &str, g: &str) -> Option<String> { one("SELECT name FROM user_names WHERE guild_id = ? AND user_id = ?", [g, u], |r| r.get(0)) }
    pub fn set_name(u: &str, g: &str, n: &str) { run("INSERT INTO user_names (guild_id, user_id, name) VALUES (?, ?, ?) ON CONFLICT(guild_id, user_id) DO UPDATE SET name = excluded.name", [g, u, n]); }
}
pub mod kb_stats {
    use super::*;
    pub fn bump(g: &str, a: &str, field: &'static str) {
        run("INSERT OR IGNORE INTO kb_stats (guild_id, article_id) VALUES (?, ?)", [g, a]);
        run(&format!("UPDATE kb_stats SET {field} = {field} + 1 WHERE guild_id = ? AND article_id = ?"), [g, a]);
    }
    pub fn get(g: &str, a: &str) -> Stat { one("SELECT * FROM kb_stats WHERE guild_id = ? AND article_id = ?", [g, a], Stat::row).unwrap_or_default() }
    pub fn for_guild(g: &str) -> Vec<Stat> { all("SELECT * FROM kb_stats WHERE guild_id = ? ORDER BY shown DESC", [g], Stat::row) }
}
/// Pairs a person said are different problems.
pub mod decisions {
    use super::*;
    pub fn keep_separate(g: &str, a: i64, b: i64) { run("INSERT OR IGNORE INTO dup_decisions (guild_id, a, b) VALUES (?, ?, ?)", params![g, a.min(b), a.max(b)]); }
    pub fn has(g: &str, a: i64, b: i64) -> bool { one("SELECT 1 FROM dup_decisions WHERE guild_id = ? AND a = ? AND b = ?", params![g, a.min(b), a.max(b)], |_| Ok(())).is_some() }
}

/// Articles are also kept in a plain JSON file (and a copy with the backups): if the database is ever replaced, they come back.
pub mod articles {
    use super::*;
    const FIELDS: [&str; 12] = ["guild_id", "title", "symptoms", "phrases", "body", "link", "enabled", "draft", "source_issue_id", "created_by", "created_at", "updated_at"];
    fn files() -> Vec<PathBuf> {
        match env("ARTICLES_FILE") {
            Some(f) => vec![f.into()],
            None if in_memory() => vec![],
            None => vec![data_dir().join("knowledge-articles.json"), BACKUP_DIR.join("knowledge-articles.json")],
        }
    }
    static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false); // never overwrite the file before it was read once
    fn write() {
        let files = files();
        if files.is_empty() || !READY.load(std::sync::atomic::Ordering::Relaxed) { return; }
        let rows = all("SELECT * FROM articles ORDER BY id", [], |r| {
            let mut o = serde_json::Map::new();
            for f in FIELDS { o.insert(f.into(), match r.get::<_, Sql>(f)? { Sql::Integer(n) => json!(n), Sql::Text(t) => json!(t), Sql::Real(x) => json!(x), _ => Value::Null }); }
            Ok(Value::Object(o))
        });
        let text = serde_json::to_string_pretty(&json!({ "saved_at": now(), "articles": rows })).unwrap();
        for f in files {
            let tmp = f.with_extension("json.tmp");
            let done = std::fs::create_dir_all(f.parent().unwrap_or(Path::new("."))).and_then(|_| std::fs::write(&tmp, &text)).and_then(|_| std::fs::rename(&tmp, &f));
            if let Err(e) = done { eprintln!("Could not save knowledge articles to {}: {e}", f.display()); }
        }
    }
    /// Add saved articles the database doesn't have. Returns how many.
    pub fn restore() -> i64 {
        let mut n = 0;
        let mut had = std::collections::HashSet::new();
        for f in files() {
            let Some(saved) = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
            for a in saved["articles"].as_array().into_iter().flatten() {
                let t = |k: &str| a[k].as_str().filter(|v| !v.is_empty());
                let (Some(g), Some(title), Some(sym), Some(body)) = (t("guild_id"), t("title"), t("symptoms"), t("body")) else { continue };
                if !had.insert(format!("{g}\n{}", title.to_lowercase())) || one("SELECT 1 FROM articles WHERE guild_id = ? AND lower(title) = lower(?)", [g, title], |_| Ok(())).is_some() { continue; }
                run("INSERT INTO articles (guild_id, title, symptoms, phrases, body, link, enabled, draft, source_issue_id, created_by, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![g, title, sym, t("phrases"), body, t("link"), a["enabled"].as_i64() != Some(0), a["draft"].as_i64().unwrap_or(0) != 0, a["source_issue_id"].as_i64(), t("created_by"), a["created_at"].as_i64().unwrap_or(now()), a["updated_at"].as_i64().unwrap_or(now())]);
                n += 1;
            }
        }
        READY.store(true, std::sync::atomic::Ordering::Relaxed);
        write();
        if n > 0 { println!("Restored {n} knowledge article{} from the saved file.", crate::util::s(n)); }
        n
    }
    #[derive(Default)]
    pub struct New<'a> { pub title: &'a str, pub symptoms: &'a str, pub phrases: &'a str, pub body: &'a str, pub link: Option<&'a str>, pub created_by: Option<&'a str>, pub draft: bool, pub source: Option<i64> }
    pub fn add(g: &str, a: New) -> i64 {
        let id = insert("INSERT INTO articles (guild_id, title, symptoms, phrases, body, link, enabled, draft, source_issue_id, created_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![g, a.title, a.symptoms, Some(a.phrases).filter(|p| !p.is_empty()), a.body, a.link, !a.draft, a.draft, a.source, a.created_by, now()]);
        write();
        id
    }
    pub fn get(id: i64) -> Option<Article> { one("SELECT * FROM articles WHERE id = ?", [id], Article::row) }
    /// By title.
    pub fn list(g: &str) -> Vec<Article> { all("SELECT * FROM articles WHERE guild_id = ? ORDER BY title COLLATE NOCASE", [g], Article::row) }
    pub fn published(g: &str) -> Vec<Article> { list(g).into_iter().filter(|a| a.enabled && !a.draft).collect() }
    /// Article id -> the words of the issues developers linked to it, so the matcher learns how players really put it.
    pub fn learned(g: &str) -> std::collections::HashMap<i64, String> {
        let mut out = std::collections::HashMap::<i64, String>::new();
        for (a, t) in all("SELECT i.article_id, i.title || ' ' || COALESCE(GROUP_CONCAT(substr(r.text, 1, 300), ' '), '') FROM issues i LEFT JOIN reports r ON r.issue_id = i.id WHERE i.guild_id = ? AND i.article_id IS NOT NULL GROUP BY i.id", [g], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            let e = out.entry(a).or_default();
            *e = crate::util::cut(&format!("{e} {t}"), 2000).to_string();
        }
        out
    }
    pub fn update(id: i64, a: New) {
        run("UPDATE articles SET title = ?, symptoms = ?, phrases = ?, body = ?, link = ?, updated_at = ? WHERE id = ?", params![a.title, a.symptoms, Some(a.phrases).filter(|p| !p.is_empty()), a.body, a.link, now(), id]);
        write();
    }
    /// Turning an article on also publishes a draft.
    pub fn set_enabled(id: i64, on: bool) { run("UPDATE articles SET enabled = ?1, draft = CASE WHEN ?1 THEN 0 ELSE draft END, updated_at = ?2 WHERE id = ?3", params![on, now(), id]); write(); }
    pub fn drafts(g: &str) -> Vec<Article> { all("SELECT * FROM articles WHERE guild_id = ? AND draft = 1 ORDER BY id DESC", [g], Article::row) }
    pub fn for_issue(i: i64) -> Option<Article> { one("SELECT * FROM articles WHERE source_issue_id = ?", [i], Article::row) }
    pub fn delete(id: i64) {
        run("UPDATE issues SET article_id = NULL WHERE article_id = ?", [id]);
        run("DELETE FROM articles WHERE id = ?", [id]);
        vectors::forget(&format!("a:{id}"));
        write();
    }
}
/// (issues, reports, articles) stored for a server.
pub fn summary(g: &str) -> (i64, i64, i64) {
    one("SELECT (SELECT COUNT(*) FROM issues WHERE guild_id = ?1), (SELECT COUNT(*) FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ?1), (SELECT COUNT(*) FROM articles WHERE guild_id = ?1)", [g], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
}
