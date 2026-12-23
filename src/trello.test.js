// Trello sync against a pretend Trello (no network, no account): npm test
process.env.EMBEDDINGS = 'off';
process.env.DB_PATH = ':memory:';
for (const k of Object.keys(process.env)) if (k.startsWith('TRELLO_') || k === 'GUILD_ID') delete process.env[k];
const assert = (await import('node:assert/strict')).default;
const { db, issues, prefs, reports, settings } = await import('./db.js');
const { eraseUser, fileReport, mergeIssues } = await import('./service.js');
const { mergeInfo, setTrelloGap, setTrelloLookup, setTrelloWait, syncTrello, trelloEnabled } = await import('./trello.js');
setTrelloGap(0);

const board = {
  lists: ['To Do - Client', 'Doing', 'Done', 'Discord Logged Bugs'].map((name) => ({ id: `L-${name}`, name })),
  labels: ['Servers', 'Backend', 'Client', 'Website'].map((name) => ({ id: `B-${name}`, name })),
  cards: ['BACKEND', 'CLIENT', 'SERVER', 'WEBSITE'].map((n, i) => ({ id: `S-${n}`, name: `━━ ${n} BUGS ━━`, desc: '', idList: 'L-Discord Logged Bugs', idLabels: [], pos: (i + 1) * 1000, closed: false })),
};
let calls = []; let failWith = 0; let n = 0;
const place = (pos, idList) => {
  const all = board.cards.filter((c) => c.idList === idList).map((c) => c.pos);
  return typeof pos === 'number' ? pos : pos === 'top' ? Math.min(1000, ...all) / 2 : Math.max(0, ...all) + 1000;
};
globalThis.fetch = async (url, { method, headers, body }) => {
  const u = new URL(url); const p = u.pathname.replace('/1', ''); const data = body && JSON.parse(body);
  calls.push({ method, p, data });
  assert.equal(u.origin, 'https://api.trello.com');
  assert.ok(!url.includes('SECRET') && headers.Authorization.includes('SECRET'), 'the token travels in a header, never in the address');
  const reply = (status, json) => ({ ok: status < 300, status, json: async () => structuredClone(json) });
  if (failWith) return reply(failWith);
  if (p === '/boards/XYZ') return reply(200, { id: 'full' });
  if (p === '/boards/full/lists') return reply(200, board.lists);
  if (p === '/boards/full/labels') return reply(200, board.labels);
  if (p === '/boards/full/cards/all') return reply(200, board.cards);
  if (method === 'POST') { const c = { id: `C${++n}`, closed: false, ...data, pos: place(data.pos, data.idList) }; board.cards.push(c); return reply(200, c); }
  const c = board.cards.find((x) => x.id === p.split('/')[2]);
  if (!c) return reply(404);
  if (method === 'DELETE') board.cards.splice(board.cards.indexOf(c), 1);
  if (method === 'PUT') Object.assign(c, data, data.pos === undefined ? {} : { pos: place(data.pos, data.idList ?? c.idList) });
  return reply(200, c);
};
const g = 'g1';
settings.set(g, 'ch', 'dev');
const file = (userId, text, kind = 'bug') => fileReport({ guildId: g, userId, text, kind }).issue;
const cardOf = (it) => board.cards.find((c) => c.name.startsWith(`#${it.id} `));
const inBugs = () => board.cards.filter((c) => c.idList === 'L-Discord Logged Bugs' && !c.closed).sort((a, b) => a.pos - b.pos).map((c) => c.name.split(' ').slice(0, 2).join(' '));

const mic = file('u-private', 'My microphone is silent in voice chat. My name is Zanzibar and nobody hears me');
assert.equal(trelloEnabled(), false);
assert.equal(await syncTrello(), null, 'off without settings');
assert.equal(calls.length, 0, 'and Trello is not contacted');
Object.assign(process.env, { TRELLO_KEY: 'k', TRELLO_TOKEN: 'SECRET', TRELLO_BOARD_ID: 'XYZ' });

const lag = file('u2', 'Huge lag and high ping rubberbanding everywhere');
const install = file('u3', 'The installer says unknown sources and the apk download stops', 'install');
const old = file('u4', 'Goal score on the scoreboard shows the wrong team'); issues.setStatus(old.id, 'fixed', 'dev');
assert.deepEqual(await syncTrello(), { created: 2, updated: 0, deleted: 0, moved: 0 });
assert.equal(cardOf(install), undefined, 'install issues are never sent');
assert.equal(cardOf(old), undefined, 'bugs closed before it was turned on are not added');
assert.deepEqual(inBugs(), ['━━ BACKEND', '━━ CLIENT', `#${mic.id} My`, '━━ SERVER', `#${lag.id} Huge`, '━━ WEBSITE'], 'cards sit in their section');
assert.deepEqual(cardOf(mic).idLabels, ['B-Client']); assert.deepEqual(cardOf(lag).idLabels, ['B-Servers']);
const sent = JSON.stringify(calls);
for (const secret of ['Zanzibar', 'u3', 'unknown sources']) assert.ok(!sent.includes(secret), `${secret} is not sent`);

calls = [];
await syncTrello();
assert.equal(calls.length, 0, 'nothing changed: Trello is not contacted');

// who logged it: the first reporter's username and ID (only the ID until the username is known)
assert.match(cardOf(mic).desc, /^Logged by: Discord ID u-private$/m);
prefs.setUsername('u-private', 'mic_player'); await syncTrello();
assert.match(cardOf(mic).desc, /^Logged by: `mic_player` \(Discord ID u-private\)$/m, 'cards that already exist get it too');
let asked = 0;
setTrelloLookup(async (id) => { asked++; if (id === 'u-lost') throw new Error('Unknown User'); return `name_${id}`; });
const found = file('u-new', 'Launch pad boost throws me out of the map'); const lost = file('u-lost', 'Emote wheel opens by itself while I hold the grip');
await syncTrello(); await syncTrello();
assert.match(cardOf(found).desc, /`name_u-new` \(Discord ID u-new\)/); assert.match(cardOf(lost).desc, /by: Discord ID u-lost/);
assert.equal(asked, 2, 'each person is looked up once, not every minute');
{ const real = Date.now; Date.now = () => real() + 301_000; setTrelloLookup(async (id) => `name_${id}`); await syncTrello(); Date.now = real; }
assert.match(cardOf(lost).desc, /`name_u-lost` \(Discord ID u-lost\)/, 'a failed lookup is tried again and filled in');
assert.match(cardOf(mic).desc, /`name_u-private` \(Discord ID u-private\)/, 'a changed username is updated on the card');
for (const it of [found, lost]) { issues.setStatus(it.id, 'wont_fix', 'dev'); } await syncTrello();

// what developers do on Trello is kept
Object.assign(cardOf(mic), { idList: 'L-To Do - Client', idLabels: ['B-Backend'], desc: `Dev notes above\n${cardOf(mic).desc}\nand below` });
reports.add(mic.id, 'u9', 'same here', 'Quest 3', null);
await syncTrello();
assert.equal(cardOf(mic).idList, 'L-To Do - Client', 'an update does not drag a moved card back');
assert.match(cardOf(mic).desc, /^Dev notes above\n[^]*Status: New[^]*Players affected: 2[^]*\nand below$/, 'their notes stay around the updated block');
assert.deepEqual(cardOf(mic).idLabels, ['B-Backend'], 'their label stays');
assert.equal(mergeInfo('rewritten by a developer', 'x'), null);

// status -> list
issues.setStatus(mic.id, 'in_progress', 'dev'); await syncTrello(); assert.equal(cardOf(mic).idList, 'L-Doing');
issues.setStatus(mic.id, 'fixed', 'dev', '1.2'); await syncTrello(); assert.equal(cardOf(mic).idList, 'L-Done'); assert.match(cardOf(mic).desc, /Fixed in: 1\.2/);
issues.setStatus(mic.id, 'wont_fix', 'dev'); await syncTrello(); assert.equal(cardOf(mic).closed, true, "Won't fix archives");
issues.setStatus(mic.id, 'new', null); await syncTrello();
assert.equal(cardOf(mic).closed, false); assert.deepEqual(inBugs().slice(0, 2), ['━━ BACKEND', `#${mic.id} My`], 'reopened: back in Bugs, in the section of its current label');

// a failure changes nothing and is made good later; a lost id is found again instead of making a second card
const disc = file('u5', 'The disc glitches through the arena goal');
failWith = 429; await assert.rejects(syncTrello(), /429/); failWith = 0;
await syncTrello(); assert.ok(cardOf(disc));
db.prepare('DELETE FROM trello_cards WHERE issue_id = ?').run(disc.id);
await syncTrello(); assert.equal(board.cards.filter((c) => c.name.startsWith(`#${disc.id} `)).length, 1, 'no duplicate');

// merged away -> card removed; deleted on Trello by a person -> not brought back
mergeIssues(disc.id, mic.id); await syncTrello(); assert.equal(cardOf(disc), undefined);
board.cards.splice(board.cards.indexOf(cardOf(lag)), 1);
issues.setStatus(lag.id, 'in_progress', 'dev'); await syncTrello(); issues.setStatus(lag.id, 'fixed', 'dev'); await syncTrello();
assert.equal(cardOf(lag), undefined);

// erase my data: the card that carried the title is replaced, so the old title is not left in its history
const gone = file('u-erase', 'Cosmetic decal skin vanishes from my locker'); issues.setStatus(gone.id, 'in_progress', 'dev'); await syncTrello();
const before = cardOf(gone).id;
await eraseUser({ channels: { fetch: async () => { throw new Error('none'); } } }, g, 'u-erase'); await syncTrello();
assert.notEqual(cardOf(gone).id, before); assert.ok(!board.cards.some((c) => c.id === before)); assert.match(cardOf(gone).name, /Details removed/);
assert.ok(!cardOf(gone).desc.includes('Logged by')); assert.equal(prefs.username('u-erase'), null, 'and nobody is named any more');

// ---------- Trello -> Discord ----------
{
  const moves = [];
  const onMove = async (it, status) => { moves.push(`#${it.id} ${status}`); issues.setStatus(it.id, status, null, null, true); };
  const both = () => syncTrello(onMove);
  const status = (it) => issues.get(it.id).status;
  const move = (it, list) => { cardOf(it).idList = `L-${list}`; };
  setTrelloWait(0);
  const it = file('u20', 'Jetpack thrusters keep firing after I let go of the trigger');
  await both(); await both();
  assert.deepEqual(moves, [], 'the bot does not react to its own changes');

  move(it, 'Doing'); await both(); assert.equal(status(it), 'in_progress'); assert.match(cardOf(it).desc, /Status: Being fixed/);
  move(it, 'To Do - Client'); await both(); assert.equal(status(it), 'in_progress', 'other lists change nothing');
  move(it, 'Done'); await both(); assert.equal(status(it), 'fixed');
  cardOf(it).dueComplete = true; await both(); assert.equal(status(it), 'fixed');
  move(it, 'Discord Logged Bugs'); await both(); assert.equal(status(it), 'new', 'back to the bugs list reopens'); assert.equal(cardOf(it).dueComplete, false, 'and unticks it');
  cardOf(it).dueComplete = true; await both(); assert.equal(status(it), 'fixed', 'ticking closes it'); assert.equal(cardOf(it).idList, 'L-Done', 'and the card goes to Done');
  assert.equal(moves.length, 4);
  issues.setStatus(it.id, 'new', null); await both();
  assert.equal(cardOf(it).idList, 'L-Discord Logged Bugs'); assert.equal(cardOf(it).dueComplete, false); await both(); assert.equal(moves.length, 4, 'reopened in Discord stays reopened');

  // archiving, or a move put back in time, changes nothing
  cardOf(it).closed = true; await both(); assert.equal(status(it), 'new'); cardOf(it).closed = false;
  setTrelloWait(60_000);
  move(it, 'Done'); await both(); assert.equal(status(it), 'new', 'not straight away');
  move(it, 'Discord Logged Bugs'); await both(); setTrelloWait(0); await both(); assert.equal(status(it), 'new', 'put back in time: nothing happened');

  // both sides changed: Discord wins
  move(it, 'Done'); issues.setStatus(it.id, 'in_progress', 'dev'); await both();
  assert.equal(status(it), 'in_progress'); assert.equal(cardOf(it).idList, 'L-Doing');

  // cards from the one-way version start from where they are now, so an update never sends a burst of messages
  move(it, 'Done'); db.prepare('UPDATE trello_cards SET list_id = NULL WHERE issue_id = ?').run(it.id); await both();
  assert.equal(status(it), 'in_progress'); move(it, 'Doing'); await both();

  process.env.TRELLO_TWO_WAY = 'off'; move(it, 'Done'); await both(); assert.equal(status(it), 'in_progress', 'can be switched off'); delete process.env.TRELLO_TWO_WAY;
  await both(); assert.equal(status(it), 'fixed');
}

// a renamed list is reported by name
board.lists.find((l) => l.name === 'Discord Logged Bugs').name = 'Problems';
file('u6', 'Haptic feedback on the left controller buzzes forever');
await assert.rejects(syncTrello(), /no list called "Discord Logged Bugs"/);
// the privacy screen says so while it is on, and still fits Discord's limit
const { privacyPayload } = await import('./legal.js');
const text = () => privacyPayload('123456789012345678', 90).embeds[0].data.description;
assert.match(text(), /Trello/); assert.ok(!text().includes('or sharing')); assert.ok(text().length <= 4096);
delete process.env.TRELLO_TOKEN; assert.ok(!text().includes('Trello') && text().includes('no selling or sharing'));

// updating from a version that had "Seen": those bugs are New, and their cards stay where people put them
{
  const { mkdtempSync } = await import('node:fs'); const { join } = await import('node:path'); const { tmpdir } = await import('node:os');
  process.env.DB_PATH = join(mkdtempSync(join(tmpdir(), 'evr-seen-')), 'issues.db');
  const before = await import('./db.js?before');
  const id = before.issues.create('g', 'Old seen bug', 'Other'); before.issues.setStatus(id, 'seen', 'dev');
  before.trelloCards.save(before.issues.get(id), 'card1', { name: 'n', info: 'i', status: 'seen' });
  const after = await import('./db.js?after');
  assert.deepEqual(after.wasSeen, [id]); assert.equal(after.issues.get(id).status, 'new'); assert.equal(after.trelloCards.get(id).status, 'new');
  before.db.close(); after.db.close();
}

console.log('Trello tests passed.');
