// The program's Trello sync against a pretend Trello (no network, no account)
process.env.EMBEDDINGS = 'off';
const at = await Promise.all([import('node:fs'), import('node:os'), import('node:path')]);
process.env.DB_PATH = at[2].join(at[0].mkdtempSync(at[2].join(at[1].tmpdir(), 'evr-trello-')), 'issues.db'); // shared with the program
process.env.EVIDENCE_DIR = at[2].join(at[2].dirname(process.env.DB_PATH), 'evidence');
for (const k of Object.keys(process.env)) if (k.startsWith('TRELLO_') || k === 'GUILD_ID') delete process.env[k];
const assert = (await import('node:assert/strict')).default;
const { db, issues, prefs, replies, reports, settings, events, evidence, trelloCards } = await import('./db.js');
const { eraseUser, fileReport, mergeIssues } = await import('./service.js');
const { mergeInfo, setTrelloGap, setTrelloLookup, setTrelloWait, syncTrello, trelloEnabled, replyIn, checkTrello, trelloTrouble } = await import('./trello.js');
setTrelloGap(0);

const board = {
  lists: ['To Do - Client', 'Doing', 'Done', 'Discord Logged Bugs'].map((name) => ({ id: `L-${name}`, name })),
  labels: ['Servers', 'Backend', 'Client', 'Website'].map((name) => ({ id: `B-${name}`, name })),
  cards: ['BACKEND', 'CLIENT', 'SERVER', 'WEBSITE'].map((n, i) => ({ id: `S-${n}`, name: `━━ ${n} BUGS ━━`, desc: '', idList: 'L-Discord Logged Bugs', idLabels: [], pos: (i + 1) * 1000, closed: false })),
};
let calls = []; let failWith = 0; let failComments = false; let n = 0; let activity = null; let refuse = null; let refuseImage = null; let images = 0;
const comments = []; let clock = Date.parse('2026-01-01');
const comment = (cardId, text) => comments.push({ date: new Date(clock += 1000).toISOString(), data: { text, card: { id: cardId } } });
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
  if (refuse && data?.name?.includes(refuse)) return reply(400);
  if (p === '/boards/XYZ') return reply(200, { id: 'full', ...(activity ? { dateLastActivity: activity } : {}) });
  if (p === '/boards/full/lists') return reply(200, board.lists);
  if (p === '/boards/full/labels') return reply(200, board.labels);
  if (p === '/boards/full/cards/all') return reply(200, board.cards.map((c) => (u.searchParams.get('fields').includes('desc') ? c : { ...c, desc: undefined })));
  if (p === '/boards/full/actions') {
    if (failComments) return reply(500);
    const since = Date.parse(u.searchParams.get('since') ?? 0);
    return reply(200, comments.filter((a) => Date.parse(a.date) >= since).reverse().slice(0, +u.searchParams.get('limit')));
  }
  if (method === 'POST' && p.endsWith('/actions/comments')) { assert.ok(u.search.length < 6000); comment(p.split('/')[2], u.searchParams.get('text')); return reply(200, {}); }
  if (p.includes('/attachments')) {
    const c = board.cards.find((x) => x.id === p.split('/')[2]); if (!c) return reply(404); c.images ??= [];
    if (method === 'DELETE') { const k = c.images.findIndex((x) => x.id === p.split('/')[4]); if (k < 0) return reply(404); c.images.splice(k, 1); return reply(200, {}); }
    if (refuseImage) return reply(refuseImage);
    c.images.push({ id: `A${++images}`, ...data }); return reply(200, { id: `A${images}` });
  }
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
assert.deepEqual(await syncTrello(), { created: 2, updated: 0, deleted: 0, moved: 0, renamed: 0, replied: 0, answers: 0 });
assert.equal(cardOf(install), undefined, 'install issues are never sent');
assert.equal(cardOf(old), undefined, 'bugs closed before it was turned on are not added');
assert.deepEqual(inBugs(), ['━━ BACKEND', '━━ CLIENT', `#${mic.id} My`, '━━ SERVER', `#${lag.id} Huge`, '━━ WEBSITE'], 'cards sit in their section');
assert.deepEqual(cardOf(mic).idLabels, ['B-Client']); assert.deepEqual(cardOf(lag).idLabels, ['B-Servers']);
const sent = JSON.stringify(calls);
for (const secret of ['u3', 'unknown sources']) assert.ok(!sent.includes(secret), `${secret} is not sent`);

calls = [];
await syncTrello();
assert.equal(calls.length, 0, 'nothing changed: Trello is not contacted');

// who logged it: the first reporter's username and ID (only the ID until the username is known)
assert.match(cardOf(mic).desc, /^- \*\*Logged by:\*\* Discord ID u-private$/m);
prefs.setUsername('u-private', 'mic_player'); await syncTrello();
assert.match(cardOf(mic).desc, /^- \*\*Logged by:\*\* `mic_player` \(Discord ID u-private\)$/m, 'cards that already exist get it too');
let asked = 0;
setTrelloLookup(async (id) => { asked++; if (id === 'u-lost') throw new Error('Unknown User'); return `name_${id}`; });
const found = file('u-new', 'Launch pad boost throws me out of the map'); const lost = file('u-lost', 'Emote wheel opens by itself while I hold the grip');
await syncTrello(); await syncTrello();
assert.match(cardOf(found).desc, /`name_u-new` \(Discord ID u-new\)/); assert.match(cardOf(lost).desc, /by:\*\* Discord ID u-lost/);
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
assert.match(cardOf(mic).desc, /^Dev notes above\n[^]*Category:\*\* [^]*Players affected:\*\* 2[^]*\nand below$/, 'their notes stay around the updated block');
assert.deepEqual(cardOf(mic).idLabels, ['B-Backend'], 'their label stays');
assert.equal(mergeInfo('rewritten by a developer', 'x'), null);

// status -> list
issues.setStatus(mic.id, 'in_progress', 'dev'); await syncTrello(); assert.equal(cardOf(mic).idList, 'L-Doing');
issues.setStatus(mic.id, 'fixed', 'dev', '1.2'); await syncTrello(); assert.equal(cardOf(mic).idList, 'L-Done'); assert.match(cardOf(mic).desc, /Fixed in:\*\* 1\.2/);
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
  const both = () => syncTrello({ onMove });
  const status = (it) => issues.get(it.id).status;
  const move = (it, list) => { cardOf(it).idList = `L-${list}`; };
  setTrelloWait(0);
  const it = file('u20', 'Jetpack thrusters keep firing after I let go of the trigger');
  await both(); await both();
  assert.deepEqual(moves, [], 'the bot does not react to its own changes');

  move(it, 'Doing'); await both(); assert.equal(status(it), 'in_progress'); assert.doesNotMatch(cardOf(it).desc, /Status:|Priority:/);
  move(it, 'To Do - Client'); await both(); assert.equal(status(it), 'in_progress', 'other lists change nothing');
  move(it, 'Done'); await both(); assert.equal(status(it), 'fixed');
  cardOf(it).dueComplete = true; await both(); assert.equal(status(it), 'fixed');
  move(it, 'Discord Logged Bugs'); await both(); assert.equal(status(it), 'new', 'back to the bugs list reopens'); assert.equal(cardOf(it).dueComplete, false, 'and unticks it');
  cardOf(it).dueComplete = true; await both(); assert.equal(status(it), 'fixed', 'ticking closes it'); assert.equal(cardOf(it).idList, 'L-Done', 'and the card goes to Done');
  assert.equal(moves.length, 4);
  issues.setStatus(it.id, 'new', null); await both();
  assert.equal(cardOf(it).idList, 'L-Discord Logged Bugs'); assert.equal(cardOf(it).dueComplete, false); await both(); assert.equal(moves.length, 4, 'reopened in Discord stays reopened');

  // archiving the card of an open bug marks it Fixed; the card stays in the archive until the bug is reopened
  setTrelloWait(60_000);
  cardOf(it).closed = true; await both(); assert.equal(status(it), 'new', 'not straight away');
  cardOf(it).closed = false; await both(); setTrelloWait(0); await both(); assert.equal(status(it), 'new', 'taken back out in time: nothing happened');
  cardOf(it).closed = true; await both();
  assert.equal(status(it), 'fixed', 'archiving closes it'); assert.equal(moves.at(-1), `#${it.id} fixed`); assert.equal(moves.length, 5);
  assert.ok(cardOf(it).closed && cardOf(it).idList === 'L-Discord Logged Bugs', 'the card stays in the archive: it is not taken out and put in Done');
  await both(); await both(); assert.ok(cardOf(it).closed && status(it) === 'fixed' && moves.length === 5, 'and nothing more happens to it');
  issues.setStatus(it.id, 'new', null); await both(); await both();
  assert.ok(!cardOf(it).closed && cardOf(it).idList === 'L-Discord Logged Bugs', 'reopened in Discord: it comes back out of the archive into the bugs list');
  assert.ok(status(it) === 'new' && moves.length === 5, 'and coming back does not close it again');
  // brought back by hand: the list it lands in counts, like a move
  cardOf(it).closed = true; await both(); assert.equal(status(it), 'fixed'); assert.equal(moves.length, 6);
  cardOf(it).closed = false; await both(); assert.equal(status(it), 'new', 'sent back to the bugs list by a person: reopened'); assert.equal(moves.length, 7);
  // archived from Doing: reopening it in Discord takes it to the bugs list
  move(it, 'Doing'); await both(); assert.equal(status(it), 'in_progress');
  cardOf(it).closed = true; await both(); assert.equal(status(it), 'fixed'); assert.ok(cardOf(it).closed && cardOf(it).idList === 'L-Doing');
  issues.setStatus(it.id, 'new', null); await both(); assert.ok(!cardOf(it).closed && cardOf(it).idList === 'L-Discord Logged Bugs'); await both();
  assert.equal(moves.length, 9);
  // a Done card that is put away stays Fixed and stays away; the bot's own archiving (Won't fix) is not a person's
  move(it, 'Done'); await both(); assert.equal(status(it), 'fixed'); cardOf(it).closed = true; await both(); await both();
  assert.ok(status(it) === 'fixed' && cardOf(it).closed && moves.length === 10);
  cardOf(it).closed = false; await both(); assert.ok(status(it) === 'fixed' && moves.length === 10, 'sent back to Done: still Fixed');
  issues.setStatus(it.id, 'wont_fix', 'dev'); await both(); await both(); assert.ok(cardOf(it).closed && status(it) === 'wont_fix' && moves.length === 10);
  issues.setStatus(it.id, 'new', null); await both(); await both(); assert.ok(!cardOf(it).closed && status(it) === 'new' && moves.length === 10);
  // a card that was archived before the bot ever looked (an update, or a card it lost track of) closes nothing
  cardOf(it).closed = true; db.prepare('UPDATE trello_cards SET archived = NULL WHERE issue_id = ?').run(it.id); await both(); await both();
  assert.ok(status(it) === 'new' && moves.length === 10, 'archived before the update: left as it is');
  cardOf(it).closed = false; await both(); cardOf(it).closed = true; await both(); assert.equal(status(it), 'fixed', 'archived again after it: counts');
  issues.setStatus(it.id, 'new', null); await both(); await both(); assert.equal(moves.length, 11);

  // a move put back in time changes nothing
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

// ---------- the full report on the card ----------
{
  const it = fileReport({ guildId: g, userId: 'u30', text: 'Tablet map is blank\nref g1-1-1\nsecond line', platform: 'Quest 3', version: '0.13', area: 'Website' }).issue;
  await syncTrello();
  const d = () => cardOf(it).desc;
  assert.match(d(), /First report\*\* · Quest 3 · version \/ last update: 0\.13\n> Tablet map is blank\n> ref g1-1-1\n> second line/);
  assert.deepEqual(cardOf(it).idLabels, ['B-Website'], 'the label is what the player picked');
  const second = reports.add(it.id, 'u31', 'mine is blank since Tuesday', null, null);
  evidence.add({ issue_id: it.id, report_id: second, user_id: 'u31', kind: 'link', name: 'x', url: 'https://private.example/x' });
  await syncTrello();
  assert.match(d(), /Report 2\*\* · 1 attachment[^\n]*\n> mine is blank since Tuesday/);
  assert.ok(!d().includes('private.example') && !d().includes('u31'), 'no links, and only the first reporter is named');

  assert.match(d(), /^\*\*From the Discord issue tracker\*\*\n💬 [^\n]*`!reply`/, 'every card says how to message the players');
  process.env.TRELLO_TWO_WAY = 'off'; await syncTrello(); assert.ok(!d().includes('!reply'), '…but not when that is switched off'); delete process.env.TRELLO_TWO_WAY; await syncTrello(); assert.ok(d().includes('!reply'));

  // very long: shown in part, never refused by Trello
  cardOf(it).desc = `${'n'.repeat(9000)}\n${d()}`;
  for (let k = 0; k < 12; k++) reports.add(it.id, `v${k}`, `${k} ${'long '.repeat(190)}`, null, null);
  await syncTrello(); assert.ok(d().length <= 16_000); assert.match(d(), /First report/); assert.match(d(), /…and \d+ more in Discord/);
  await syncTrello(); calls = []; await syncTrello(); assert.equal(calls.length, 0, 'and it is not sent again every minute');
  for (const r of reports.forIssue(it.id)) if (r.user_id.startsWith('v')) reports.delete(r.id);

  // the second reporter erases their data: a fresh card without their words, keeping what developers did to it
  await syncTrello();
  const { info } = db.prepare('SELECT info FROM trello_cards WHERE issue_id = ?').get(it.id);
  Object.assign(cardOf(it), { idList: 'L-To Do - Client', idLabels: ['B-Servers'], desc: `Our notes\n${info}\nmore notes` });
  const old = cardOf(it).id;
  await eraseUser({ channels: { fetch: async () => { throw new Error('none'); } } }, g, 'u31'); await syncTrello();
  assert.notEqual(cardOf(it).id, old); assert.ok(!board.cards.some((c) => c.id === old)); assert.ok(!d().includes('Tuesday'));
  assert.match(d(), /^Our notes\n[^]*\nmore notes$/); assert.deepEqual(cardOf(it).idLabels, ['B-Servers']); assert.equal(cardOf(it).idList, 'L-To Do - Client');

  // words that moved to another issue are still in the first card's history: erasing replaces that card as well
  const moved = reports.add(it.id, 'u32', 'my words were here', null, null); await syncTrello();
  const other = file('u33', 'Podium music plays twice after winning'); reports.move(moved, other.id); await syncTrello();
  const [c1, c2] = [cardOf(it).id, cardOf(other).id];
  await eraseUser({ channels: { fetch: async () => { throw new Error('none'); } } }, g, 'u32'); await syncTrello();
  assert.notEqual(cardOf(it).id, c1); assert.notEqual(cardOf(other).id, c2);

  // a fixed issue keeps its card when that has to be replaced, and shows who confirmed the fix
  issues.setStatus(it.id, 'fixed', 'dev'); events.add(it.id, 'status', 'dev', 'x'); events.add(it.id, 'confirmed', 'u30', null); await syncTrello();
  assert.match(d(), /confirmed the fix:\*\* 1/); trelloCards.replace(it.id); await syncTrello(); assert.equal(cardOf(it).idList, 'L-Done');
}

// ---------- renaming and replying from Trello ----------
{
  const renamed = []; const replies = []; let failReply = false;
  const all = () => syncTrello({
    onMove: async () => {}, onRename: async (it, title) => { renamed.push(title); issues.setTitle(it.id, title); },
    onReply: async (it, text) => { if (failReply) throw new Error('no'); replies.push(`#${it.id} ${text}`); return '✅ Sent to 1 player.'; },
  });
  const it = file('u40', 'Hello so I run an old quest and the lobby clock is wrong');
  await all(); const card = cardOf(it);
  card.name = 'Lobby clock shows the wrong time'; await all();
  assert.equal(issues.get(it.id).title, 'Lobby clock shows the wrong time'); assert.equal(card.name, `#${it.id} Lobby clock shows the wrong time`, 'the number is put back');
  await all(); assert.equal(renamed.length, 1);
  card.name = `#${it.id} `; await all(); assert.equal(renamed.length, 1, 'an empty name changes nothing'); card.name = `#${it.id} Lobby clock shows the wrong time`;
  card.name = `#${it.id} from Trello`; issues.setTitle(it.id, 'from Discord'); await all(); assert.equal(card.name, `#${it.id} from Discord`, 'both changed: Discord wins'); assert.equal(renamed.length, 1);

  assert.equal(replyIn('!reply hi'), 'hi'); assert.equal(replyIn('!Reply: a\nb'), 'a\nb'); assert.equal(replyIn('please !reply'), null); assert.equal(replyIn('!replying'), null); assert.equal(replyIn('!reply'), '');
  assert.equal(replyIn('!reply see [https://a.b/c](https://a.b/c "smartCard") and [notes](https://d.e) \\_ok\\_'), 'see https://a.b/c and notes (https://d.e) _ok_');
  const last = () => comments.at(-1).data.text;
  comment(card.id, 'just a note'); comment('unknown', '!reply nobody'); await all(); assert.deepEqual(replies, []);
  comment(card.id, '!reply Fixed in the next update'); await all(); await all();
  assert.deepEqual(replies, [`#${it.id} Fixed in the next update`], 'sent once'); assert.match(last(), /Sent to 1 player/);
  comment(card.id, '!reply'); await all(); assert.match(last(), /write your message/);
  comment(card.id, `!reply ${'x'.repeat(901)}`); await all(); assert.match(last(), /limit is 900/); assert.equal(replies.length, 1);
  failReply = true; const error = console.error; console.error = () => {}; comment(card.id, '!reply oops'); await all(); console.error = error; failReply = false;
  await all(); assert.match(last(), /Something went wrong/); assert.equal(replies.length, 1, 'a failed one is not repeated by itself');
  db.prepare('UPDATE settings SET trello_since = NULL').run(); comment(card.id, '!reply from before the update'); await all(); await all(); assert.equal(replies.length, 1, 'old comments are not sent');
  const late = file('u41', 'Scoreboard font is unreadable from the bench'); failComments = true; await assert.rejects(all(), /500/); failComments = false;
  assert.ok(cardOf(late), 'cards are still updated when comments cannot be read');
}

// ---------- players' answers become comments ----------
{
  const it = file('u60', 'Disc launcher stand is missing its handle'); await syncTrello();
  const on = () => comments.filter((c) => c.data.card.id === cardOf(it)?.id).map((c) => c.data.text);
  replies.add(it.id, 'u60', 'reply', 'Yes @board\nstill there'); assert.equal((await syncTrello()).answers, 1); await syncTrello();
  assert.equal(on().length, 1, 'once'); assert.match(on()[0], /^💬 \*\*`name_u60` replied:\*\*\n\n> Yes @\u200bboard\n> still there\n\nTo answer, .*!reply/); assert.equal(replyIn(on()[0]), null, 'and is never taken for a reply to players');
  reports.add(it.id, 'u61', 'me too', null, null); replies.add(it.id, 'u61', 'solved', ''); await syncTrello();
  assert.match(on()[1], /A player says it is solved for them\.\*\* It stays open for the other player\./); assert.ok(!on()[1].includes('u61'));
  replies.add(it.id, 'u60', 'closed', 'New update'); issues.setStatus(it.id, 'fixed', null); await syncTrello();
  assert.match(on()[2], /closed this bug[^]*> New update/); assert.equal(cardOf(it).idList, 'L-Done');
  const old = cardOf(it).id; await eraseUser({ channels: { fetch: async () => { throw new Error('none'); } } }, g, 'u61'); await syncTrello();
  assert.notEqual(cardOf(it).id, old, 'erasing removes the comment with the card');
  replies.add(it.id, 'u60', 'reply', 'lost'); const id = cardOf(it).id; failWith = 404; const error = console.error; console.error = () => {}; await syncTrello(); console.error = error; failWith = 0;
  assert.equal(replies.forTrello(g).length, 0, 'one that Trello refuses does not hold up the rest'); assert.equal(cardOf(it).id, id);
}

// ---------- as little traffic as possible ----------
{
  const handlers = { onMove: async () => {}, onRename: async () => {}, onReply: async () => 'ok' };
  setTrelloWait(0); await syncTrello(handlers); await syncTrello(handlers);
  activity = '2026-02-01T00:00:00.000Z'; await syncTrello(handlers); calls = []; await syncTrello(handlers); await syncTrello(handlers);
  assert.deepEqual(calls.map((c) => c.p), ['/boards/XYZ', '/boards/XYZ'], 'a quiet board costs one small question per check');
  activity = '2026-02-01T00:01:00.000Z'; calls = []; await syncTrello(handlers); assert.ok(calls.length >= 5, 'any activity: it is read');
  failComments = true; activity = '2026-02-01T00:02:00.000Z'; await assert.rejects(syncTrello(handlers)); failComments = false; calls = []; await syncTrello(handlers); assert.ok(calls.length >= 5, 'a failed check is not taken for done');
  const before = file('u70', 'Tablet screen shows Refusemenow upside down'); const after = file('u71', 'Hoverboard race timer keeps counting after the finish');
  const error = console.error; let said = 0; console.error = () => { said++; }; refuse = 'Refusemenow'; await syncTrello(handlers); await syncTrello(handlers); console.error = error;
  assert.ok(cardOf(after), 'one refused card does not hold up the others'); assert.equal(said, 1, 'and is mentioned once'); refuse = null; issues.setTitle(before.id, 'Tablet upside down'); await syncTrello(handlers); assert.ok(cardOf(before));
  replies.add(after.id, 'u71', 'reply', 'On Quest 3'); await syncTrello(); const had = comments.length; trelloCards.replace(after.id); await syncTrello(); await syncTrello();
  assert.equal(comments.length, had + 1, "players' answers move to a replaced card"); assert.equal(comments.at(-1).data.card.id, cardOf(after).id);
  activity = null;
}
{ // erased and back again: the username is looked up again
  let looked = 0; setTrelloLookup(async () => { looked++; return 'back_again'; });
  file('u80', 'Trophy cabinet door never closes'); await syncTrello(); await syncTrello(); assert.equal(looked, 1);
  await eraseUser({ channels: { fetch: async () => { throw new Error('none'); } } }, g, 'u80');
  const it = file('u80', 'Podium lights are flashing green'); await syncTrello(); assert.equal(looked, 2); assert.match(cardOf(it).desc, /`back_again`/);
}

// ---------- the warning in the Developer menu ----------
{
  const error = console.error; const log = console.log; let lines = 0; console.error = () => { lines++; }; console.log = () => {};
  const real = Date.now; let ahead = 0; Date.now = () => real() + ahead;
  file('u50', 'Vending machine makes no sound when used'); failWith = 401;
  await checkTrello({}); assert.equal(trelloTrouble(), null, 'a hiccup is not reported'); ahead = 301_000; await checkTrello({});
  assert.match(trelloTrouble().error, /key or token was refused/); assert.ok(!trelloTrouble().error.includes('SECRET')); assert.equal(lines, 1, 'logged once');
  failWith = 0; await checkTrello({}); assert.equal(trelloTrouble(), null, 'gone once it works again');
  Date.now = real; console.error = error; console.log = log;
}

// ---------- images players attach ----------
{
  const { mkdirSync, writeFileSync } = at[0]; const { join } = at[2];
  const image = (it, report, user, name, mark = '') => {
    mkdirSync(join(process.env.EVIDENCE_DIR, String(report)), { recursive: true }); writeFileSync(join(process.env.EVIDENCE_DIR, String(report), name), `bytes of ${name}`);
    db.prepare("INSERT INTO evidence (issue_id, report_id, user_id, kind, name, url, path, created_at, trello) VALUES (?, ?, ?, 'image', ?, '', ?, 1, ?)").run(it.id, report, user, name, `${report}/${name}`, mark);
  };
  const on = (it) => (cardOf(it).images ?? []).map((x) => x.name).join(); const uploads = () => calls.filter((c) => c.method === 'POST' && c.p.endsWith('/attachments')).length;
  const a = file('u70', 'The grappling hook points the wrong way in my left hand'); const [ra] = reports.forIssue(a.id);
  await syncTrello(); image(a, ra.id, 'u70', 'hook.png'); image(a, ra.id, 'u70', 'before.png', null);
  evidence.add({ issue_id: a.id, report_id: ra.id, user_id: 'u70', kind: 'log', name: 'game.log', url: '' });
  calls = []; await syncTrello();
  assert.equal(on(a), 'hook.png', 'the image is on the card; a log file and an image from before this existed are not');
  assert.deepEqual(cardOf(a).images[0].file, { name: 'hook.png', type: 'image/png', data: 'bytes of hook.png' }, 'whole, and as the right kind of file');
  assert.match(cardOf(a).desc, /1 image \(under Attachments\) · 2 other attachments \(open it in Discord\)/);
  calls = []; await syncTrello(); assert.equal(uploads(), 0, 'once');

  // two reports; one of them turns out to be a different bug: its image goes along
  const second = reports.add(a.id, 'u71', 'Mine points down as well', null, null); image(a, second, 'u71', 'down.jpg'); await syncTrello(); assert.equal(on(a), 'hook.png,down.jpg');
  const b = file('u72', 'Boosters stay lit after the round is over'); await syncTrello();
  db.prepare('UPDATE reports SET issue_id = ? WHERE id = ?').run(b.id, second); db.prepare('UPDATE evidence SET issue_id = ? WHERE report_id = ?').run(b.id, second); await syncTrello();
  assert.equal(on(a), 'hook.png', 'taken off the old card'); assert.equal(on(b), 'down.jpg', 'and put on the new one'); assert.equal(cardOf(b).images[0].file.type, 'image/jpeg');

  // withdrawn: the card is replaced, without that image but with the others
  const third = reports.add(b.id, 'u73', 'Same with the boosters here', null, null); image(b, third, 'u73', 'boost.webp'); await syncTrello(); assert.equal(on(b), 'down.jpg,boost.webp');
  const was = cardOf(b).id; db.prepare('DELETE FROM evidence WHERE report_id = ?').run(second); reports.delete(second); db.prepare('UPDATE trello_cards SET replace_card = 1 WHERE issue_id = ?').run(b.id); await syncTrello();
  assert.notEqual(cardOf(b).id, was); assert.equal(on(b), 'boost.webp');
  // whoever's image is on a card counts as being on it, so erasing their data replaces the card
  await eraseUser(null, g, 'u73'); await syncTrello(); assert.equal(on(b), '', 'erased: gone from Trello'); assert.ok(!board.cards.some((c) => (c.images ?? []).some((x) => x.name === 'boost.webp')));

  // refused by Trello: said once, not tried again, and nothing else is held up
  refuseImage = 413; const error = console.error; let said = 0; console.error = (m) => { if (/could not put an image/.test(m)) said++; };
  image(a, ra.id, 'u70', 'huge.bmp'); await syncTrello(); calls = []; await syncTrello(); await syncTrello(); console.error = error; refuseImage = null;
  assert.equal(uploads(), 0); assert.equal(said, 1); assert.match(cardOf(a).desc, /1 image \(under Attachments\) · 3 other attachments/);
  refuseImage = 500; image(a, ra.id, 'u70', 'later.gif'); await assert.rejects(syncTrello(), /500/); refuseImage = null; await syncTrello(); assert.equal(on(a), 'hook.png,later.gif', 'a passing problem is made good later');
  process.env.TRELLO_IMAGES = 'off'; image(a, ra.id, 'u70', 'off.png'); await syncTrello(); assert.equal(on(a), 'hook.png,later.gif', 'switched off'); delete process.env.TRELLO_IMAGES;
  db.prepare("UPDATE evidence SET trello = NULL WHERE name = 'off.png'").run();
}

// a renamed list is reported by name
board.lists.find((l) => l.name === 'Discord Logged Bugs').name = 'Problems';
file('u6', 'Haptic feedback on the left controller buzzes forever');
await assert.rejects(syncTrello(), /no list called "Discord Logged Bugs"/);
// the privacy screen says so while it is on, and still fits Discord's limit
const { privacyPayload } = await import('./legal.js');
const text = () => privacyPayload('123456789012345678', 90).embeds[0].data.description;
assert.match(text(), /Trello/); assert.ok(!text().includes('or sharing')); assert.ok(text().length <= 4096); assert.match(text(), /Images you attach/);
process.env.TRELLO_IMAGES = 'off'; assert.match(text(), /Not attachments or links/); assert.ok(text().length <= 4096); delete process.env.TRELLO_IMAGES;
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
process.exit(0); // the program is still running
