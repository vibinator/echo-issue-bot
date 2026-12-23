// Meaning-based matching ("embeddings") that works alongside the word-based matcher in kb.js.
//
// A small sentence model (mdbr-leaf-mt, ~23 MB, runs on the CPU) turns text into a vector; two texts that mean the same
// thing end up close together even when they share no words ("my hands stop moving" ~ "controllers not tracking").
// What it makes of a text is kept on disk (vectors.db), so each text is worked out once; and the model leaves memory when it isn't used.
// It is strictly an add-on: if the model can't load (no internet on first start, unsupported CPU, EMBEDDINGS=off) every
// function here quietly returns nothing and the bot keeps matching by words exactly as before.
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { Worker } from 'node:worker_threads';
import { vectors } from './db.js';
import { KB } from './kb.js';

const OFF = /^(off|0|false|no)$/i.test(process.env.EMBEDDINGS ?? '');
const MODEL = process.env.EMBED_MODEL || 'MongoDB/mdbr-leaf-mt';
// Every cut-off in the bot was tuned on all-MiniLM-L6-v2. This model scores the same pairs higher and closer together, so its scores are
// put on that scale (fitted on 8490 comparisons of sample reports and answers). On 46 pairs it ranks duplicates better: 0.84 against 0.79.
const [SCALE, SHIFT] = { 'MongoDB/mdbr-leaf-mt': [1.984, -0.966] }[MODEL] ?? [1, 0];
const IDLE_MS = 600_000;    // the model is taken out of memory when nobody needed it for this long; starting it again takes about a second
const DB_PATH = process.env.DB_PATH ?? 'data/issues.db';
const CACHE_DIR = process.env.EMBED_CACHE_DIR || (DB_PATH === ':memory:' ? path.join(os.tmpdir(), 'evr-models') : path.join(path.dirname(DB_PATH), 'models'));
const RETRY_MS = 3_600_000; // after a failed load, try again in an hour
const ANSWER_MS = 15_000;   // a request that takes longer than this is answered by word matching instead

let embedder = null;        // (texts: string[]) => Promise<number[][]> of unit vectors
let loading = null;
let failedAt = 0;
let override = false;

/** Tests (and anyone who wants another model) can supply their own embedder. */
export function setEmbedder(fn) { embedder = fn; override = !!fn; loading = null; failedAt = 0; memo = {}; queryCache.clear(); }

export const embeddingsReady = () => !!embedder;

/** Asks the model, starting it again when it was asleep. */
async function awake(texts) {
  if (!running) await (starting ??= load().finally(() => { starting = null; }));
  clearTimeout(idle);
  idle = setTimeout(() => running?.stop(), IDLE_MS); idle.unref();
  return running.ask(texts);
}
let running = null; let starting = null; let idle = null;

/** Start the model on its own thread (see embedWorker.js), so loading and running it never holds up answering a click. */
function load() {
  return new Promise((resolve, reject) => {
    const worker = new Worker(new URL('./embedWorker.js', import.meta.url), { workerData: { model: MODEL, cacheDir: CACHE_DIR } });
    worker.unref(); // never keeps the bot from shutting down
    const waiting = new Map(); // request id -> { resolve, reject, timer }
    let nextId = 0; let asleep = false;
    const ask = (texts) => new Promise((res, rej) => {
      const id = ++nextId;
      const timer = setTimeout(() => { waiting.delete(id); rej(new Error('the model took too long')); }, ANSWER_MS);
      waiting.set(id, { resolve: res, reject: rej, timer });
      worker.postMessage({ id, texts });
    });
    const stop = (message) => { // the thread is gone: match by words, and start a new one in an hour
      const e = new Error(message);
      reject(e); // no effect once it has loaded
      running = null;
      if (embedder === awake && !asleep) { embedder = null; failedAt = Date.now(); console.warn(`Meaning-based matching stopped (${message}); matching by words only.`); }
      for (const w of waiting.values()) { clearTimeout(w.timer); w.reject(e); }
      waiting.clear();
    };
    worker.on('message', (m) => {
      if (m.ready) { running = { ask, stop: () => { if (!waiting.size) { asleep = true; worker.terminate(); } } }; resolve(); return; }
      if (m.failed) { stop(m.failed); worker.terminate(); return; }
      const w = waiting.get(m.id);
      if (!w) return; // answered too late: already timed out
      waiting.delete(m.id);
      clearTimeout(w.timer);
      if (m.error) w.reject(new Error(m.error)); else w.resolve(m.vecs);
    });
    worker.on('error', (e) => stop(e.message));
    worker.on('exit', (code) => stop(`its thread ended with code ${code}`));
  });
}

/** Start loading the model in the background (once). Resolves to true when it is ready. Never throws. */
export function warmEmbeddings() {
  if (OFF && !override) return Promise.resolve(false);
  if (embedder) return Promise.resolve(true);
  if (loading) return loading;
  if (failedAt && Date.now() - failedAt < RETRY_MS) return Promise.resolve(false);
  loading = awake(['ready']).then(() => { embedder = awake; console.log(`Meaning-based matching is on (${MODEL}).`); return true; })
    .catch((e) => { failedAt = Date.now(); console.warn(`Meaning-based matching is off (${e.message}); matching by words only.`); return false; })
    .finally(() => { loading = null; });
  return loading;
}

const dot = (a, b) => { let s = 0; for (let i = 0; i < a.length; i++) s += a[i] * b[i]; return s; };
const near = (a, b) => Math.max(0, Math.min(1, override ? dot(a, b) : SCALE * dot(a, b) + SHIFT));
let memo = {}; // tests only: their made-up vectors are never stored
const queryCache = new Map(); // recent query text -> vector

async function embedOne(text) {
  const key = text.slice(0, 600);
  if (queryCache.has(key)) return queryCache.get(key);
  const [v] = await embedder([key]);
  queryCache.set(key, v);
  if (queryCache.size > 200) queryCache.delete(queryCache.keys().next().value);
  return v;
}

/** The short pieces of an article that get their own vector: its title, each "how players describe it" line, and what linked issues taught it. */
function linesOf(a) {
  const lines = [a.title, ...(a.symptoms ?? '').split('\n')];
  const learned = (a.linked_text ?? '').trim();
  for (let i = 0; i < Math.min(learned.length, 1200); i += 300) lines.push(learned.slice(i, i + 300));
  return [...new Set(lines.map((l) => l.trim()).filter((l) => l.length >= 3))].slice(0, 14);
}

/** The vectors of an issue ("i:5"), article ("a:12") or built-in answer ("kb:gpu_hang"): from disk, or worked out when its text changed. */
async function vectorsFor(id, lines) {
  const sigs = lines.map((l) => createHash('sha1').update(`${MODEL}\n${l}`).digest('hex').slice(0, 16));
  const sig = sigs.join();
  const hit = override ? memo[id] : vectors.get(id);
  const old = hit?.sig.split(',') ?? [];
  const had = hit && (override ? hit.vecs : unpack(hit.vecs, old.length));
  if (hit?.sig === sig) return had;
  const fresh = lines.filter((_, n) => !old.includes(sigs[n])); // only what is new: a report added to an issue costs one text, not all of them
  const made = fresh.length ? await embedder(fresh) : [];
  const vecs = lines.map((l, n) => { const at = old.indexOf(sigs[n]); return at < 0 ? made[fresh.indexOf(l)] : had[at]; });
  if (override) memo[id] = { sig, vecs };
  else vectors.set(id, sig, new Uint8Array(Float32Array.from(vecs.flatMap((v) => [...v])).buffer));
  return vecs;
}
const unpack = (blob, n) => { const all = new Float32Array(blob.slice().buffer); const size = all.length / n; return Array.from({ length: n }, (_, k) => all.subarray(k * size, (k + 1) * size)); };

const issueLines = (d) => [...new Set([d.title, ...d.texts.slice(0, 8).map((t) => t.slice(0, 300))].map((l) => l.trim()).filter((l) => l.length >= 3))];
const ISSUE_WAIT_MS = 4000; // the player is waiting for their confirmation: after this, words alone decide (the rest is ready next time)
const MAX_ISSUES = 300;     // the newest ones
/**
 * How close in meaning is `text` to each issue? issueDocs: [{ id, title, texts }], newest first. Returns Map(issue id -> cosine 0..1),
 * the best of the title and each report. Empty when the model isn't ready.
 */
export async function issueMeaning(guildId, text, issueDocs) {
  if (!embedder) { warmEmbeddings(); return new Map(); }
  const work = async () => {
    const out = new Map();
    const docs = issueDocs.slice(0, MAX_ISSUES);
    const qv = await embedOne(text.trim());
    for (const d of docs) {
      const lines = issueLines(d);
      if (lines.length) out.set(d.id, Math.max(...(await vectorsFor(`i:${d.id}`, lines)).map((v) => near(v, qv))));
    }
    return out;
  };
  let timer;
  try {
    return await Promise.race([work(), new Promise((res) => { timer = setTimeout(() => res(new Map()), ISSUE_WAIT_MS); })]);
  } catch (e) { console.warn('Meaning-based matching failed for one request:', e.message); return new Map(); } finally { clearTimeout(timer); }
}

/**
 * Pairs of issues that mean much the same: [{ a, b, meaning: cosine }], a < b, closest first. Same documents as issueMeaning, plus their
 * `kind` (only issues of one kind are compared). null when the model isn't ready.
 */
export async function issuePairs(guildId, issueDocs, min) {
  if (!embedder) { warmEmbeddings(); return null; }
  try {
    const all = [];
    for (const d of issueDocs.slice(0, MAX_ISSUES)) {
      const lines = issueLines(d);
      if (lines.length) all.push({ id: d.id, kind: d.kind, vecs: (await vectorsFor(`i:${d.id}`, lines)).slice(0, 4) }); // the title and the first few reports are enough
    }
    const pairs = [];
    for (let x = 0; x < all.length; x++) {
      if (x % 20 === 19) await new Promise(setImmediate); // let clicks be answered in between
      for (let y = x + 1; y < all.length; y++) {
        if (all[x].kind !== all[y].kind) continue;
        let best = 0;
        for (const v of all[x].vecs) for (const w of all[y].vecs) best = Math.max(best, near(v, w));
        if (best >= min) pairs.push({ a: Math.min(all[x].id, all[y].id), b: Math.max(all[x].id, all[y].id), meaning: best });
      }
    }
    return pairs.sort((p, q) => q.meaning - p.meaning);
  } catch (e) { console.warn('Comparing issues by meaning failed:', e.message); return null; }
}

/**
 * How close in meaning is `text` to each answer? Returns Map(id -> cosine 0..1) using the same ids as suggest()
 * ("a:12" for server articles, "kb:id" for built-in answers). Empty when the model isn't ready, so callers never wait on it.
 */
export async function semanticScores(text, custom = []) {
  const out = new Map();
  try {
    if (!embedder) { warmEmbeddings(); return out; }
    const q = text.trim();
    if (q.length < 4) return out;
    const qv = await embedOne(q);
    const score = async (id, lines) => { const vs = await vectorsFor(id, lines); out.set(id, Math.max(...vs.map((v) => near(v, qv)))); };
    for (const e of KB) await score(`kb:${e.id}`, linesOf({ title: e.title, symptoms: e.symptoms }));
    for (const a of custom) await score(`a:${a.id}`, linesOf(a));
  } catch (e) { console.warn('Meaning-based matching failed for one request:', e.message); out.clear(); }
  return out;
}
