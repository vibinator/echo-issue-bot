import { DatabaseSync } from 'node:sqlite';
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';

export const DB_PATH = process.env.DB_PATH ?? 'data/issues.db';
/** Where backups go. Point this at a different folder/share than the database so one accident can't take both. */
export const BACKUP_DIR = process.env.BACKUP_DIR ?? path.join('data', 'backups');

mkdirSync(path.dirname(DB_PATH) === '.' ? 'data' : path.dirname(DB_PATH), { recursive: true });

// Self-healing: if the database file is gone (folder deleted, new volume…) but a backup survives, restore the
// newest backup before opening, so everything – issues, reports, articles, settings, panel/thread ids – comes back.
export let restoredFrom = null;
if (DB_PATH !== ':memory:' && !existsSync(DB_PATH) && existsSync(BACKUP_DIR)) {
  const newest = readdirSync(BACKUP_DIR).filter((f) => f.endsWith('.db')).sort().at(-1);
  if (newest) {
    copyFileSync(path.join(BACKUP_DIR, newest), DB_PATH);
    restoredFrom = newest;
    console.log(`Database was missing – restored from backup ${newest}`);
  }
}

export const db = new DatabaseSync(DB_PATH);

// Speed: readers no longer wait for writers (WAL), and a write doesn't force a slow disk flush every time – the
// difference is large on a NAS disk. Safe for the bot's data folder; set DB_WAL=0 if it lives on a network share (SMB/NFS).
if (DB_PATH !== ':memory:' && process.env.DB_WAL !== '0') {
  try { db.exec('PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;'); } catch (e) { console.error('Could not enable WAL mode:', e.message); }
}
db.exec('PRAGMA busy_timeout = 5000;');

db.exec(`
CREATE TABLE IF NOT EXISTS settings (
  guild_id TEXT PRIMARY KEY, channel_id TEXT, dev_role_id TEXT
);
CREATE TABLE IF NOT EXISTS issues (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  guild_id TEXT NOT NULL,
  title TEXT NOT NULL,
  category TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'new',
  dev_note TEXT,
  handled_by TEXT,
  channel_id TEXT, message_id TEXT,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS reports (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  issue_id INTEGER NOT NULL REFERENCES issues(id),
  user_id TEXT NOT NULL,
  text TEXT NOT NULL,
  platform TEXT,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS dup_decisions (
  guild_id TEXT NOT NULL, a INTEGER NOT NULL, b INTEGER NOT NULL, PRIMARY KEY (guild_id, a, b)
);
CREATE TABLE IF NOT EXISTS evidence (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  issue_id INTEGER NOT NULL,
  report_id INTEGER,
  user_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  url TEXT NOT NULL,
  channel_id TEXT, message_id TEXT,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS watchers (
  issue_id INTEGER NOT NULL, user_id TEXT NOT NULL, PRIMARY KEY (issue_id, user_id)
);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  issue_id INTEGER NOT NULL, kind TEXT NOT NULL, actor_id TEXT, detail TEXT, created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_issue ON events(issue_id);
CREATE TABLE IF NOT EXISTS articles (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  guild_id TEXT NOT NULL,
  title TEXT NOT NULL,
  symptoms TEXT NOT NULL,        -- how players describe it (fuzzy matched)
  phrases TEXT,                  -- exact error text, one per line (always matches)
  body TEXT NOT NULL,            -- the answer
  link TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  created_by TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_stats (
  guild_id TEXT NOT NULL, article_id TEXT NOT NULL,
  shown INTEGER NOT NULL DEFAULT 0, helped INTEGER NOT NULL DEFAULT 0,
  denied INTEGER NOT NULL DEFAULT 0, filed INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (guild_id, article_id)
);
CREATE TABLE IF NOT EXISTS user_prefs (
  user_id TEXT PRIMARY KEY, dm_off INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_evidence_issue ON evidence(issue_id);
CREATE INDEX IF NOT EXISTS idx_evidence_report ON evidence(report_id);
CREATE INDEX IF NOT EXISTS idx_reports_user ON reports(user_id);
CREATE INDEX IF NOT EXISTS idx_watchers_user ON watchers(user_id);
CREATE INDEX IF NOT EXISTS idx_issues_guild ON issues(guild_id, status);
CREATE INDEX IF NOT EXISTS idx_reports_issue ON reports(issue_id);
CREATE INDEX IF NOT EXISTS idx_reports_issue_user ON reports(issue_id, user_id);
`);

// Lightweight migrations so databases created by older versions keep working.
function addColumn(table, col, ddl) {
  const cols = db.prepare(`PRAGMA table_info(${table})`).all();
  if (!cols.some((c) => c.name === col)) db.exec(`ALTER TABLE ${table} ADD COLUMN ${col} ${ddl}`);
}
addColumn('issues', 'priority', "TEXT NOT NULL DEFAULT 'normal'");
addColumn('issues', 'owner_id', 'TEXT');
addColumn('issues', 'fixed_version', 'TEXT');
addColumn('issues', 'fixed_at', 'INTEGER');
addColumn('issues', 'thread_id', 'TEXT');
addColumn('issues', 'talk_thread_id', 'TEXT');
addColumn('issues', 'talk_history', 'INTEGER NOT NULL DEFAULT 0'); // 1 = the issue's earlier reports/notes/activity were posted into its thread // private developer<->players thread in the developer hub channel
addColumn('issues', 'kind', "TEXT NOT NULL DEFAULT 'bug'"); // 'install' (install issue) | 'bug' (bug in game)
addColumn('reports', 'version', 'TEXT');
addColumn('settings', 'dev_channel_id', 'TEXT');
addColumn('settings', 'changelog_channel_id', 'TEXT');
addColumn('settings', 'threshold', 'REAL NOT NULL DEFAULT 0.25');
addColumn('settings', 'stale_days', 'INTEGER NOT NULL DEFAULT 7');
addColumn('settings', 'cooldown_sec', 'INTEGER NOT NULL DEFAULT 60');
addColumn('settings', 'last_digest', 'INTEGER');
addColumn('settings', 'reporter_role_id', 'TEXT');
addColumn('settings', 'status_role_id', 'TEXT');
addColumn('settings', 'board_channel_id', 'TEXT');
addColumn('settings', 'board_message_id', 'TEXT');
addColumn('reports', 'edited_at', 'INTEGER');
addColumn('reports', 'area', 'TEXT'); // what the player said is affected: Client, Servers, Backend or Website (NULL = not sure)
addColumn('settings', 'trello_since', 'INTEGER'); // Trello comments up to this moment have been looked at
addColumn('issues', 'dev_replied_at', 'INTEGER'); // when a developer last changed the status or wrote a note: drives the "new reply" marker in My issues
addColumn('user_prefs', 'display_name', 'TEXT'); // no longer used (it was one name for every server); cleared below
db.exec('UPDATE user_prefs SET display_name = NULL WHERE display_name IS NOT NULL');
// A name is remembered per server (the nickname they use THERE) and only for people who report or take issues.
db.exec('CREATE TABLE IF NOT EXISTS user_names (guild_id TEXT NOT NULL, user_id TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (guild_id, user_id))');
// In a file of its own: it can always be worked out again, so it doesn't belong in 168 backups.
const VECTORS = DB_PATH === ':memory:' ? DB_PATH : path.join(path.dirname(DB_PATH), 'vectors.db');
try { db.exec(`ATTACH DATABASE '${VECTORS.replace(/'/g, "''")}' AS vec`); } catch (e) { console.error(`Could not open ${VECTORS} (${e.message}); starting without it.`); db.exec("ATTACH DATABASE ':memory:' AS vec"); }
db.exec('CREATE TABLE IF NOT EXISTS vec.vectors (key TEXT PRIMARY KEY, sig TEXT NOT NULL, vecs BLOB NOT NULL)');
// what players answer to a developers' message. kind: reply | closed (they closed the bug) | solved (only for them, others still have it)
db.exec(`CREATE TABLE IF NOT EXISTS replies (id INTEGER PRIMARY KEY AUTOINCREMENT, issue_id INTEGER NOT NULL, user_id TEXT NOT NULL, kind TEXT NOT NULL,
  text TEXT NOT NULL, created_at INTEGER NOT NULL, on_trello INTEGER NOT NULL DEFAULT 0)`);
db.exec('CREATE TABLE IF NOT EXISTS trello_told (issue_id INTEGER NOT NULL, user_id TEXT NOT NULL, PRIMARY KEY (issue_id, user_id))');
db.exec('CREATE TABLE IF NOT EXISTS user_handles (user_id TEXT PRIMARY KEY, username TEXT NOT NULL)'); // Discord usernames, only of people named on a Trello card
db.exec('CREATE TABLE IF NOT EXISTS issue_seen (issue_id INTEGER NOT NULL, user_id TEXT NOT NULL, seen_at INTEGER NOT NULL, PRIMARY KEY (issue_id, user_id))');
addColumn('evidence', 'path', 'TEXT'); // uploaded files live in the private evidence folder; this is their relative path
addColumn('settings', 'article_role_id', 'TEXT');    // can manage knowledge articles without being a full developer
addColumn('settings', 'panel_channel_id', 'TEXT');   // the one public control-panel message
addColumn('settings', 'panel_message_id', 'TEXT');
addColumn('settings', 'auto_merge', 'INTEGER NOT NULL DEFAULT 0'); // 1 = merge near-identical open issues automatically
addColumn('settings', 'last_nudge', 'INTEGER');          // when owners were last sent their weekly "gone quiet" reminder
addColumn('settings', 'seeded_articles', 'TEXT');      // JSON list of starter articles already added to this server (so a deleted one never comes back)
addColumn('articles', 'draft', 'INTEGER NOT NULL DEFAULT 0');       // 1 = proposed from a resolved issue, waiting for a person to publish it
addColumn('articles', 'source_issue_id', 'INTEGER');                 // the issue a draft was proposed from (one draft per issue)
addColumn('evidence', 'ocr_text', 'TEXT');                           // text read from a screenshot ('' = looked, nothing found; NULL = not looked at yet)
addColumn('issues', 'article_id', 'INTEGER'); // knowledge article a developer linked to this issue as its answer / workaround
addColumn('issues', 'thread_archived', 'INTEGER NOT NULL DEFAULT 0'); // 1 = the bot archived this fixed issue's thread
addColumn('settings', 'threads_backfilled', 'INTEGER NOT NULL DEFAULT 0'); // 1 = the one-time "threads for existing open issues" has been run
addColumn('settings', 'retention_days', 'INTEGER NOT NULL DEFAULT 0'); // 0 = keep closed issues until deleted by hand

// The Trello card made for each bug, with what was last sent, so only real changes go out. card_id '' = deleted on Trello by a person.
db.exec(`CREATE TABLE IF NOT EXISTS trello_cards (
  issue_id INTEGER PRIMARY KEY, guild_id TEXT NOT NULL, card_id TEXT NOT NULL, name TEXT, info TEXT, status TEXT, replace_card INTEGER NOT NULL DEFAULT 0
)`);

addColumn('trello_cards', 'list_id', 'TEXT');   // where the card was, and whether it was ticked, when the bot last looked:
addColumn('trello_cards', 'ticked', 'INTEGER NOT NULL DEFAULT 0'); // anything different now was done by a person on Trello
addColumn('trello_cards', 'archived', 'INTEGER'); // whether it was in the archive then (NULL = not looked yet)

// The "Seen" status was removed: those issues are New again. Their cards' remembered status changes too, so no card is moved for it.
export const wasSeen = db.prepare("SELECT id FROM issues WHERE status = 'seen'").all().map((r) => r.id);
db.exec("UPDATE issues SET status = 'new' WHERE status = 'seen'");
db.exec("UPDATE trello_cards SET status = 'new' WHERE status = 'seen'");

// Compiling SQL text costs more than running most of these small queries, so each distinct query is compiled once and reused.
const statements = new Map();
function stmt(text) {
  let st = statements.get(text);
  if (!st) statements.set(text, (st = db.prepare(text)));
  return st;
}

const now = () => Date.now();
const SETTING_KEYS = ['dev_channel_id', 'changelog_channel_id', 'threshold', 'stale_days', 'cooldown_sec', 'last_digest', 'reporter_role_id', 'status_role_id', 'board_channel_id', 'board_message_id', 'retention_days', 'article_role_id', 'panel_channel_id', 'panel_message_id', 'auto_merge', 'last_nudge', 'seeded_articles', 'threads_backfilled', 'trello_since'];

/** What is stored for a server – shown after /setup so you can see nothing was lost. */
export const summary = (guild) => ({
  issues: stmt('SELECT COUNT(*) AS n FROM issues WHERE guild_id = ?').get(guild).n,
  reports: stmt('SELECT COUNT(*) AS n FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ?').get(guild).n,
  articles: stmt('SELECT COUNT(*) AS n FROM articles WHERE guild_id = ?').get(guild).n,
});

export const settings = {
  get: (g) => stmt('SELECT * FROM settings WHERE guild_id = ?').get(g),
  all: () => stmt('SELECT * FROM settings').all(),
  set: (g, channel, role) => stmt(
    `INSERT INTO settings (guild_id, channel_id, dev_role_id) VALUES (?, ?, ?)
     ON CONFLICT(guild_id) DO UPDATE SET channel_id = excluded.channel_id, dev_role_id = excluded.dev_role_id`
  ).run(g, channel, role),
  update: (g, patch) => {
    for (const [k, v] of Object.entries(patch)) {
      if (!SETTING_KEYS.includes(k)) throw new Error(`Unknown setting ${k}`);
      stmt(`UPDATE settings SET ${k} = ? WHERE guild_id = ?`).run(v, g);
    }
  },
};

export const issues = {
  get: (id) => stmt('SELECT * FROM issues WHERE id = ?').get(id),
  create: (guild, title, category, priority = 'normal', kind = 'bug') => Number(stmt(
    'INSERT INTO issues (guild_id, title, category, priority, kind, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)'
  ).run(guild, title, category, priority, kind, now(), now()).lastInsertRowid),
  /** owner: undefined = anyone, 'none' = unassigned, otherwise a user id. Sorted by priority, then affected players. */
  list: (guild, { status, category, owner } = {}) => {
    let sql = `SELECT i.*, (SELECT COUNT(DISTINCT user_id) FROM reports r WHERE r.issue_id = i.id) AS reporters
               FROM issues i WHERE guild_id = ?`;
    const args = [guild];
    if (status) { sql += ' AND status = ?'; args.push(status); }
    if (category) { sql += ' AND category = ?'; args.push(category); }
    if (owner === 'none') sql += ' AND owner_id IS NULL';
    else if (owner) { sql += ' AND owner_id = ?'; args.push(owner); }
    return stmt(
      `${sql} ORDER BY CASE priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'normal' THEN 2 ELSE 3 END,
       reporters DESC, updated_at DESC`
    ).all(...args);
  },
  /** Issues with all report text concatenated, for similarity matching. `kind` limits it to install issues or game bugs. */
  withText: (guild, kind = null) => stmt(
    `SELECT i.id, i.title || ' ' || COALESCE(GROUP_CONCAT(r.text, ' '), '') AS text
     FROM issues i LEFT JOIN reports r ON r.issue_id = i.id WHERE i.guild_id = ? AND (? IS NULL OR i.kind = ?) GROUP BY i.id`
  ).all(guild, kind, kind),
  /** Like withText, but one report's text is left out (used to re-check where that report belongs). */
  withTextExcluding: (guild, reportId, kind = null) => stmt(
    `SELECT i.id, i.title || ' ' || COALESCE(GROUP_CONCAT(r.text, ' '), '') AS text
     FROM issues i LEFT JOIN reports r ON r.issue_id = i.id AND r.id != ? WHERE i.guild_id = ? AND (? IS NULL OR i.kind = ?) GROUP BY i.id`
  ).all(reportId, guild, kind, kind),
  /** The same issues for matching a new report: issues with several reports also carry each report's text (`parts`, newest 20). `without`: a report to leave out. */
  forMatching: (guild, kind = null, without = 0) => {
    const parts = new Map();
    for (const r of stmt(`SELECT r.issue_id, r.text FROM reports r JOIN issues i ON i.id = r.issue_id
      WHERE i.guild_id = ? AND (? IS NULL OR i.kind = ?) AND r.id != ? ORDER BY r.id DESC`).all(guild, kind, kind, without)) {
      const list = parts.get(r.issue_id);
      if (!list) parts.set(r.issue_id, [r.text]); else if (list.length < 20) list.push(r.text);
    }
    return issues.withTextExcluding(guild, without, kind).map((d) => (parts.get(d.id)?.length > 1 ? { ...d, parts: parts.get(d.id) } : d));
  },
  /** byDev: a developer did this (also when there is no Discord user to name, as with a card moved on Trello). */
  setStatus: (id, status, userId, fixedVersion, byDev = !!userId) => {
    stmt('UPDATE issues SET status = ?, handled_by = COALESCE(?, handled_by), updated_at = ?, dev_replied_at = CASE WHEN ? IS NULL THEN dev_replied_at ELSE ? END WHERE id = ?')
      .run(status, userId, now(), byDev ? 1 : null, now(), id);
    if (status === 'fixed') {
      stmt('UPDATE issues SET fixed_at = ?, fixed_version = COALESCE(?, fixed_version) WHERE id = ?')
        .run(now(), fixedVersion || null, id);
    }
  },
  setPriority: (id, p, userId) => stmt('UPDATE issues SET priority = ?, handled_by = ?, updated_at = ? WHERE id = ?').run(p, userId, now(), id),
  /** Link a knowledge article to an issue (null removes the link). */
  setArticle: (id, articleId) => stmt('UPDATE issues SET article_id = ?, updated_at = ? WHERE id = ?').run(articleId, now(), id),
  setOwner: (id, owner) => stmt('UPDATE issues SET owner_id = ?, updated_at = ? WHERE id = ?').run(owner, now(), id),
  setNote: (id, note, userId) => stmt(
    'UPDATE issues SET dev_note = ?, handled_by = ?, updated_at = ?, dev_replied_at = CASE WHEN ? IS NULL THEN dev_replied_at ELSE ? END WHERE id = ?'
  ).run(note, userId, now(), note, now(), id),
  /** Open issues where a player wrote or edited a report after the developers' last reply (so it is waiting on them again). */
  followUps: (guild) => stmt(
    `SELECT i.id FROM issues i WHERE i.guild_id = ? AND i.status IN ('in_progress', 'cannot_reproduce') AND i.dev_replied_at IS NOT NULL
     AND MAX((SELECT MAX(MAX(r.created_at, COALESCE(r.edited_at, 0))) FROM reports r WHERE r.issue_id = i.id),
       COALESCE((SELECT MAX(created_at) FROM replies WHERE issue_id = i.id AND kind = 'reply'), 0)) > i.dev_replied_at`
  ).all(guild).map((r) => r.id),
  setMessage: (id, channel, message) => stmt('UPDATE issues SET channel_id = ?, message_id = ? WHERE id = ?').run(channel, message, id),
  setTitle: (id, title) => stmt('UPDATE issues SET title = ? WHERE id = ?').run(title, id),
  setCategory: (id, category) => stmt('UPDATE issues SET category = ? WHERE id = ?').run(category, id),
  /** Closed issues with no activity since `ts` (for the optional retention clean-up). */
  closedBefore: (guild, ts) => stmt(
    "SELECT * FROM issues WHERE guild_id = ? AND status IN ('fixed', 'wont_fix', 'cannot_reproduce') AND updated_at < ?"
  ).all(guild, ts),
  /** Fixed issues quiet since `ts` whose thread the bot has not archived yet. */
  fixedToArchive: (guild, ts) => stmt("SELECT * FROM issues WHERE guild_id = ? AND status = 'fixed' AND thread_id IS NOT NULL AND thread_archived = 0 AND updated_at < ?").all(guild, ts),
  setThreadArchived: (id, v) => stmt('UPDATE issues SET thread_archived = ? WHERE id = ?').run(v ? 1 : 0, id),
  /** All issues that share one private thread. */
  byTalkThread: (thread) => stmt('SELECT * FROM issues WHERE talk_thread_id = ?').all(thread),
  setTalkHistory: (id, v = 1) => stmt('UPDATE issues SET talk_history = ? WHERE id = ?').run(v ? 1 : 0, id),
  setTalkThread: (id, thread) => stmt('UPDATE issues SET talk_thread_id = ? WHERE id = ?').run(thread, id),
  setThread: (id, thread) => stmt('UPDATE issues SET thread_id = ? WHERE id = ?').run(thread, id),
  touch: (id) => stmt('UPDATE issues SET updated_at = ? WHERE id = ?').run(now(), id),
  delete: (id) => {
    stmt('DELETE FROM evidence WHERE issue_id = ?').run(id);
    stmt('DELETE FROM watchers WHERE issue_id = ?').run(id);
    stmt('DELETE FROM events WHERE issue_id = ?').run(id);
    stmt('DELETE FROM issue_seen WHERE issue_id = ?').run(id);
    stmt('DELETE FROM replies WHERE issue_id = ?').run(id);
    vectors.forget(`i:${id}`);
    stmt('DELETE FROM issues WHERE id = ?').run(id);
  },
};

/** What the language model made of each text, so it is worked out once and not again after every start. */
export const vectors = {
  get: (key) => stmt('SELECT sig, vecs FROM vec.vectors WHERE key = ?').get(key),
  set: (key, sig, vecs) => stmt('INSERT OR REPLACE INTO vec.vectors (key, sig, vecs) VALUES (?, ?, ?)').run(key, sig, vecs),
  forget: (key) => stmt('DELETE FROM vec.vectors WHERE key = ?').run(key),
};

export const replies = {
  add: (issueId, userId, kind, text) => stmt('INSERT INTO replies (issue_id, user_id, kind, text, created_at) VALUES (?, ?, ?, ?, ?)').run(issueId, userId, kind, text, now()),
  latest: (issueId) => stmt('SELECT * FROM replies WHERE issue_id = ? ORDER BY id DESC LIMIT 1').get(issueId),
  /** Not yet put on their Trello card, oldest first. */
  forTrello: (guild) => stmt("SELECT r.*, c.card_id FROM replies r JOIN trello_cards c ON c.issue_id = r.issue_id WHERE c.guild_id = ? AND c.card_id != '' AND r.on_trello = 0 ORDER BY r.id").all(guild),
  onTrello: (id) => stmt('UPDATE replies SET on_trello = 1 WHERE id = ?').run(id),
  /** They go on the other issue's card as well: the card they were on is deleted. */
  moveAll: (from, to) => stmt('UPDATE replies SET issue_id = ?, on_trello = 0 WHERE issue_id = ?').run(to, from),
  again: (issueId) => stmt('UPDATE replies SET on_trello = 0 WHERE issue_id = ?').run(issueId),
  removeFrom: (issueId, userId) => stmt('DELETE FROM replies WHERE issue_id = ? AND user_id = ?').run(issueId, userId),
  removeUser: (guild, userId) => stmt('DELETE FROM replies WHERE user_id = ? AND issue_id IN (SELECT id FROM issues WHERE guild_id = ?)').run(userId, guild),
};

export const trelloCards = {
  get: (issueId) => stmt('SELECT * FROM trello_cards WHERE issue_id = ?').get(issueId),
  forGuild: (guild) => stmt('SELECT * FROM trello_cards WHERE guild_id = ?').all(guild),
  save: (issue, cardId, { name = null, info = null, status = null }) => stmt(
    `INSERT INTO trello_cards (issue_id, guild_id, card_id, name, info, status) VALUES (?, ?, ?, ?, ?, ?)
     ON CONFLICT(issue_id) DO UPDATE SET card_id = excluded.card_id, name = excluded.name, info = excluded.info, status = excluded.status`
  ).run(issue.id, issue.guild_id, cardId, name, info, status),
  saw: (issueId, listId, ticked) => stmt('UPDATE trello_cards SET list_id = ?, ticked = ? WHERE issue_id = ?').run(listId, ticked ? 1 : 0, issueId),
  /** Delete the card and start a new one: Trello keeps old titles in a card's history, so erased text needs a fresh card. */
  replace: (issueId) => stmt('UPDATE trello_cards SET replace_card = 1 WHERE issue_id = ? AND card_id != \'\'').run(issueId),
  forget: (issueId) => { stmt('DELETE FROM trello_cards WHERE issue_id = ?').run(issueId); stmt('DELETE FROM trello_told WHERE issue_id = ?').run(issueId); },
  /** Whose words or name were ever put on this card: its history keeps them even after the report moves elsewhere. */
  told: (issueId, userIds) => { for (const id of userIds) stmt('INSERT OR IGNORE INTO trello_told (issue_id, user_id) VALUES (?, ?)').run(issueId, id); },
  withWordsOf: (guild, userId) => stmt('SELECT t.issue_id FROM trello_told t JOIN trello_cards c ON c.issue_id = t.issue_id WHERE c.guild_id = ? AND t.user_id = ?').all(guild, userId).map((r) => r.issue_id),
};

export const evidence = {
  add: (e) => Number(stmt(
    `INSERT INTO evidence (issue_id, report_id, user_id, kind, name, url, path, channel_id, message_id, created_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
  ).run(e.issue_id, e.report_id ?? null, e.user_id, e.kind, e.name, e.url ?? '', e.path ?? null, e.channel_id ?? null, e.message_id ?? null, now()).lastInsertRowid),
  forIssue: (issueId) => stmt('SELECT * FROM evidence WHERE issue_id = ? ORDER BY report_id, id').all(issueId),
  forReport: (reportId) => stmt('SELECT * FROM evidence WHERE report_id = ?').all(reportId),
  setOcr: (id, text) => stmt('UPDATE evidence SET ocr_text = ? WHERE id = ?').run(text, id),
  moveReport: (reportId, to) => stmt('UPDATE evidence SET issue_id = ? WHERE report_id = ?').run(to, reportId),
  moveAll: (from, to) => stmt('UPDATE evidence SET issue_id = ? WHERE issue_id = ?').run(to, from),
  deleteForReport: (reportId) => stmt('DELETE FROM evidence WHERE report_id = ?').run(reportId),
};

export const reports = {
  add: (issueId, userId, text, platform, version, area) => Number(stmt(
    'INSERT INTO reports (issue_id, user_id, text, platform, version, area, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)'
  ).run(issueId, userId, text, platform || null, version || null, area || null, now()).lastInsertRowid),
  /** What is affected, according to the first player who said so. */
  area: (issueId) => stmt('SELECT area FROM reports WHERE issue_id = ? AND area IS NOT NULL ORDER BY created_at, id LIMIT 1').get(issueId)?.area ?? null,
  get: (id) => stmt('SELECT * FROM reports WHERE id = ?').get(id),
  delete: (id) => stmt('DELETE FROM reports WHERE id = ?').run(id),
  update: (id, { text, platform, version }) => stmt(
    'UPDATE reports SET text = ?, platform = ?, version = ?, edited_at = ? WHERE id = ?'
  ).run(text, platform || null, version || null, now(), id),
  /** Everything a user has reported in this server, newest first. */
  byUser: (guild, userId) => stmt(
    `SELECT r.* FROM reports r JOIN issues i ON i.id = r.issue_id
     WHERE i.guild_id = ? AND r.user_id = ? ORDER BY r.created_at DESC`
  ).all(guild, userId),
  deleteForIssue: (issueId) => stmt('DELETE FROM reports WHERE issue_id = ?').run(issueId),
  /** Keeps the row (so developers' work on the issue isn't lost) but removes everything personal. */
  anonymize: (id) => stmt(
    "UPDATE reports SET user_id = '0', text = '[removed at the reporter''s request]', platform = NULL, version = NULL WHERE id = ?"
  ).run(id),
  earliest: (issueId) => stmt('SELECT * FROM reports WHERE issue_id = ? ORDER BY created_at, id LIMIT 1').get(issueId),
  latestByUser: (issueId, userId) => stmt(
    'SELECT * FROM reports WHERE issue_id = ? AND user_id = ? ORDER BY created_at DESC LIMIT 1'
  ).get(issueId, userId),
  forIssue: (issueId) => stmt('SELECT * FROM reports WHERE issue_id = ? ORDER BY created_at DESC').all(issueId),
  forGuild: (guild) => stmt(
    'SELECT r.*, i.title AS issue_title FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ? ORDER BY r.id'
  ).all(guild),
  hasUser: (issueId, userId) => !!stmt('SELECT 1 FROM reports WHERE issue_id = ? AND user_id = ?').get(issueId, userId),
  lastByUser: (guild, userId) => stmt(
    'SELECT MAX(r.created_at) AS t FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ? AND r.user_id = ?'
  ).get(guild, userId)?.t ?? null,
  versions: (issueId) => stmt(
    'SELECT DISTINCT version FROM reports WHERE issue_id = ? AND version IS NOT NULL ORDER BY version'
  ).all(issueId).map((r) => r.version),
  moveAll: (from, to) => stmt('UPDATE reports SET issue_id = ? WHERE issue_id = ?').run(to, from),
  move: (reportId, to) => stmt('UPDATE reports SET issue_id = ? WHERE id = ?').run(to, reportId),
  stats: (issueId) => stmt(
    'SELECT COUNT(*) AS total, COUNT(DISTINCT user_id) AS users FROM reports WHERE issue_id = ?'
  ).get(issueId),
};

export const watchers = {
  add: (issueId, userId) => stmt('INSERT OR IGNORE INTO watchers (issue_id, user_id) VALUES (?, ?)').run(issueId, userId),
  remove: (issueId, userId) => stmt('DELETE FROM watchers WHERE issue_id = ? AND user_id = ?').run(issueId, userId),
  has: (issueId, userId) => !!stmt('SELECT 1 FROM watchers WHERE issue_id = ? AND user_id = ?').get(issueId, userId),
  forIssue: (issueId) => stmt('SELECT user_id FROM watchers WHERE issue_id = ?').all(issueId).map((r) => r.user_id),
  forUser: (guild, userId) => stmt(
    'SELECT i.id FROM watchers w JOIN issues i ON i.id = w.issue_id WHERE i.guild_id = ? AND w.user_id = ?'
  ).all(guild, userId).map((r) => r.id),
  removeUser: (guild, userId) => stmt(
    'DELETE FROM watchers WHERE user_id = ? AND issue_id IN (SELECT id FROM issues WHERE guild_id = ?)'
  ).run(userId, guild),
  moveAll: (from, to) => {
    stmt('INSERT OR IGNORE INTO watchers (issue_id, user_id) SELECT ?, user_id FROM watchers WHERE issue_id = ?').run(to, from);
    stmt('DELETE FROM watchers WHERE issue_id = ?').run(from);
  },
};

/** When each player last opened an issue in My issues, so a newer developer reply can be flagged as unread. */
export const seen = {
  mark: (issueId, userId) => stmt('INSERT OR REPLACE INTO issue_seen (issue_id, user_id, seen_at) VALUES (?, ?, ?)').run(issueId, userId, now()),
  at: (issueId, userId) => stmt('SELECT seen_at FROM issue_seen WHERE issue_id = ? AND user_id = ?').get(issueId, userId)?.seen_at ?? 0,
  removeUser: (userId) => stmt('DELETE FROM issue_seen WHERE user_id = ?').run(userId),
  /** True when a developer replied to this issue after the player last opened it. */
  unread: (issue, userId) => !!issue.dev_replied_at && issue.dev_replied_at > seen.at(issue.id, userId),
};

/** Timeline of what happened to an issue (created, status/priority/owner changes, merges, reopenings). */
export const events = {
  add: (issueId, kind, actorId, detail) => stmt(
    'INSERT INTO events (issue_id, kind, actor_id, detail, created_at) VALUES (?, ?, ?, ?, ?)'
  ).run(issueId, kind, actorId ?? null, detail ?? null, now()),
  forIssue: (issueId, limit = 10) => stmt('SELECT * FROM events WHERE issue_id = ? ORDER BY id DESC LIMIT ?').all(issueId, limit),
  /** How many players confirmed the current fix (counted since the last status change). */
  confirmed: (issueId) => stmt(`SELECT COUNT(DISTINCT COALESCE(actor_id, id)) AS n FROM events WHERE issue_id = ? AND kind = 'confirmed'
    AND id > COALESCE((SELECT MAX(id) FROM events WHERE issue_id = ? AND kind = 'status'), 0)`).get(issueId, issueId).n,
  /** Forget old titles of an issue: they can be the words of someone who erased their data. */
  clearTitles: (issueId) => stmt("UPDATE events SET detail = 'title or category' WHERE issue_id = ? AND kind = 'edited'").run(issueId),
  clearActor: (userId) => stmt('UPDATE events SET actor_id = NULL WHERE actor_id = ?').run(userId),
  moveAll: (from, to) => stmt('UPDATE events SET issue_id = ? WHERE issue_id = ?').run(to, from),
};

/**
 * Manually written knowledge articles are also kept in a plain JSON file next to the database (and a copy in the backup
 * folder), rewritten after every change. If the database is ever rebuilt or replaced, articles missing from it are
 * re-added from that file at startup and on /setup. Deleting an article removes it from the file too, so it stays deleted.
 */
const ARTICLES_FILE = process.env.ARTICLES_FILE ?? (DB_PATH === ':memory:' ? null : path.join(path.dirname(DB_PATH), 'knowledge-articles.json'));
const ARTICLES_COPY = ARTICLES_FILE && !process.env.ARTICLES_FILE ? path.join(BACKUP_DIR, 'knowledge-articles.json') : null;
const ARTICLE_FIELDS = ['guild_id', 'title', 'symptoms', 'phrases', 'body', 'link', 'enabled', 'draft', 'source_issue_id', 'created_by', 'created_at', 'updated_at'];
let journalReady = false; // never overwrite the file before the first restore has had a chance to read it

function writeJournal() {
  if (!ARTICLES_FILE || !journalReady) return;
  const rows = stmt('SELECT * FROM articles ORDER BY id').all().map((a) => Object.fromEntries(ARTICLE_FIELDS.map((k) => [k, a[k]])));
  const json = JSON.stringify({ saved_at: now(), articles: rows }, null, 2);
  for (const file of [ARTICLES_FILE, ARTICLES_COPY].filter(Boolean)) {
    try {
      mkdirSync(path.dirname(file), { recursive: true });
      writeFileSync(`${file}.tmp`, json);
      renameSync(`${file}.tmp`, file); // atomic: a crash mid-write can't leave a half-written file
    } catch (e) { console.error(`Could not save knowledge articles to ${file}:`, e.message); }
  }
}

/** Re-add saved articles that the database doesn't have (matched by server + title). Returns how many were restored. */
export function restoreArticles() {
  let restored = 0;
  if (ARTICLES_FILE) {
    const seen = new Set();
    for (const file of [ARTICLES_FILE, ARTICLES_COPY].filter(Boolean)) {
      let saved;
      try { saved = JSON.parse(readFileSync(file, 'utf8')).articles; } catch { continue; } // missing or unreadable: try the other copy
      if (!Array.isArray(saved)) continue;
      for (const a of saved) {
        const key = `${a.guild_id}
${String(a.title).toLowerCase()}`;
        if (seen.has(key) || !a.guild_id || !a.title || !a.symptoms || !a.body) continue;
        seen.add(key);
        const have = stmt('SELECT 1 FROM articles WHERE guild_id = ? AND lower(title) = lower(?)').get(a.guild_id, a.title);
        if (have) continue;
        stmt(`INSERT INTO articles (guild_id, title, symptoms, phrases, body, link, enabled, draft, source_issue_id, created_by, created_at, updated_at)
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`)
          .run(a.guild_id, a.title, a.symptoms, a.phrases ?? null, a.body, a.link ?? null, a.enabled === 0 ? 0 : 1, a.draft ? 1 : 0, a.source_issue_id ?? null,
            a.created_by ?? null, a.created_at ?? now(), a.updated_at ?? now());
        restored++;
      }
    }
  }
  journalReady = true;
  writeJournal();
  if (restored) console.log(`Restored ${restored} knowledge article${restored === 1 ? '' : 's'} from the saved file.`);
  return restored;
}

/** Knowledge articles written by developers; matched against new reports before an issue is filed. */
export const articles = {
  add: (a) => {
    const id = Number(stmt(
      `INSERT INTO articles (guild_id, title, symptoms, phrases, body, link, enabled, draft, source_issue_id, created_by, created_at, updated_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
    ).run(a.guild_id, a.title, a.symptoms, a.phrases || null, a.body, a.link || null, a.draft ? 0 : 1, a.draft ? 1 : 0, a.source_issue_id ?? null,
      a.created_by ?? null, now(), now()).lastInsertRowid);
    writeJournal();
    return id;
  },
  get: (id) => stmt('SELECT * FROM articles WHERE id = ?').get(id),
  /** `linked_text` on each row: titles and report text of the issues developers linked to it, so the fuzzy matcher learns how players really word the problem. */
  list: (guild, { enabledOnly = false } = {}) => {
    const rows = stmt(
      `SELECT * FROM articles WHERE guild_id = ? ${enabledOnly ? 'AND enabled = 1' : ''} ORDER BY title COLLATE NOCASE`
    ).all(guild);
    const linked = stmt(
      `SELECT i.article_id AS aid, i.title || ' ' || COALESCE(GROUP_CONCAT(substr(r.text, 1, 300), ' '), '') AS text
       FROM issues i LEFT JOIN reports r ON r.issue_id = i.id WHERE i.guild_id = ? AND i.article_id IS NOT NULL GROUP BY i.id`
    ).all(guild);
    if (linked.length) {
      const by = new Map();
      for (const l of linked) by.set(l.aid, `${by.get(l.aid) ?? ''} ${l.text}`.slice(0, 2000));
      for (const a of rows) a.linked_text = by.get(a.id) ?? '';
    }
    return rows;
  },
  update: (id, a) => {
    stmt('UPDATE articles SET title = ?, symptoms = ?, phrases = ?, body = ?, link = ?, updated_at = ? WHERE id = ?')
      .run(a.title, a.symptoms, a.phrases || null, a.body, a.link || null, now(), id);
    writeJournal();
  },
  /** Turning an article on also publishes a draft (it stops being one). */
  setEnabled: (id, enabled) => { stmt('UPDATE articles SET enabled = ?, draft = CASE WHEN ? = 1 THEN 0 ELSE draft END, updated_at = ? WHERE id = ?').run(enabled ? 1 : 0, enabled ? 1 : 0, now(), id); writeJournal(); },
  drafts: (guild) => stmt('SELECT * FROM articles WHERE guild_id = ? AND draft = 1 ORDER BY id DESC').all(guild),
  /** The article (draft or not) that was proposed from this issue, if any, so an issue only ever gets one. */
  forIssue: (issueId) => stmt('SELECT * FROM articles WHERE source_issue_id = ?').get(issueId),
  delete: (id) => { stmt('UPDATE issues SET article_id = NULL WHERE article_id = ?').run(id); stmt('DELETE FROM articles WHERE id = ?').run(id); vectors.forget(`a:${id}`); writeJournal(); },
};
restoreArticles(); // on every start: bring back anything the database lost, then begin keeping the file up to date

/** Per-user choices (currently: whether the bot may DM them progress updates). */
export const prefs = {
  dmOff: (userId) => !!stmt('SELECT dm_off FROM user_prefs WHERE user_id = ?').get(userId)?.dm_off,
  setDmOff: (userId, off) => stmt(
    'INSERT INTO user_prefs (user_id, dm_off) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET dm_off = excluded.dm_off'
  ).run(userId, off ? 1 : 0),
  delete: (userId) => { stmt('DELETE FROM user_prefs WHERE user_id = ?').run(userId); stmt('DELETE FROM user_names WHERE user_id = ?').run(userId); stmt('DELETE FROM user_handles WHERE user_id = ?').run(userId); },
  username: (userId) => stmt('SELECT username FROM user_handles WHERE user_id = ?').get(userId)?.username ?? null,
  setUsername: (userId, username) => stmt(
    'INSERT INTO user_handles (user_id, username) VALUES (?, ?) ON CONFLICT(user_id) DO UPDATE SET username = excluded.username'
  ).run(userId, username),
  name: (userId, guildId) => stmt('SELECT name FROM user_names WHERE guild_id = ? AND user_id = ?').get(guildId, userId)?.name ?? null,
  setName: (userId, guildId, name) => stmt(
    'INSERT INTO user_names (guild_id, user_id, name) VALUES (?, ?, ?) ON CONFLICT(guild_id, user_id) DO UPDATE SET name = excluded.name'
  ).run(guildId, userId, name),
};

const STAT_FIELDS = ['shown', 'helped', 'denied', 'filed'];
export const kbStats = {
  bump: (guild, articleId, field) => {
    if (!STAT_FIELDS.includes(field)) throw new Error(`Unknown stat ${field}`);
    stmt('INSERT OR IGNORE INTO kb_stats (guild_id, article_id) VALUES (?, ?)').run(guild, articleId);
    stmt(`UPDATE kb_stats SET ${field} = ${field} + 1 WHERE guild_id = ? AND article_id = ?`).run(guild, articleId);
  },
  get: (guild, articleId) => stmt('SELECT * FROM kb_stats WHERE guild_id = ? AND article_id = ?').get(guild, articleId)
    ?? { shown: 0, helped: 0, denied: 0, filed: 0 },
  forGuild: (guild) => stmt('SELECT * FROM kb_stats WHERE guild_id = ? ORDER BY shown DESC').all(guild),
};

const pairKey = (a, b) => (a < b ? [a, b] : [b, a]);
export const decisions = {
  keepSeparate: (guild, a, b) => stmt('INSERT OR IGNORE INTO dup_decisions (guild_id, a, b) VALUES (?, ?, ?)').run(guild, ...pairKey(a, b)),
  has: (guild, a, b) => !!stmt('SELECT 1 FROM dup_decisions WHERE guild_id = ? AND a = ? AND b = ?').get(guild, ...pairKey(a, b)),
};
