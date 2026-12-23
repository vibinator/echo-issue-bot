import { ActionRowBuilder, ButtonBuilder, ButtonStyle, ChannelType, EmbedBuilder, PermissionFlagsBits } from 'discord.js';
import { articles, db, decisions, events, evidence, issues, prefs, replies, reports, seen, settings, trelloCards, vectors, watchers } from './db.js';
import { refreshBoard } from './board.js';
import { kindOfFile, kindOfLink, linkName, ONLY_LINKS } from './evidence.js';
import { readStored, removeReportFiles, saveFromUrl } from './evidenceStore.js';
import { readImageText } from './ocr.js';
import { rankSimilar, similarPairs } from './similarity.js';
import { issueMeaning, issuePairs } from './embed.js';
import { detectCategory, INSTALL_CATEGORY } from './categories.js';
import { renderIssue, STATUSES } from './render.js';
import { trunc } from './text.js';

/** Default score at/above which a new report is attached to an existing issue (configurable per server). */
export const MATCH_THRESHOLD = 0.25;


// Opening lines that say nothing about the problem ("Hi there, hope someone can help.") – skipped when another sentence follows.
const FILLER = /^(hi|hello|hey|yo|hiya|heya|howdy|greetings|good (morning|afternoon|evening|day)|dear|hope|hoping|please|pls|plz|help|can (someone|anyone|somebody|you) (please )?help|i need help|need help|question|quick question|sorry|first of all|not sure if this is the right place|is this the right place|does anyone|anyone else|thanks|thank you|ty)\b/i;
/** The issue title: the first sentence that actually describes the problem (greetings and "please help" openers are skipped). */
export const makeTitle = (text) => {
  const sentences = String(text).trim().split(/(?<=[.!?])\s+|\n+/).map((s) => s.replace(/\s+/g, ' ').trim()).filter(Boolean);
  const filler = (s) => FILLER.test(s.replace(/^[^a-z0-9]+/i, '')) || s.split(' ').length < 3;
  const first = sentences.find((s, n) => !filler(s) || n === sentences.length - 1) ?? sentences[0] ?? String(text).trim();
  return trunc(first, 150);
};

/** Crashes start at High priority; developers adjust from there. */
const priorityFor = (category) => (category === 'Crash / Freeze' ? 'high' : 'normal');

/** What a player can say is affected. The names are also the labels and sections on the Trello board. */
export const AREAS = {
  Client: { label: 'The game itself (Client)', emoji: '🎮', description: 'Graphics, sound, controls, menus, crashes' },
  Servers: { label: 'Servers', emoji: '📡', description: 'Lag, high ping, getting disconnected' },
  Backend: { label: 'Backend', emoji: '⚙️', description: 'Login, matchmaking, parties, friends' },
  Website: { label: 'Website', emoji: '🌐', description: 'Something wrong on echovrce.com' },
};

/** Everything reported now is a bug; install issues are from before they were answered with links to the guides, and share one category. */
export const KINDS = {
  install: { label: 'Install issue', emoji: '🔧' },
  bug: { label: 'Bug', emoji: '🐞' },
};
const categoryFor = (text, kind) => (kind === 'install' ? INSTALL_CATEGORY : detectCategory(text, [INSTALL_CATEGORY]));

/**
 * File a report. Attaches it to the most similar existing issue when similar enough,
 * otherwise opens a new issue. Returns { issue, reportId, created, reopened, fixedVersion, score }.
 */
const closest = (text, docs) => (text.startsWith(ONLY_LINKS) ? undefined : rankSimilar(text, docs)[0]);
export function fileReport({ guildId, userId, text, platform, version, area, kind = 'bug', threshold = MATCH_THRESHOLD }) {
  // Only compare with issues of the same type: an install problem is never merged into a game bug.
  const best = closest(text, issues.forMatching(guildId, kind));

  if (best && best.score >= threshold) {
    const issue = issues.get(best.id);
    const reportId = reports.add(issue.id, userId, text, platform, version, area);
    // A "fixed" issue that gets new reports is a possible regression.
    const reopened = issue.status === 'fixed';
    if (reopened) {
      issues.setStatus(issue.id, 'new', null);
      events.add(issue.id, 'reopened', userId, issue.fixed_version ? `was fixed in ${issue.fixed_version}` : null);
    } else issues.touch(issue.id);
    return { issue: issues.get(issue.id), reportId, created: false, reopened, fixedVersion: issue.fixed_version, score: best.score };
  }

  const category = categoryFor(text, kind);
  const id = issues.create(guildId, makeTitle(text), category, priorityFor(category), kind);
  const reportId = reports.add(id, userId, text, platform, version, area);
  events.add(id, 'created', userId, `${KINDS[kind]?.label ?? kind} · ${category}`);
  return { issue: issues.get(id), reportId, created: true, reopened: false, fixedVersion: null, score: best?.score ?? 0 };
}

/** If this text would join an issue that is already marked fixed, return that issue (so the reporter can be told first). */
export function findFixedMatch({ guildId, text, kind = 'bug', threshold = MATCH_THRESHOLD }) {
  const best = closest(text, issues.forMatching(guildId, kind));
  if (!best || best.score < threshold) return null;
  const issue = issues.get(best.id);
  return issue?.status === 'fixed' ? issue : null;
}

/**
 * Issues a player may recognise as their own problem, likeliest first: alike in words, or in meaning when the sentence model is
 * running ("can't find a game" ~ "queue never ends"). Only ever suggested – a report is never moved on meaning alone.
 */
export async function similarIssues(reportId, { limit = 10, all = false } = {}) {
  const r = reports.get(reportId);
  const cur = r && issues.get(r.issue_id);
  if (!cur) return [];
  const docs = issues.forMatching(cur.guild_id, cur.kind, r.id).filter((d) => d.id !== cur.id);
  if (!docs.length) return [];
  const list = issues.list(cur.guild_id).filter((it) => it.kind === cur.kind && it.id !== cur.id);
  const meaning = await issueMeaning(cur.guild_id, r.text, meaningDocs(list, docs));
  const words = new Map(rankSimilar(r.text, docs).map((x) => [x.id, x]));
  return list.map((it) => {
    const w = words.get(it.id);
    const byWords = w?.shared && w.score >= SUGGEST_MIN ? w.score : 0;
    const cos = meaning.get(it.id) ?? 0;
    return { ...it, likeness: Math.max(byWords, cos >= MEANING_MIN ? cos - MEANING_MIN + SUGGEST_MIN : 0) }; // both scales start at "just worth showing"
  }).filter((it) => all || it.likeness > 0).sort((a, b) => b.likeness - a.likeness || b.updated_at - a.updated_at).slice(0, limit);
}
const meaningDocs = (list, docs) => {
  const texts = new Map(docs.map((d) => [d.id, d.parts ?? [d.text]]));
  return [...list].sort((a, b) => b.id - a.id).map((it) => ({ id: it.id, title: it.title, texts: texts.get(it.id) ?? [] }));
};
/** Work out the meaning of every issue once after a start, so the first report doesn't have to wait for it. */
export const warmIssues = (guildId) => issueMeaning(guildId, 'warm up', meaningDocs(issues.list(guildId), issues.forMatching(guildId)));
const SUGGEST_MIN = 0.1;
// Lower than for help articles, because the player decides: on 29 reworded reports the right issue was offered 26 times (words alone: 17), at 0.6 needless suggestions per new problem.
const MEANING_MIN = 0.3;

/** If this very report had reopened a "fixed" issue, taking it out means the issue should be fixed again. */
function undoReopen(old, userId) {
  const lastEvent = events.forIssue(old.id, 1)[0];
  if (lastEvent?.kind !== 'reopened' || lastEvent.actor_id !== userId || issues.get(old.id).status !== 'new') return;
  issues.setStatus(old.id, 'fixed', null, old.fixed_version);
  events.add(old.id, 'status', null, 'Back to Fixed – the report that reopened it turned out to be a different problem');
}

/** Put a report on issue `to`. Reopens `to` when it was fixed, and removes the old issue when this was its only report. */
function relocate(r, cur, to, actorId, detail) {
  const fromDeleted = reports.stats(cur.id).total === 1;
  reports.move(r.id, to.id);
  evidence.moveReport(r.id, to.id);
  const reopened = to.status === 'fixed';
  if (reopened) {
    issues.setStatus(to.id, 'new', null);
    events.add(to.id, 'reopened', r.user_id, to.fixed_version ? `was fixed in ${to.fixed_version}` : null);
  } else issues.touch(to.id);
  events.add(to.id, 'rematched', actorId, detail);
  if (fromDeleted) { replies.moveAll(cur.id, to.id); issues.delete(cur.id); }
  return { fromDeleted, reopened };
}

/**
 * The player says their report is the same problem as another issue. Returns { action: 'moved' | 'same' | 'locked', from, to, fromDeleted, reopened }
 * or null when that issue can't be picked. 'locked': developers already worked on this issue and this is its only report, so only they may merge it.
 */
export function joinIssue(reportId, toId) {
  const r = reports.get(reportId);
  const cur = r && issues.get(r.issue_id);
  const to = issues.get(toId);
  if (!cur || !to || to.guild_id !== cur.guild_id || to.kind !== cur.kind) return null;
  if (to.id === cur.id) return { action: 'same', from: cur, to };
  const only = reports.stats(cur.id).total === 1;
  if (only && (cur.status !== 'new' || cur.owner_id || cur.dev_note)) return { action: 'locked', from: cur, to };
  if (only) watchers.moveAll(cur.id, to.id);
  const done = relocate(r, cur, to, r.user_id, `report #${r.id} moved here from #${cur.id} – the player said it's the same problem`);
  if (!done.fromDeleted) undoReopen(cur, r.user_id);
  return { action: 'moved', from: cur, to: issues.get(to.id), ...done };
}

/** Undo an auto-match: move one report into its own new issue. */
export function splitReport(reportId) {
  const r = reports.get(reportId);
  if (!r) return null;
  const old = issues.get(r.issue_id);
  if (!old) return null;
  // Already the only report on its issue: splitting would just recreate the issue and delete the original together with
  // everything developers did on it (status, owner, note, history). Nothing to separate, so do nothing.
  if (reports.stats(old.id).total <= 1) return { alone: true, old };
  const category = categoryFor(r.text, old.kind);
  const id = issues.create(old.guild_id, makeTitle(r.text), category, priorityFor(category), old.kind);
  events.add(id, 'created', r.user_id, `${category} (separated from #${old.id})`);
  reports.move(r.id, id);
  evidence.moveReport(r.id, id);
  decisions.keepSeparate(old.guild_id, old.id, id); // the reporter said these are different problems: never suggest merging them back
  const emptied = reports.stats(old.id).total === 0;
  if (!emptied) undoReopen(old, r.user_id);
  if (emptied) issues.delete(old.id);
  return { fresh: issues.get(id), old: emptied ? null : issues.get(old.id), emptiedIssue: emptied ? old : null };
}

/**
 * Re-check where one report belongs after its text (or evidence) changed.
 * Moves it to a clearly better-matching issue, splits it out if it no longer fits where it is, or leaves it.
 * Returns { action: 'same' | 'moved' | 'split', from, to, fromDeleted, reopened, score }.
 */
export function rematchReport(reportId, actorId, threshold = MATCH_THRESHOLD) {
  const r = reports.get(reportId);
  if (!r) return null;
  const cur = issues.get(r.issue_id);
  const only = reports.stats(cur.id).total === 1;
  // Developers have already worked on this issue? Then it must never be removed because its only report moved away.
  const devTouched = cur.status !== 'new' || !!cur.owner_id || !!cur.dev_note;
  // The issue's text without this report (and, if it's the issue's only report, without the issue itself) –
  // and never an issue someone already decided is a different problem (a "make it a separate issue" choice).
  const docs = issues.forMatching(cur.guild_id, cur.kind, r.id)
    .filter((d) => !(only && d.id === cur.id))
    .filter((d) => d.id === cur.id || !decisions.has(cur.guild_id, cur.id, d.id));
  const best = closest(`${r.text} ${r.platform ?? ''}`, docs);
  const score = best?.score ?? 0;

  let to;
  let action;
  if (best && score >= threshold) {
    if (best.id === cur.id || (only && devTouched)) return { action: 'same', from: cur, to: cur, score };
    to = issues.get(best.id);
    action = 'moved';
  } else if (!only) {
    const category = categoryFor(r.text, cur.kind);
    to = issues.get(issues.create(cur.guild_id, makeTitle(r.text), category, priorityFor(category), cur.kind));
    events.add(to.id, 'created', r.user_id, `${category} (split from #${cur.id})`);
    action = 'split';
  } else {
    return { action: 'same', from: cur, to: cur, score };
  }

  const { fromDeleted, reopened } = relocate(r, cur, to, actorId, `report #${r.id} ${action === 'moved' ? `moved here from #${cur.id}` : `split from #${cur.id}`}`);
  return { action, from: cur, to: issues.get(to.id), fromDeleted, reopened, score };
}

/** Returns the ids of the people who reported or followed the merged-away issue, so they can be told where it stands. */
export function mergeIssues(fromId, intoId) {
  const moved = [...new Set([...reports.forIssue(fromId).map((r) => r.user_id), ...watchers.forIssue(fromId)])];
  const from = issues.get(fromId);
  if (from?.article_id && !issues.get(intoId)?.article_id) issues.setArticle(intoId, from.article_id); // keep the linked answer
  reports.moveAll(fromId, intoId);
  evidence.moveAll(fromId, intoId);
  watchers.moveAll(fromId, intoId);
  replies.moveAll(fromId, intoId);
  events.moveAll(fromId, intoId);
  events.add(intoId, 'merged', null, `#${fromId} merged into this issue`);
  issues.touch(intoId);
  issues.delete(fromId);
  return moved;
}

/**
 * Candidate duplicate pairs for the review queue: related issues the matcher did NOT merge,
 * minus pairs developers already marked "keep separate" and pairs of two closed issues.
 */
const dupCache = new Map();
/** Changes whenever an issue or report is added, removed or edited, so a cached answer is only reused while nothing changed. */
const dupSignature = (g) => {
  const a = db.prepare('SELECT COUNT(*) AS n, COALESCE(MAX(updated_at), 0) AS m, COALESCE(SUM(id), 0) AS s FROM issues WHERE guild_id = ?').get(g);
  const b = db.prepare('SELECT COUNT(*) AS n, COALESCE(MAX(COALESCE(r.edited_at, 0) + r.id), 0) AS m FROM reports r JOIN issues i ON i.id = r.issue_id WHERE i.guild_id = ?').get(g);
  return `${a.n}/${a.m}/${a.s}/${b.n}/${b.m}`;
};
const DUP_MAX_ISSUES = 3000; // comparing is quadratic and blocks the bot while it runs: only the newest issues are compared
export function duplicatePairs(guildId, floor = 0.12) {
  const sig = `${floor}|${dupSignature(guildId)}`;
  const hit = dupCache.get(guildId);
  const live = (p) => issues.get(p.a) && issues.get(p.b) && !decisions.has(guildId, p.a, p.b);
  if (hit?.sig === sig) return hit.pairs.filter(live);
  const pairs = computeDuplicatePairs(guildId, floor);
  dupCache.set(guildId, { sig, pairs });
  return pairs;
}
const isClosed = (it) => ['fixed', 'wont_fix', 'cannot_reproduce'].includes(it?.status);
function computeDuplicatePairs(guildId, floor) {
  const byId = new Map(issues.list(guildId).map((it) => [it.id, it]));
  return similarPairs(issues.withText(guildId).sort((x, y) => y.id - x.id).slice(0, DUP_MAX_ISSUES), floor)
    .map((p) => (p.a < p.b ? p : { a: p.b, b: p.a, score: p.score }))
    .filter((p) => !decisions.has(guildId, p.a, p.b))
    .filter((p) => !(isClosed(byId.get(p.a)) && isClosed(byId.get(p.b))))
    .slice(0, 500); // the review shows one pair at a time, best first – no need to hold thousands
}

/** Two issues that mean the same can share hardly a word ("can't find a game" / "queue never ends"). A person decides, so this may be generous:
 * on 55 made-up issues with 46 true pairs, words alone found 19 (and 25 wrong ones); with meaning it is 33 (and 30 wrong ones). */
const DUP_MEANING_MIN = 0.45;
const meaningPairs = new Map(); // guild -> { sig, pairs }
/** What developers review: pairs alike in words (score) or in meaning (meaning), likeliest first. Automatic merging uses words only. */
export async function duplicateReview(guildId) {
  const pairs = new Map(duplicatePairs(guildId).map((p) => [`${p.a}-${p.b}`, p]));
  const sig = dupSignature(guildId);
  let close = meaningPairs.get(guildId)?.sig === sig ? meaningPairs.get(guildId).pairs : null;
  if (!close) {
    const list = issues.list(guildId);
    const kind = new Map(list.map((it) => [it.id, it.kind]));
    close = await issuePairs(guildId, meaningDocs(list, issues.forMatching(guildId)).map((d) => ({ ...d, kind: kind.get(d.id) })), DUP_MEANING_MIN);
    if (close) meaningPairs.set(guildId, { sig, pairs: close });
  }
  for (const p of close ?? []) {
    const a = issues.get(p.a); const b = issues.get(p.b);
    if (!a || !b || decisions.has(guildId, p.a, p.b) || (isClosed(a) && isClosed(b))) continue;
    pairs.set(`${p.a}-${p.b}`, { score: 0, ...pairs.get(`${p.a}-${p.b}`), ...p });
  }
  return [...pairs.values()].sort((x, y) => Math.max(y.score, y.meaning ?? 0) - Math.max(x.score, x.meaning ?? 0));
}

// ---------- Discord messaging helpers ----------

/**
 * Keep an issue's card up to date. New issues have no Discord message at all (they are opened from "Known issues"),
 * so this only refreshes the board. Older issues that still have a thread or channel card keep that card edited in place.
 */
export function syncMessage(client, issue, channelId) {
  // Updates for the SAME issue run one after another. Without this, two people reporting the same new problem at the
  // same moment each saw "no thread yet" and each created one – two threads for one issue.
  const previous = syncLocks.get(issue.id) ?? Promise.resolve();
  const turn = previous.catch(() => {}).then(() => syncMessageNow(client, issue, channelId));
  syncLocks.set(issue.id, turn);
  turn.catch(() => {}).finally(() => { if (syncLocks.get(issue.id) === turn) syncLocks.delete(issue.id); });
  return turn;
}
const syncLocks = new Map();

async function syncMessageNow(client, issue, channelId) {
  const fresh = issues.get(issue.id); // always the latest, so a queued update sees the thread an earlier one just created
  if (!fresh) return;
  const payload = fresh.message_id || fresh.thread_id ? renderIssue(fresh) : null; // most issues have no card in Discord: don't draw one for nothing

  if (fresh.message_id && fresh.channel_id) {
    try {
      const ch = await client.channels.fetch(fresh.channel_id);
      if (ch.archived) { await ch.setArchived(false).catch(() => {}); issues.setThreadArchived(fresh.id, 0); } // messages in an archived thread can't be edited
      await ch.messages.edit(fresh.message_id, payload); // one call to Discord (no separate fetch of the message first)
      refreshBoard(client, fresh.guild_id);
      return;
    } catch { /* card deleted, or written by a previous bot account (Discord only lets a bot edit its own messages) */ }
  }
  // The thread is still there but the card can't be edited (bot re-invited / re-created, or card deleted):
  // put a fresh card in the SAME thread rather than starting a duplicate one.
  if (fresh.thread_id) {
    try {
      const t = await client.channels.fetch(fresh.thread_id);
      if (t.archived) { await t.setArchived(false).catch(() => {}); issues.setThreadArchived(fresh.id, 0); }
      const newCard = await t.send(payload);
      issues.setMessage(fresh.id, t.id, newCard.id);
      refreshBoard(client, fresh.guild_id);
      return;
    } catch { /* thread is gone too -> create a new one below */ }
  }
  // New issues post nothing in Discord: they live in the database and are opened from "Known issues".
  refreshBoard(client, fresh.guild_id);
}

export async function threadSay(client, issue, text) {
  const fresh = issues.get(issue.id);
  if (fresh?.talk_thread_id) await talkSay(client, fresh, text); // developers see every event here too
  if (!fresh?.thread_id) return;
  try { await (await client.channels.fetch(fresh.thread_id)).send(text); } catch { /* thread gone */ }
}

const MAX_REPORT_FILES = 15; // attachments (files and links) one report may hold in total

/**
 * Save a report's links and uploaded files. Nothing is posted in Discord: files are downloaded into the bot's
 * private evidence folder and links are stored as text, so only the reporter and developers can ever be shown them
 * (the bot checks this when someone asks to view them). Returns { saved, failed: [{ name, reason }] }.
 */
export async function attachEvidence(client, issue, userId, reportId, { links = [], files = [] } = {}) {
  const result = { saved: 0, failed: [] };
  const base = { issue_id: issue.id, report_id: reportId, user_id: userId };
  for (const l of links.slice(0, Math.max(0, MAX_REPORT_FILES - evidence.forReport(reportId).length))) {
    evidence.add({ ...base, kind: kindOfLink(l), name: linkName(l), url: l });
    result.saved++;
  }
  const already = evidence.forReport(reportId).length; // keeps file names unique across later additions
  for (const [n, f] of files.entries()) {
    try {
      if (already + n >= MAX_REPORT_FILES) throw new Error('too many files');
      const rel = await saveFromUrl(reportId, already + n, f);
      evidence.add({ ...base, kind: kindOfFile(f.name, f.contentType), name: f.name, url: '', path: rel });
      result.saved++;
    } catch (e) {
      result.failed.push({ name: f.name, reason: e.message });
    }
  }
  return result;
}

const OCR_IMAGES_PER_REPORT = 4; // reading is CPU-heavy; a report rarely needs more than a few screenshots read

/**
 * Read the text in a report's screenshots (once each; the result is stored with the attachment, so it is erased with it).
 * Returns all the text found, or '' if there's none or OCR isn't available.
 */
export async function readScreenshots(reportId) {
  const found = [];
  const images = evidence.forReport(reportId).filter((r) => r.kind === 'image' && r.path && /\.(png|jpe?g|bmp|webp)$/i.test(r.name));
  for (const r of images.slice(0, OCR_IMAGES_PER_REPORT)) {
    let text = r.ocr_text;
    if (text == null) {
      const data = await readStored(r.path);
      text = data ? await readImageText(data) : '';
      if (text === null) continue; // OCR could not run: leave it unread so a later report or a fixed setup can still read it
      evidence.setOcr(r.id, text);
    }
    if (text) found.push(text);
  }
  return found.join('\n').slice(0, 3000);
}

/** Remove a report's evidence: stored files, rows, and (for older reports) any thread message that held the files. */
export async function purgeEvidence(client, reportId) {
  const rows = evidence.forReport(reportId);
  for (const m of new Map(rows.filter((r) => r.message_id).map((r) => [r.message_id, r])).values()) {
    try { await (await (await client.channels.fetch(m.channel_id)).messages.fetch(m.message_id)).delete(); } catch { /* gone */ }
  }
  removeReportFiles(reportId);
  evidence.deleteForReport(reportId);
}

// ---------- developer discussion threads (one per open issue, in the developer hub channel; players are NOT in them) ----------

const OPEN_STATUSES = ['new', 'in_progress'];
const talkLocks = new Map();
const threadWarned = new Map(); // `${guild}|${cause}` -> when that warning was last posted
const unreachableWarned = new Set(); // closed issues' threads the bot can't reach: said once per run, not every hour

/** What the bot needs in the hub channel to make a developer thread and post its intro. */
const THREAD_CREATE_PERMS = [PermissionFlagsBits.ViewChannel, PermissionFlagsBits.CreatePublicThreads, PermissionFlagsBits.SendMessagesInThreads, PermissionFlagsBits.ReadMessageHistory];
const permWords = (names) => names.map((m) => m.replace(/([a-z])([A-Z])/g, '$1 $2').replace(/ In /g, ' in ')).join(', '); // as Discord's settings show them

/** The hub warning for a developer thread that couldn't be made (stage 'create') or archived (stage 'archive'), naming the real cause. */
export function talkThreadWarning(issue, stage, e, hubId) {
  const code = e?.code ?? e?.rawError?.code;
  const retry = 'and the bot makes the missing threads by itself as soon as the permissions change (or within the hour).';
  if (stage === 'create') {
    if (e?.missingPerms?.length) return `⚠️ I couldn't create the developer thread for issue #${issue.id}: the bot is missing **${permWords(e.missingPerms)}** in <#${hubId}>. Grant them in the channel's settings (Edit Channel → Permissions → the bot's role), ${retry}`;
    if (code === 50001) return `⚠️ I couldn't create the developer thread for issue #${issue.id}: Discord refused access to <#${hubId}> (Missing Access). Check the bot's role isn't denied **View Channel**, **Create Public Threads** or **Send Messages in Threads** there or on its category, ${retry}`;
    if (code === 50013) return `⚠️ I couldn't create the developer thread for issue #${issue.id}: the bot needs **Create Public Threads** and **Send Messages in Threads** in <#${hubId}>. Grant them, ${retry}`;
    return `⚠️ I couldn't create the developer thread for issue #${issue.id}: ${trunc(String(e?.message ?? e), 200)}. The bot tries again by itself within the hour.`;
  }
  const where = issue.talk_thread_id ? ` <#${issue.talk_thread_id}>` : '';
  if (code === 50001) return `ℹ️ Issue #${issue.id} is closed, but the bot can't reach its developer thread${where} to archive it (it is in a channel the bot can no longer see, e.g. an earlier hub channel). Nothing is lost; archive or delete that thread by hand if it is still listed.`;
  if (code === 50013) return `⚠️ Issue #${issue.id} is closed, but I couldn't archive its developer thread${where}: the bot needs **Manage Threads** in <#${hubId}>.`;
  return `⚠️ Issue #${issue.id} is closed, but I couldn't archive its developer thread${where}: ${trunc(String(e?.message ?? e), 200)}.`;
}

/** Thread title: the status first, so the thread list reads like the board ("New · #10 title"). */
export const talkName = (issue) => trunc(`${STATUSES[issue.status]?.label ?? issue.status} · #${issue.id} ${issue.title.replace(/\s+/g, ' ')}`, 100);

/**
 * Discord refused a change to a thread because of its limit on renames (it says for how long): bring the thread in line with its issue
 * once that time is over – with the status the issue has by then. One retry per thread. Returns false for any other error.
 */
const limited = new Map(); // thread id -> id of the issue to follow
function retryWhenAllowed(client, threadId, issue, e) {
  if (!(e?.sublimitTimeout > 0)) return false;
  const waiting = limited.has(threadId);
  limited.set(threadId, issue.id);
  if (waiting) return true;
  console.log(`Developer thread of issue #${issue.id}: Discord allows no more renames for now, trying again in ${Math.ceil(e.sublimitTimeout / 1000)} s.`);
  setTimeout(() => {
    const x = issues.get(limited.get(threadId));
    limited.delete(threadId);
    if (x) syncTalkThread(client, x);
  }, e.sublimitTimeout).unref?.();
  return true;
}

/** Rename the thread to match the issue's status. Never waits for Discord's limit on renames: a refused one is tried again later. */
async function renameTalk(client, t, issue) {
  if (limited.has(t.id)) { limited.set(t.id, issue.id); return; } // the retry uses the newest name
  const name = talkName(issue);
  if (t.name === name) return;
  const wasArchived = t.archived;
  if (wasArchived) await t.setArchived(false).catch(() => {}); // an archived thread cannot be renamed
  await t.setName(name, 'Issue status changed').catch((e) => retryWhenAllowed(client, t.id, issue, e));
  if (wasArchived) await t.setArchived(true).catch(() => {});
}

/** A Fixed / Can't reproduce / Won't fix issue's thread stays archived (hidden from the channel's active list) even after the bot posts in it. */
async function keepHidden(client, t, issue) {
  if (!OPEN_STATUSES.includes(issue.status) && !issues.byTalkThread(t.id).some((x) => OPEN_STATUSES.includes(x.status))) await t.setArchived(true).catch((e) => retryWhenAllowed(client, t.id, issue, e));
}

/** The first message of an issue's developer thread: what it is, a status menu for developers, and the note / merge buttons. */
export function talkIntro(issue) {
  // one button per other status: a click moves the issue there
  const moves = Object.entries(STATUSES).filter(([value]) => value !== issue.status).map(([value, st]) =>
    new ButtonBuilder().setCustomId(`stbtn:${issue.id}:${value}`).setLabel(st.label).setEmoji(st.emoji).setStyle(['fixed', 'cannot_reproduce', 'wont_fix'].includes(value) ? ButtonStyle.Secondary : ButtonStyle.Success));
  return {
    content: `🧵 **#${issue.id} – ${trunc(issue.title, 150)}**
Status: **${STATUSES[issue.status]?.emoji ?? ''} ${STATUSES[issue.status]?.label ?? issue.status}**. Use the buttons to move it to another status. Notes to reporters, status changes and new activity from players are posted here by the bot. Merge it with another issue (and so its thread) only if it is the same problem. Who can see and write here is set by the permissions of this channel.`,
    components: [new ActionRowBuilder().addComponents(...moves), new ActionRowBuilder().addComponents(
      new ButtonBuilder().setCustomId(`note:${issue.id}`).setLabel('Send Response to Requester').setEmoji('💬').setStyle(ButtonStyle.Primary),
      new ButtonBuilder().setCustomId(`merge:${issue.id}`).setLabel('Same problem as another issue…').setEmoji('🔀').setStyle(ButtonStyle.Secondary))],
  };
}

/** Open (or find and un-archive) the issue's developer thread in the hub channel. */
export async function openTalkThread(client, issue) {
  const fresh = issues.get(issue.id);
  const hubId = settings.get(fresh.guild_id)?.board_channel_id;
  if (fresh.talk_thread_id) {
    try {
      const t = await client.channels.fetch(fresh.talk_thread_id);
      if (t.locked) await t.setLocked(false, 'Developers need to write here').catch(() => {}); // older threads were locked, which blocks developers without Manage Threads
      if (t.archived) await t.setArchived(false).catch((e) => retryWhenAllowed(client, t.id, fresh, e));
      await renameTalk(client, t, fresh);
      return { thread: t, existing: true };
    } catch { /* gone: make a new one */ }
  }
  if (!hubId) throw new Error('no-hub');
  const hub = await client.channels.fetch(hubId);
  // check first, so the warning can name exactly what is missing instead of Discord's bare "Missing Access"
  const missing = hub.permissionsFor?.(client.user)?.missing(THREAD_CREATE_PERMS) ?? [];
  if (missing.length) throw Object.assign(new Error(`missing ${permWords(missing)}`), { missingPerms: missing });
  const thread = await hub.threads.create({
    name: talkName(fresh), type: ChannelType.PublicThread,
    autoArchiveDuration: 1440, reason: `Developer thread for issue #${fresh.id}`,
  });
  issues.setTalkThread(fresh.id, thread.id);
  await thread.send(talkIntro(fresh)).catch(() => {});
  await postTalkHistory(client, fresh, thread);
  return { thread, existing: false };
}

/**
 * Keep the thread in step with the issue: New / Being fixed issues each have one (created automatically once a hub
 * channel is set); a closed issue's thread is archived unless another open issue still uses it. Serialised per issue so two
 * reports at once never make two threads. Never throws.
 */
export function syncTalkThread(client, issue) {
  const turn = (talkLocks.get(issue.id) ?? Promise.resolve()).catch(() => {}).then(async () => {
    let stage = 'create', fresh = issue;
    try {
      fresh = issues.get(issue.id);
      if (!fresh || !settings.get(fresh.guild_id)?.board_channel_id) return;
      if (OPEN_STATUSES.includes(fresh.status)) await openTalkThread(client, fresh);
      else if (fresh.talk_thread_id && !issues.byTalkThread(fresh.talk_thread_id).some((x) => OPEN_STATUSES.includes(x.status))) {
        stage = 'archive';
        // force: the cached copy can still say "archived" after a button press in the thread just reopened it
        const t = await client.channels.fetch(fresh.talk_thread_id, { force: true });
        await renameTalk(client, t, fresh);
        await t.setArchived(true, `Issue ${fresh.status}`); // always: hides it from the channel's thread list
      }
    } catch (e) {
      if (fresh?.talk_thread_id && retryWhenAllowed(client, fresh.talk_thread_id, fresh, e)) return;
      console.error(`Developer thread ${stage} failed for issue #${issue.id}:`, e.message);
      const code = e?.code ?? e?.rawError?.code;
      const g = issue.guild_id, hub = settings.get(g)?.board_channel_id;
      // a closed issue's thread that is gone or out of reach: say so once, then stop retrying it
      const unreachable = stage === 'archive' && (code === 50001 || code === 10003);
      if (unreachable) {
        if (code === 10003) { issues.setTalkThread(fresh.id, null); return; } // deleted: forget it, nothing to tell anyone
        if (unreachableWarned.has(fresh.talk_thread_id)) return;
        unreachableWarned.add(fresh.talk_thread_id);
      } else {
        // the bot retries by itself, so the same cause is said at most once a day (a new cause straight away)
        const key = `${g}|${stage}|${e?.missingPerms?.join(',') ?? code ?? e?.message}`;
        if (Date.now() - (threadWarned.get(key) ?? 0) < 86400e3) return;
        threadWarned.set(key, Date.now());
      }
      // Say so in the hub instead of failing silently, naming the real cause.
      if (hub) try { await (await client.channels.fetch(hub)).send(talkThreadWarning(fresh, stage, e, hub)); } catch { /* no access at all */ }
    }
  });
  talkLocks.set(issue.id, turn);
  turn.finally(() => { if (talkLocks.get(issue.id) === turn) talkLocks.delete(issue.id); });
  return turn;
}

/**
 * A developer merged `from` into `into`: the merged-away issue's thread gets a pointer and is archived (or, if the surviving
 * issue had none, it takes that thread over). Call BEFORE mergeIssues. Never throws.
 */
export async function carryTalkOnMerge(client, from, into) {
  try {
    const src = issues.get(from.id);
    const dst = issues.get(into.id);
    if (!src?.talk_thread_id || !dst || src.talk_thread_id === dst.talk_thread_id) return;
    const old = src.talk_thread_id;
    const o = await client.channels.fetch(old);
    if (o.archived) await o.setArchived(false).catch(() => {});
    if (dst.talk_thread_id) {
      issues.setTalkThread(src.id, null);
      await o.send(`🔀 Merged into #${dst.id}; the discussion continues in <#${dst.talk_thread_id}>.`).catch(() => {});
      try { const t = await client.channels.fetch(dst.talk_thread_id); await t.send(`🔀 Issue **#${src.id} – ${trunc(src.title, 120)}** was merged into this one (earlier discussion: <#${old}>).`).catch(() => {}); } catch { /* gone */ }
      if (!issues.byTalkThread(old).length) await o.setArchived(true, 'Issue merged');
    } else {
      issues.setTalkThread(dst.id, old); // the surviving issue takes the thread over
      await o.send(`🔀 Issue **#${src.id}** was merged into **#${dst.id} – ${trunc(dst.title, 120)}**; this thread now covers it.`).catch(() => {});
    }
  } catch (e) { console.error('Thread merge failed:', e.message); }
}

/**
 * Post what is already known about an issue into its thread: every report (who, when, platform/version, text), the developer note,
 * the owner and the recent activity. Once per issue. Never throws. Returns true when it was posted.
 */
export async function postTalkHistory(client, issue, thread = null) {
  try {
    const fresh = issues.get(issue.id);
    if (!fresh || fresh.talk_history) return false;
    const t = thread ?? await client.channels.fetch(fresh.talk_thread_id);
    const when = (ms) => `<t:${Math.floor(ms / 1000)}:d>`;
    const lines = ['📜 **History so far**'];
    const list = [...reports.forIssue(fresh.id)].reverse();
    list.forEach((r, n) => {
      const who = r.user_id === '0' ? '_removed user_' : `<@${r.user_id}>`;
      const meta = [r.platform, r.version && `v${r.version}`].filter(Boolean).join(' · ');
      lines.push(`**${n === 0 ? 'First reporter' : 'Report'}** ${who} ${when(r.created_at)}${meta ? ` · ${meta}` : ''}\n> ${trunc(String(r.text).replace(/\s+/g, ' '), 600)}`);
    });
    if (fresh.owner_id) lines.push(`🙌 Owner: <@${fresh.owner_id}>`);
    if (fresh.dev_note) lines.push(`💬 **Developer note:** ${trunc(fresh.dev_note, 600)}`);
    const evs = events.forIssue(fresh.id, 15).reverse();
    if (evs.length) lines.push('**Activity**\n' + evs.map((e) => `${when(e.created_at)} ${e.kind}${e.detail ? `: ${trunc(e.detail, 120)}` : ''}`).join('\n'));
    let chunk = '';
    for (const line of lines) {
      if (chunk && chunk.length + line.length + 2 > 1900) { await t.send(chunk); chunk = ''; }
      chunk += (chunk ? '\n\n' : '') + line;
    }
    if (chunk) await t.send(chunk);
    issues.setTalkHistory(fresh.id, 1);
    return true;
  } catch (e) { console.error('Posting thread history failed:', e.message); return false; }
}

/** Redraw a thread's first (bot) message so its status and buttons match the issue now. Never throws; true when it was changed. */
async function refreshIntro(client, t, issue) {
  try {
    const first = (await t.messages.fetch({ after: '0', limit: 1 })).first();
    if (!first || first.author?.id !== client.user?.id || !String(first.content ?? '').startsWith(`🧵 **#${issue.id} `)) return false;
    const want = talkIntro(issue);
    const ids = (rows) => (rows ?? []).flatMap((r) => (r.components ?? []).map((c) => c.customId ?? c.custom_id ?? c.data?.custom_id)).join('|');
    if (first.content === want.content && ids(first.components) === ids(want.components.map((r) => r.toJSON()))) return false;
    if (t.archived) await t.setArchived(false).catch(() => {}); // a message in an archived thread can't be edited
    await first.edit(want);
    return true;
  } catch { return false; }
}

/**
 * Bring every existing developer thread in line with its issue: the intro message shows the current status and buttons, the
 * name starts with the status, and closed issues' threads are archived (hidden from the channel). Returns { refreshed, archived }.
 */
export async function refreshThreads(client, guildId) {
  const out = { refreshed: 0, archived: 0 };
  const seen = new Set();
  for (const x of issues.list(guildId)) {
    if (!x.talk_thread_id || seen.has(x.talk_thread_id)) continue;
    // a thread shared by merged issues follows the one its intro is about, else any open one
    const sharing = issues.byTalkThread(x.talk_thread_id);
    const issue = sharing.find((s) => OPEN_STATUSES.includes(s.status)) ?? x;
    seen.add(x.talk_thread_id);
    let t;
    try { t = await client.channels.fetch(x.talk_thread_id, { force: true }); } catch { continue; } // gone
    for (const s of sharing) if (await refreshIntro(client, t, issues.get(s.id))) out.refreshed++;
    if (!OPEN_STATUSES.includes(issue.status)) {
      const wasOpen = !t.archived;
      await syncTalkThread(client, issue);
      if (wasOpen) out.archived++;
    } else await renameTalk(client, t, issues.get(issue.id));
  }
  return out;
}

/**
 * Process all earlier requests into threads: every New / Being fixed issue gets its thread (if missing) and has its history
 * posted into it (if not already); every existing thread is refreshed (see refreshThreads). Nobody is notified.
 * Returns { threads, histories, failed, refreshed, archived }.
 */
export async function processPrevious(client, guildId) {
  const out = { threads: 0, histories: 0, failed: 0 };
  for (const x of issues.list(guildId)) {
    if (!OPEN_STATUSES.includes(x.status)) continue;
    if (x.talk_thread_id) { // a thread someone deleted: forget it, so a new one is made and its history is posted again
      try { await client.channels.fetch(x.talk_thread_id); }
      catch (e) { if (e.code === 10003 || e.status === 404) { issues.setTalkThread(x.id, null); issues.setTalkHistory(x.id, 0); } }
    }
    const had = !!issues.get(x.id).talk_thread_id;
    await syncTalkThread(client, x);
    let cur = issues.get(x.id);
    if (!cur?.talk_thread_id) { out.failed++; continue; }
    if (!had) out.threads++;
    if (!cur.talk_history && await postTalkHistory(client, cur)) out.histories++;
  }
  return { ...out, ...await refreshThreads(client, guildId) };
}

const catchUps = new Map();
/** True when some New / Being fixed issue still has no developer thread, or no history posted in it. */
export const threadsMissing = (guildId) => issues.list(guildId).some((x) => OPEN_STATUSES.includes(x.status) && (!x.talk_thread_id || !x.talk_history));

/**
 * Process previous issues into threads by itself: if any open issue is missing its thread (or history), or with `full` (which
 * also finds threads someone deleted), run processPrevious; otherwise, with `refresh`, just bring the existing threads up to date.
 * One run per server at a time: a background call while one is going shares it, a `full` one waits for it and then runs, so a
 * history is never posted twice. Never throws. Returns processPrevious / refreshThreads' result, or null when there was nothing to do.
 */
export function catchUpThreads(client, guildId, { refresh = false, full = false } = {}) {
  const prev = catchUps.get(guildId);
  if (prev && !full) return prev;
  const run = (prev ?? Promise.resolve()).then(async () => {
    try {
      if (!settings.get(guildId)?.board_channel_id) return null;
      if (full || threadsMissing(guildId)) return await processPrevious(client, guildId);
      return refresh ? { threads: 0, histories: 0, failed: 0, ...await refreshThreads(client, guildId) } : null;
    } catch (e) { console.error(`Could not process threads in ${guildId}: ${e.message}`); return null; }
  });
  catchUps.set(guildId, run);
  run.finally(() => { if (catchUps.get(guildId) === run) catchUps.delete(guildId); });
  return run;
}

/** Post a line in the issue's developer thread (notes, status changes, player activity). Never throws. */
export async function talkSay(client, issue, text) {
  const fresh = issues.get(issue.id);
  if (!fresh?.talk_thread_id) return;
  try { const t = await client.channels.fetch(fresh.talk_thread_id); await t.send(text); await keepHidden(client, t, fresh); } catch { /* thread gone */ }
}

/**
 * Post a player's own words into the issue's developer thread, live: who, what kind of action, platform/version and the text itself.
 * Call BEFORE syncTalkThread so a thread created just now (whose history already holds this report) does not get it twice. Never throws.
 */
export async function talkReport(client, issue, { label, userId, text, platform, version }) {
  const fresh = issues.get(issue.id);
  if (!fresh?.talk_thread_id) return;
  const meta = [platform, version && `v${version}`].filter(Boolean).join(' · ');
  const body = String(text ?? '').trim();
  try {
    const t = await client.channels.fetch(fresh.talk_thread_id);
    await t.send({
      content: trunc(`${label} <@${userId}>${meta ? ` · ${meta}` : ''}${body ? `\n> ${body.replace(/\s+/g, ' ')}` : ''}`, 1900),
      allowedMentions: { parse: [] },
    });
    await keepHidden(client, t, fresh);
  } catch { /* thread gone */ }
}

/** Delete an issue's tracker message and thread (used when an issue is removed outright). */
export async function removeMessage(client, issue) {
  if (!issue) return;
  const sharedTalk = issue.talk_thread_id && issues.byTalkThread(issue.talk_thread_id).some((x) => x.id !== issue.id);
  for (const [ch, msg] of [[issue.thread_id, null], [sharedTalk ? null : issue.talk_thread_id, null], [issue.channel_id, issue.message_id]]) {
    if (!ch) continue;
    try {
      const c = await client.channels.fetch(ch);
      if (msg) await (await c.messages.fetch(msg)).delete(); else await c.delete();
    } catch { /* already gone */ }
  }
}

/** After a merge: keep the old message as a pointer and lock its thread, so the discussion is preserved. */
export async function retireMessage(client, issue, intoId) {
  if (!issue) return;
  try {
    const ch = await client.channels.fetch(issue.channel_id);
    await ch.messages.edit(issue.message_id, { content: `🔀 This issue was merged into **#${intoId}** – please continue the discussion there.`, embeds: [], components: [] });
  } catch { /* gone */ }
  const sharedTalk = issue.talk_thread_id && issues.byTalkThread(issue.talk_thread_id).some((x) => x.id !== issue.id);
  for (const th of [issue.thread_id, sharedTalk ? null : issue.talk_thread_id]) {
    if (th) try { const t = await client.channels.fetch(th); await t.setLocked(true); await t.setArchived(true); } catch { /* gone */ }
  }
}

/** Archive (not lock) the threads of issues that have been fixed and quiet for `days` days. Any new activity reopens the thread. */
export async function archiveFixedThreads(client, guildId, days = 180) {
  for (const it of issues.fixedToArchive(guildId, Date.now() - days * 86_400_000)) {
    try { const t = await client.channels.fetch(it.thread_id); if (!t.archived) await t.setArchived(true, 'Issue fixed'); } catch { /* thread gone */ }
    issues.setThreadArchived(it.id, 1); // also when it is gone, so it is not retried every hour
  }
}

/** Pairs at/above this score are treated as the same problem when a server turns on automatic merging. */
export const AUTO_MERGE_SCORE = 0.8;

/** Merge near-identical issues that nobody has started on (same type, both still New and unowned). The older issue is kept. Returns the number merged. */
export async function autoMergeDuplicates(client, guildId, channelId) {
  let merged = 0;
  const untouched = (it) => it && it.status === 'new' && !it.owner_id && !it.dev_note;
  for (const p of duplicatePairs(guildId)) {
    if (p.score < AUTO_MERGE_SCORE) break; // sorted best first
    const a = issues.get(p.a); const b = issues.get(p.b);
    if (!untouched(a) || !untouched(b) || a.kind !== b.kind) continue;
    const [keep, drop] = a.id < b.id ? [a, b] : [b, a];
    await retireMessage(client, drop, keep.id);
    mergeIssues(drop.id, keep.id);
    events.add(keep.id, 'merged', null, `automatic: #${drop.id} was ${Math.round(p.score * 100)}% alike`);
    await syncMessage(client, issues.get(keep.id), channelId);
    await threadSay(client, keep, `🔀 Issue #${drop.id} (“${trunc(drop.title, 80)}”) looked like the same problem (${Math.round(p.score * 100)}% alike) and was merged into this one automatically. Developers can still split a report out.`);
    merged++;
  }
  return merged;
}

const HISTORY = /^(📜 \*\*History|\*\*(First reporter|Report|Activity)\*\*|🙌 Owner:|💬 \*\*Developer note)/;
/** Delete what the bot posted about one person (their words, their name) in an issue's developer thread. Never throws. */
async function scrubThread(client, issue, userId, oldTitle) {
  if (!issue.talk_thread_id) return;
  try {
    const t = await client.channels.fetch(issue.talk_thread_id);
    if (t.archived) await t.setArchived(false).catch(() => {});
    const mine = [];
    for (let before, page = 0; page < 20; page++) {
      const batch = [...(await t.messages.fetch({ limit: 100, ...(before ? { before } : {}) })).values()];
      mine.push(...batch.filter((m) => m.author?.id === client.user?.id && !String(m.content ?? '').startsWith('🧵 ')));
      if (batch.length < 100) break;
      before = batch.at(-1).id;
    }
    const title = oldTitle !== issue.title && trunc(oldTitle.replace(/\s+/g, ' '), 80).replace(/…$/, '');
    const about = (m) => { const s = String(m.content ?? ''); return s.includes(`<@${userId}>`) || (title && s.includes(title)); };
    const history = mine.some((m) => HISTORY.test(m.content) && about(m)); // other players are in there too: post it again without this person
    for (const m of mine) if (about(m) || (history && HISTORY.test(m.content))) await m.delete().catch(() => {});
    if (history) { issues.setTalkHistory(issue.id, 0); await postTalkHistory(client, issue, t); }
    await refreshIntro(client, t, issue);
    await syncTalkThread(client, issue); // the thread is named after the title; and archived again if the issue is closed
  } catch (e) { console.error(`Could not clean up the thread of issue #${issue.id}: ${e.message}`); }
}

/**
 * Erase everything the bot holds about one user in a server (their reports, evidence, follows, preferences).
 * If their report is the only one on an issue developers have already worked on, the report is anonymised instead
 * of deleted so the developers' work isn't lost. Returns { removed, anonymised }.
 */
export async function eraseUser(client, guildId, userId) {
  const touched = new Set();
  const affected = new Set(); // every issue the person's text was on
  const oldTitles = new Map();
  let removed = 0;
  let anonymised = 0;
  for (const r of reports.byUser(guildId, userId)) {
    const issue = issues.get(r.issue_id);
    if (!issue) continue;
    affected.add(issue.id);
    if (!oldTitles.has(issue.id)) oldTitles.set(issue.id, issue.title);
    await purgeEvidence(client, r.id);
    const total = reports.stats(issue.id).total;
    const devTouched = issue.status !== 'new' || !!issue.owner_id || !!issue.dev_note;
    const wasFirst = reports.earliest(issue.id)?.id === r.id;
    if (total === 1 && devTouched) {
      reports.anonymize(r.id);
      issues.setTitle(issue.id, 'Details removed at the reporter\'s request');
      anonymised++;
      touched.add(issue.id);
    } else if (total === 1) {
      reports.delete(r.id);
      issues.delete(issue.id);
      await removeMessage(client, issue);
      removed++;
    } else {
      reports.delete(r.id);
      // the title was taken from the first report – re-derive it from what is left
      if (wasFirst) issues.setTitle(issue.id, makeTitle(reports.earliest(issue.id).text));
      removed++;
      touched.add(issue.id);
    }
  }
  // A proposed (unpublished) knowledge article copies text from the reports on its issue: drop those drafts too.
  for (const id of affected) { const a = articles.forIssue(id); if (a?.draft) articles.delete(a.id); events.clearTitles(id); vectors.forget(`i:${id}`); }
  for (const id of trelloCards.withWordsOf(guildId, userId)) trelloCards.replace(id); // every card their words were ever on, also if the report has moved since
  replies.removeUser(guildId, userId);
  watchers.removeUser(guildId, userId);
  events.clearActor(userId);
  prefs.delete(userId);
  seen.removeUser(userId);
  for (const id of touched) {
    const issue = issues.get(id);
    if (!issue) continue;
    await syncMessage(client, issue, issue.channel_id ?? undefined);
    await scrubThread(client, issue, userId, oldTitles.get(id));
  }
  return { removed, anonymised };
}

/** Optional retention: delete closed issues (and their threads) with no activity for `days`. Returns how many. */
export async function purgeExpired(client, guildId, days) {
  if (!days || days < 1) return 0;
  const old = issues.closedBefore(guildId, Date.now() - days * 864e5);
  for (const issue of old) {
    await removeMessage(client, issue);
    for (const r of reports.forIssue(issue.id)) removeReportFiles(r.id); // the uploaded files go too
    reports.deleteForIssue(issue.id);
    issues.delete(issue.id);
  }
  return old.length;
}

const DM_GAP_MS = Number(process.env.DM_GAP_MS ?? 150);

/** Message everyone who reported or follows an issue. Returns how many got it. */
export async function notifyReporters(...args) {
  sending++;
  try { return await sendToReporters(...args); } finally { sending--; }
}
let sending = 0;
/** Messages to players are still going out: not the moment to restart. */
export const isSending = () => sending > 0;
async function sendToReporters(client, issue, text, only = null, components = []) {
  const ids = [...new Set([...reports.forIssue(issue.id).map((r) => r.user_id), ...watchers.forIssue(issue.id)])]
    .filter((id) => (!only || only.includes(id)) && id !== '0' && !prefs.dmOff(id)).slice(0, 500);
  // Every DM says which server it is about and links back to the panel, so the reader can find My issues (and the off switch).
  const cfg = settings.get(issue.guild_id);
  const server = client.guilds?.cache?.get(issue.guild_id)?.name;
  const panel = cfg?.panel_channel_id && cfg.panel_message_id ? `<https://discord.com/channels/${issue.guild_id}/${cfg.panel_channel_id}/${cfg.panel_message_id}>` : null;
  const where = panel
    ? `🔗 ${panel} – open **My issues** there for details, or **Settings** to turn these messages off.`
    : `_Open **My issues** on the tracker panel${server ? ` in ${server}` : ''} for details, or **Settings** to turn these messages off._`;
  const body = `${server ? `**${server}** · ` : ''}${text}\n${where}`;
  let sent = 0;
  for (const id of ids) {
    try { await (await client.users.fetch(id)).send({ content: body, components }); sent++; } catch { /* DMs closed */ }
    if (DM_GAP_MS) await new Promise((r) => setTimeout(r, DM_GAP_MS)); // a long run of DMs sent back to back looks like spam to Discord
  }
  return sent;
}

