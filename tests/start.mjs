// The program as it runs on a server: it logs in to a pretend Discord, answers clicks, uses the real language model, and stops tidily when
// Docker asks it to. node tests/start.mjs <program>
// With "screenshot" after it: a real screenshot is read by the real tesseract instead. That needs the program built with
// `--features testing`, because the finished one only accepts files from Discord's own addresses.
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { mkdtempSync, openSync, readFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { tmpdir } from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';

const dir = mkdtempSync(path.join(tmpdir(), 'evr-start-')); const log = path.join(dir, 'log.txt'); const DB = path.join(dir, 'issues.db');
const G = '100000000000000001', CH = '100000000000000002', ME = '100000000000000003', USER = '200000000000000001';
const SHOT = process.argv[3] === 'screenshot';
const wait = (ms) => new Promise((r) => setTimeout(r, ms)); const until = async (f, ms) => { for (const end = Date.now() + ms; Date.now() < end; await wait(50)) if (f()) return true; return false; };
let bad = 0; const check = (ok, name, more = '') => { if (!ok) bad++; console.log(`${ok ? '  ok ' : 'FAIL '} ${name}${more && ` (${more})`}`); };

// ---------- the pretend Discord ----------
const answers = new Map(); let nextId = 300000000000000000n; const id = () => String(nextId++);
const http = createServer(async (q, r) => {
  const c = []; for await (const x of q) c.push(x);
  const u = q.url.split('?')[0]; const m = /tok-(\d+)/.exec(u); if (m) answers.set(m[1], [...(answers.get(m[1]) ?? []), Buffer.concat(c).toString()]);
  if (u.endsWith('.png')) { r.writeHead(200, { 'content-type': 'image/png' }); return r.end(readFileSync(path.join(import.meta.dirname, 'screenshot.png'))); }
  r.writeHead(200, { 'content-type': 'application/json' }); r.end(JSON.stringify(/\/commands$/.test(u) ? [] : { id: id(), channel_id: CH, type: 0, guild_id: G, name: 'x', username: 'someone', permission_overwrites: [] }));
});
let push, logins = 0, seq = 0;
http.on('upgrade', (req, s) => {
  s.on('error', () => {});
  s.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${createHash('sha1').update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64')}\r\n\r\n`);
  const packed = /compress=zlib-stream/.test(req.url); const z = zlib.createDeflate(); const out = []; z.on('data', (d) => out.push(d)); let turn = Promise.resolve();
  const frame = (op, b) => { const h = b.length < 126 ? Buffer.from([0x80 | op, b.length]) : b.length < 65536 ? Buffer.from([0x80 | op, 126, b.length >> 8, b.length & 255]) : null; s.write(Buffer.concat([h, b])); };
  const say = (o) => { const t = JSON.stringify(o); if (!packed) return frame(1, Buffer.from(t)); turn = turn.then(() => new Promise((r) => { z.write(t); z.flush(zlib.constants.Z_SYNC_FLUSH, () => { frame(2, Buffer.concat(out.splice(0))); r(); }); })); };
  push = (t, d) => say({ op: 0, t, s: ++seq, d });
  let buf = Buffer.alloc(0);
  s.on('data', (d) => {
    buf = Buffer.concat([buf, d]);
    while (buf.length >= 2) {
      let n = buf[1] & 127, p = 2; if (n === 126) { if (buf.length < 4) return; n = buf.readUInt16BE(2); p = 4; }
      if (buf.length < p + 4 + n) return;
      const key = buf.subarray(p, p + 4); const op = buf[0] & 15; const body = Buffer.from(buf.subarray(p + 4, p + 4 + n).map((x, k) => x ^ key[k & 3])); buf = buf.subarray(p + 4 + n);
      if (op === 8) { frame(8, body); s.end(); return; }
      if (op !== 1) continue;
      const m = JSON.parse(body.toString()); if (m.op === 1) say({ op: 11 });
      if (m.op !== 2) continue;
      logins++;
      push('READY', { v: 10, user: { id: ME, username: 'echo', discriminator: '0', bot: true }, guilds: [{ id: G, unavailable: true }], session_id: 's', resume_gateway_url: base.replace('http', 'ws'), application: { id: ME, flags: 0 } });
      push('GUILD_CREATE', { id: G, name: 'Echo', owner_id: '1', roles: [{ id: G, name: '@everyone', permissions: String((1n << 40n) - 1n - 8n) }], channels: [{ id: CH, type: 0, name: 'c', permission_overwrites: [] }], threads: [], members: [{ user: { id: ME }, roles: [] }] });
    }
  });
  say({ op: 10, d: { heartbeat_interval: 41250 } });
});
await new Promise((r) => http.listen(0, '127.0.0.1', r)); const base = `http://127.0.0.1:${http.address().port}`;
let n = 0;
const send = async (type, data, need) => {
  const k = String(++n); const t = Date.now();
  push('INTERACTION_CREATE', { id: id(), application_id: ME, type, token: `tok-${k}`, guild_id: G, channel_id: CH, member: { user: { id: USER, username: 'player' }, roles: [], permissions: '0' }, data, message: { id: '9', content: '', flags: 0, components: [] } });
  await until(() => (answers.get(k)?.length ?? 0) >= need, 20_000); return { got: answers.get(k) ?? [], ms: Date.now() - t };
};

// ---------- the program ----------
const f = openSync(log, 'w'); const text = () => readFileSync(log, 'utf8');
const child = spawn(path.resolve(process.argv[2]), [], { cwd: dir, stdio: ['ignore', f, f], env: { ...process.env, DISCORD_TOKEN: 'MTAw.x.y', GUILD_ID: G, DB_PATH: DB, BACKUP_DIR: `${dir}/backups`, EVIDENCE_DIR: `${dir}/evidence`, EMBED_CACHE_DIR: `${dir}/models`, ...(SHOT ? { EMBEDDINGS: 'off' } : {}), AUTO_UPDATE: '', DISCORD_API: base, DISCORD_GATEWAY: base.replace('http', 'ws') } });
let ended = null; child.on('exit', (code, signal) => { ended = { code, signal }; }); process.on('exit', () => child.kill('SIGKILL'));
check(await until(() => logins || ended, 30_000) && logins, 'it logs in');
await wait(3000);
const a = await send(3, { component_type: 2, custom_id: 'browse' }, 1); check(a.got.length, 'it answers a button', `${a.ms} ms`);
if (!SHOT) check(await until(() => /Meaning-based matching is/.test(text()), 90_000) && /matching is on/.test(text()), 'the language model is downloaded and works', /Meaning-based.*/.exec(text())?.[0]);
const box = (custom_id, value) => ({ type: 18, component: { type: 4, custom_id, value } });
const b = await send(5, { custom_id: 'report:bug', resolved: { attachments: { 7: { id: '7', filename: 'error.png', size: readFileSync(path.join(import.meta.dirname, 'screenshot.png')).length, content_type: 'image/png', url: `${base}/error.png` } } },
  components: [box('text', 'The game stops when I open the menu in the lobby'), box('platform', 'Quest 3'), box('version', '1'), { type: 18, component: { type: 3, custom_id: 'area', values: ['Client'] } }, { type: 18, component: { type: 19, custom_id: 'files', values: ['7'] } }] }, 2);
check(b.got.length >= 2, 'it answers a report with a screenshot', `${b.ms} ms`);
const button = (x, label) => (x && typeof x === 'object' ? (x.label === label && x.custom_id) || Object.values(x).map((v) => button(v, label)).find(Boolean) : undefined);
const more = button(b.got.map((x) => JSON.parse(x)), 'Send my report'); if (more) await send(3, { component_type: 2, custom_id: more }, 2); // it offered a known fix first
const reports = () => { const d = new DatabaseSync(DB, { readOnly: true }); try { return d.prepare('SELECT count(*) c FROM reports').get().c; } finally { d.close(); } };
check(await until(() => reports() === 1, 10_000), 'the report is sent', more ? 'after a known fix was offered' : 'at once');
const ocr = () => { const d = new DatabaseSync(DB, { readOnly: true }); try { return d.prepare('SELECT ocr_text t FROM evidence').get()?.t; } finally { d.close(); } };
if (SHOT) { await until(() => ocr() != null || /reading is unavailable/.test(text()), 20_000); check(/INSTALL.?FAILED/i.test(ocr()), 'tesseract reads the screenshot', JSON.stringify(ocr())); }
else { await wait(1000); check(ocr() === undefined, 'a file that is not from Discord is refused'); }
if (process.platform === 'linux') {
  const ram = +/VmRSS:\s+(\d+)/.exec(readFileSync(`/proc/${child.pid}/status`, 'utf8'))[1]; console.log(`       memory now: ${Math.round(ram / 1024)} MB`);
  const t = Date.now(); child.kill('SIGTERM'); await until(() => ended, 12_000); check(ended?.code === 0 && /Stopping/.test(text()), 'it stops tidily when asked', `${JSON.stringify(ended)} after ${Date.now() - t} ms`);
  const d = new DatabaseSync(DB); check(d.prepare('PRAGMA integrity_check').get().integrity_check === 'ok' && d.prepare('SELECT count(*) c FROM reports').get().c === 1, 'the report is in the database'); d.close();
}
console.log(`its log:\n${text().replace(/^/gm, '       ')}`); console.log(bad ? `${bad} FAILED` : 'THE PROGRAM WORKS'); process.exit(bad ? 1 : 0);
