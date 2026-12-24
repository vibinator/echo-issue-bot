// End-to-end test: drives the real program through a simulated Discord (see bot.js and sim.js) – journeys for each kind of
// user, then a crawler that presses every button and menu option it can reach. Run with: npm run e2e
process.env.EMBEDDINGS = 'off'; // the e2e run never downloads or runs the meaning model
const { mkdtempSync, existsSync } = await import('node:fs');
const { tmpdir } = await import('node:os');
const { join } = await import('node:path');
process.env.DB_PATH = join(mkdtempSync(join(tmpdir(), 'evr-e2e-db-')), 'issues.db'); // shared with the program
process.env.EVIDENCE_DIR = mkdtempSync(join(tmpdir(), 'evr-e2e-'));
process.env.EVIDENCE_MAX_MB = '1';
process.env.BACKUP_DIR = mkdtempSync(join(tmpdir(), 'evr-e2e-backups-'));
process.env.ROLE_PING_GAP_MIN = '0'; // the once-per-10-minutes ping limit would hide the pings these tests look for
process.env.DM_GAP_MS = '0';
delete process.env.REPORTER_ROLE_ID; delete process.env.ARTICLE_ROLE_ID;

const ocr = await import('./ocr.js');
ocr.setRecognizer(async () => ''); // tests never run the real OCR engine; a block below plugs in a fake reader
const ui = await import('./index.js');
const S = await import('./sim.js');
const db = await import('./db.js');
const KB = JSON.parse((await import('node:fs')).readFileSync(new URL('../src/data.json', import.meta.url))).kb;
const { sim, FakeChannel, interaction, outcome, person, plain, textOf, embedChars, buttonsOf } = S;
const { client, handleInteraction } = ui;
const { renderIssue } = await import('./render.js');
S.installClient(client);

if (process.env.COMPARE) { const t = 1800000000000; Date.now = () => t; }
// ---------------------------------------------------------------- bookkeeping
const failures = [];
const check = (cond, message) => { if (!cond) failures.push(message); return !!cond; };
const logged = [];
const realError = console.error;
console.error = (...a) => { logged.push(a.map(String).join(' ')); };
let interactions = 0; let worstAck = 0;

globalThis.fetch = async (url) => {
  const body = Buffer.from(`file:${String(url).split('/').pop()}`);
  return { ok: true, status: 200, headers: { get: () => String(body.length) }, arrayBuffer: async () => body };
};

const ROLE = { dev: 'R_DEV', users: 'R_USERS', editor: 'R_EDITOR' };
const admin = person('admin', { manageGuild: true });
const dev = person('dev', { roles: [ROLE.dev] });
const editor = person('editor', { roles: [ROLE.editor] });
const alice = person('alice', { roles: [ROLE.users] });
const bob = person('bob', { roles: [ROLE.users] });
const carol = person('carol', { roles: [ROLE.users] });
const outsider = person('outsider');

const panelCh = new FakeChannel('panel', 'panel'); sim.registry.set('panel', panelCh);
const issuesCh = new FakeChannel('issues', 'issues'); sim.registry.set('issues', issuesCh);
const digestCh = new FakeChannel('digest', 'digest'); sim.registry.set('digest', digestCh);

let screenSeq = 0;
/** Runs one interaction through the real handler and checks the rules every interaction must obey. */
async function run(i, label = i.customId ?? i.commandName) {
  const before = logged.length;
  interactions++; if (process.env.COMPARE) { const t = Date.now() + 1; Date.now = () => t; } // the same clock in both versions
  await handleInteraction(i);
  await ui.threadWorkDone(); // the developer threads are updated after the answer
  const out = outcome(i);
  if (process.env.TRANSCRIPT) (await import('node:fs')).appendFileSync(process.env.TRANSCRIPT, JSON.stringify([label, i.user.id, i.responses]) + '\n');
  const failed = logged.slice(before).filter((l) => /^Interaction .* failed/.test(l));
  check(out.responded, `[${label}] the bot never answered (Discord would show "This interaction failed")`);
  check(!i.lateAck, `[${label}] answered after ${i.ackAfterMs} ms – too late for Discord's 3 s limit`);
  check(failed.length === 0, `[${label}] the handler failed: ${failed[0] ?? ''}`);
  if (i.ackAfterMs !== null) worstAck = Math.max(worstAck, i.ackAfterMs);
  for (const r of i.responses) {
    if (!r.payload) continue;
    check(embedChars(r.payload.embeds) <= 6000, `[${label}] embeds total ${embedChars(r.payload.embeds)} characters (Discord's limit is 6000)`);
    const ids = buttonsOf(r.payload).map((c) => c.custom_id).filter(Boolean);
    check(new Set(ids).size === ids.length, `[${label}] duplicate custom ids on one message: ${ids.filter((x, n) => ids.indexOf(x) !== n)}`);
  }
  return out;
}

/** Runs an interaction and says how many calls to Discord it made before the person saw the result (their own answers don't count, nor do messages to players: nobody waits for those). */
async function callsBeforeResult(i) {
  const calls = () => sim.apiCalls - sim.dms.length;
  const start = calls(); const send = i.editReply; let before = null;
  i.editReply = (p) => { before ??= calls() - start; return send(p); };
  await run(i);
  return { before, after: calls() - start - before };
}

/** The message a person is looking at after an interaction (ephemeral replies create a new one; updates keep it). */
function nextScreen(prev, i, out) {
  if (!out.payload) return prev;
  const reused = out.type !== 'reply' && prev;
  return { payload: out.payload, ephemeral: reused ? prev.ephemeral : true, id: reused ? prev.id : `S${++screenSeq}` };
}
const fresh = (payload, ephemeral = true) => ({ payload, ephemeral, id: `S${++screenSeq}` });

async function press(who, screen, customId, channel = panelCh) {
  const i = interaction({ kind: 'button', customId, who, screen, channel });
  const out = await run(i);
  return { i, out, screen: nextScreen(screen, i, out) };
}
async function choose(who, screen, customId, values, kind = 'select', channel = panelCh) {
  const i = interaction({ kind, customId, who, values, screen, channel });
  const out = await run(i);
  return { i, out, screen: nextScreen(screen, i, out) };
}
async function submit(who, screen, customId, fields, files = []) {
  const i = interaction({ kind: 'modal', customId, who, fields, files, screen, channel: panelCh });
  const out = await run(i);
  return { i, out, screen: nextScreen(screen, i, out) };
}
const labelsOf = (payload) => buttonsOf(payload).map((c) => c.label).filter(Boolean);
const has = (payload, re) => re.test(textOf(payload));
/** The issue card as a private screen (what Known issues shows). `viewer` filters the controls; without it every control is present. */
const cardOf = (iid, viewer) => ({ payload: plain(renderIssue(db.issues.get(iid), viewer ? { back: 'browse', viewer } : {})), ephemeral: true, id: `CARD${iid}` });

// ================================================================= 1. admin sets the bot up
console.log('1. /setup');
let panelScreen;
{
  // typed in #digest, naming #panel: the panel must land in the named channel, not where the command was typed
  const setup = (channel = panelCh) => interaction({ kind: 'command', commandName: 'setup', who: admin, channel: digestCh,
    options: { issues_channel: channel, dev_role: { id: ROLE.dev }, reporter_role: { id: ROLE.users }, article_role: { id: ROLE.editor } } });
  let i = setup();
  let out = await run(i, '/setup');
  check(has(out.payload, /All set/), 'setup confirms it is done');
  check(has(out.payload, new RegExp(`<@&${ROLE.editor}>`)), 'setup names the article editor role');
  const panelMsg = panelCh.sent.at(-1);
  check(panelMsg && labelsOf(plain(panelMsg.payload)).includes('Report a problem'), 'the control panel was posted');
  check(digestCh.sent.length === 0 && issuesCh.sent.length === 0, 'the panel is posted in the channel given as issues_channel, not where the command was typed');
  panelScreen = { payload: plain(panelMsg.payload), ephemeral: false, id: panelMsg.id };
  check(panelCh.messages.map.size === 1, 'exactly one panel message exists');

  i = setup(); out = await run(i, '/setup again');
  check(panelCh.messages.map.size === 1, 're-running /setup replaces the panel instead of adding a second one');
  check(has(out.payload, /Existing data found|All set/), 'second setup still succeeds');
  const p2 = panelCh.sent.at(-1); panelScreen = { payload: plain(p2.payload), ephemeral: false, id: p2.id };

  const noThreads = new FakeChannel('nothreads', 'nothreads', { permissionsMissing: ['EmbedLinks'] });
  sim.registry.set('nothreads', noThreads);
  out = await run(setup(noThreads), '/setup with missing permissions');
  check(has(out.payload, /missing permissions.*Embed Links/s), 'setup names the missing permissions');
  out = await run(setup(), '/setup restored');
  const p3 = panelCh.sent.at(-1); panelScreen = { payload: plain(p3.payload), ephemeral: false, id: p3.id };
  check(db.settings.get('G').channel_id === 'panel' && db.settings.get('G').panel_channel_id === 'panel', 'the panel channel is saved');
}
const cfgSet = (patch) => db.settings.update('G', patch);
cfgSet({ cooldown_sec: 60 });

// ================================================================= 2. who may do what at the front door
console.log('2. access control on the panel');
{
  let r = await press(outsider, panelScreen, 'report');
  check(has(r.out.payload, /limited to members with the/), 'someone without the reporter role is told why they cannot report');
  check(!r.out.modal && buttonsOf(r.out.payload).length === 0, '…and is not offered the report buttons');
  // @everyone chosen as the reporter role (its id is the server's id) lets everyone report
  const reporterRole = (id) => run(interaction({ kind: 'command', commandName: 'setup', who: admin, channel: digestCh,
    options: { issues_channel: panelCh, dev_role: { id: ROLE.dev }, reporter_role: { id } } }), '/setup');
  await reporterRole('G');
  { const m = panelCh.sent.at(-1); panelScreen = { payload: plain(m.payload), ephemeral: false, id: m.id }; }
  r = await press(outsider, panelScreen, 'report');
  check(!has(r.out.payload ?? {}, /limited to members/), '@everyone as the reporter role restricts nobody');
  await reporterRole(ROLE.users);
  { const m = panelCh.sent.at(-1); panelScreen = { payload: plain(m.payload), ephemeral: false, id: m.id }; }
  r = await press(outsider, panelScreen, 'browse');
  check(has(r.out.payload, /issues|No issues match/), 'but they can still browse');
  r = await press(outsider, panelScreen, 'dev:menu');
  check(has(r.out.payload, /developers only/), 'a stranger cannot open the Developer menu');
  r = await press(alice, panelScreen, 'dev:menu');
  check(has(r.out.payload, /developers only/), 'a normal player cannot open the Developer menu');
  check(!labelsOf(panelScreen.payload).includes('Developer') && labelsOf(panelScreen.payload).includes('Settings'), 'the panel has Settings instead of a Developer button');
  for (const [who, label] of [[alice, null], [outsider, null], [editor, 'Knowledge articles'], [dev, 'Developer tools']]) {
    r = await press(who, panelScreen, 'settings');
    check(['Turn update messages off', 'Data & privacy', 'Terms of use', 'Delete my data', label].filter(Boolean).join() === labelsOf(r.out.payload).join(), `Settings shows ${who.id} what they may use: ${labelsOf(r.out.payload)}`);
  }
  r = await press(dev, r.screen, 'dev:menu'); check(r.out.type === 'update' && labelsOf(r.out.payload).includes('Back'), '…and Developer tools opens in place, with a way back');
  r = await press(alice, panelScreen, 'dev:articles');
  check(has(r.out.payload, /can only be changed by developers/), 'a normal player cannot open the article tools');
  r = await press(alice, panelScreen, 'kb:browse');
  check(has(r.out.payload, /Knowledge articles/) && buttonsOf(r.out.payload).some((c) => c.custom_id === 'kbv:0') && !labelsOf(r.out.payload).includes('Manage articles'), 'a player can browse the knowledge articles from the panel (read-only)');
  const firstKb = buttonsOf(r.out.payload).find((c) => c.custom_id === 'kbv:0').options[0].value;
  r = await choose(alice, r.screen, 'kbv:0', [firstKb]);
  check(r.out.payload.embeds?.length === 1 && labelsOf(r.out.payload).includes('Back to the list'), 'picking one shows the fix with a way back');
  r = await press(alice, r.screen, 'report');
  check(r.out.modal, '"Report a problem" from an article opens the form');
  r = await press(editor, panelScreen, 'kb:browse');
  check(labelsOf(r.out.payload).includes('Manage articles'), 'an article editor also sees Manage articles there');
  r = await press(editor, panelScreen, 'dev:menu');
  check(JSON.stringify(labelsOf(r.out.payload)) === JSON.stringify(['Knowledge articles']), 'an article editor sees only the article tools');
  for (const id of ['dev:settings', 'dev:board', 'dev:export', 'dev:backup', 'dev:digest', 'dev:dups']) {
    r = await press(editor, panelScreen, id);
    check(has(r.out.payload, /developers only/), `an article editor cannot use ${id}`);
  }
  r = await press(dev, panelScreen, 'dev:menu');
  check(labelsOf(r.out.payload).includes('Bot settings') && buttonsOf(r.out.payload).some((c) => c.custom_id === 'dev:tools'), 'a developer sees the full developer menu');
}

// ================================================================= 3. a player reports a problem (the whole path)
console.log('3. reporting');
let aliceIssueId; let aliceReportId;
{
  check(['Report a problem', 'Install help', 'Known issues', 'My issues', 'Quick fixes', 'Settings'].every((l) => labelsOf(panelScreen.payload).includes(l)), 'the panel has every button');
  const guides = await press(alice, panelScreen, 'install');
  const urls = buttonsOf(guides.out.payload).map((c) => c.url).filter(Boolean);
  check(urls.join() === ['standalone-quest', 'standalone-pcvr', 'pc-install'].map((p) => `https://echovrce.com/install/${p}`).join(), 'Install help links to the three install guides');
  for (const old of ['rtype:install', 'rform:install', 'faqno:install:kb:quest_parse_package', 'faqp:install:1']) {
    const o = await press(alice, guides.screen, old);
    check(!o.out.modal && has(o.out.payload, /Need help installing/), `an old ${old} button shows the guides too`);
  }

  let r = await press(alice, panelScreen, 'report');
  const form = plain(r.out.modal);
  check(form?.custom_id === 'report:bug', '"Report a problem" opens the form straight away');
  const area = form.components.map((c) => c.component).find((c) => c?.custom_id === 'area');
  check(form.components.length === 5 && form.components.some((c) => c.component?.type === 19), 'the form fits in Discord\'s five fields and has a file upload box');
  check(area?.options.map((o) => o.value).join() === 'Client,Servers,Backend,Website,unsure', 'it asks what is affected');
  for (const old of ['rtype:bug', 'rform:bug', 'faqno:bug:kb:x', 'faqp:bug:1']) check((await press(alice, guides.screen, old)).out.modal, `an old ${old} button opens the form`);
  check((await choose(alice, guides.screen, 'faq:bug', ['kb:x'])).out.modal, '…as does an old list');

  // a known fix is shown before anything is sent
  const known = KB.find((e) => e.id === 'failed_to_load_level');
  const say = (text, extra = {}) => ({ text, platform: '', version: '', area: 'Website', ...extra });
  r = await submit(alice, panelScreen, 'report:bug', say(`${known.title}. ${known.symptoms}`.slice(0, 900)));
  check(has(r.out.payload, /not been sent yet/) && r.out.payload.embeds.length >= 1 && labelsOf(r.out.payload).includes('Send my report'), 'a matching fix is shown first, saying the report is not sent yet');
  check(db.issues.list('G').length === 0, '…and nothing was filed');
  const worked = buttonsOf(r.out.payload).find((c) => c.custom_id.startsWith('faqok:'));
  const fixed = await press(alice, r.screen, worked.custom_id);
  check(has(fixed.out.payload, /No report was needed/) && db.issues.list('G').length === 0, 'saying it worked ends without a report');
  check(has((await press(alice, r.screen, 'fxsend:fixes')).out.payload, /not kept/), '…and the held report is gone');
  r = await submit(alice, panelScreen, 'report:bug', say(`${known.title}. ${known.symptoms} https://imgur.com/secret1`.slice(-900)));
  r = await press(alice, r.screen, 'fxsend:fixes');
  check(has(r.out.payload, /report has been sent/) && db.issues.list('G').length === 1, '"Send my report" files it');
  {
    const it = db.issues.list('G')[0]; const rep = db.reports.forIssue(it.id)[0];
    check(rep.area === 'Website' && /Website · /.test(textOf(cardOf(it.id).payload)), 'what the player picked is saved and shown on the issue');
    check(!/imgur/.test(rep.text) && db.evidence.forReport(rep.id).some((e) => /imgur\.com\/secret1/.test(e.url)), 'a link in the description becomes a private attachment');
    db.db.prepare('DELETE FROM evidence').run(); db.reports.delete(rep.id); db.issues.delete(it.id); // later sections start from an empty list
  }
  check((await press(outsider, panelScreen, 'rtype:bug')).out.modal === null, 'someone who may not report never gets the form');

  const back = { screen: guides.screen };
  const files = [{ name: 'crash log.txt', url: 'https://cdn.discordapp.com/a/crash.txt', size: 12, contentType: 'text/plain' }];
  r = await submit(alice, back.screen, 'report:install', { text: 'Problem parsing the package when I tap install on my Quest', platform: 'Quest 3', version: '0.13.14', links: 'https://youtu.be/abc123' }, files);
  check(has(r.out.payload, /report has been sent/), 'the confirmation says the report was sent');
  check(has(r.out.payload, /only you and the developers/), '…and says who can see the attachments');
  check(r.i.responses[0].type === 'deferUpdate', 'the form answers Discord immediately (defers) before the slow work');
  const issue = db.issues.list('G')[0];
  aliceIssueId = issue?.id; aliceReportId = db.reports.forIssue(issue.id)[0].id;
  check(issue.kind === 'install' && issue.category === 'Install / Setup', 'stored as an install issue');
  check(issuesCh.threadsList.length === 0 && issuesCh.sent.length === 0, 'the issue posted nothing in the issues channel and made no thread');
  const card = cardOf(issue.id);
  check(buttonsOf(card.payload).some((c) => c.custom_id === `status:${issue.id}`), 'the issue opens as a card with its controls');
  const cardText = textOf(card.payload);
  check(/Reported by[\s\S]*(?:<@alice>|\*\*[^*]+\*\*)/.test(cardText), 'the card names the reporter');
  check(!/youtu\.be|crash log/.test(cardText), 'the public card does not reveal attachment names or links');
  check(/2 attached/.test(cardText), 'the public card only counts the attachments');
  check(existsSync(join(process.env.EVIDENCE_DIR, String(aliceReportId))), 'the uploaded file was saved privately on disk');
  check(textOf(card.payload).length > 0 && embedChars(card.payload.embeds) <= 6000, 'the card fits Discord limits');
}

// ================================================================= 4. a second player hits the same problem
console.log('4. similar report → joins, can be separated');
let bobReportId; let bobR;
{
  sim.t += 61_000; // past alice's cooldown… (bob has his own anyway)
  bobR = await submit(bob, panelScreen, 'report:install', { text: 'Quest installer says problem parsing the package after I tap install', platform: '', version: '', links: '' });
  const t = textOf(bobR.out.payload);
  check(/similar issue/i.test(t), 'a matching report is shown as joining an existing issue');
  check(/\d+%/.test(t), '…with how alike they are');
  const btns = labelsOf(bobR.out.payload);
  check(btns.includes("See how it's going") && btns.includes('Make it a separate issue') && !btns.includes('Yes, same problem'), '…offering to follow it or separate it (no do-nothing button)');
  check(db.issues.list('G').length === 1, 'no duplicate issue was created');
  bobReportId = db.reports.forIssue(aliceIssueId).find((x) => x.user_id === 'bob')?.id;
  check(/(?:<@alice>|\*\*[^*]+\*\*) \+ 1 other/.test(textOf(cardOf(aliceIssueId).payload)), 'the card still names alice as requester, "+ 1 other"');
  check(issuesCh.threadsList.length === 0, 'still no thread');

  let r = await press(bob, bobR.screen, `trk:${aliceIssueId}`);
  check(buttonsOf(r.out.payload).some((c) => c.custom_id === 'mine:back'), '"See how it\'s going" opens the personal card');
  check(!buttonsOf(cardOf(aliceIssueId, { dev: false, report: true, article: false, userId: 'bob' }).payload).some((c) => c.custom_id === `plus:${aliceIssueId}`), 'someone whose report is on the issue is not offered "I have this too"');
  // from My issues, separating asks first
  r = await press(bob, panelScreen, 'mine');
  r = await choose(bob, r.screen, 'mine_view', [String(aliceIssueId)]);
  check(buttonsOf(r.out.payload).some((c) => c.custom_id === `splitask:${bobReportId}`), 'My issues offers "Make it a separate issue"');
  r = await press(bob, r.screen, `splitask:${bobReportId}`);
  check(has(r.out.payload, /make it its own issue\?/) && labelsOf(r.out.payload).includes('Yes, separate it') && db.issues.list('G').length === 1, '…which asks to confirm before anything changes');
  r = await press(bob, r.screen, `trk:${aliceIssueId}`);
  check(db.issues.list('G').length === 1 && buttonsOf(r.out.payload).some((c) => c.custom_id === `splitask:${bobReportId}`), '"No, keep it together" returns to the card with nothing changed');
  r = await press(carol, panelScreen, `splitask:${bobReportId}`);
  check(has(r.out.payload, /only change your own reports/), 'someone else cannot open that confirmation either');
  r = await press(carol, bobR.screen, `split:${bobReportId}`);
  check(has(r.out.payload, /only change your own reports/), 'someone else cannot separate bob\'s report');
  r = await press(bob, bobR.screen, `split:${bobReportId}`);
  check(has(r.out.payload, /now its own issue/), 'bob can make it a separate issue');
  check(r.i.responses[0].type === 'deferUpdate', 'separating answers Discord first');
  check(db.issues.list('G').length === 2, 'a second issue exists after separating');
  check(db.reports.forIssue(aliceIssueId).every((x) => x.user_id === 'alice'), 'alice\'s issue lost bob\'s report');
  check(issuesCh.threadsList.length === 0 && db.issues.list('G').length === 2, 'the separated issue is simply another entry in Known issues');
}

// ================================================================= 4b. the player says which issue theirs is
console.log('4b. "same problem as…"');
{
  const { fileReport } = await import('./service.js');
  const A = fileReport({ guildId: 'G', userId: 'p1', threshold: 0.99, text: 'Hoverboard race timer freezes at the last checkpoint' }).issue;
  const zoe = person('zoe', { roles: [ROLE.users] });
  db.settings.update('G', { threshold: 0.9 });
  let r = await submit(zoe, panelScreen, 'report:bug', { text: 'The timer in the hoverboard race never stops counting', platform: '', version: '', links: '' });
  db.settings.update('G', { threshold: 0.25 });
  const mine = db.reports.byUser('G', 'zoe')[0]; const own = mine.issue_id;
  check(own !== A.id && has(r.out.payload, /has been sent/) && has(r.out.payload, /same problem as one of these/), 'a new report is saved first, then the player is asked whether it is a known issue');
  const menu = buttonsOf(r.out.payload).find((c) => c.custom_id === `same:${mine.id}`);
  check(menu?.options.some((o) => o.value === String(A.id)) && !menu.options.some((o) => o.value === String(own)), 'the similar issue is offered, their own is not');
  let bad = await choose(carol, r.screen, `same:${mine.id}`, [String(A.id)]);
  check(has(bad.out.payload, /only change your own/), 'someone else cannot move it');
  bad = await press(carol, r.screen, `sameok:${mine.id}:${A.id}`);
  check(has(bad.out.payload, /only change your own/) && db.reports.get(mine.id).issue_id === own, '…nor confirm it');
  r = await choose(zoe, r.screen, `same:${mine.id}`, [String(A.id)]);
  check(has(r.out.payload, /Is this the same problem as yours/) && has(r.out.payload, /last checkpoint/) && db.reports.get(mine.id).issue_id === own, 'picking shows the issue first; nothing has moved');
  const preview = r.screen;
  r = await press(zoe, r.screen, `samepick:${mine.id}`);
  check(buttonsOf(r.out.payload).some((c) => c.custom_id === `same:${mine.id}`), '"No" goes back to the list');
  r = await press(zoe, preview, `sameok:${mine.id}:999999`);
  check(has(r.out.payload, /no longer available/), 'an issue that is gone is handled');
  r = await press(zoe, preview, `sameok:${mine.id}:${A.id}`);
  check(has(r.out.payload, /now part of/) && db.reports.get(mine.id).issue_id === A.id && !db.issues.get(own), 'confirming moves the report and removes the duplicate');
  r = await press(zoe, preview, `sameok:${mine.id}:${A.id}`);
  check(has(r.out.payload, /already part of/), 'pressing it twice is harmless');
  r = await press(zoe, r.screen, `trk:${A.id}`);
  check(buttonsOf(r.out.payload).some((c) => c.custom_id === `samepick:${mine.id}`), 'My issues offers it later too');
  await press(zoe, r.screen, `split:${mine.id}`); // undo
  const again = db.reports.get(mine.id).issue_id;
  check(again !== A.id, 'and it can be undone');
  db.issues.setStatus(A.id, 'fixed', 'dev', '9.9');
  r = await choose(zoe, preview, `same:${mine.id}`, [String(A.id)]);
  check(has(r.out.payload, /marked fixed/), 'a fixed issue warns that it will be reopened');
  db.issues.setOwner(again, 'dev');
  r = await press(zoe, preview, `sameok:${mine.id}:${A.id}`);
  check(has(r.out.payload, /can't be moved/) && db.issues.get(A.id).status === 'fixed', 'an issue developers already work on is not removed');
  db.issues.setOwner(again, null);
  r = await press(zoe, preview, `sameok:${mine.id}:${A.id}`);
  check(has(r.out.payload, /reopened/) && db.issues.get(A.id).status === 'new', 'joining a fixed issue reopens it');
  for (const x of db.reports.forIssue(A.id)) db.reports.delete(x.id); db.issues.delete(A.id); // leave the later sections as they were
}

// ================================================================= 5. cooldown
console.log('5. cooldown');
{
  let r = await press(alice, panelScreen, 'report');
  check(/Hang on a moment|Install issue/.test(textOf(r.out.payload)), 'cooldown message or type screen shown');
  r = await submit(alice, panelScreen, 'report:install', { text: 'Another install problem happening right now on my quest headset', platform: '', version: '', links: '' });
  check(has(r.out.payload, /Hang on a moment/), 'sending a second report too fast is paused, with a reason');
  r = await press(dev, panelScreen, 'report');
  check(r.out.modal, 'developers are not slowed by the cooldown');
}

// ================================================================= 6. private attachments
console.log('6. attachment privacy');
{
  const cardScreen = cardOf(aliceIssueId);
  let r = await press(alice, cardScreen, `evall:${aliceIssueId}`);
  check(r.i.responses[0].type === 'deferReply', 'viewing attachments answers Discord first');
  check(r.i.responses.some((x) => x.type === 'editReply' && /crash log|crash\.txt/.test(JSON.stringify(x.payload))) || has(r.out.payload, /crash log/), 'the requester can open their own attachments');
  r = await press(bob, cardScreen, `evall:${aliceIssueId}`);
  check(has(r.out.payload, /private/), 'another player is told attachments are private');
  check(!/crash/.test(textOf(r.out.payload)), '…and sees none of them');
  r = await press(outsider, cardScreen, `evall:${aliceIssueId}`);
  check(has(r.out.payload, /private/), 'an outsider is told attachments are private');
  r = await press(bob, panelScreen, `evview:${aliceReportId}`);
  check(has(r.out.payload, /only open the attachments of your own/), 'bob cannot open alice\'s report attachments directly either');
  r = await press(dev, cardScreen, `evall:${aliceIssueId}`);
  check(/sent by <@alice>/.test(textOf(r.out.payload)) && /crash log/.test(JSON.stringify(r.i.responses)), 'a developer can open everyone\'s attachments, labelled with the requester');
  r = await press(alice, panelScreen, `evview:${aliceReportId}`);
  check(r.i.responses[0].type === 'deferReply', 'My attachments also answers first');
}

// ================================================================= 7. My issues
console.log('7. My issues');
{
  let r = await press(alice, panelScreen, 'mine');
  check(buttonsOf(r.out.payload).some((c) => c.custom_id === 'mine_view'), 'My issues lists alice\'s report');
  check(buttonsOf(r.out.payload).some((c) => c.custom_id === 'settings'), '…with a way to Settings');
  let s = await choose(alice, r.screen, 'mine_view', [String(aliceIssueId)]);
  const lab = labelsOf(s.out.payload);
  check(['Edit my report', 'Add screenshots / logs', 'Withdraw'].every((x) => lab.includes(x)) && !lab.includes('Recalculate match'), 'the personal card offers edit / add / withdraw (Recalculate match is offered after an edit instead)');
  check(lab.some((x) => /My attachments \(2\)/.test(x)), '…and My attachments');
  const e = await press(alice, s.screen, `edit:${aliceReportId}`);
  check(e.out.modal && /Edit your report/.test(JSON.stringify(e.out.modal)), 'Edit opens the pre-filled form');
  check(plain(e.out.modal).components[0].component.value.includes('Problem parsing'), 'the form is pre-filled with the report');
  const ed = await submit(alice, s.screen, `edit:${aliceReportId}`, { text: 'Problem parsing the package when I tap install on my Quest (updated, also on Quest 2)', platform: 'Quest 3', version: '0.13.15', links: '' });
  check(has(ed.out.payload, /report was updated/), 'saving an edit confirms it');
  check(ed.i.responses[0].type === 'deferUpdate', 'the edit replaces the personal card in place');
  const rm = await press(alice, ed.screen, `rematch:${aliceReportId}`);
  check(has(rm.out.payload, /still fits best|moved|own issue/), 'Recalculate match answers with a clear result');
  check(rm.i.responses[0].type === 'deferUpdate', 'Recalculate answers first');
  const carolCard = cardOf(aliceIssueId, { dev: false, report: true, article: false, userId: 'carol' }); // a private card opened from Known issues
  let f = await press(carol, carolCard, `follow:${aliceIssueId}`);
  check(has(f.out.payload, /now following/), 'a non-reporter can follow an issue');
  check(f.out.type === 'update' && buttonsOf(f.out.payload).some((c) => c.label === 'Unfollow'), 'the private card is redrawn and the button now says Unfollow');
  f = await press(carol, f.screen, `follow:${aliceIssueId}`);
  check(has(f.out.payload, /stopped following/) && buttonsOf(f.out.payload).some((c) => c.label === 'Follow'), '…and unfollow, with the button back to Follow');
  f = await press(carol, panelScreen, `follow:${aliceIssueId}`);
  check(f.out.type === 'reply' && has(f.out.payload, /now following/), 'from a public message the answer is a private reply instead');
  db.watchers.remove(aliceIssueId, 'carol');
  // Known issues: filters survive opening a card and pressing Back
  {
    const b = await press(alice, panelScreen, 'browse');
    const any = await choose(alice, b.screen, 'bfs:-|-', ['-']);
    const picker = buttonsOf(any.out.payload).find((c) => c.custom_id?.startsWith('bfv:'));
    check(picker && picker.custom_id === 'bfv:-|-|-|0' && /^\*\*\d+\*\* issue/.test(textOf(any.out.payload)), 'the issue picker carries the current filters');
    if (picker?.options?.length) {
      const card = await choose(alice, any.screen, picker.custom_id, [picker.options[0].value]);
      const backBtn = buttonsOf(card.out.payload).find((c) => c.label === 'Back');
      const back = await press(alice, card.screen, backBtn.custom_id);
      check(backBtn.custom_id === 'bfp:-|-|-|0' && /^\*\*\d+\*\* issue/.test(textOf(back.out.payload)) && !/open issue/.test(textOf(back.out.payload)), 'Back from a card returns to the same filters (Any status), not the default list');
    }
  }
  f = await press(alice, panelScreen, `follow:${aliceIssueId}`);
  check(has(f.out.payload, /already get its updates/), 'a reporter is told they already get updates');
  const dmOff = await press(alice, (await press(alice, r.screen, 'settings')).screen, 'dm:toggle');
  check(has(dmOff.out.payload, /messages: off/) && labelsOf(dmOff.out.payload).includes('Turn update messages on'), 'turning updates off is reflected');
  await press(alice, dmOff.screen, 'dm:toggle');
}

// ================================================================= 8. developer workflow
console.log('8. developer workflow');
{
  const cardScreen = () => cardOf(aliceIssueId);
  const blocked = [['status:%', 'select', ['in_progress'], /developers only/], ['prio:%', 'select', ['high'], /developers only/], ['assign:%', 'button', null, /developers only/],
    ['note:%', 'button', null, /developers only/], ['merge:%', 'button', null, /developers only/], ['rmrep:%', 'button', null, /developers only/]];
  for (const [pattern, kind, values, re] of blocked) {
    const id = pattern.replace('%', aliceIssueId);
    const r = kind === 'select' ? await choose(alice, cardScreen(), id, values) : await press(alice, cardScreen(), id);
    check(re.test(textOf(r.out.payload)), `a player cannot use ${pattern.replace('%', '…')} (and is told why)`);
  }
  let r = await press(alice, cardScreen(), `mkart:${aliceIssueId}`);
  check(has(r.out.payload, /can only be changed by developers/), 'a player cannot turn an issue into an article');

  // status → DM to the reporter, ack first
  sim.dms.length = 0;
  r = await choose(dev, cardScreen(), `status:${aliceIssueId}`, ['in_progress']);
  check(r.i.responses[0].type === 'deferUpdate', 'a status change answers Discord first');
  check(db.issues.get(aliceIssueId).status === 'in_progress', 'status saved');
  await new Promise((res) => setTimeout(res, 20));
  check(sim.dms.some((d) => d.to === 'alice' && /started working/.test(d.content)), 'the reporter is messaged, in plain words');
  check(sim.dms.some((d) => d.to === 'alice' && d.content.includes('https://discord.com/channels/G/panel/') && /My issues/.test(d.content)), '…and the message links back to the control panel');
  check(!sim.dms.some((d) => d.to === 'bob'), 'bob left that issue, so he is not messaged');
  check(db.issues.get(aliceIssueId).handled_by === 'dev', 'the card records who changed the status');

  // the same change made by moving the card on Trello: same messages and history, with no Discord user named
  {
    const startedAs = db.issues.get(aliceIssueId).status; const repliedAt = db.issues.get(aliceIssueId).dev_replied_at;
    await new Promise((res) => setTimeout(res, 5)); sim.dms.length = 0;
    await ui.applyTrelloStatus(db.issues.get(aliceIssueId), 'fixed'); await ui.threadWorkDone(); await new Promise((res) => setTimeout(res, 20));
    const now = db.issues.get(aliceIssueId);
    check(now.status === 'fixed' && now.fixed_at, 'a card moved to Done on Trello closes the issue');
    check(sim.dms.some((d) => d.to === 'alice' && /now fixed/.test(d.content)), '…the reporter is messaged');
    check(now.handled_by === 'dev' && now.dev_replied_at > repliedAt, '…it counts as a developer reply, and nobody is wrongly named');
    check(/Fixed.*\(on Trello\)/.test(db.events.forIssue(aliceIssueId, 1)[0].detail) && !db.events.forIssue(aliceIssueId, 1)[0].actor_id, '…and the history says it came from Trello');
    await ui.applyTrelloStatus(now, startedAs); await ui.threadWorkDone(); await new Promise((res) => setTimeout(res, 20));
  }

  { // a message from before "Seen" was removed
    const was = db.issues.get(aliceIssueId).status;
    const old = await choose(dev, cardScreen(), `status:${aliceIssueId}`, ['seen']);
    check(has(old.out.payload, /no longer exists/) && db.issues.get(aliceIssueId).status === was, 'the old Seen choice changes nothing and says why');
    check(has((await press(dev, cardScreen(), `stbtn:${aliceIssueId}:seen`)).out.payload, /no longer exists/), '…also as a button in a thread');
  }

  // DM opt-out respected
  db.prefs.setDmOff('alice', true); sim.dms.length = 0;
  await choose(dev, cardScreen(), `status:${aliceIssueId}`, [db.issues.get(aliceIssueId).status === 'in_progress' ? 'cannot_reproduce' : 'in_progress']);
  await new Promise((res) => setTimeout(res, 20));
  check(!sim.dms.some((d) => d.to === 'alice'), 'turning updates off stops the messages');
  await choose(dev, cardScreen(), `status:${aliceIssueId}`, ['new']); // open again for what follows
  db.prefs.setDmOff('alice', false);

  // priority + assign
  r = await choose(dev, cardScreen(), `prio:${aliceIssueId}`, ['critical']);
  check(db.issues.get(aliceIssueId).priority === 'critical' && r.i.responses[0].type === 'deferUpdate', 'priority changes (answering first)');
  r = await press(dev, cardScreen(), `assign:${aliceIssueId}`);
  check(db.issues.get(aliceIssueId).owner_id === 'dev', 'assign-to-me works');
  r = await press(dev, cardScreen(), `assign:${aliceIssueId}`);
  check(db.issues.get(aliceIssueId).owner_id === null, 'pressing it again un-assigns');

  // note
  r = await press(dev, cardScreen(), `note:${aliceIssueId}`);
  check(r.out.modal, 'the note button opens a form');
  r = await submit(dev, cardScreen(), `note:${aliceIssueId}`, { text: 'Reproduced on Quest 3, fix is on the beta channel' });
  check(db.issues.get(aliceIssueId).dev_note?.includes('beta channel') && r.i.responses[0].type === 'deferReply', 'the note is saved (answering first)');

  // edit title / category
  r = await press(alice, cardScreen(), `retitle:${aliceIssueId}`);
  check(has(r.out.payload, /developers only/), 'a player cannot edit the title');
  r = await press(dev, cardScreen(), `retitle:${aliceIssueId}`);
  check(r.out.modal && /Edit #/.test(JSON.stringify(r.out.modal)) && !/category/.test(JSON.stringify(r.out.modal)), 'a developer gets the edit form (no category choice on an install issue)');
  const oldTitle = db.issues.get(aliceIssueId).title;
  r = await submit(dev, cardScreen(), `retitle:${aliceIssueId}`, { title: 'Quest: "problem parsing the package" when installing' });
  check(db.issues.get(aliceIssueId).title === 'Quest: "problem parsing the package" when installing' && r.i.responses[0].type === 'deferUpdate', 'the new title is saved (answering first)');
  check(db.events.forIssue(aliceIssueId, 1)[0].kind === 'edited' && db.events.forIssue(aliceIssueId, 1)[0].detail.includes(oldTitle.slice(0, 20)), '…and the history records the old and new title');
  check(has(r.out.payload, /problem parsing the package" when installing/), 'the card is redrawn with the new title');

  // set channels through the settings menus, then fix with a version
  const settingsScreen = (await press(dev, panelScreen, 'dev:settings')).screen;
  // a hub the bot cannot post in: refused, and nothing is saved (no half-configured hub)
  const noPost = new FakeChannel('nopost', 'nopost'); sim.registry.set('nopost', noPost);
  noPost.send = async () => { S.tick(); throw Object.assign(new Error('Missing Permissions'), { code: 50013 }); };
  r = await choose(dev, settingsScreen, 'set_devch', ['nopost'], 'channelselect');
  check(!db.settings.get('G').dev_channel_id && !db.settings.get('G').board_channel_id, 'a hub the bot cannot post in is not saved at all');
  check(r.i.responses.some((x) => x.type === 'followUp' && /Nothing was changed/.test(JSON.stringify(x.payload))) && has(r.out.payload, /not set/), '…the developer is told nothing changed, and Settings agrees');
  r = await press(dev, panelScreen, 'dev:threads');
  check(has(r.out.payload, /Pick a \*\*Developer hub\*\*/), '…and Process previous requests agrees too');
  r = await choose(dev, settingsScreen, 'set_devch', ['digest'], 'channelselect');

  // developer hub: a live board message plus one developer-only thread per open issue
  const hubCh = digestCh;
  check(db.settings.get('G').board_channel_id === 'digest' && hubCh.sent.filter((m) => m.payload.embeds?.length === 2).length === 1, 'choosing a hub channel posts the live board there');
  const boardMsg = hubCh.sent.find((m) => m.payload.embeds?.length === 2);
  const liveBoard = { payload: plain(boardMsg.payload), ephemeral: false, id: boardMsg.id };
  r = await choose(dev, liveBoard, 'bfb', [String(aliceIssueId)]);
  check(r.i.responses[0].type === 'reply', 'opening a card from the live board answers privately and leaves the board message alone');
  r = await choose(alice, liveBoard, 'bfb', [String(aliceIssueId)]);
  check(has(r.out.payload, /developers only/), 'a player cannot use the live board');
  r = await press(alice, cardScreen(), `talk:${aliceIssueId}`);
  check(has(r.out.payload, /developers only/), 'a player cannot open the developer thread');
  const openIssues = db.issues.list('G').filter((x) => ['new', 'in_progress'].includes(x.status));
  check(openIssues.length > 0 && openIssues.every((x) => x.talk_thread_id), 'choosing the hub gives every New / Being fixed issue its own thread');
  r = await press(dev, panelScreen, 'dev:threads');
  check(has(r.out.payload, /has a thread and history/), 'the process-previous button has nothing left to do once everything is processed');
  const histOf = (iid) => hubCh.threadsList.find((t) => t.id === db.issues.get(iid).talk_thread_id).sent.filter((m) => /History so far/.test(JSON.stringify(plain(m.payload)))).length;
  check(histOf(aliceIssueId) === 1, 'a new thread starts with the issue history (the earlier reports)');
  db.db.prepare('UPDATE issues SET talk_history = 0 WHERE id = ?').run(aliceIssueId);
  r = await press(dev, panelScreen, 'dev:threads');
  check(has(r.out.payload, /Process 1 previous issue/), 'the process-previous button counts issues whose history is not in the thread yet');
  r = await press(dev, r.screen, 'dev:threadsok');
  check(histOf(aliceIssueId) === 2 && has(r.out.payload, /history posted for \*\*1\*\*/), 'processing posts the history into the existing thread');
  r = await press(dev, panelScreen, 'dev:threads');
  check(has(r.out.payload, /has a thread and history/), 'and it is not posted twice');
  const oldThread = db.issues.get(aliceIssueId).talk_thread_id;
  sim.registry.delete(oldThread); // someone deletes the thread in Discord
  r = await press(dev, panelScreen, 'dev:threads');
  r = await press(dev, r.screen, 'dev:threadsok');
  const newThread = db.issues.get(aliceIssueId).talk_thread_id;
  check(newThread && newThread !== oldThread && histOf(aliceIssueId) === 1, 'a deleted thread is recreated, with its history');
  const talkId = db.issues.get(aliceIssueId).talk_thread_id;
  const talk = hubCh.threadsList.find((t) => t.id === talkId);
  check(talk && talk.memberIds.size === 0, 'players are not added to the developer thread');
  r = await press(dev, cardScreen(), `talk:${aliceIssueId}`);
  check(has(r.out.payload, new RegExp(talkId)), 'the Developer thread button shows the thread');
  check(!talk.locked, 'the thread is not locked, so developers can write in it');
  check(JSON.stringify(plain(talk.sent[0].payload)).includes(`note:${aliceIssueId}`) && JSON.stringify(plain(talk.sent[0].payload)).includes(`merge:${aliceIssueId}`), 'the thread has buttons to send a note to the requesters and to merge');
  const threadCount = hubCh.threadsList.length;
  r = await press(dev, cardScreen(), `talk:${aliceIssueId}`);
  check(hubCh.threadsList.length === threadCount && has(r.out.payload, new RegExp(talkId)), 'pressing it again opens the same thread instead of making another');
  { // a status changed from INSIDE the thread redraws the thread's first message (the thread control), not an issue card
    const intro = { payload: plain(talk.sent[0].payload), ephemeral: false, id: talk.sent[0].id };
    const before = db.issues.get(aliceIssueId).status;
    const target = before === 'new' ? 'in_progress' : 'new';
    const st = await press(dev, intro, `stbtn:${aliceIssueId}:${target}`, talk);
    check(db.issues.get(aliceIssueId).status === target && st.i.responses[0].type === 'deferUpdate', 'a status button in the thread changes the status (answering first)');
    check(st.out.type === 'editReply' && /^🧵 \*\*#/.test(st.out.payload.content ?? '') && !st.out.payload.embeds?.length && buttonsOf(st.out.payload).some((c) => c.custom_id === `stbtn:${aliceIssueId}:${before}`), 'the thread control is redrawn, now offering the previous status again');
    const sel = await choose(dev, intro, `status:${aliceIssueId}`, [before], 'select', talk);
    check(db.issues.get(aliceIssueId).status === before && /^🧵 \*\*#/.test(sel.out.payload.content ?? '') && !sel.out.payload.embeds?.length, 'the status menu used inside the thread also redraws the thread control, not a card');
    const wf = await press(dev, intro, `stbtn:${aliceIssueId}:wont_fix`, talk);
    check(db.issues.get(aliceIssueId).status === 'wont_fix' && wf.out.type === 'editReply' && talk.archived, "Won't fix pressed in the thread archives the thread (hidden from the channel)");
    await choose(dev, intro, `status:${aliceIssueId}`, [before], 'select', talk);
    check(db.issues.get(aliceIssueId).status === before && !talk.archived, 'reopening it from the thread brings the thread back');
    await choose(dev, intro, `status:${aliceIssueId}`, ['cannot_reproduce'], 'select', talk);
    check(talk.archived, "the status menu in the thread also archives it when closing (Can't reproduce)");
    await choose(dev, intro, `status:${aliceIssueId}`, [before], 'select', talk);
    // a pre-existing ticket closed by an older version: its thread still visible and its intro out of date -> refreshed
    db.issues.setStatus(aliceIssueId, 'wont_fix', 'dev');
    talk.archived = false;
    const intro0 = talk.messages.map.get(talk.sent[0].id);
    r = await press(dev, panelScreen, 'dev:threadsok');
    check(talk.archived && /Won't fix/.test(intro0.content) && /archived/.test(r.out.payload.content ?? ''), "refreshing earlier threads archives a closed issue's visible thread and redraws its status message");
    db.issues.setStatus(aliceIssueId, before, 'dev');
    await press(dev, panelScreen, 'dev:threadsok');
    check(!talk.archived && !/Won't fix/.test(intro0.content), 'refreshing again after reopening brings the thread back with the current status');
    const fromCard = await choose(dev, cardScreen(), `status:${aliceIssueId}`, [target]);
    check(fromCard.out.payload.embeds?.length === 1, 'the same menu on a card redraws the card');
    await choose(dev, cardScreen(), `status:${aliceIssueId}`, [before]);
    check(db.issues.get(aliceIssueId).status === before, 'status restored for the tests that follow');
  }
  { // the result is shown before the developer thread is touched, and Discord's limit on renames holds nothing up
    const { talkName } = await import('./service.js');
    const before = db.issues.get(aliceIssueId).status;
    const set = (status) => callsBeforeResult(interaction({ kind: 'select', customId: `status:${aliceIssueId}`, who: dev, values: [status], screen: cardScreen(), channel: panelCh }));
    const nameNow = () => talkName(db.issues.get(aliceIssueId));
    const said = talk.sent.length;
    const w = await set('wont_fix');
    check(w.before === 0 && w.after > 0, `a status change shows its result first, then updates the thread (${w.before} calls before, ${w.after} after)`);
    check(talk.sent.length === said + 1 && talk.name === nameNow() && talk.archived, 'the thread still gets its message, its new name and is archived');
    let tries = 0; const { setName } = talk;
    talk.setName = function (n) { tries++; return setName.call(this, n); };
    const oldName = talk.name;
    sim.renameWait = 150;
    for (const s of ['new', 'in_progress', 'cannot_reproduce']) await set(s);
    check(tries === 1 && talk.name === oldName, `while Discord refuses renames the bot does not keep trying (${tries} tries)`);
    check(talk.archived, 'a closed issue is archived straight away, also while its rename has to wait');
    sim.renameWait = 0;
    await new Promise((res) => setTimeout(res, 250));
    check(tries === 2 && talk.name === nameNow() && talk.archived, 'once allowed, the thread gets the newest name in one go and stays archived');
    delete talk.setName;
    await set(before);
    check(db.issues.get(aliceIssueId).status === before && !talk.archived && talk.name === nameNow(), 'reopened again for the tests that follow');
  }
  {
    const sv = await import('./service.js');
    const n = sv.fileReport({ guildId: 'G', userId: 'zed', threshold: 0.99, text: 'Totally unrelated: fireworks never stop playing in the lobby' });
    await sv.syncTalkThread(client, n.issue, 'zed');
    const nt = hubCh.threadsList.find((t) => t.id === db.issues.get(n.issue.id).talk_thread_id);
    check(nt && nt.memberIds.size === 0, 'a new issue gets its own developer thread automatically, with no players in it');
    await sv.syncTalkThread(client, n.issue, 'zed');
    check(hubCh.threadsList.filter((t) => t.id === nt.id).length === 1 && db.issues.get(n.issue.id).talk_thread_id === nt.id, 'syncing again does not make a second thread');
    db.issues.setStatus(n.issue.id, 'fixed', 'dev', '1.0');
    await sv.syncTalkThread(client, n.issue);
    check(nt.archived, 'a closed issue has its thread archived');
    db.issues.setStatus(n.issue.id, 'new', null);
    await sv.syncTalkThread(client, n.issue);
    check(!nt.archived, 'a reopened issue has its thread opened again');
    { // a missing permission: the warning names it, is not repeated, and the thread appears by itself once it is granted
      hubCh.permissionsMissing = ['CreatePublicThreads'];
      const m = sv.fileReport({ guildId: 'G', userId: 'zed', threshold: 0.99, text: 'Separate thing: the scoreboard shows negative goals after overtime' });
      const warnsBefore = hubCh.sent.length;
      await sv.syncTalkThread(client, m.issue);
      const warn = hubCh.sent.slice(warnsBefore).map((x) => String(x.payload?.content ?? x.payload)).join('\n');
      check(!db.issues.get(m.issue.id).talk_thread_id && /couldn't create.*missing \*\*Create Public Threads\*\*/s.test(warn), 'a thread blocked by a missing permission is reported, naming the permission');
      const warnsAfter = hubCh.sent.length;
      await sv.syncTalkThread(client, m.issue);
      check(hubCh.sent.length === warnsAfter, 'the same cause is not reported again on the next try');
      check(sv.threadsMissing('G') && (await sv.catchUpThreads(client, 'G'))?.failed >= 1, 'the automatic catch-up still fails while the permission is missing');
      hubCh.permissionsMissing = [];
      const r2 = await sv.catchUpThreads(client, 'G');
      const mt = hubCh.threadsList.find((t) => t.id === db.issues.get(m.issue.id).talk_thread_id);
      check(r2?.threads >= 1 && mt && db.issues.get(m.issue.id).talk_history && mt.sent.some((x) => /History so far/.test(String(x.payload?.content ?? x.payload))), 'once the permission is granted the catch-up makes the missing thread and posts its history');
      check(!sv.threadsMissing('G') && (await sv.catchUpThreads(client, 'G')) === null, 'with nothing missing the catch-up does nothing');
      db.issues.setStatus(m.issue.id, 'fixed', 'dev', '1.0');
      await sv.syncTalkThread(client, m.issue);
      hubCh.sent.splice(warnsBefore, warnsAfter - warnsBefore); // the warning: later checks count what is posted in this channel
    }
    const beforeSay = nt.sent.length;
    await sv.threadSay(client, n.issue, 'A player edited their report');
    check(nt.sent.length === beforeSay + 1, 'player activity is posted in the developer thread');
  }
  r = await choose(dev, settingsScreen, 'set_thr', ['0.35']);
  check(db.settings.get('G').threshold === 0.35, 'matching strictness can be changed'); await choose(dev, settingsScreen, 'set_thr', ['0.25']);

  sim.dms.length = 0;
  r = await choose(dev, cardScreen(), `status:${aliceIssueId}`, ['fixed']);
  check(r.out.modal && /Mark fixed/.test(JSON.stringify(r.out.modal)), 'choosing Fixed asks for the version');
  r = await submit(dev, cardScreen(), `fixed:${aliceIssueId}`, { version: '0.13.20', text: 'Fixed in the new installer' });
  check(r.i.responses[0].type === 'deferUpdate', 'marking fixed answers first');
  check(db.issues.get(aliceIssueId).status === 'fixed' && db.issues.get(aliceIssueId).fixed_version === '0.13.20', 'fixed + version saved');
  await new Promise((res) => setTimeout(res, 20));
  check(sim.dms.some((d) => d.to === 'alice' && /0\.13\.20/.test(d.content)), 'the reporter is told which version has the fix');

  // the fix proposes a knowledge article: a draft players can't see, announced to developers, published by a person
  const draft = db.articles.forIssue(aliceIssueId);
  check(draft && draft.draft === 1 && draft.enabled === 0 && /new installer/.test(draft.body) && /0\.13\.20/.test(draft.body), 'marking fixed with a note proposes a draft article from the resolution');
  check(!db.articles.list('G', { enabledOnly: true }).some((a) => a.id === draft.id), 'a draft is not shown to players');
  const aliceTalk = hubCh.threadsList.find((t) => t.id === db.issues.get(aliceIssueId).talk_thread_id);
  const proposal = (aliceTalk?.sent ?? []).find((m) => /proposed/.test(JSON.stringify(plain(m.payload))));
  check(proposal && labelsOf(plain(proposal.payload)).join('|').includes('Publish'), "the proposal is posted in the issue's developer thread with Publish / Review / Discard");
  check(!digestCh.sent.some((m) => /proposed/.test(JSON.stringify(plain(m.payload)))), 'closing an issue posts nothing new in the hub channel itself');
  check(aliceTalk?.archived, "the closed issue's thread is archived again after the proposal");
  check(has((await press(dev, panelScreen, 'art:drafts')).out.payload, /Drafts to review/), 'the Drafts list opens');
  r = await press(dev, panelScreen, `art:dpub:${draft.id}`);
  check(db.articles.get(draft.id).enabled === 1 && db.articles.get(draft.id).draft === 0, 'Publish turns the draft into a live article');
  await submit(dev, cardScreen(), `fixed:${aliceIssueId}`, { version: '0.13.20', text: 'Fixed in the new installer' });
  check(db.articles.list('G').filter((a) => a.source_issue_id === aliceIssueId).length === 1, 'an issue never gets a second proposed article');

  // a new report on the fixed issue reopens it, and separating it puts it back
  db.settings.update('G', { cooldown_sec: 0 });
  const reopen = await submit(carol, panelScreen, 'report:install', { text: 'Problem parsing the package when I tap install on my Quest again', platform: '', version: '0.13.20', links: '' });
  check(has(reopen.out.payload, /already been fixed/) && labelsOf(reopen.out.payload).some((l) => /Still happening/.test(l)) && labelsOf(reopen.out.payload).some((l) => /That fixed it/.test(l)), 'a report that matches a fixed issue first says it was fixed, with the choice to send it anyway');
  check(db.issues.get(aliceIssueId).status === 'fixed' && !db.reports.forIssue(aliceIssueId).some((x) => x.user_id === 'carol'), 'nothing is filed until the player chooses');
  const sent = await press(carol, reopen.screen, `fxsend:${aliceIssueId}`);
  check(db.issues.get(aliceIssueId).status === 'new', 'choosing Still happening files the report and reopens the fixed issue');
  const asPlayer = () => textOf(cardOf(aliceIssueId, { dev: false, report: true, article: false, userId: 'bob' }).payload); const asDev = () => textOf(cardOf(aliceIssueId, { dev: true, report: true, article: true, userId: 'dev' }).payload);
  check(has(reopen.out.payload, /Note from the developers/) && !has(sent.out.payload, /Note from the developers/), 'the reply is shown while the issue is fixed, and no longer once it is reopened');
  check(!/new installer/.test(asPlayer()) && !/new installer/.test(textOf(cardOf(aliceIssueId).payload)) && /Old note/.test(asDev()) && /new installer/.test(asDev()), 'on the card only developers still see it, marked as old');
  check(!has((await press(alice, panelScreen, 'mine')).out.payload, /new installer/) && !JSON.stringify((await press(dev, cardScreen(), `note:${aliceIssueId}`)).out.modal ?? {}).includes('new installer'), 'nor in My issues or in the form for a new reply');
  const carolReport = db.reports.forIssue(aliceIssueId).find((x) => x.user_id === 'carol');
  const undo = await press(carol, sent.screen, `split:${carolReport.id}`);
  check(db.issues.get(aliceIssueId).status === 'fixed', 'separating that report puts the issue back to Fixed');
  check(/new installer/.test(asPlayer()) && !/Old note/.test(asDev()), 'and the reply is shown again');
  // reopened for real: "fixed" again doesn't repeat the old reply, and the same words sent again count as a new one
  await press(dev, cardScreen(), `stbtn:${aliceIssueId}:in_progress`); await ui.threadWorkDone();
  check(db.issues.get(aliceIssueId).status === 'in_progress' && !/new installer/.test(asPlayer()), 'a developer reopening it has the same effect');
  sim.dms.length = 0; await submit(dev, cardScreen(), `note:${aliceIssueId}`, { text: 'Fixed in the new installer' }); await ui.threadWorkDone();
  check(/new installer/.test(asPlayer()) && sim.dms.some((d) => d.to === 'alice' && /new installer/.test(d.content)), 'the same reply sent again is shown and sent');
  await press(dev, cardScreen(), `stbtn:${aliceIssueId}:new`); await submit(dev, cardScreen(), `fixed:${aliceIssueId}`, { version: '0.13.20', text: 'Fixed in the new installer' }); await ui.threadWorkDone();
  check(db.issues.get(aliceIssueId).status === 'fixed' && /new installer/.test(asPlayer()), 'a reply written while it was open stays when the issue is fixed');
  db.settings.update('G', { cooldown_sec: 60 });
}

// ================================================================= 9. knowledge articles
console.log('9. knowledge articles');
{
  let r = await press(editor, panelScreen, 'dev:menu');
  r = await press(editor, r.screen, 'dev:articles');
  check(labelsOf(r.out.payload).includes('New article'), 'the editor reaches the article manager');
  const m = await press(editor, r.screen, 'art:new');
  check(m.out.modal, 'New article opens a form');
  const created = await submit(editor, r.screen, 'art:save:new', { title: 'Why am I suspended', symptoms: 'i am suspended\nmy account is banned\nwhy am i banned', phrases: 'account suspended', body: 'Check the rules channel, then appeal.', link: 'https://example.com/appeal' });
  const art = db.articles.list('G').find((a) => a.title === 'Why am I suspended');
  check(art && art.created_by === 'editor', 'the article is saved with its author');
  check(has(created.out.payload, /Why am I suspended/), 'the article view is shown');
  // players now see it, ranked first for a matching sentence
  sim.t += 61_000; db.settings.update('G', { cooldown_sec: 0 });
  const p = await submit(bob, panelScreen, 'report:bug', { text: 'I am suspended and I do not know why, my account is banned', platform: '', version: '', area: 'Backend' });
  db.settings.update('G', { cooldown_sec: 60 });
  check(has(p.out.payload, /rules channel/) && has(p.out.payload, /example\.com\/appeal/), 'the article answer and link are shown before the report is sent');
  await press(bob, p.screen, `faqok:bug:a:${art.id}`);
  check(db.kbStats.get('G', `a:${art.id}`).shown >= 1 && db.kbStats.get('G', `a:${art.id}`).helped === 1, 'views and "that fixed it" are counted');
  // edit, disable, test, delete
  const view = await choose(editor, created.screen, 'art_pick', [String(art.id)]);
  const tog = await press(editor, view.screen, `art:tog:${art.id}`);
  check(db.articles.get(art.id).enabled === 0, 'an article can be disabled');
  const fl = await press(bob, panelScreen, 'report');
  const test = await press(editor, r.screen, 'art:test');
  check(test.out.modal, 'Test matching opens a form');
  const tr = await submit(editor, r.screen, 'art:testm', { sample: 'i keep getting banned' });
  check(has(tr.out.payload, /full list|first/), 'Test matching reports what a player would see');
  await press(editor, tog.screen, `art:tog:${art.id}`);
  const del = await press(editor, tog.screen, `art:del:${art.id}`);
  check(has(del.out.payload, /Delete/), 'delete asks to confirm');
  const gone = await press(editor, del.screen, `art:delok:${art.id}`);
  check(db.articles.get(art.id) === undefined, 'the article is deleted');
  const stranger = await press(alice, view.screen, `art:delok:${art.id}`);
  check(has(stranger.out.payload, /can only be changed by developers/), 'a player cannot delete articles');
}

// ================================================================= 9b. screenshot text → known fixes
console.log(ocr.OCR_ENABLED ? '9b. screenshot text' : '9b. screenshot text – skipped (OCR=off)');
if (ocr.OCR_ENABLED) { // with OCR switched off there is nothing to read, so the fixes below can never be suggested
  ocr.setRecognizer(async () => 'There was a problem parsing the package\n@@ ## ..\nINSTALL_FAILED_UPDATE_INCOMPATIBLE');
  db.settings.update('G', { cooldown_sec: 0 });
  const png = [{ name: 'quest error.png', url: 'https://cdn.discordapp.com/a/quest-error.png', size: 12, contentType: 'image/png' }];
  const r = await submit(carol, panelScreen, 'report:install', { text: 'my install keeps failing, see the screenshot', platform: 'Quest 3', version: '', links: '' }, png);
  check(r.i.responses.some((x) => x.type === 'editReply'), 'the report is confirmed first');
  await new Promise((res) => setTimeout(res, 100));
  const order = r.i.responses.map((x) => x.type);
  const follow = r.i.responses.find((x) => x.type === 'followUp');
  check(follow && /problem parsing|Files/i.test(JSON.stringify(plain(follow.payload))) && /read the text in your screenshot/.test(JSON.stringify(plain(follow.payload))), 'the player is privately shown the known fix that matches the text in their screenshot');
  check(order.indexOf('followUp') > order.indexOf('editReply'), 'the fix arrives after the confirmation, never before it');
  check(follow.payload.flags !== undefined, 'the suggestion is private (ephemeral)');
  const ev = db.evidence.forIssue(db.issues.list('G').find((x) => db.reports.forIssue(x.id).some((y) => y.user_id === 'carol')).id).find((e) => e.kind === 'image');
  check(ev && /INSTALL_FAILED/.test(ev.ocr_text) && !/@@/.test(ev.ocr_text), 'the text is stored with the screenshot, symbol-only junk lines removed');
  const dv = await press(dev, panelScreen, `evall:${ev.issue_id}`);
  check(/Text read from the image/.test(JSON.stringify(dv.i.responses)), 'developers see the text next to the screenshot');
  check(!/INSTALL_FAILED/.test(textOf(cardOf(ev.issue_id).payload)), 'the public card never shows text from a screenshot');

  // nothing readable (or OCR unavailable) → no suggestion, report unaffected
  ocr.setRecognizer(async () => '');
  check(db.db.prepare('SELECT trello FROM evidence ORDER BY id DESC').get().trello === null, 'without Trello an image is not marked for it');
  Object.assign(process.env, { TRELLO_KEY: 'k', TRELLO_TOKEN: 't', TRELLO_BOARD_ID: 'b' });
  check(/also go on their Trello board/.test(JSON.stringify((await press(carol, panelScreen, 'report')).out.modal ?? {})), 'with Trello the form says that images go there');
  const r2 = await submit(carol, panelScreen, 'report:bug', { text: 'weird flicker in the lobby after the update', platform: 'PC', version: '', links: '' }, png);
  check(db.db.prepare('SELECT trello FROM evidence ORDER BY id DESC').get().trello === '', '…and the image is marked for it');
  for (const k of ['TRELLO_KEY', 'TRELLO_TOKEN', 'TRELLO_BOARD_ID']) delete process.env[k];
  await new Promise((res) => setTimeout(res, 50));
  check(has(r2.out.payload, /report has been sent|added to/) && !r2.i.responses.some((x) => x.type === 'followUp'), 'a screenshot with no readable text changes nothing');
  ocr.setRecognizer(async () => { throw new Error('engine crashed'); });
  const r3 = await submit(carol, panelScreen, 'report:bug', { text: 'another unrelated hiccup with voice chat cutting out', platform: 'PC', version: '', links: '' }, png);
  await new Promise((res) => setTimeout(res, 50));
  check(has(r3.out.payload, /report has been sent|added to/), 'an OCR failure never breaks reporting');
  ocr.setRecognizer(async () => '');
  db.settings.update('G', { cooldown_sec: 60 });
}

// ================================================================= 9a. developers can't miss open problems
console.log('9a. attention');
{
  db.settings.update('G', { cooldown_sec: 0 });
  const before = digestCh.sent.length;
  await submit(bob, panelScreen, 'report:bug', { text: 'the whole game crashes and freezes my headset every time the lobby loads', platform: 'PC', version: '', links: '' });
  await new Promise((res) => setTimeout(res, 30));
  const newest = db.issues.list('G').find((x) => /whole game crashes/.test(x.title));
  const newThread = newest?.talk_thread_id && sim.registry.get(newest.talk_thread_id);
  const alert = newThread?.sent.find((m) => /New issue/.test(JSON.stringify(plain(m.payload))));
  check(alert && /alert:open:/.test(JSON.stringify(plain(alert.payload))), 'a new issue posts its alert (with an Open card button) inside its developer thread');
  check(!digestCh.sent.slice(before).some((m) => /New issue/.test(JSON.stringify(plain(m.payload)))), '…and not as a second message in the hub');
  check(alert && /<@&R_DEV>/.test(JSON.stringify(plain(alert.payload))), 'a high-priority (crash) issue pings the developer role');
  const open = db.issues.list('G').find((x) => x.status === 'new');
  const o = await press(dev, panelScreen, `alert:open:${open.id}`);
  check(o.i.responses.some((x) => x.type === 'reply'), 'a developer can open the issue straight from the alert');
  const no = await press(alice, panelScreen, `alert:open:${open.id}`);
  check(/developer/i.test(JSON.stringify(no.i.responses)), 'a player pressing that button is refused');
  const panel = ui.panelPayload('G');
  check(/only for bugs[^]*can't help with install issues/.test(textOf(plain(panel))) && embedChars(plain(panel).embeds) <= 4096, 'the panel says it is not for install issues');
  check(!/attention|Developer/.test(JSON.stringify(plain(panel))), 'the public panel says nothing about the developer tools');
  const waitingN = db.issues.list('G').filter((x) => x.status === 'new').length;
  const closedN = db.issues.list('G').filter((x) => ['fixed', 'cannot_reproduce', 'wont_fix'].includes(x.status)).length;
  const workingN = db.issues.list('G').filter((x) => x.status === 'in_progress').length;
  const kbN = db.articles.list('G').filter((a) => !a.draft).length;
  const panelText = JSON.stringify(plain(panel));
  check(panelText.includes(`**${waitingN}** new – not started yet`) && !/seen by/.test(panelText) && panelText.includes(`**${workingN}** being fixed`) && panelText.includes(`**${closedN}** closed`), `the panel shows ${waitingN} new, ${workingN} being fixed and ${closedN} closed`);
  check(panelText.includes(`**${kbN}** written by the team`) && panelText.includes(`**${KB.length}** built-in answers`), `the panel shows ${kbN} stored knowledge articles`);
  const menu = await press(dev, panelScreen, 'dev:menu');
  check(has(menu.out.payload, /Needs attention/) && labelsOf(menu.out.payload).some((l) => /Board \(\d+ new\)/.test(l)), 'the developer menu says what needs attention and the Board button shows the new count');
  db.settings.update('G', { cooldown_sec: 60 });
}

// ================================================================= 10. duplicates, merge, board, digest, export, backup
console.log('10. dev tools');
{
  const { fileReport } = await import('./service.js');
  fileReport({ guildId: 'G', userId: 'x1', threshold: 0.99, text: 'Arena crashes with a black screen when joining on Quest 3 headset' });
  if (process.env.COMPARE) { const t = Date.now() + 1; Date.now = () => t; }
  fileReport({ guildId: 'G', userId: 'x2', threshold: 0.99, text: 'Arena crashes with a black screen when joining the match on Quest 3' });
  const [i1, i2] = db.issues.list('G').filter((x) => x.kind === 'bug').slice(0, 2);
  for (const x of [i1, i2]) await (await import('./service.js')).syncMessage(client, x, 'issues');
  let r = await press(dev, panelScreen, 'dev:dups');
  check(has(r.out.payload, /same problem/), 'the duplicate review shows a pair');
  const pairBtns = buttonsOf(r.out.payload).map((c) => c.custom_id);
  const keep = pairBtns.find((x) => x?.startsWith('dupk:'));
  const k = await press(dev, r.screen, keep);
  check(k.i.responses[0].type === 'deferUpdate', 'a duplicate decision answers first');
  r = await press(dev, panelScreen, 'dev:board');
  check(r.out.payload.embeds.length === 2 && embedChars(r.out.payload.embeds) <= 6000, 'the board shows its two columns sets within limits');
  r = await press(dev, r.screen, 'board:mine');
  check(has(r.out.payload, /Your cards/), '"Only mine" filters the board');
  {
    const cfgB = db.settings.get('G');
    const liveMsg = sim.registry.get(cfgB.board_channel_id).messages.map.get(cfgB.board_message_id);
    const live = { payload: plain(liveMsg.payload), ephemeral: false, id: liveMsg.id };
    const rf = await press(dev, live, 'board:refresh');
    check(rf.out.type === 'update' && rf.out.payload.embeds?.length === 2, 'Refresh on the live board redraws the board message itself instead of opening a private copy');
    const mine = await press(dev, live, 'board:mine');
    check(mine.out.type === 'reply' && has(mine.out.payload, /Your cards/), '"Only mine" on the live board answers privately, leaving the shared board alone');
  }
  // the hub can be removed by clearing the channel menu, and chosen again
  const settingsAgain = (await press(dev, panelScreen, 'dev:settings')).screen;
  const oldBoard = db.settings.get('G').board_message_id;
  r = await choose(dev, settingsAgain, 'set_devch', [], 'channelselect');
  check(!db.settings.get('G').dev_channel_id && !db.settings.get('G').board_channel_id && has(r.out.payload, /not set/), 'clearing the hub menu removes the hub');
  check(!digestCh.messages.map.has(oldBoard) && r.i.responses.some((x) => x.type === 'followUp' && /hub removed/.test(JSON.stringify(x.payload))), '…deletes the live board and says what that means');
  r = await choose(dev, r.screen, 'set_devch', ['digest'], 'channelselect');
  check(db.settings.get('G').board_channel_id === 'digest' && db.settings.get('G').board_message_id, '…and it can be chosen again');
  r = await choose(dev, r.screen, 'set_auto', ['1']);
  check(db.settings.get('G').auto_merge === 1 && has(r.out.payload, /Automatic merging: \*\*on\*\*/), 'automatic merging can be switched on from Settings');
  r = await choose(dev, r.screen, 'set_auto', ['0']);
  check(db.settings.get('G').auto_merge === 0 && has(r.out.payload, /Automatic merging: \*\*off\*\*/), '…and off again');
  r = await press(dev, panelScreen, 'dev:digest');
  check(has(r.out.payload, /digest was posted/) && digestCh.sent.filter((m) => !/proposed|New issue|Reopened|Developer board/.test(JSON.stringify(plain(m.payload)))).length === 1, 'the digest is posted to the digest channel');
  r = await press(dev, panelScreen, 'dev:export');
  check(r.i.responses[0].type === 'deferReply' && has(r.out.payload, /user IDs/), 'the export answers first and warns it contains user IDs');
  r = await press(dev, panelScreen, 'dev:backup');
  check(has(r.out.payload, /Backup saved/), 'a backup can be made on demand');
  // merge i2 into i1 from the issue card
  const c2 = cardOf(i2.id);
  const mergedUsers = [...new Set(db.reports.forIssue(i2.id).map((x) => x.user_id))].filter((u) => !db.reports.forIssue(i1.id).some((x) => x.user_id === u) && !db.prefs.dmOff(u));
  db.issues.setStatus(i1.id, 'fixed', null, '9.9.9'); db.issues.setNote(i1.id, 'Reinstall the launcher', null);
  sim.dms.length = 0;
  r = await press(dev, c2, `merge:${i2.id}`);
  check(has(r.out.payload, /asked to confirm/), 'the merge menu says a confirmation follows');
  r = await choose(dev, r.screen, `mergeto:${i2.id}`, [String(i1.id)]);
  check(has(r.out.payload, /Merge #\d+ into #\d+\?/) && labelsOf(r.out.payload).includes('Yes, merge them') && db.issues.get(i2.id), 'picking the issue to keep asks to confirm – nothing is merged yet');
  check(has(r.out.payload, /is messaged that it is \*\*Fixed\*\* in/), '…and says the merged players will be told the fix');
  const back = await press(dev, r.screen, `mergeno:${i2.id}`);
  check(buttonsOf(back.out.payload).some((c) => c.custom_id === `mergeto:${i2.id}`) && db.issues.get(i2.id), '"Pick another issue" returns to the menu, still nothing merged');
  const cancel = await press(dev, r.screen, 'mergecancel');
  check(has(cancel.out.payload, /Nothing was merged/) && db.issues.get(i2.id), 'Cancel merges nothing');
  r = await press(dev, r.screen, `mergeok:${i2.id}:${i1.id}`);
  await new Promise((res) => setTimeout(res, 50));
  check(mergedUsers.length > 0 && mergedUsers.every((u) => sim.dms.some((d) => d.to === u && /merged into/.test(d.content) && /now fixed/.test(d.content) && /9\.9\.9/.test(d.content) && /Reinstall the launcher/.test(d.content))), 'people merged into an already fixed issue are told the fix, version and developer note');
  db.issues.setStatus(i1.id, 'new', null);
  check(db.issues.get(i2.id) === undefined && r.i.responses[0].type === 'deferUpdate', 'merge works (answering first)');
  check(issuesCh.threadsList.length === 0 && issuesCh.sent.length === 0, 'merging posts nothing in the channel');

  // remove a report: pick it, then confirm (the confirmation says when the whole issue would go)
  db.settings.update('G', { cooldown_sec: 0 });
  const spamR = await submit(carol, panelScreen, 'report:bug', { text: 'buy cheap cosmetics at totally-legit-site dot com, best prices for echo skins', platform: '', version: '', links: '' });
  const spamRep = db.reports.forGuild('G').find((x) => /totally-legit-site/.test(x.text));
  const spam = spamRep && db.issues.get(spamRep.issue_id);
  check(spam && has(spamR.out.payload, /report has been sent/) && db.reports.stats(spam.id).total === 1, `a spam report made its own issue (${textOf(spamR.out.payload).slice(0, 60)})`);
  db.settings.update('G', { cooldown_sec: 60 });
  r = await press(dev, cardOf(spam.id), `rmrep:${spam.id}`);
  check(r.i.responses[0].type === 'deferReply' && buttonsOf(r.out.payload).some((c) => c.custom_id === `rmsel:${spam.id}`), 'Remove a report opens the picker (answering first)');
  const spamReport = db.reports.forIssue(spam.id)[0];
  r = await choose(dev, r.screen, `rmsel:${spam.id}`, [String(spamReport.id)]);
  check(has(r.out.payload, /Remove this report/) && has(r.out.payload, /whole issue #\d+ is deleted/) && db.reports.get(spamReport.id), 'picking a report asks to confirm and warns the issue goes with it – nothing removed yet');
  const kept = await press(dev, r.screen, 'rmcancel');
  check(has(kept.out.payload, /Nothing was removed/) && db.reports.get(spamReport.id), 'Cancel removes nothing');
  const again = await press(dev, r.screen, `rmpick:${spam.id}`);
  check(again.i.responses[0].type === 'deferUpdate' && buttonsOf(again.out.payload).some((c) => c.custom_id === `rmsel:${spam.id}`), '"Pick another report" returns to the picker');
  r = await press(alice, r.screen, `rmok:${spam.id}:${spamReport.id}`);
  check(has(r.out.payload, /developers only/) && db.reports.get(spamReport.id), 'a player cannot press the final remove button');
  r = await press(dev, r.screen, `rmok:${spam.id}:${spamReport.id}`);
  check(has(r.out.payload, /issue was deleted too/) && !db.reports.get(spamReport.id) && !db.issues.get(spam.id), 'confirming removes the report and the now-empty issue');
}

// ================================================================= 11. withdraw & erase my data
console.log('11. withdraw and erase');
{
  const bobsIssue = db.issues.list('G').find((x) => db.reports.forIssue(x.id).some((r) => r.user_id === 'bob'));
  const bobRep = db.reports.forIssue(bobsIssue.id).find((r) => r.user_id === 'bob');
  let r = await press(bob, panelScreen, `wd:${bobRep.id}`);
  check(has(r.out.payload, /Take back your report|already working/), 'withdraw asks for confirmation (or explains why it cannot)');
  const priv = await press(bob, panelScreen, 'legal:privacy');
  check(has(priv.out.payload, /Data & privacy/) && labelsOf(priv.out.payload).includes('Delete my data'), 'the privacy notice offers Delete my data');
  const ask = await press(bob, priv.screen, 'legal:erase');
  check(has(ask.out.payload, /can't be undone/), 'erasing asks for confirmation');
  const done = await press(bob, ask.screen, 'legal:eraseok');
  check(has(done.out.payload, /Done/), 'erasing confirms');
  check(db.reports.byUser('G', 'bob').length === 0, 'none of bob\'s reports remain');
  const terms = await press(bob, panelScreen, 'legal:terms');
  check(has(terms.out.payload, /Terms of use/), 'the terms are available');
  check(labelsOf((await press(bob, panelScreen, 'legal:privacy')).out.payload).includes('Terms of use'), 'the terms are reached from the Data & privacy screen');
  { // the redesigned screens: few buttons, the rest behind one menu
    const panel = plain(ui.panelPayload('G'));
    check(panel.components.length === 2 && panel.components[0].components.length === 5 && panel.components[1].components.length === 1, 'the public panel has five buttons and Settings');
    { const own = await press(alice, panelScreen, 'settings'); for (const [id, file] of [['legal:privacy', /PRIVACY\.md/], ['legal:terms', /TERMS\.md/]]) check(buttonsOf((await press(alice, own.screen, id)).out.payload).some((c) => file.test(c.url ?? '')), `Settings leads to the full text (${id})`); }
    const menu = await press(dev, panelScreen, 'dev:menu');
    check(labelsOf(menu.out.payload).filter(Boolean).length === 5 && buttonsOf(menu.out.payload).some((c) => c.custom_id === 'dev:tools'), 'the developer menu is five buttons plus a More tools menu');
    const viaTools = await choose(dev, menu.screen, 'dev:tools', ['dev:threads']);
    check(has(viaTools.out.payload, /thread/i) && viaTools.out.type === 'update', 'a More tools choice opens that tool in place');
    check((await choose(alice, menu.screen, 'dev:tools', ['dev:threads'])).out.payload && has((await choose(alice, menu.screen, 'dev:tools', ['dev:threads'])).out.payload, /developers only/i), 'More tools is refused to players like the buttons were');
    const anyId = db.issues.list('G')[0].id;
    const viaMore = await choose(dev, cardOf(anyId), `more:${anyId}`, ['history']);
    check(has(viaMore.out.payload, /History/), 'a More… choice on a card works like the button it replaced');
    const title = await choose(dev, cardOf(anyId), `more:${anyId}`, ['retitle']);
    check(!!title.out.modal, 'More… → Edit title / category opens its form');
    check((await choose(dev, cardOf(anyId), `more:${anyId}`, ['status'])).i.responses[0].type === 'deferUpdate', 'an unknown More… choice does nothing');
    const boardNow = await press(dev, panelScreen, 'dev:board');
    check(!buttonsOf(boardNow.out.payload).some((c) => c.custom_id === 'bfm'), 'the board no longer has a Move a card menu');
    const known = await press(alice, panelScreen, 'browse');
    check(!buttonsOf(known.out.payload).some((c) => c.custom_id?.startsWith('bfo:')), "players don't get the who's-on-it filter in Known issues");
    check(buttonsOf((await press(dev, panelScreen, 'browse')).out.payload).some((c) => c.custom_id?.startsWith('bfo:')), '…developers do');
  }
}

// ================================================================= 12. robustness
console.log('12. robustness');
{
  // two people report the same new problem at the same moment → still one issue
  db.settings.update('G', { cooldown_sec: 0 });
  const issuesBefore = db.issues.list('G').length;
  const text = 'Spectator camera jitters badly whenever the disc is near the goal in arena';
  if (process.env.COMPARE) for (const who of [carol, alice]) await submit(who, panelScreen, 'report:bug', { text, platform: '', version: '', links: '' });
  else await Promise.all([carol, alice].map((who) => submit(who, panelScreen, 'report:bug', { text, platform: '', version: '', links: '' })));
  check(db.issues.list('G').length === issuesBefore + 1, 'two simultaneous matching reports make ONE issue');
  check(issuesCh.threadsList.length === 0 && issuesCh.sent.length === 0, 'and nothing is posted in the channel');

  // stale buttons (things that were deleted since the menu was drawn) fail politely
  for (const [kind, id, who, values] of [['button', 'evall:99999', dev], ['button', 'follow:99999', alice], ['select', 'status:99999', dev, ['in_progress']], ['button', 'assign:99999', dev],
    ['button', 'wd:99999', alice], ['button', 'rematch:99999', alice], ['button', 'edit:99999', alice], ['button', 'split:99999', alice], ['button', 'keep:99999', alice],
    ['button', 'trk:99999', alice], ['select', 'mine_view', alice, ['99999']], ['select', 'bfv', alice, ['99999']], ['button', 'art:edit:99999', dev], ['button', 'dupm:99999:99998', dev],
    ['select', 'faq:bug', alice, ['kb:does_not_exist']], ['button', 'history:99999', alice], ['button', 'mkart:99999', dev]]) {
    const r = kind === 'select' ? await choose(who, panelScreen, id, values) : await press(who, panelScreen, id);
    check(r.out.responded && !/TypeError|undefined|Cannot read/.test(textOf(r.out.payload)), `a stale ${id} gets a polite answer, not a crash`);
  }

  // the bot being too slow: every Discord call 2 s → handlers that did work before answering would be late
  sim.LATENCY = 2000;
  const slow = await choose(dev, cardOf(aliceIssueId), `prio:${aliceIssueId}`, ['high']);
  check(slow.i.ackAfterMs <= 3000, 'even on a very slow network a priority change is acknowledged in time');
  sim.LATENCY = 700;
}

// ================================================================= 12b. security and unusual input
console.log('12b. security and unusual input');
{
  const before = JSON.stringify(db.settings.get('G'));
  const setupAs = (who, devRole = { id: ROLE.dev }) => interaction({ kind: 'command', commandName: 'setup', who, channel: panelCh,
    options: { issues_channel: issuesCh, dev_role: devRole } });
  let out = await run(setupAs(alice), '/setup by a player');
  check(has(out.payload, /Manage Server/), 'a player cannot run /setup even if Discord lets them see the command');
  out = await run(setupAs(dev), '/setup by a developer without Manage Server');
  check(has(out.payload, /Manage Server/), 'a developer role alone is not enough to run /setup');
  check(JSON.stringify(db.settings.get('G')) === before, 'a refused /setup changed nothing');
  out = await run(setupAs(admin, { id: 'G' }), '/setup with @everyone as the developer role');
  check(has(out.payload, /@everyone.*can't be the developer/), '@everyone cannot be chosen as the developer role');
  check(JSON.stringify(db.settings.get('G')) === before, '…and nothing changed');

  check(Array.isArray(client.options.allowedMentions?.parse) && client.options.allowedMentions.parse.length === 0, 'the bot cannot ping anyone by accident (@everyone in a title, etc.)');

  const listAdmin = person('listadmin', { roles: [ROLE.dev] }); listAdmin.rolesAsList = true;
  let r = await press(listAdmin, panelScreen, 'dev:menu');
  check(labelsOf(r.out.payload).includes('Bot settings') && buttonsOf(r.out.payload).some((c) => c.custom_id === 'dev:tools'), 'roles supplied as a plain list of ids still make someone a developer');

  const dm = interaction({ kind: 'command', commandName: 'setup', who: admin, channel: panelCh, guildId: null });
  await handleInteraction(dm);
  check(dm.responses.length === 1 && /inside a server/.test(JSON.stringify(dm.responses[0].payload)), 'using the command in a private message gets a polite answer, not silence');

  // unusual report text: mentions, emoji at the cut-off, very long words, other languages
  db.settings.update('G', { cooldown_sec: 0 });
  const odd = [
    '@everyone @here <@&123> this is a test of mentions in a report title that should never ping anybody at all',
    `${'x'.repeat(86)}😀😀😀😀 emoji sits right where the title gets cut`,
    `${'verylongwordwithoutspaces'.repeat(12)} and some more words after it`,
    'El juego se cierra cuando entro en la arena con mi Quest, la música desaparece también',
    '日本語のテキストだけのレポートです。ゲームが起動しません。',
    '```code block``` and **bold** and [link](https://example.com) and `ticks` all in one report body',
  ];
  for (const text of odd) {
    const res = await submit(carol, panelScreen, 'report:bug', { text, platform: '', version: '', links: '' });
    check(has(res.out.payload, /report has been|similar issue/), `an unusual report is accepted: ${text.slice(0, 30)}…`);
  }
  { // the player sees the confirmation before the developer thread is made or written in
    const send = (customId, who, text, screen = panelScreen) => callsBeforeResult(interaction({ kind: 'modal', customId, who, fields: { text, platform: '', version: '', links: '' }, screen, channel: panelCh }));
    const a = await send('report:bug', person('rey', { roles: [ROLE.users] }), 'Gondola ride above the mountains spins upside down forever');
    const made = db.issues.list('G').find((x) => /Gondola/.test(x.title));
    const thread = sim.registry.get(made?.talk_thread_id);
    const says = (re) => thread?.sent.filter((m) => re.test(JSON.stringify(plain(m.payload)))).length;
    check(a.before === 0 && a.after > 0 && says(/New issue/) === 1, `a new report is confirmed first, then gets its thread and alert (${a.before} calls before, ${a.after} after)`);
    const b = await send('report:bug', person('sol', { roles: [ROLE.users] }), 'Gondola ride above the mountains spins upside down');
    check(b.before === 0 && b.after > 0 && says(/New report added/) === 1, `a report that joins an issue is confirmed first, then posted in the thread (${b.before} calls before, ${b.after} after)`);
    const c = await send(`plus:${made?.id}`, person('tam', { roles: [ROLE.users] }), 'the gondola does it for me too', cardOf(made.id));
    check(c.before === 0 && c.after > 0 && says(/I have this too/) === 1, `"I have this too" is confirmed first, then posted in the thread (${c.before} calls before, ${c.after} after)`);
  }
  for (const it of db.issues.list('G')) {
    check(!/\ud[89ab][0-9a-f]{2}(?!\ud[c-f])/i.test(JSON.stringify(plain(renderIssue(it)))), 'no half-emoji ended up in a card');
  }
}

// ================================================================= 12c. "is it fixed for you?" in a private message
console.log('12c. fixed? / still broken');
{
  const { fileReport } = await import('./service.js');
  const it = fileReport({ guildId: 'G', userId: 'alice', threshold: 0.99, text: 'Trampoline in the training hall launches me through the ceiling' }).issue;
  db.watchers.add?.(it.id, 'bob');
  const inDm = async (who, screen, customId, fields) => {
    const i = interaction({ kind: fields ? 'modal' : 'button', customId, who, fields, screen, guildId: null });
    const out = await run(i); return { i, out };
  };
  const fix = async (version) => { sim.dms.length = 0; await submit(dev, cardOf(it.id), `fixed:${it.id}`, { version, text: '' }); await new Promise((res) => setTimeout(res, 20)); const dm = sim.dms.find((d) => d.to === 'alice'); return { payload: dm.payload, ephemeral: false, id: 'DM' }; };
  let dm = await fix('1.5');
  check(labelsOf(dm.payload).join() === "Yes, it's fixed,Still broken", 'the "now fixed" message asks if it is fixed for them');
  let r = await inDm(carol, dm, `dmno:${it.id}`);
  check(!r.out.modal && db.issues.get(it.id).status === 'fixed', 'someone who never reported it cannot reopen it');
  r = await inDm(alice, dm, `dmok:${it.id}`);
  check(/now fixed/.test(textOf(r.out.payload)) && /glad it works/.test(textOf(r.out.payload)) && !buttonsOf(r.out.payload).length, 'Yes: thanked, the message stays and the buttons go');
  check(db.events.confirmed(it.id) === 1 && db.issues.get(it.id).status === 'fixed', '…and it is counted');
  r = await inDm(alice, dm, `dmno:${it.id}`);
  check(r.out.modal, 'Still broken opens a short form');
  r = await inDm(alice, dm, `dmno:${it.id}`, { text: 'It now launches me through the floor', version: '1.5' });
  check(r.i.responses[0].type === 'deferUpdate' && /open again/.test(textOf(r.out.payload)) && !buttonsOf(r.out.payload).length, '…which answers at once and confirms');
  check(db.issues.get(it.id).status === 'new' && db.reports.forIssue(it.id).some((x) => /through the floor/.test(x.text) && x.version === '1.5'), 'the issue is open again, with what they wrote');
  const n = db.reports.forIssue(it.id).length;
  r = await inDm(alice, dm, `dmno:${it.id}`, { text: 'again', version: '' });
  check(/already open again/.test(textOf(r.out.payload)) && db.reports.forIssue(it.id).length === n, 'an old message does nothing twice');
  dm = await fix('1.6');
  check(db.events.confirmed(it.id) === 0, 'a new fix starts counting again');
  await inDm(alice, dm, `dmno:${it.id}`, { text: '', version: '' });
  check(db.issues.get(it.id).status === 'new', 'the details are optional');
  r = await inDm(alice, dm, 'report');
  check(/only works inside a server/.test(textOf(r.out.payload)), 'other buttons still do not work in private messages');

  console.log('12c2. answering a developers\' message in private');
  {
    const own = fileReport({ guildId: 'G', userId: 'alice', threshold: 0.99, text: 'Gravity gun beam points sideways in the arcade corner' }).issue;
    const note = async (issue, text) => { sim.dms.length = 0; await ui.applyTrelloReply(db.issues.get(issue.id), text); const d = sim.dms.find((x) => x.to === 'alice'); return { payload: d.payload, ephemeral: false, id: 'DM2' }; };
    const status = (issue) => db.issues.get(issue.id).status;
    let m = await note(own, 'Which hand is it?');
    check(labelsOf(m.payload).join() === "Reply,It's solved – close it", 'a message from the developers can be answered or the bug closed');
    let a = await inDm(alice, m, `dmre:${own.id}`);
    check(a.out.modal, 'Reply opens a form');
    a = await inDm(alice, m, `dmre:${own.id}`, { text: 'The left hand\nonly' });
    check(/You replied/.test(textOf(a.out.payload)) && /> only/.test(textOf(a.out.payload)) && /Which hand/.test(textOf(a.out.payload)) && labelsOf(a.out.payload).includes('Reply'), 'the reply is shown under the question, and they can reply again');
    check(db.replies.latest(own.id)?.text === 'The left hand\nonly' && db.reports.forIssue(own.id).length === 1, 'it is kept as an answer, not as another report');
    check(/Latest answer from a player/.test(JSON.stringify(cardOf(own.id, { dev: true, userId: 'dev' }).payload)) && !/left hand/.test(JSON.stringify(cardOf(own.id, { dev: false, report: true, userId: 'bob' }).payload)) && !/left hand/.test(JSON.stringify(cardOf(own.id).payload)), 'developers see it on the issue, other players do not');
    a = await inDm(alice, m, `dmre:${own.id}`, { text: 'and another thing' });
    check(/was not sent/.test(textOf(a.out.payload)) && /another thing/.test(textOf(a.out.payload)), 'answers cannot be sent in a flood, and the text is not lost');
    a = await inDm(carol, m, `dmcl:${own.id}`, { text: 'mine now' });
    check(status(own) === 'new' && db.replies.latest(own.id).user_id === 'alice', 'a stranger can neither close nor answer');
    db.watchers.add(own.id, 'bob');
    a = await inDm(bob, m, `dmcl:${own.id}`, { text: '' });
    check(status(own) === 'new' && /stays open/.test(textOf(a.out.payload)), 'someone who only follows it cannot close it');
    a = await inDm(alice, m, `dmcl:${own.id}`);
    check(/close the bug/.test(JSON.stringify(a.out.modal)), 'closing asks first'); check(status(own) === 'new', '…and nothing has changed yet');
    sim.dms.length = 0;
    a = await inDm(alice, m, `dmcl:${own.id}`, { text: 'Reinstalling helped' });
    await new Promise((res) => setTimeout(res, 20));
    check(status(own) === 'fixed' && /bug is closed/.test(textOf(a.out.payload)) && !buttonsOf(a.out.payload).length && a.i.responses[0].type === 'deferUpdate', 'the only reporter can close it');
    check(!sim.dms.some((d) => d.to === 'alice') && sim.dms.some((d) => d.to === 'bob' && /closed by the player/.test(d.content)), 'they are not messaged about their own action; followers are');
    check(!db.issues.get(own.id).handled_by, 'and it does not say a developer did it');
    a = await inDm(alice, m, `dmcl:${own.id}`);
    check(!a.out.modal && /already closed/.test(textOf(a.out.payload)), 'an old button says it is already closed');

    db.issues.setStatus(own.id, 'new', null); db.reports.add(own.id, 'carol', 'I have this too', null, null);
    m = await note(own, 'Better now?');
    check(labelsOf(m.payload).includes("It's solved for me"), 'with more players the button says it is only for them');
    a = await inDm(alice, m, `dmcl:${own.id}`, { text: '' });
    check(status(own) === 'new' && db.replies.latest(own.id).kind === 'solved' && /other players/.test(textOf(a.out.payload)) && labelsOf(a.out.payload).join() === 'Reply', 'it stays open for the others');
    const { eraseUser } = await import('./service.js');
    db.replies.add(own.id, 'carol', 'reply', 'carol words'); await eraseUser(client, 'G', 'carol');
    check(!db.db.prepare("SELECT 1 FROM replies WHERE user_id = 'carol'").get() && db.db.prepare("SELECT 1 FROM replies WHERE user_id = 'alice'").get(), 'erasing your data removes your answers only');
    db.issues.setStatus(own.id, 'wont_fix', 'dev');
  }

  { // withdrawing: a developer started on it after the question was asked
    const it = fileReport({ guildId: 'G', userId: 'alice', threshold: 0.99, text: 'Confetti cannon never fires after the final goal' }).issue; const rep = db.reports.byUser('G', 'alice')[0];
    const a = await press(alice, cardOf(it.id), `wd:${rep.id}`); db.issues.setOwner(it.id, 'dev');
    const b = await press(alice, a.screen, `wdok:${rep.id}`);
    check(db.issues.get(it.id) && has(b.out.payload, /already working/), 'an issue somebody works on is not deleted by an old button');
    db.reports.delete(rep.id); db.issues.delete(it.id);
  }
  { // erasing also cleans the developer thread
    const { eraseUser, postTalkHistory } = await import('./service.js'); const th = new S.FakeThread('scrub', 'New · #1 Zebra', issuesCh); sim.registry.set('scrub', th);
    const it = fileReport({ guildId: 'G', userId: 'zed', threshold: 0.99, text: 'Zebra stripes cover the whole scoreboard' }).issue; db.reports.add(it.id, 'yan', 'Scoreboard is striped for me', null, null); db.issues.setTalkThread(it.id, 'scrub');
    const { talkIntro, talkReport } = await import('./service.js'); await th.send(talkIntro(db.issues.get(it.id))); await postTalkHistory(client, it); await talkReport(client, it, { label: 'Edited', userId: 'zed', text: 'Zebra words' }); await th.send('a developer line');
    const fakeDev = await th.send('Zebra, says a developer'); fakeDev.author = { id: 'dev' };
    await eraseUser(client, 'G', 'zed');
    const left = [...th.messages.map.values()]; const bots = left.filter((m) => m.author.id === 'bot').map((m) => textOf(plain(m.payload))).join('\n');
    check(!/Zebra|<@zed>/.test(bots + th.name), `the bot leaves nothing of an erased player in the thread: ${bots}`);
    check(/<@yan>/.test(bots) && /a developer line/.test(bots) && left.includes(fakeDev), 'the other player and the developers keep their messages');
    db.issues.setStatus(it.id, 'wont_fix', 'dev');
  }

  console.log('12d. search, Trello handlers');
  r = await press(alice, panelScreen, 'browse');
  check(labelsOf(r.out.payload).includes('Search'), 'Known issues has a search button');
  check((await press(alice, r.screen, 'bfq:open|-|-')).out.modal, '…which opens a form');
  let s = await submit(alice, r.screen, 'bfq:open|-|-', { q: 'TRAMPOLINE ceiling' });
  const found = (x) => buttonsOf(x.out.payload).find((c) => c.custom_id?.startsWith('bfv:'));
  check(found(s)?.options.map((o) => o.value).join() === String(it.id) && s.out.type === 'update', 'it finds the issue with all the words');
  check(found(await submit(alice, r.screen, 'bfq:open|-|-', { q: 'floor' }))?.options.some((o) => o.value === String(it.id)), '…also words from the reports');
  check(found(await submit(alice, r.screen, 'bfq:open|-|-', { q: `#${it.id}` }))?.options.length === 1, '…and an issue number');
  const typo = await submit(alice, r.screen, 'bfq:open|-|-', { q: 'trampolene' });
  check(found(typo)?.options[0].value === String(it.id) && /come close/.test(textOf(typo.out.payload)), 'a typo still finds it, and says so');
  check(/nothing found/.test(textOf((await submit(alice, r.screen, 'bfq:open|-|-', { q: 'zzzzqqq' })).out.payload)), 'nothing found is said plainly');
  const card = await choose(alice, s.screen, found(s).custom_id, [String(it.id)]);
  const backBtn = buttonsOf(card.out.payload).find((c) => c.custom_id?.startsWith('bfp:'));
  check(/TRAMPOLINE/.test(textOf((await press(alice, card.screen, backBtn.custom_id)).out.payload)), 'Back returns to the search');
  s = await submit(alice, s.screen, 'bfq:-|-|-', { q: ' | ' });
  check(!/🔎 \*\*“/.test(textOf(s.out.payload)), 'an empty search shows everything');

  sim.dms.length = 0;
  await ui.applyTrelloTitle(db.issues.get(it.id), 'Trampoline throws players out of the map'); await ui.threadWorkDone();
  check(db.issues.get(it.id).title === 'Trampoline throws players out of the map' && sim.dms.length === 0, 'a rename on Trello changes the title and messages nobody');
  let answer = await ui.applyTrelloReply(db.issues.get(it.id), 'Try the beta\nand tell us'); await ui.threadWorkDone();
  const got = sim.dms.find((d) => d.to === 'alice');
  check(/Sent to \d player/.test(answer) && />\s*Try the beta\n> and tell us/.test(got?.content ?? '') && db.issues.get(it.id).dev_note === 'Try the beta\nand tell us', 'a reply on Trello reaches the players and the issue');
  sim.dms.length = 0; answer = await ui.applyTrelloReply(db.issues.get(it.id), 'Try the beta\nand tell us');
  check(/nobody was messaged again/.test(answer) && sim.dms.length === 0, 'the same reply is not sent twice');
}

// ================================================================= 13. crawler: press every reachable control
console.log('13. crawling every button, menu option and form');
const SKIP = [/^legal:eraseok/, /^wdok:/, /^art:delok:/, /^dupm:/, /^mergeok:/, /^rmok:/, /^split:/, /^sameok:/, /^dev:backup/, /^dev:export/, /^dev:digest/, /^board:/, /^set_/];
const FIELD = (c) => {
  if (c.type === 19) return null;
  const min = c.min_length ?? 0;
  return (c.value && c.value.length >= min ? c.value : 'Sample text for testing this form properly').padEnd(min, 'x').slice(0, c.max_length ?? 4000);
};
async function crawl(who, name) {
  const seen = new Set(); const screens = new Set();
  // start from the public panel AND from a public issue card (so every card button is pressed as every kind of user)
  const queue = [{ screen: panelScreen, depth: 0 }, { screen: cardOf(db.issues.list('G')[0].id), depth: 0 }];
  let pressed = 0;
  while (queue.length) {
    const { screen, depth } = queue.shift();
    for (const c of buttonsOf(screen.payload)) {
      if (!c.custom_id || c.style === 5) continue;
      const isMore = /^(dev:tools|art:more|more:)/.test(c.custom_id);
      const targets = c.type === 3 ? (c.options ?? []).slice(0, isMore ? 25 : 3).map((o) => o.value) : c.type === 5 ? ['bob'] : [null];
      for (const value of targets) {
        const key = `${name}|${screen.id}|${c.custom_id}|${value}`;
        const loose = `${name}|${c.custom_id}|${value}`;
        if (seen.has(key) || seen.has(loose) || SKIP.some((re) => re.test(c.custom_id) || (isMore && re.test(String(value))))) continue;
        seen.add(key); seen.add(loose); pressed++;
        const i = interaction({ kind: c.type === 3 ? 'select' : c.type === 8 ? 'channelselect' : c.type === 5 ? 'userselect' : 'button', customId: c.custom_id, who, values: value ? [value] : undefined, screen, channel: panelCh });
        const out = await run(i, `${name}: ${c.custom_id}${value ? ` = ${value}` : ''}`);
        let next = nextScreen(screen, i, out);
        if (out.modal) {
          const comps = plain(out.modal).components.map((x) => x.component ?? x.components?.[0]);
          const fields = Object.fromEntries(comps.filter((x) => x && (x.type === 4 || x.type === 3)).map((x) => [x.custom_id, x.type === 3 ? x.options[0].value : FIELD(x)]));
          if (!/^(report:|faqq:)/.test(out.modal.custom_id)) {
            const mi = interaction({ kind: 'modal', customId: out.modal.custom_id, who, fields, screen, channel: panelCh });
            const mo = await run(mi, `${name}: form ${out.modal.custom_id}`);
            next = nextScreen(screen, mi, mo);
          }
        }
        const sig = JSON.stringify([textOf(next.payload).slice(0, 200), buttonsOf(next.payload).map((x) => x.custom_id)]);
        if (next.payload && depth < 5 && !screens.has(sig)) { screens.add(sig); queue.push({ screen: next, depth: depth + 1 }); }
      }
    }
  }
  return pressed;
}
const counts = {};
db.settings.update('G', { cooldown_sec: 0 });
for (const [who, name] of [[outsider, 'outsider'], [alice, 'player'], [editor, 'editor'], [dev, 'developer']]) counts[name] = await crawl(who, name);

// ================================================================= result
console.error = realError;
const unexpected = logged.filter((l) => /Unhandled|TypeError|ReferenceError|Cannot read|is not a function|failed because of an unexpected|Updating the developer thread/.test(l));
for (const l of unexpected) failures.push(`unexpected error in the log: ${l.slice(0, 220)}`);
console.log(`\nran ${interactions} interactions · slowest acknowledgement ${worstAck} ms (limit 3000) · pressed ${Object.entries(counts).map(([k, v]) => `${v} controls as ${k}`).join(', ')}`);
if (failures.length) {
  console.log(`\n${failures.length} PROBLEM${failures.length === 1 ? '' : 'S'}:`);
  for (const f of failures) console.log(`  ✗ ${f}`);
  process.exit(1);
}
console.log('End-to-end test passed.');
process.exit(0); // the program is still running
