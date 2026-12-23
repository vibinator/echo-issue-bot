// Keeps game bugs and a Trello board in step (optional; free Trello accounts work).
// Discord -> Trello: everything about a bug. Trello -> Discord: only its status, when a person moves or ticks its card.
// Once a minute the bugs in the database are compared with the cards made for them and only the differences are sent, so
// merges, splits, withdrawals and erased data are all covered without a hook in every button. Install issues are never sent.
import { issues, prefs, reports, settings, trelloCards } from './db.js';
import { PRIORITIES, STATUSES } from './render.js';

const API = 'https://api.trello.com/1';
const env = (k, fallback = '') => process.env[k]?.trim() || fallback;
const twoWay = () => env('TRELLO_TWO_WAY').toLowerCase() !== 'off';
export const trelloEnabled = () => !!(env('TRELLO_KEY') && env('TRELLO_TOKEN') && env('TRELLO_BOARD_ID'));

const OPEN = ['new', 'seen', 'in_progress'];
/** Which list a status belongs in; null = the card is archived. */
const listFor = (status) => ({
  new: env('TRELLO_LIST_BUGS', 'Discord Logged Bugs'),
  seen: env('TRELLO_LIST_BUGS', 'Discord Logged Bugs'),
  in_progress: env('TRELLO_LIST_DOING', 'Doing'),
  fixed: env('TRELLO_LIST_DONE', 'Done'),
})[status] ?? null;

/** First guess at the area (label + section) from the bot's category; developers can change the label on Trello and it stays. */
const AREAS = { 'Network / Lag': 'Servers', 'Matchmaking / Lobby': 'Backend', 'Login / Account': 'Backend' };
const areaFor = (category) => AREAS[category] ?? 'Client';
/** "━━ CLIENT BUGS ━━" -> "client": the cards that divide a list into sections. */
const sectionOf = (name) => /^\W*(backend|client|server|website)s? bugs\W*$/i.exec(name)?.[1].toLowerCase() ?? null;
const same = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();

// ---------- who logged it: whoever sent the first report ----------
const loggerOf = (it) => { const id = reports.earliest(it.id)?.user_id; return id && id !== '0' ? id : null; }; // '0' = erased at their request
function loggedBy(it) {
  const id = loggerOf(it);
  const name = id && prefs.username(id)?.replaceAll('`', '');
  return id ? [`Logged by: ${name ? `\`${name}\` (Discord ID ${id})` : `Discord ID ${id}`}`] : [];
}
let lookUpUsername = async () => null; // set by startTrello
export const setTrelloLookup = (fn) => { lookUpUsername = fn; };
const nextLook = new Map(); // user id -> when to ask Discord again: daily, in case they changed it, or after 5 minutes if it failed (the card shows the ID until then)
async function learnUsernames(list) {
  for (const it of list) {
    const id = loggerOf(it);
    if (!id || Date.now() < (nextLook.get(id) ?? 0)) continue;
    const name = await lookUpUsername(id).catch(() => null);
    nextLook.set(id, Date.now() + (name ? 864e5 : 300_000));
    if (name && name !== prefs.username(id) && loggerOf(it) === id) prefs.setUsername(id, name); // checked again: they may have erased their data meanwhile
  }
}

// ---------- what a card says (never the full report, developer notes or attachments) ----------
const HEAD = '**From the Discord issue tracker**';
const refOf = (it) => `ref ${it.guild_id}-${it.id}-${it.created_at}`; // finds the card again if the bot stopped before saving its id
const cardName = (it) => `#${it.id} ${it.title.replace(/\s+/g, ' ').trim()}`;
const cardInfo = (it) => [
  HEAD,
  ...loggedBy(it),
  `Status: ${STATUSES[it.status]?.label ?? it.status}`,
  `Priority: ${PRIORITIES[it.priority]?.label ?? it.priority}`,
  `Category: ${it.category}`,
  `Players affected: ${it.reporters}`,
  ...(it.status === 'fixed' && it.fixed_version ? [`Fixed in: ${it.fixed_version}`] : []),
  refOf(it),
].join('\n');
/** Replace only the bot's own block, so anything developers wrote around it is kept. null = they removed the block: leave it alone. */
export function mergeInfo(desc, info) {
  const start = desc.indexOf(HEAD);
  const m = start < 0 ? null : /^ref [\w-]+/m.exec(desc.slice(start));
  return m ? desc.slice(0, start) + info + desc.slice(start + m.index + m[0].length) : null;
}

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
async function loadBoard() {
  const { id } = await call('GET', `/boards/${encodeURIComponent(env('TRELLO_BOARD_ID'))}?fields=id`);
  const lists = await call('GET', `/boards/${id}/lists?filter=open&fields=name`);
  const labels = await call('GET', `/boards/${id}/labels?limit=1000&fields=name`);
  const cards = await call('GET', `/boards/${id}/cards/all?fields=${CARD_FIELDS}`);
  const listId = (name) => {
    const l = lists.find((x) => same(x.name, name));
    if (!l) throw new Error(`the Trello board has no list called "${name}" (rename it back, or set TRELLO_LIST_BUGS / _DOING / _DONE)`);
    return l.id;
  };
  const listName = (id) => lists.find((x) => x.id === id)?.name ?? '';
  return { cards, labels, listId, listName };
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
const areaOfCard = (board, card, it) => board.labels.find((l) => /^(backend|client|servers?|website)$/i.test(l.name) && card.idLabels?.includes(l.id))?.name ?? areaFor(it.category);
const remember = (board, card) => { const n = board.cards.findIndex((c) => c.id === card.id); if (n < 0) board.cards.push(card); else board.cards[n] = { ...board.cards[n], ...card }; };

async function createCard(board, it) {
  const ref = refOf(it);
  const found = board.cards.find((c) => c.desc?.split('\n').some((line) => line.trim() === ref));
  if (found) { trelloCards.save(it, found.id, {}); return updateCard(board, it, trelloCards.get(it.id)); }
  const idList = board.listId(listFor(it.status));
  const area = areaFor(it.category);
  const label = board.labels.find((l) => same(l.name, area));
  const sent = { name: cardName(it), info: cardInfo(it), status: it.status };
  const card = await call('POST', '/cards', { idList, name: sent.name, desc: sent.info, idLabels: label ? [label.id] : [], pos: position(board, idList, area) });
  trelloCards.save(it, card.id, sent);
  trelloCards.saw(it.id, card.idList ?? idList, false);
  remember(board, card);
}

/** Send only what the bot itself changed since last time, so moves, titles and labels edited on Trello are not undone. */
async function updateCard(board, it, row) {
  const sent = { name: cardName(it), info: cardInfo(it), status: it.status };
  const card = board.cards.find((c) => c.id === row.card_id) ?? await call('GET', `/cards/${row.card_id}?fields=${CARD_FIELDS}`);
  const patch = {};
  if (row.name !== sent.name) patch.name = sent.name;
  if (row.info !== sent.info) { const desc = mergeInfo(card.desc ?? '', sent.info); if (desc !== null) patch.desc = desc; }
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
  trelloCards.save(it, row.card_id, sent);
  if (moving) trelloCards.saw(it.id, patch.idList ?? card.idList, patch.dueComplete ?? card.dueComplete);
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
  return ['fixed', 'in_progress', 'seen'].find((s) => same(listFor(s), list)) ?? null; // other lists (To Do, Untested…) mean nothing here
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
    try { await onMove(it, status); changed++; } catch (e) { console.error(`Trello: could not change the status of issue #${it.id}: ${e.message}`); continue; }
    trelloCards.saw(it.id, card.idList, card.dueComplete);
  }
  return changed;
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
/**
 * Bring both sides up to date. `onMove(issue, status)` changes an issue in Discord after a card was moved; without it only the
 * board is updated. Returns how many cards were { created, updated, deleted } and issues { moved }, or null if off / already running.
 */
export async function syncTrello(onMove = null) {
  if (!trelloEnabled() || running) return null;
  running = true;
  try {
    const done = { created: 0, updated: 0, deleted: 0, moved: 0 };
    const guild = trelloGuild();
    if (!guild) return done;
    const readBugs = () => new Map(issues.list(guild).filter((it) => it.kind === 'bug').map((it) => [it.id, it]));
    let bugs = readBugs();
    // Removed issues first (merged, withdrawn, erased, expired), and cards whose text must not survive in Trello's history.
    for (const row of trelloCards.forGuild(guild)) {
      if (bugs.has(row.issue_id) && !row.replace_card) continue;
      await deleteCard(row);
      done.deleted++;
    }
    let board = null;
    if (onMove && twoWay() && trelloCards.forGuild(guild).some((r) => r.card_id)) {
      board = await loadBoard();
      done.moved = await readMoves(board, guild, onMove);
      bugs = readBugs();
    }
    const rows = new Map(trelloCards.forGuild(guild).map((r) => [r.issue_id, r]));
    await learnUsernames([...bugs.values()].filter((it) => (rows.has(it.id) ? rows.get(it.id).card_id : OPEN.includes(it.status))));
    // Old closed bugs are not dug up: a card is only started for a bug that is still open. Oldest first, so they read in order.
    const todo = [...bugs.values()].sort((a, b) => a.id - b.id).filter((it) => {
      const row = rows.get(it.id);
      if (!row) return OPEN.includes(it.status);
      return row.card_id && (row.name !== cardName(it) || row.info !== cardInfo(it) || row.status !== it.status);
    });
    if (!todo.length) return done;
    board ??= await loadBoard();
    for (const it of todo) {
      const row = rows.get(it.id);
      try {
        if (row) { await updateCard(board, it, row); done.updated++; } else { await createCard(board, it); done.created++; }
      } catch (e) {
        if (!row || e.status !== 404) throw e;
        trelloCards.save(it, '', {}); // someone deleted this card on Trello: respect that, don't bring it back
      }
    }
    return done;
  } finally { running = false; }
}

let lastError = '';
/** Check once a minute. A problem is logged once, not every minute, and never affects the Discord side. */
export function startTrello(client, onMove) {
  if (!trelloEnabled()) return;
  setTrelloLookup(async (id) => (await client.users.fetch(id, { force: true })).username);
  const run = async () => {
    try {
      const r = await syncTrello(onMove);
      if (r && (r.created || r.updated || r.deleted || r.moved)) console.log(`Trello: ${r.created} card(s) added, ${r.updated} updated, ${r.deleted} removed; ${r.moved} issue(s) changed from Trello.`);
      if (r && lastError) { console.log('Trello: working again.'); lastError = ''; }
    } catch (e) {
      if (e.message !== lastError) console.error(`Trello sync failed (trying again every minute): ${e.message}`);
      lastError = e.message;
    }
  };
  setTimeout(run, 10_000).unref?.();
  setInterval(run, 60_000).unref?.();
}
