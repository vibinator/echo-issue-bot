// Dependency-free text similarity: normalise -> typo-fix -> TF-IDF -> cosine.
import { CATEGORIES } from './categories.js';
import { EXTRA_SYN, PROTECT, TERMS } from './lexicon.js';

const STOP = new Set((
  'a an the and or but if so of to in on at for with without from by is are was were be been am i me my we you it its this that these those ' +
  'when while then than there here have has had do does did not no dont cant wont just very really also can could would should will get got ' +
  'getting gets keep keeps game echo vr play playing played every time always sometimes ' +
  'want wanna need go going please pls plz help hi hello thanks thank im ive id some any anything something nothing percent happens happen'
).split(' '));

// Different words players use for the same thing -> one canonical token.
const SYN = {
  crash: ['crashes', 'crashed', 'crashing', 'freeze', 'froze', 'frozen', 'freezes', 'hang', 'hangs', 'closes', 'closed', 'quits'],
  lag: ['laggy', 'lagging', 'latency', 'ping', 'rubberband', 'rubberbanding', 'desync', 'stutter', 'stuttering'],
  disconnect: ['disconnects', 'disconnected', 'dropped', 'drops', 'kicked', 'timeout', 'timeouts'],
  mic: ['microphone', 'voice', 'vc'],
  sound: ['audio', 'noise'],
  login: ['signin', 'authenticate', 'authentication', 'auth'],
  controller: ['controllers', 'touch', 'joystick', 'stick'],
  fps: ['framerate', 'frames', 'frame'],
  match: ['matchmaking', 'lobby', 'queue', 'queueing'],
};
const CANON = new Map();
for (const [c, ws] of Object.entries(SYN)) for (const w of ws) CANON.set(w, c);
for (const [c, ws] of Object.entries(EXTRA_SYN)) for (const w of ws) CANON.set(w, c);

// Strip common word endings so "connecting / connection / connected" and "installer / installing" meet in the middle.
const SUFFIXES = [['ations', 4], ['ation', 4], ['tions', 4], ['tion', 4], ['ments', 4], ['ment', 4], ['ness', 4], ['ings', 3], ['ing', 3],
  ['ers', 4], ['er', 4], ['ied', 3], ['ies', 3], ['ed', 3], ['es', 3], ['ly', 4], ['s', 3]];
function stem(w) {
  if (CANON.has(w)) return CANON.get(w);
  let s = w;
  for (const [suffix, minStem] of SUFFIXES) {
    if (w.endsWith(suffix) && w.length - suffix.length >= minStem) { s = w.slice(0, -suffix.length); break; }
  }
  return CANON.get(s) ?? s;
}

// Multi-word phrases players write in many ways -> one token each (applied before the text is split into words).
const PHRASES = [
  [/\bblack\s*screen\b/g, ' blackscreen '],
  [/\bgame\s*data\b/g, ' gamedata '],
  [/\b(log|sign)\s*(in|on)\b/g, ' login '],
  [/\bframe\s*rate\b/g, ' fps '],
  [/\brubber\s*band\w*/g, ' lag '],
  [/\b(?:will not|wo ?n ?t|doesn ?t|does not|do not|don ?t|did not|didn ?t|can ?not|can ?t|couldn ?t|unable to|fails? to|failed to|stopped)\s+(work|start|open|launch|load|run|install|update|connect|download|log ?in|join|hear|see)\w*/g, ' broken $1 '],
  [/\bnot\s+(working|responding|loading|starting|opening|launching|installing|updating|connecting|downloading)\b/g, ' broken '],
  [/\b(?:how|where|what)\s+(?:do|to|can|should)\s+(?:i|we|you)\b|\bhow\s+to\b|\bstep by step\b/g, ' howto '],
  [/\bstuck\s+(?:at|on|in)\b/g, ' stuck '],
  // everyday ways of saying the same thing
  [/\bsteam\s*vr\b/g, ' steamvr '],
  [/\bgame\s*files?\b/g, ' gamedata '],
  [/\b(?:is\s*n ?t|is not|are\s*n ?t|are not|not|no longer)\s+(?:moving|progressing|going anywhere)\b|\bno progress\b|\bnot budging\b/g, ' stuck '],
  [/\b(?:went|goes|go|gone|going)\s+away\b|\bdisappear\w*\b|\bvanish\w*\b/g, ' vanish '],
  [/\bpop ?ups?\b|\bdialog\b|\bprompt\b|\bmessage box\b|\bbox\b/g, ' popup '],
  [/\b(?:what ?s|whats)\s+the\s+(?:way|best way|easiest way)\s+to\b|\bways? to\b/g, ' howto '],
  [/\b(?:made|created|started|opened|registered|signed up)\s+(?:it\s+)?(?:yesterday|today|recently|just now|last night|this week|a few days ago)\b|\bjust\s+(?:made|created|registered)\b/g, ' new '],
  [/\bget\b[^.]{0,25}\bonto\b/g, ' install '],
  [/\bget\b(?:\s+\w+){0,3}\s+on\s+(?:my|the|a|an)\s+(?=quest|headset|pc|computer|oculus)/g, ' install '],
  [/\b(?:eats?|hogs?|hogging|uses?|using|drains?|draining|maxes?|maxing)\b(?=[^.]{0,20}\b(?:cpu|gpu|memory|ram|battery|resources?)\b)/g, ' usage '],
  [/\bnot\s+(?:playing|doing anything|in use|using it)\b|\bwhen\s+(?:i\s*m\s+)?(?:idle|doing nothing)\b|\beven when\b[^.]{0,20}\bnot\b/g, ' idle '],
  [/\b(?:cuts?|drops?|dropping|cutting|goes?)\s+out\b/g, ' dropout '],
  [/\bload(?:s|ing|ed)?\s+(?:in|into|onto)\b/g, ' join '],
  // vague, everyday ways of describing a problem
  [/\b(?:can ?t|cannot|unable to)\s+(?:talk|speak)\b|\b(?:no ?one|nobody|people|everyone|others|friends?)\s+(?:can ?t |cannot |does ?n ?t |do ?n ?t |can )?hears? me\b|\b(?:can ?t|cannot)\s+be heard\b/g, ' mic '],
  [/\bnothing\s+(?:happens|happened|works)\b|\bsits?\s+there\b|\bdoes ?n ?t\s+do\s+anything\b|\bdoes nothing\b|\bjust\s+sits\b|\bnever\s+(?:finishes|ends|completes)\b/g, ' stuck '],
  [/\bno\s+(?:sound|audio)\b|\b(?:can ?t|cannot)\s+hear\s+(?:anything|the game|game)\b/g, ' sound broken '],
];

// Short or very common words that the edit-distance spell-checker is too careful to touch.
const SLANG = {
  wen: 'when', whn: 'when', ppl: 'people', peeps: 'people', gaem: 'game', gmae: 'game', wrk: 'work', wrks: 'works', wrking: 'working',
  dosent: 'doesn t', dosnt: 'doesn t', doesent: 'doesn t', cnat: 'can t', abt: 'about', bcuz: 'because', becuz: 'because', cuz: 'because',
  sund: 'sound', sounnd: 'sound', hedset: 'headset', headest: 'headset', hedphones: 'headphones', thx: 'thanks', ur: 'your',
  crashd: 'crashed', crsh: 'crash', lagy: 'laggy', swich: 'switch', swtich: 'switch', downlaod: 'download', dwnload: 'download',
  brokn: 'broken', brokin: 'broken', borked: 'broken', bugged: 'broken', glitchy: 'broken', glitched: 'broken',
};
const SLANG_RE = new RegExp(`\\b(${Object.keys(SLANG).join('|')})\\b`, 'g');

/** Lower-case, remove apostrophes ("doesn't" -> "doesnt"), then collapse known phrases. */
function normalize(text) {
  let t = text.toLowerCase().replace(/['’`]/g, '');
  t = t.replace(/(\p{L})\1{2,}/gu, '$1').replace(SLANG_RE, (m) => SLANG[m]); // "laaag" -> "lag"; "wen"/"ppl"/"dosent" -> real words
  t = t.replace(/\b(wont|doesnt|dont|didnt|cant|couldnt|isnt|arent|wasnt)\b/g, (m) => ({ wont: 'wo n t', doesnt: 'doesn t', dont: 'don t', didnt: 'didn t', cant: 'can t', couldnt: 'couldn t', isnt: 'isn t', arent: 'aren t', wasnt: 'wasn t' }[m]));
  for (const [re, to] of PHRASES) t = t.replace(re, to);
  return t;
}

// ---- fuzzy (typo-tolerant) matching ----
// Domain vocabulary: words we can confidently correct typos towards.
const KNOWN = new Set();
for (const w of [
  ...Object.keys(SYN), ...Object.values(SYN).flat(), ...Object.keys(EXTRA_SYN), ...Object.values(EXTRA_SYN).flat(),
  ...Object.values(CATEGORIES).flat(), ...TERMS, ...PROTECT,
]) {
  if (!w.includes(' ')) { KNOWN.add(w); KNOWN.add(stem(w)); }
}
// Listed words are protected from being "corrected" into something else, but must not be correction TARGETS
// for unrelated typos either, so keep PROTECT words out of the pool the fuzzy matcher searches.
const PROTECTED = new Set(PROTECT);
const isSwap = (a, b) => a.length === b.length && [...a].sort().join('') === [...b].sort().join('');

// Three reusable rows for the edit-distance calculation (no allocation per call). Words are capped well below this size.
const MAX_WORD = 48;
const rowA = new Int32Array(MAX_WORD + 2);
const rowB = new Int32Array(MAX_WORD + 2);
const rowC = new Int32Array(MAX_WORD + 2);

/** Optimal-string-alignment edit distance (counts a swap like "crahs" as 1). Stops early past `max`. */
function editDistance(a, b, max) {
  const la = a.length;
  const lb = b.length;
  if (Math.abs(la - lb) > max) return max + 1;
  let prev2 = rowA; let prev = rowB; let cur = rowC;
  for (let j = 0; j <= lb; j++) prev[j] = j;
  for (let i = 1; i <= la; i++) {
    cur[0] = i;
    let rowMin = cur[0];
    for (let j = 1; j <= lb; j++) {
      let v = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (a.charCodeAt(i - 1) === b.charCodeAt(j - 1) ? 0 : 1));
      if (i > 1 && j > 1 && a.charCodeAt(i - 1) === b.charCodeAt(j - 2) && a.charCodeAt(i - 2) === b.charCodeAt(j - 1)) v = Math.min(v, prev2[j - 2] + 1);
      cur[j] = v;
      if (v < rowMin) rowMin = v;
    }
    if (rowMin > max) return max + 1; // no way to get back under the limit
    const t = prev2; prev2 = prev; prev = cur; cur = t;
  }
  return prev[lb];
}

/** Which letters a word contains, as bits. One typo changes at most two of them, so words that differ in more can be skipped without comparing. */
function lettersOf(w) {
  let m = 0;
  for (let i = 0; i < w.length; i++) m |= 1 << (w.charCodeAt(i) & 31);
  return m;
}
function bitCount(n) {
  n -= (n >>> 1) & 0x55555555;
  n = (n & 0x33333333) + ((n >>> 2) & 0x33333333);
  return Math.imul((n + (n >>> 4)) & 0x0f0f0f0f, 0x01010101) >>> 24;
}

/** Group a vocabulary by word length, so a typo is only compared with words of about its own length. */
function bucketize(vocab) {
  const buckets = new Map();
  for (const w of vocab) {
    let b = buckets.get(w.length);
    if (!b) buckets.set(w.length, (b = { words: [], letters: [] }));
    b.words.push(w);
    b.letters.push(lettersOf(w));
  }
  return buckets;
}
const KNOWN_BUCKETS = bucketize(KNOWN);

/** Map a token to the closest word in `vocab` (1 typo for 4-7 letters, 2 for 8+). Short/numeric tokens are left alone. */
function fuzzyMap(tok, vocab, buckets = vocab === KNOWN ? KNOWN_BUCKETS : bucketize(vocab)) {
  if (vocab.has(tok) || tok.length < 4 || tok.length > MAX_WORD || /\d/.test(tok)) return tok;
  const limit = tok.length >= 8 ? 2 : 1;
  const letters = lettersOf(tok);
  let best = tok;
  let bestD = limit + 1;
  for (let len = tok.length - limit; len <= tok.length + limit; len++) {
    const bucket = buckets.get(len);
    if (!bucket) continue;
    for (let n = 0; n < bucket.words.length; n++) {
      if (bitCount(letters ^ bucket.letters[n]) > 2 * limit) continue;
      const v = bucket.words[n];
      if (PROTECTED.has(v) && vocab === KNOWN) continue;     // never correct towards ordinary words like "beta"/"patch"
      const dist = editDistance(tok, v, limit);
      if (dist >= bestD) continue;
      if (tok.length === 4 && !isSwap(tok, v)) continue;      // 4-letter words: only fix swapped letters ("pnig" -> "ping")
      bestD = dist;
      best = v;
    }
  }
  return best;
}

// The same words come up again and again across reports, so each word is spell-checked and stemmed once, not once per
// mention. Whole texts are remembered too, ready for scoring (issue texts are re-read on every card, match and duplicate check).
const WORD_CACHE = new Map();
function canonWord(w) {
  let c = WORD_CACHE.get(w);
  if (c === undefined) {
    c = stem(fuzzyMap(stem(w), KNOWN)); // fix typos of known game/problem words, then canonicalise
    if (WORD_CACHE.size >= 30000) WORD_CACHE.clear();
    WORD_CACHE.set(w, c);
  }
  return c;
}
function unigrams(text) {
  // Keep letters and numbers of ANY language (accented letters, Cyrillic, …) – only punctuation and symbols are dropped.
  return normalize(text).replace(/[^\p{L}\p{N}\s]/gu, ' ').split(/\s+/)
    .filter((w) => w && !STOP.has(w) && !/^\d$/.test(w)) // single digits ("quest 3") are noise; error codes like 78 stay
    .map(canonWord);
}

// Words that say "something is wrong" without saying what. Sharing only these must not make two reports look alike.
const GENERIC = new Set(['broken', 'issue', 'bug', 'wrong', 'weird', 'bad', 'thing', 'stuff', 'work', 'working', 'fix', 'glitch', 'strange', 'annoying', 'terrible', 'again']);
const isGeneric = (t) => t.split('_').some((p) => GENERIC.has(p));

const withBigrams = (uni) => {
  const out = [...uni];
  for (let i = 0; i < uni.length - 1; i++) out.push(`${uni[i]}_${uni[i + 1]}`);
  return out;
};

export const tokenize = (text) => withBigrams(unigrams(text));

// Every token has a number, so scoring works on plain number arrays instead of looking up words: comparing one report with
// thousands of issues has to take milliseconds, because no click can be answered meanwhile.
const TOKEN_ID = new Map();
const MAX_TOKENS = 300_000;
const MAX_TEXTS = 10_000; // above the number of issues compared at once: a smaller cache would forget every text just before it is needed again
function tokenId(t) {
  let n = TOKEN_ID.get(t);
  if (n === undefined) TOKEN_ID.set(t, (n = TOKEN_ID.size));
  return n;
}

/** The distinct tokens (words and word pairs) of a text with their weight, before how rare each one is (idf) is counted in. */
function termsOf(uni) {
  const tf = new Map();
  for (const t of withBigrams(uni)) tf.set(t, (tf.get(t) ?? 0) + 1);
  const ids = new Int32Array(tf.size);
  const weights = new Float64Array(tf.size);
  let k = 0;
  for (const [t, c] of tf) {
    ids[k] = tokenId(t);
    weights[k++] = (1 + Math.log(c)) * (t.includes('_') ? 0.5 : 1) * (isGeneric(t) ? 0.3 : 1);
  }
  return { ids, weights };
}

const TEXT_CACHE = new Map(); // text -> { uni, words, terms }
function analyse(text) {
  let d = TEXT_CACHE.get(text);
  if (d) return d;
  const uni = unigrams(text);
  d = { uni, words: [...new Set(uni)], terms: termsOf(uni) };
  if (TEXT_CACHE.size >= MAX_TEXTS) TEXT_CACHE.delete(TEXT_CACHE.keys().next().value); // drop the oldest
  TEXT_CACHE.set(text, d);
  return d;
}
/** Start over when years of odd words have piled up. Only between comparisons: the numbers must not change during one. */
function trimCaches() {
  if (TOKEN_ID.size > MAX_TOKENS) { TOKEN_ID.clear(); TEXT_CACHE.clear(); }
}

/** How many of these texts use each token, and from that how much a token says (rare words count for more). */
function rarity(termLists, n) {
  const df = new Int32Array(TOKEN_ID.size);
  for (const { ids } of termLists) for (let k = 0; k < ids.length; k++) df[ids[k]]++;
  const byCount = new Float64Array(termLists.length + 1);
  for (let c = 1; c < byCount.length; c++) byCount[c] = Math.log(1 + n / c);
  return (id) => byCount[df[id]];
}

/**
 * Every pair of documents that is at least `floor` alike, in ONE pass: an inverted index (word -> documents that use it)
 * means only documents sharing a word are ever compared, instead of ranking every document against every other.
 * Returns [{ a, b, score }] (a, b = doc ids), best first.
 */
export function similarPairs(docs, floor = 0.12) {
  const n = docs.length;
  if (n < 2) return [];
  trimCaches();
  const terms = docs.map((d) => analyse(d.text).terms);
  const idf = rarity(terms, n);
  const norms = new Float64Array(n);
  const postings = new Map(); // token -> the documents that use it, in order, with the token's weight in each
  const vecs = terms.map(({ ids, weights }, i) => {
    const v = new Float64Array(ids.length);
    let norm = 0;
    for (let k = 0; k < ids.length; k++) {
      v[k] = weights[k] * idf(ids[k]);
      norm += v[k] * v[k];
      let p = postings.get(ids[k]);
      if (!p) postings.set(ids[k], (p = { docs: [], weights: [], next: 0 }));
      p.docs.push(i);
      p.weights.push(v[k]);
    }
    norms[i] = Math.sqrt(norm) || 1;
    return v;
  });
  const tooCommon = Math.max(50, n / 2); // a word nearly everyone uses says little about two issues, and would make this slow
  const out = [];
  const dots = new Float64Array(n); // running dot product of document i with each later document
  for (let i = 0; i < n; i++) {
    const touched = [];
    const { ids } = terms[i];
    for (let k = 0; k < ids.length; k++) {
      const p = postings.get(ids[k]);
      const from = ++p.next; // documents are visited in order, so everything from here on is a later one
      if (p.docs.length > tooCommon) continue;
      for (let x = from; x < p.docs.length; x++) {
        const j = p.docs[x];
        if (dots[j] === 0) touched.push(j); // weights are never 0, so 0 means: not met yet
        dots[j] += vecs[i][k] * p.weights[x];
      }
    }
    for (const j of touched) {
      const score = dots[j] / (norms[i] * norms[j]);
      dots[j] = 0;
      if (score >= floor) out.push({ a: docs[i].id, b: docs[j].id, score });
    }
  }
  return out.sort((x, y) => y.score - x.score);
}

/**
 * docs: [{id, text, parts?}]. Returns [{id, score}] sorted best first. `parts` are the separate reports inside `text`: a document
 * scores as well as its best part, so an issue doesn't get harder to match the more reports (and different words) it collects.
 */
export function rankSimilar(query, docs) {
  if (!docs.length) return [];
  trimCaches();
  const analysed = docs.map((d) => analyse(d.text));
  const analysedParts = docs.map((d) => (d.parts ?? []).map((t) => analyse(t)));
  // Typos in the query that aren't domain words are snapped to the closest word used in existing issues.
  const docVocab = new Set();
  for (const d of analysed) for (const w of d.words) docVocab.add(w);
  let docBuckets = null; // only built if the query actually contains a word that needs checking
  const qUni = analyse(query).uni.map((t) => (KNOWN.has(t) || docVocab.has(t) ? t : fuzzyMap(t, docVocab, (docBuckets ??= bucketize(docVocab)))));
  // ...and the other way round: a typo inside an existing issue is snapped to the word the query uses. Each word is checked
  // once, however many issues use it, and only the issues that contain such a typo are analysed again.
  const qVocab = new Set(qUni);
  const qBuckets = bucketize(qVocab);
  const typos = new Map();
  for (const w of docVocab) {
    if (KNOWN.has(w) || qVocab.has(w)) continue;
    const fixed = fuzzyMap(w, qVocab, qBuckets);
    if (fixed !== w) typos.set(w, fixed);
  }
  const fixTypos = (d) => {
    if (!typos.size || !d.words.some((w) => typos.has(w))) return d;
    const uni = d.uni.map((w) => typos.get(w) ?? w);
    return { words: [...new Set(uni)], terms: termsOf(uni) };
  };
  const fixedDocs = analysed.map(fixTypos);
  const fixedParts = analysedParts.map((list) => list.map(fixTypos));
  const q = termsOf(qUni);
  const idf = rarity([...fixedDocs.map((d) => d.terms), q], docs.length + 1);
  const qWeights = new Float64Array(TOKEN_ID.size); // token -> its weight in the query (0 = not in it)
  let qNorm = 0;
  for (let k = 0; k < q.ids.length; k++) {
    const w = q.weights[k] * idf(q.ids[k]);
    qWeights[q.ids[k]] = w;
    qNorm += w * w;
  }
  qNorm = Math.sqrt(qNorm) || 1;
  const qWords = new Set(qUni.filter((t) => !isGeneric(t)));
  const alike = ({ terms: { ids, weights } }) => {
    let dot = 0;
    let norm = 0;
    for (let k = 0; k < ids.length; k++) {
      const w = weights[k] * idf(ids[k]);
      norm += w * w;
      dot += w * qWeights[ids[k]];
    }
    return dot / (qNorm * (Math.sqrt(norm) || 1));
  };
  return docs
    .map((d, i) => {
      const { words } = fixedDocs[i];
      let score = alike(fixedDocs[i]);
      for (const p of fixedParts[i]) score = Math.max(score, alike(p));
      let shared = 0; // how many meaningful words (not "broken", "issue", "weird"…) the two texts really share, typos and synonyms allowed for
      for (const w of words) if (qWords.has(w)) shared++;
      return { id: d.id, score, shared };
    })
    .sort((a, b) => b.score - a.score);
}
