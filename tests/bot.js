// Runs the bot (built with `--features testing`) against the pretend Discord in sim.js and a pretend Trello, for e2e.js and trello.test.js.
// The bot is a separate program: it makes real HTTP requests to the little server below, which passes them on to the simulation.
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { closeSync, mkdtempSync, openSync, readFileSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { Worker, receiveMessageOnPort, MessageChannel } from 'node:worker_threads';
import { FakeThread, plain, sim, tick } from './sim.js';

const realNow = Date.now.bind(Date);
const NAMES = { ViewChannel: 10n, SendMessages: 11n, EmbedLinks: 14n, ReadMessageHistory: 16n, CreatePublicThreads: 35n, SendMessagesInThreads: 38n, ManageThreads: 34n };
export const live = new Map(); // interactions waiting for an answer
export const hooks = {};       // what the Trello test wants to see
export let thrown = null;      // an assertion that failed inside a pretend server

// ---------- the pretend servers ----------
const channelJson = (c) => ({
  id: c.id, guild_id: 'G', name: c.name, type: c instanceof FakeThread ? 11 : 0, parent_id: c.parent?.id ?? null,
  ...(c instanceof FakeThread ? { thread_metadata: { archived: c.archived, locked: c.locked } } : {}),
  permission_overwrites: [{ id: 'bot', type: 1, allow: '0', deny: String((c.permissionsMissing ?? []).reduce((n, k) => n | (1n << NAMES[k]), 0n)) }],
});
const messageJson = (m) => ({ id: m.id, channel_id: m.channel.id, content: m.content ?? '', author: m.author, components: m.components, embeds: plain(m.payload)?.embeds ?? [] });
const fail = (code, message, status = 400, more = {}) => Object.assign(new Error(message), { code, status, more });

async function discord(method, p, query, body, req) {
  if (p[0] === 'test') { const f = hooks[body[0]]; return f ? await f(...body.slice(1)) : true; }
  if (p[0] === 'interactions') {
    const i = live.get(p[1]); const d = body.data;
    if (body.type === 4) await i.reply(d); else if (body.type === 5) await i.deferReply(d); else if (body.type === 6) await i.deferUpdate(); else if (body.type === 7) await i.update(d); else if (body.type === 9) await i.showModal(d);
    return null;
  }
  if (p[0] === 'webhooks') { const i = live.get(p[2]); if (method === 'PATCH') await i.editReply(body); else await i.followUp(body); return {}; }
  if (p[0] === 'applications') return [];
  if (p[0] === 'users' && p[2] === 'channels') return { id: `dm:${body.recipient_id}` };
  if (p[0] === 'users') { let name = `user_${p[1]}`; if (hooks.lookup) try { name = await hooks.lookup(p[1]); } catch { throw fail(10013, 'Unknown User', 404); } return { id: p[1], username: name }; }
  const id = p[1];
  if (id.startsWith('dm:')) {
    const to = id.slice(3); tick();
    if (sim.closedDms?.has(to)) throw fail(50007, 'Cannot send messages to this user', 403);
    sim.dms.push({ to, content: body.content, payload: body }); return { id: '1' };
  }
  const ch = sim.registry.get(id);
  if (!ch) { tick(); throw fail(10003, 'Unknown Channel', 404); }
  if (p[2] === 'threads') return channelJson(await ch.threads.create({ name: body.name }));
  if (p[2] === 'messages') {
    if (method === 'POST') return messageJson(await ch.send(body));
    if (method === 'GET') { tick(); let l = [...ch.messages.map.values()]; if (query.get('after') !== '0') l.reverse(); if (query.has('before')) l = l.filter((m) => +m.id < +query.get('before')); return l.slice(0, +(query.get('limit') ?? 50)).map(messageJson); }
    if (method === 'PATCH') return messageJson(await ch.messages.edit(p[3], body));
    if (method === 'DELETE') { const m = ch.messages.map.get(p[3]); if (!m) { tick(); throw fail(10008, 'Unknown Message', 404); } await m.delete(); return null; }
  }
  if (method === 'GET') { tick(); return channelJson(ch); }
  if (method === 'DELETE') { await ch.delete(); return channelJson(ch); }
  if ('name' in body) { try { await ch.setName(body.name); } catch (e) { throw e.sublimitTimeout ? fail(0, 'rate limited', 429, { retry_after: e.sublimitTimeout / 1000 }) : e; } }
  if ('locked' in body) await ch.setLocked(body.locked);
  if ('archived' in body) await ch.setArchived(body.archived);
  return channelJson(ch);
}
const server = createServer(async (req, res) => {
  const chunks = []; for await (const c of req) chunks.push(c);
  const raw = Buffer.concat(chunks); const u = new URL(req.url, 'http://x'); const [kind, ...p] = u.pathname.split('/').filter(Boolean);
  const send = (status, body) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(body == null && status === 200 ? '' : JSON.stringify(body)); };
  try {
    if (kind === 'cdn' && /\.png$/.test(u.pathname)) { res.writeHead(200); return res.end(Buffer.from('89504e470d0a1a0a0000000d494844520000006400000064080200000000000000', 'hex')); }
    if (kind === 'cdn') { const r = await globalThis.fetch(`https://cdn.discordapp.com/${p.join('/')}`); res.writeHead(r.status); return res.end(Buffer.from(await r.arrayBuffer())); }
    if (kind === 'trello') {
      let text = raw.length ? raw.toString() : undefined; // an uploaded file reaches the test as { name, type, data }
      if (/multipart/.test(req.headers['content-type'] ?? '')) { const f = await new Response(raw, { headers: { 'content-type': req.headers['content-type'] } }).formData(); text = JSON.stringify(Object.fromEntries(await Promise.all([...f.entries()].map(async ([k, v]) => [k, typeof v === 'string' ? v : { name: v.name, type: v.type, data: Buffer.from(await v.arrayBuffer()).toString() }])))); }
      const r = await globalThis.fetch(`https://api.trello.com/1/${p.join('/')}${u.search}`, { method: req.method, headers: { Authorization: req.headers.authorization }, body: text });
      return send(r.status, r.ok ? await r.json() : null);
    }
    let body = null;
    if (/multipart/.test(req.headers['content-type'] ?? '')) { const f = await new Response(raw, { headers: { 'content-type': req.headers['content-type'] } }).formData(); body = { ...JSON.parse(f.get('payload_json')), files: [...f.entries()].filter(([k]) => k !== 'payload_json').map(([, v]) => ({ name: v.name, size: v.size })) }; }
    else if (raw.length) body = JSON.parse(raw);
    send(200, await discord(req.method, p.map(decodeURIComponent), u.searchParams, body, req));
  } catch (e) {
    if (e.name === 'AssertionError') thrown = e;
    if (!e.status && typeof e.code !== 'number' && kind !== 'trello') console.error(`the pretend server failed: ${e.stack}`);
    send(e.status ?? (typeof e.code === 'number' ? 400 : 500), { code: typeof e.code === 'number' ? e.code : 0, message: e.message, ...(e.more ?? {}) });
  }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const HERE = `http://127.0.0.1:${server.address().port}`;

// ---------- the program ----------
const dir = mkdtempSync(path.join(tmpdir(), 'evr-bot-'));
const errors = path.join(dir, 'errors.txt'); const errFile = openSync(errors, 'w');
// Screenshot reading: "tesseract" is Node running the file called stdin, which prints what the test wants to be read.
writeFileSync(path.join(dir, 'stdin'), `const r=JSON.parse(require('fs').readFileSync(${JSON.stringify(path.join(dir, 'ocr.json'))},'utf8'));process.stdin.resume();process.stdin.on('end',()=>{if(r.fail)process.exit(1);
let o='level\\tpage_num\\tblock_num\\tpar_num\\tline_num\\tword_num\\tleft\\ttop\\twidth\\theight\\tconf\\ttext\\n';r.text.split('\\n').forEach((l,n)=>l.split(' ').forEach((w,k)=>{o+=['5','1','1','1',n+1,k+1,0,0,9,9,95,w].join('\\t')+'\\n'}));process.stdout.write(o)});`);
export const setOcr = (r) => writeFileSync(path.join(dir, 'ocr.json'), JSON.stringify(r));
setOcr({ text: '' });
const exe = process.env.BOT ?? path.join(import.meta.dirname, '..', 'target', 'debug', `echo-issue-bot${process.platform === 'win32' ? '.exe' : ''}`);
// The refreshes on a timer stay out: one that happens during a click would be counted as part of its answer.
const child = spawn(exe, ['--serve'], { cwd: dir, stdio: ['ignore', 'pipe', errFile], env: { ...process.env, DISCORD_API: `${HERE}/discord`, TRELLO_API: `${HERE}/trello`, TRELLO_GAP_MS: '0', LONGEST_WAIT_MS: '100', TESSERACT: process.execPath,
  PANEL_DELAY_MS: '3600000', BOARD_DELAY_MS: '3600000', CATCH_UP_DELAY_MS: '3600000' } });
const PORT = await new Promise((r, no) => { let t = ''; child.stdout.on('data', (d) => { t += d; const m = /PORT (\d+)/.exec(t); if (m) r(+m[1]); }); child.on('exit', (c) => no(new Error(`the bot stopped (${c}): ${readFileSync(errors, 'utf8')}`))); });
let ending = false;
child.on('exit', (c, sig) => { if (!ending) { process.stdout.write(`the bot stopped (${c ?? sig}): ${readFileSync(errors, 'utf8').slice(-3000)}\n`); process.exit(1); } });
process.on('exit', () => { ending = true; child.kill(); try { closeSync(errFile); } catch { /* closed */ } });
let read = 0;
/** What the program wrote to its log since last time, on the test's own console.error. */
export function log() {
  const t = readFileSync(errors, 'utf8'); const fresh = t.slice(read); read = t.length;
  for (const l of fresh.split(/\r?\n/).filter(Boolean)) console.error(l.replace(/^(Button|Select|ChannelSelect|Form|Command|Other) (.*) failed because/, 'Interaction $2 failed because'));
}

// ---------- questions ----------
/** What Discord would have told the bot meanwhile: channels and threads that changed. */
const known = new Map();
function events() {
  const l = [];
  if (!known.size) l.push(['GUILD_CREATE', { id: 'G', name: 'Test', owner_id: 'owner', roles: [{ id: 'G', permissions: String(Object.values(NAMES).reduce((n, b) => n | (1n << b), 0n)) }, { id: 'R_BOT', permissions: '0' }], members: [{ user: { id: 'bot' }, roles: ['R_BOT'] }], channels: [], threads: [] }]), known.set('', '');
  for (const [id, c] of sim.registry) { const j = channelJson(c); const t = JSON.stringify(j); if (known.get(id) !== t) { l.push([c instanceof FakeThread ? 'THREAD_UPDATE' : 'CHANNEL_UPDATE', j]); known.set(id, t); } }
  for (const id of known.keys()) if (id && !sim.registry.has(id)) { l.push(['CHANNEL_DELETE', { id, guild_id: 'G' }]); known.delete(id); }
  return l;
}
let seq = 0;
const question = (fn, args) => ({ id: ++seq, fn, args, ahead: Date.now() - realNow(), clock: process.env.COMPARE ? Date.now() : null, events: events(), env: Object.fromEntries(['TRELLO_KEY', 'TRELLO_TOKEN', 'TRELLO_BOARD_ID', 'TRELLO_TWO_WAY', 'TRELLO_WAIT_MS', 'TRELLO_GUILD_ID', 'TRELLO_IMAGES'].map((k) => [k, process.env[k] ?? null])) });
const answer = (a) => { log(); if (thrown) { const e = thrown; thrown = null; throw e; } if (a?.error && Object.keys(a).length === 1) throw new Error(a.error); return a; };
const socket = connect(PORT, '127.0.0.1').on('error', () => {}); const waiting = new Map(); let buf = '';
socket.setEncoding('utf8'); socket.on('data', (d) => { buf += d; for (let n; (n = buf.indexOf('\n')) >= 0; buf = buf.slice(n + 1)) { const r = JSON.parse(buf.slice(0, n)); waiting.get(r.id)(r.answer); waiting.delete(r.id); } });
export const ask = async (fn, ...args) => { const q = question(fn, args); return answer(await new Promise((r) => { waiting.set(q.id, r); socket.write(`${JSON.stringify(q)}\n`); })); };

// The original's functions that answer at once: a second thread asks while this one waits.
const gate = new Int32Array(new SharedArrayBuffer(4)); const { port1, port2 } = new MessageChannel();
const worker = new Worker(`const { workerData: { port, PORT, gate } } = require('node:worker_threads'); const s = require('node:net').connect(PORT, '127.0.0.1').on('error', () => {}); let b = ''; s.setEncoding('utf8');
s.on('data', (d) => { b += d; const n = b.indexOf('\\n'); if (n >= 0) { port.postMessage(b.slice(0, n)); b = b.slice(n + 1); Atomics.store(gate, 0, 1); Atomics.notify(gate, 0); } }); port.on('message', (q) => s.write(q + '\\n'));`, { eval: true, workerData: { port: port2, PORT, gate }, transferList: [port2] });
worker.unref(); port1.unref();
export const askNow = (fn, ...args) => {
  Atomics.store(gate, 0, 0); port1.postMessage(JSON.stringify(question(fn, args)));
  if (Atomics.wait(gate, 0, 0, 20_000) === 'timed-out') throw new Error(`no answer to ${fn}`);
  return answer(JSON.parse(receiveMessageOnPort(port1).message).answer);
};

// ---------- a click, as Discord sends it ----------
const TYPES = { button: [3, 2], select: [3, 3], userselect: [3, 5], channelselect: [3, 8], modal: [5], command: [2] };
let token = 0;
export async function click(i) {
  const { kind, customId, who, values, fields, files, screen, channel, options, commandName, guildId } = i.raw; const id = `i${++token}`; live.set(id, i);
  const [type, component] = TYPES[kind]; const user = { id: who.id, username: who.username };
  const attachments = Object.fromEntries(files.map((f, n) => [`f${n}`, { id: `f${n}`, filename: f.name, size: f.size, content_type: f.contentType, url: f.url.replace('https://cdn.discordapp.com', `${HERE}/cdn`) }]));
  const data = type === 2 ? { name: commandName, options: Object.entries(options).map(([name, v]) => ({ name, value: v?.id ?? v })) }
    : type === 5 ? { custom_id: customId, components: [...Object.entries(fields).map(([k, v]) => ({ type: 18, component: ['area', 'category'].includes(k) ? { type: 3, custom_id: k, values: [].concat(v) } : { type: 4, custom_id: k, value: v } })), { type: 18, component: { type: 19, custom_id: 'files', values: Object.keys(attachments) } }], resolved: { attachments } }
      : { custom_id: customId, component_type: component, values };
  const msg = screen && { id: screen.id, content: screen.payload.content ?? '', flags: screen.ephemeral ? 64 : 0, components: plain(screen.payload).components ?? [] };
  await ask('click', { id, token: id, application_id: 'app', type, data, message: msg, channel_id: channel?.id ?? null, ...(guildId ? { guild_id: guildId, member: { user, roles: who.roles, permissions: who.manageGuild ? '32' : '0' } } : { user }) });
  live.delete(id);
}
