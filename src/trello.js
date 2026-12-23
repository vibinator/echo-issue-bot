// Keeps game bugs and a Trello board in step (optional; free Trello accounts work).
// Discord -> Trello: everything about a bug. Trello -> Discord: its status (a person moves or ticks the card), its title (a person
// renames the card) and replies to players (a comment that starts with !reply).
// Once a minute the bugs in the database are compared with the cards made for them and only the differences are sent, so
// merges, splits, withdrawals and erased data are all covered without a hook in every button. Install issues are never sent.
import { events, evidence, issues, prefs, replies, reports, settings, trelloCards } from './db.js';

const API = 'https://api.trello.com/1';
const env = (k, fallback = '') => process.env[k]?.trim() || fallback;
const twoWay = () => env('TRELLO_TWO_WAY').toLowerCase() !== 'off';
export const trelloEnabled = () => !!(env('TRELLO_KEY') && env('TRELLO_TOKEN') && env('TRELLO_BOARD_ID'));

const OPEN = ['new', 'in_progress'];
/** Which list a status belongs in; null = the card is archived. */
const listFor = (status) => ({
  new: env('TRELLO_LIST_BUGS', 'Discord Logged Bugs'),
  in_progress: env('TRELLO_LIST_DOING', 'Doing'),
  fixed: env('TRELLO_LIST_DONE', 'Done'),
})[status] ?? null;

/** The area (label + section): what the player picked, else a guess from the bot's category. Developers can change the label on Trello and it stays. */
const GUESS = { 'Network / Lag': 'Servers', 'Matchmaking / Lobby': 'Backend', 'Login / Account': 'Backend' };
const areaFor = (it) => reports.area(it.id) ?? GUESS[it.category] ?? 'Client';
/** "━━ CLIENT BUGS ━━" -> "client": the cards that divide a list into sections. */
const sectionOf = (name) => /^\W*(backend|client|server|website)s? bugs\W*$/i.exec(name)?.[1].toLowerCase() ?? null;
const same = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();

// ---------- who logged it: whoever sent the first report ----------
const loggerOf = (it) => { const id = reports.earliest(it.id)?.user_id; return id && id !== '0' ? id : null; }; // '0' = erased at their request
function loggedBy(it) {
  const id = loggerOf(it);
  const name = id && prefs.username(id)?.replaceAll('`', '');
  return id ? [`- **Logged by:** ${name ? `\`${name}\` (Discord ID ${id})` : `Discord ID ${id}`}`] : [];
}
let lookUpUsername = async () => null; // set by startTrello
export const setTrelloLookup = (fn) => { lookUpUsername = fn; };
const nextLook = new Map(); // user id -> { at, failed }: when to ask Discord again. Daily, in case they changed it, or after 5 minutes if it failed (the card shows the ID until then)
async function learnUsernames(list) {
  for (const it of list) {
    const id = loggerOf(it);
    const next = id && nextLook.get(id);
    if (!id || (next && Date.now() < next.at && (next.failed || prefs.username(id)))) continue; // no name although it was found: they erased their data and came back
    const name = await lookUpUsername(id).catch(() => null);
    nextLook.set(id, { at: Date.now() + (name ? 864e5 : 300_000), failed: !name });
    if (name && name !== prefs.username(id) && loggerOf(it) === id) prefs.setUsername(id, name); // checked again: they may have erased their data meanwhile
  }
}

// ---------- what a card says (never attachments, links or developer notes) ----------
const HEAD = '**From the Discord issue tracker**';
const refOf = (it) => `ref ${it.guild_id}-${it.id}-${it.created_at}`; // finds the card again if the bot stopped before saving its id
const cardName = (it) => `#${it.id} ${it.title.replace(/\s+/g, ' ').trim()}`;
const MAX_REPORTS = 10;
const onCard = (it, max = MAX_REPORTS) => { // the first report, then the newest ones, in the order they came in
  const [first, ...rest] = reports.forIssue(it.id).filter((r) => r.user_id !== '0').sort((a, b) => a.created_at - b.created_at || a.id - b.id); // '0' = erased at their request
  return first && max ? [first, ...(max > 1 ? rest.slice(1 - max) : [])] : [];
};
function whatPlayersWrote(it, max) {
  const shown = onCard(it, max);
  const more = reports.forIssue(it.id).length - shown.length;
  return shown.flatMap((r, n) => {
    const files = evidence.forReport(r.id).length;
    const about = [r.platform, r.version && `version / last update: ${r.version}`, files && `${files} attachment${files === 1 ? '' : 's'} (open it in Discord)`].filter(Boolean).join(' · ').replace(/\s+/g, ' ');
    return ['', `**${n ? `Report ${n + 1}` : 'First report'}**${about ? ` · ${about}` : ''}`, ...r.text.split(/\r?\n/).map((l) => `> ${l}`)];
  }).concat(shown.length && more > 0 ? ['', `_…and ${more} more in Discord_`] : []);
}
const HOW_TO_REPLY = '💬 **Message the players:** start a comment with `!reply`, for example `!reply This is fixed in the next update`. Other comments stay private to the team.';
const cardInfo = (it, max) => {
  const written = whatPlayersWrote(it, max);
  return [
    HEAD, // mergeInfo looks for this line and the "ref" line, so they stay as they are
    ...(twoWay() ? [HOW_TO_REPLY] : []), // replying only works while the bot reads the board
    '',
    '### 📋 Details',
    `- **Category:** ${it.category}`,
    `- **Players affected:** ${it.reporters}`,
    ...(it.status === 'fixed' && it.fixed_version ? [`- **Fixed in:** ${it.fixed_version}`] : []),
    ...(it.status === 'fixed' && events.confirmed(it.id) ? [`- **Players who confirmed the fix:** ${events.confirmed(it.id)}`] : []),
    ...loggedBy(it),
    ...(written.length ? ['', '### 📝 What players wrote', ...written.slice(1)] : []), // slice: no empty line right under the heading
    '', '---', '', // the empty line matters: a line directly above --- becomes a heading
    refOf(it),
  ].join('\n');
};
/** Replace only the bot's own block, so anything developers wrote around it is kept. null = they removed the block: leave it alone. */
export function mergeInfo(desc, info) {
  const start = desc.indexOf(HEAD);
  const m = start < 0 ? null : /^ref [\w-]+/m.exec(desc.slice(start));
  return m ? desc.slice(0, start) + info + desc.slice(start + m.index + m[0].length) : null;
}

/** Trello refuses descriptions over 16384 characters: then show fewer reports. */
function describe(it, wrap = (info) => info) {
  let desc = null;
  for (const max of [MAX_REPORTS, 5, 2, 1, 0]) { desc = wrap(cardInfo(it, max)); if (desc === null || desc.length <= 16_000) break; }
  return desc;
}
const namesOn = (it) => [...new Set([loggerOf(it), ...onCard(it).map((r) => r.user_id)])].filter(Boolean);

// ---------- Trello ----------
let gapMs = 150; // at most ~7 calls a second; Trello allows 100 per 10 seconds per token
export const setTrelloGap = (ms) => { gapMs = ms; };
async function call(method, path, body) {
  if (gapMs) await new Promise((r) => setTimeout(r, gapMs));
  const res = await fetch(`${API}${path}`, {
    method,
    // in a header, not the address, so the token can't end up in a log
    headers: {
      Authorization: `OAuth oauth_consumer_key="${env('TRELLO_KEY')}", oauth_token="${env('TRELLO_TOKEN')}"`,
      Accept: 'application/json', ...(body ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(20_000),
  });
  if (!res.ok) {
    const why = { 401: 'the key or token was refused', 403: 'the token has no access to it', 404: 'not found', 429: 'too many requests, trying again later' }[res.status] ?? 'Trello error';
    throw Object.assign(new Error(`Trello ${method} ${path.split('?')[0]}: ${res.status} (${why})`), { status: res.status });
  }
  return res.json().catch(() => null);
}

const CARD_FIELDS = 'name,desc,idList,idLabels,pos,closed,dueComplete';
const boardState = () => call('GET', `/boards/${encodeURIComponent(env('TRELLO_BOARD_ID'))}?fields=id,dateLastActivity`);
/** `full`: with the descriptions, which are most of the data and only needed to look for a card the bot lost track of. */
async function loadBoard(full, state) {
  const { id } = state ?? await boardState();
  const lists = await call('GET', `/boards/${id}/lists?filter=open&fields=name`);
  const labels = await call('GET', `/boards/${id}/labels?limit=1000&fields=name`);
  const cards = await call('GET', `/boards/${id}/cards/all?fields=${full ? CARD_FIELDS : CARD_FIELDS.replace('desc,', '')}`);
  const listId = (name) => {
    const l = lists.find((x) => same(x.name, name));
    if (!l) throw new Error(`the Trello board has no list called "${name}" (rename it back, or set TRELLO_LIST_BUGS / _DOING / _DONE)`);
    return l.id;
  };
  const listName = (id) => lists.find((x) => x.id === id)?.name ?? '';
  return { id, cards, labels, listId, listName };
}

/** Where a card goes in its list: the end of its area's section, otherwise the top. */
function position(board, idList, area, exceptId) {
  const inList = board.cards.filter((c) => c.idList === idList && !c.closed && c.id !== exceptId).sort((a, b) => a.pos - b.pos);
  const at = inList.findIndex((c) => { const s = sectionOf(c.name); return s && s === area.toLowerCase().replace(/s$/, ''); });
  if (at < 0) return inList.some((c) => sectionOf(c.name)) ? 'bottom' : 'top';
  let end = at;
  while (end + 1 < inList.length && !sectionOf(inList[end + 1].name)) end++;
  return end + 1 < inList.length ? (inList[end].pos + inList[end + 1].pos) / 2 : 'bottom';
}
const areaOfCard = (board, card, it) => board.labels.find((l) => /^(backend|client|servers?|website)$/i.test(l.name) && card.idLabels?.includes(l.id))?.name ?? areaFor(it);
const remember = (board, card) => { const n = board.cards.findIndex((c) => c.id === card.id); if (n < 0) board.cards.push(card); else board.cards[n] = { ...board.cards[n], ...card }; };

async function createCard(board, it) {
  const ref = refOf(it);
  const found = board.cards.find((c) => c.desc?.split('\n').some((line) => line.trim() === ref));
  if (found) { trelloCards.save(it, found.id, {}); return updateCard(board, it, trelloCards.get(it.id)); }
  const kept = carried.get(it.id); // from the card this one replaces
  const stay = kept && board.listName(kept.idList) && !BOT_LISTS().some((s) => same(s, board.listName(kept.idList))); // a list of their own, such as To Do
  const idList = stay ? kept.idList : board.listId(listFor(it.status));
  const area = kept ? areaOfCard(board, kept, it) : areaFor(it);
  const label = board.labels.find((l) => same(l.name, area));
  const sent = { name: cardName(it), info: cardInfo(it), status: it.status };
  const card = await call('POST', '/cards', {
    idList, name: sent.name, desc: describe(it, (info) => (kept?.before ?? '') + info + (kept?.after ?? '')), idLabels: kept?.idLabels ?? (label ? [label.id] : []), pos: position(board, idList, area),
  });
  carried.delete(it.id);
  trelloCards.save(it, card.id, sent);
  trelloCards.told(it.id, namesOn(it));
  trelloCards.saw(it.id, card.idList ?? idList, false);
  remember(board, card);
}

/** Send only what the bot itself changed since last time, so moves, titles and labels edited on Trello are not undone. */
async function updateCard(board, it, row) {
  const sent = { name: cardName(it), info: cardInfo(it), status: it.status };
  const known = board.cards.find((c) => c.id === row.card_id);
  const card = known && (known.desc !== undefined || row.info === sent.info) ? known : await call('GET', `/cards/${row.card_id}?fields=${CARD_FIELDS}`);
  const patch = {};
  if (row.name !== sent.name) patch.name = sent.name;
  if (row.info !== sent.info) { const desc = describe(it, (info) => mergeInfo(card.desc ?? '', info)); if (desc !== null) patch.desc = desc; }
  const target = listFor(it.status);
  const moving = !row.status || listFor(row.status) !== target;
  if (moving) {
    if (card.closed !== !target) patch.closed = !target;
    if (target && card.idList !== board.listId(target)) { // already there when the move was made on Trello
      patch.idList = board.listId(target);
      patch.pos = position(board, patch.idList, areaOfCard(board, card, it), card.id);
    }
    if (target && it.status !== 'fixed' && card.dueComplete) patch.dueComplete = false; // reopened: no longer ticked as complete
  }
  if (Object.keys(patch).length) remember(board, await call('PUT', `/cards/${row.card_id}`, patch));
  if (patch.desc) trelloCards.told(it.id, namesOn(it));
  trelloCards.save(it, row.card_id, sent);
  if (moving) trelloCards.saw(it.id, patch.idList ?? card.idList, patch.dueComplete ?? card.dueComplete);
}

/** Before a card is replaced (see trelloCards.replace): keep the list, labels and notes people gave it. Its comments and history go. */
const carried = new Map(); // issue id -> { idList, idLabels, before, after }
const BOT_LISTS = () => ['new', 'in_progress', 'fixed'].map(listFor);
async function carryOver(row) {
  try {
    const card = await call('GET', `/cards/${row.card_id}?fields=${CARD_FIELDS}`);
    const marked = mergeInfo(card.desc ?? '', '\0');
    const [before, after] = marked === null ? ['', ''] : marked.split('\0');
    carried.set(row.issue_id, { idList: card.idList, idLabels: card.idLabels, before, after });
  } catch (e) { if (e.status !== 404) throw e; } // already gone
}
async function deleteCard(row) {
  try { if (row.card_id) await call('DELETE', `/cards/${row.card_id}`); } catch (e) { if (e.status !== 404) throw e; } // already gone
  trelloCards.forget(row.issue_id);
}

// ---------- Trello -> Discord ----------
/** A move only counts once the card has stayed put this long, because it can message players: a slip can be put back first. */
let waitMs = 115_000; // just under 2 minutes, so it is the second check after the move and not the third
export const setTrelloWait = (ms) => { waitMs = ms; };
const waiting = new Map(); // issue id -> { key, since }

/** The status a person asked for by moving or ticking a card, or null if what they did says nothing about the status. */
function askedFor(board, row, card, it) {
  if (card.dueComplete && !row.ticked) return it.status === 'fixed' ? null : 'fixed';
  if (card.idList === row.list_id) return null;
  const list = board.listName(card.idList);
  if (listFor(it.status) && same(listFor(it.status), list)) return null; // the list its status belongs in anyway
  return ['fixed', 'in_progress', 'new'].find((s) => same(listFor(s), list)) ?? null; // other lists (To Do, Untested…) mean nothing here
}

/** Pass on what people did on the board. Archived and deleted cards change nothing. Returns how many issues changed. */
async function readMoves(board, guild, onMove) {
  let changed = 0;
  for (const row of trelloCards.forGuild(guild)) {
    const it = issues.get(row.issue_id);
    const card = row.card_id && board.cards.find((c) => c.id === row.card_id);
    // Changed in Discord as well since the last check: Discord wins, and updateCard puts the card where it belongs.
    if (!it || !card || card.closed || !row.status || listFor(it.status) !== listFor(row.status)) { waiting.delete(row.issue_id); continue; }
    const status = row.list_id === null ? null : askedFor(board, row, card, it); // null: never looked at before, so start from here
    if (!status) {
      waiting.delete(it.id);
      if (card.idList !== row.list_id || !!card.dueComplete !== !!row.ticked) trelloCards.saw(it.id, card.idList, card.dueComplete);
      continue;
    }
    const key = `${status} ${card.idList}`;
    if (waiting.get(it.id)?.key !== key) waiting.set(it.id, { key, since: Date.now() });
    if (Date.now() - waiting.get(it.id).since < waitMs) continue;
    waiting.delete(it.id);
    try { await onMove(it, status); changed++; } catch (e) { problems++; console.error(`Trello: could not change the status of issue #${it.id}: ${e.message}`); continue; }
    trelloCards.saw(it.id, card.idList, card.dueComplete);
  }
  return changed;
}

/** A renamed card renames the issue. If the title changed in Discord as well, Discord wins (updateCard). */
async function readNames(board, guild, onRename) {
  let changed = 0;
  for (const row of trelloCards.forGuild(guild)) {
    const it = issues.get(row.issue_id);
    const card = row.card_id && board.cards.find((c) => c.id === row.card_id);
    if (!it || !card || row.name !== cardName(it) || card.name === row.name) continue;
    const title = card.name.replace(/^\s*#\d+/, '').replace(/\s+/g, ' ').trim();
    if (!title || title === cardName(it).replace(/^#\d+ /, '')) continue; // only the number was changed
    try { await onRename(it, title.length > 150 ? `${title.slice(0, 149)}…` : title); changed++; } catch (e) { problems++; console.error(`Trello: could not rename issue #${it.id}: ${e.message}`); }
  }
  return changed;
}

/** "!reply Fixed in the next update" -> the text for the players, or null if the comment is not meant for them. */
export function replyIn(comment) {
  const m = /^\s*\\?!reply\b[ \t]*:?([^]*)$/i.exec(comment ?? '');
  return m && m[1].replace(/\[([^\]]+)\]\((\S+?)(?:\s+"[^"]*")?\)/g, (_, text, url) => (text === url ? url : `${text} (${url})`)) // Trello writes links its own way
    .replace(/\\([\\`*_{}[\]()#+\-.!>~|])/g, '$1').trim();
}
/** What a player answered in Discord, as a comment on the card. Only the first reporter is named, like everywhere on the board. */
function answerComment(it, r) {
  const name = r.user_id === loggerOf(it) && prefs.username(r.user_id)?.replaceAll('`', '');
  const who = name ? `\`${name}\`` : 'A player';
  const others = it.reporters - (reports.hasUser(it.id, r.user_id) ? 1 : 0);
  const head = {
    reply: `💬 **${who} replied:**`,
    closed: `✅ **${who} closed this bug:** it is solved for them.`,
    solved: `👍 **${who} says it is solved for them.** It stays open for the other ${others === 1 ? 'player' : `${others} players`}.`,
  }[r.kind];
  const words = r.text.replaceAll('@', '@\u200b').split(/\r?\n/).map((l) => `> ${l}`).join('\n'); // or a player could notify everyone on the board with "@board"
  return [head, ...(r.text ? [words] : []), ...(r.kind === 'reply' && twoWay() ? ['To answer, write a comment that starts with `!reply`.'] : [])].join('\n\n');
}
async function passOnAnswers(guild) {
  let sent = 0;
  for (const r of replies.forTrello(guild)) {
    try { await call('POST', `/cards/${r.card_id}/actions/comments?text=${encodeURIComponent(answerComment(issues.list(guild).find((x) => x.id === r.issue_id), r))}`); sent++; } catch (e) {
      if (![400, 404, 414].includes(e.status)) throw e; // those won't go better next time (the card was deleted, for example)
      console.error(`Trello: could not put a player's answer on issue #${r.issue_id}: ${e.message}`);
    }
    trelloCards.told(r.issue_id, [r.user_id]);
    replies.onTrello(r.id);
  }
  return sent;
}

const REPLY_MAX = 900; // the same as in Discord
/** Pass on comments that start with !reply, each one once: it is marked as read before it is sent, because twice is worse than having to repeat it. */
async function readReplies(board, guild, onReply) {
  const path = `/boards/${board.id}/actions?filter=commentCard`;
  const since = settings.get(guild)?.trello_since ?? null;
  if (since === null) { // first time: start after the newest comment there is
    const dates = (await call('GET', `${path}&limit=1000`)).map((a) => Date.parse(a.date));
    settings.update(guild, { trello_since: Math.max(0, ...dates) });
    return 0;
  }
  const found = (await call('GET', `${path}&limit=1000&since=${new Date(since).toISOString()}`)).filter((a) => Date.parse(a.date) > since).sort((a, b) => Date.parse(a.date) - Date.parse(b.date));
  let sent = 0;
  for (const a of found) {
    settings.update(guild, { trello_since: Date.parse(a.date) });
    const text = replyIn(a.data?.text);
    const row = text !== null && trelloCards.forGuild(guild).find((r) => r.card_id && r.card_id === a.data.card?.id);
    const it = row && issues.get(row.issue_id);
    if (!it) continue;
    let answer;
    if (!text) answer = '⚠️ Not sent: write your message after !reply.';
    else if (text.length > REPLY_MAX) answer = `⚠️ Not sent: it has ${text.length} characters and the limit is ${REPLY_MAX}.`;
    else {
      try { answer = await onReply(it, text); sent++; } catch (e) { console.error(`Trello: could not send the reply on issue #${it.id}: ${e.message}`); answer = '⚠️ Something went wrong, so not every player may have got this. Please check the issue in Discord.'; }
    }
    await call('POST', `/cards/${row.card_id}/actions/comments?text=${encodeURIComponent(answer)}`);
  }
  return sent;
}

// ---------- the comparison ----------
/** The one Discord server that is copied: TRELLO_GUILD_ID, else GUILD_ID, else the only server the bot is set up in. */
function trelloGuild() {
  const chosen = env('TRELLO_GUILD_ID') || env('GUILD_ID');
  if (chosen) return chosen;
  const all = settings.all();
  if (all.length > 1) throw new Error('the bot is in several servers: set TRELLO_GUILD_ID to the one to copy');
  return all[0]?.guild_id ?? null;
}

let running = false;
let lastRead = { activity: null, at: 0 }; // the board's last activity when everything on it was read
let problems = 0;
const refused = new Map(); // issue id -> what Trello refused to accept, so it isn't sent again until it changes
/**
 * Bring both sides up to date. What people did on the board is passed on to `onMove(issue, status)`, `onRename(issue, title)` and
 * `onReply(issue, text)` (returns the comment to answer with); without them only the board is updated.
 * Returns how many cards were { created, updated, deleted }, issues { moved, renamed }, messages to players { replied } and { answers } from them, or null if off / already running.
 */
export async function syncTrello({ onMove, onRename, onReply } = {}) {
  if (!trelloEnabled() || running) return null;
  running = true;
  try {
    const done = { created: 0, updated: 0, deleted: 0, moved: 0, renamed: 0, replied: 0, answers: 0 };
    const guild = trelloGuild();
    if (!guild) return done;
    const readBugs = () => new Map(issues.list(guild).filter((it) => it.kind === 'bug').map((it) => [it.id, it]));
    let bugs = readBugs();
    // Removed issues first (merged, withdrawn, erased, expired), and cards whose text must not survive in Trello's history.
    for (const row of trelloCards.forGuild(guild)) {
      if (bugs.has(row.issue_id) && !row.replace_card) continue;
      const stays = bugs.has(row.issue_id);
      if (stays) await carryOver(row);
      await deleteCard(row);
      if (stays) replies.again(row.issue_id); // its comments went with it: put the players' answers on the new card
      done.deleted++;
    }
    let board = null; let replyError = null;
    if (onMove && twoWay() && trelloCards.forGuild(guild).some((r) => r.card_id)) {
      // One small question a minute: has anything happened on the board? Only then is it read. (And every 10 minutes, to be sure.)
      const state = await boardState();
      const same = state.dateLastActivity && state.dateLastActivity === lastRead.activity && Date.now() - lastRead.at < 600_000;
      if (!same || waiting.size) {
        lastRead = { activity: null, at: 0 }; // until all of it has been dealt with
        problems = 0;
        board = await loadBoard(false, state);
        done.moved = await readMoves(board, guild, onMove);
        if (onRename) done.renamed = await readNames(board, guild, onRename);
        if (onReply) try { done.replied = await readReplies(board, guild, onReply); } catch (e) { replyError = e; } // the cards are still brought up to date first
        if (!replyError && !problems) lastRead = { activity: state.dateLastActivity, at: Date.now() };
        bugs = readBugs();
      }
    }
    const rows = new Map(trelloCards.forGuild(guild).map((r) => [r.issue_id, r]));
    await learnUsernames([...bugs.values()].filter((it) => (rows.has(it.id) ? rows.get(it.id).card_id : OPEN.includes(it.status))));
    // Old closed bugs are not dug up: a card is only started for a bug that is still open. Oldest first, so they read in order.
    const todo = [...bugs.values()].sort((a, b) => a.id - b.id).filter((it) => {
      const row = rows.get(it.id);
      if (!row) return OPEN.includes(it.status) || (carried.has(it.id) && listFor(it.status));
      return row.card_id && (row.name !== cardName(it) || row.info !== cardInfo(it) || row.status !== it.status);
    });
    if (todo.some((it) => !rows.has(it.id))) board = await loadBoard(true); else if (todo.length) board ??= await loadBoard(false);
    for (const it of todo) {
      const row = rows.get(it.id);
      const what = `${cardName(it)}\n${it.status}\n${cardInfo(it)}`;
      if (refused.get(it.id) === what) continue;
      try {
        if (row) { await updateCard(board, it, row); done.updated++; } else { await createCard(board, it); done.created++; }
      } catch (e) {
        if (e.status === 400) { refused.set(it.id, what); console.error(`Trello: the card of issue #${it.id} was refused: ${e.message}`); continue; } // one bad card must not hold up all the others
        if (!row || e.status !== 404) throw e;
        trelloCards.save(it, '', {}); // someone deleted this card on Trello: respect that, don't bring it back
      }
    }
    done.answers = await passOnAnswers(guild);
    if (replyError) throw replyError;
    return done;
  } finally { running = false; }
}

let trouble = null; // { since, error } while Trello can't be reached
/** For the Developer menu: what is wrong, once it has lasted 5 minutes (a hiccup puts itself right). null = fine, or off. */
export const trelloTrouble = () => (trelloEnabled() && trouble && Date.now() - trouble.since >= 300_000 ? trouble : null);
/** One check. A problem is logged once, not every minute, and never affects the Discord side. */
export async function checkTrello(handlers) {
  try {
    const r = await syncTrello(handlers);
    if (!r) return;
    if (Object.values(r).some(Boolean)) console.log(`Trello: ${r.created} card(s) added, ${r.updated} updated, ${r.deleted} removed; from Trello: ${r.moved} issue(s) moved, ${r.renamed} renamed, ${r.replied} repl${r.replied === 1 ? 'y' : 'ies'} sent; ${r.answers} answer(s) from players.`);
    if (trouble) console.log('Trello: working again.');
    trouble = null;
  } catch (e) {
    if (e.message !== trouble?.error) console.error(`Trello sync failed (trying again every minute): ${e.message}`);
    trouble = { since: trouble?.since ?? Date.now(), error: e.message };
  }
}
/** Check once a minute. */
export function startTrello(client, handlers) {
  if (!trelloEnabled()) return;
  setTrelloLookup(async (id) => (await client.users.fetch(id, { force: true })).username);
  const run = () => checkTrello(handlers);
  setTimeout(run, 10_000).unref?.();
  setInterval(run, 60_000).unref?.();
}
