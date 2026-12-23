//! How alike are two texts, by their words: normalise -> fix typos -> weigh by how rare a word is -> compare (TF-IDF, cosine).
use crate::db::Doc;
use crate::util::{DATA, js_re, len16, strs};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::cell::RefCell;
use std::sync::LazyLock;

struct Words {
    stop: HashSet<&'static str>, canon: HashMap<&'static str, &'static str>, suffixes: Vec<(&'static str, usize)>, phrases: Vec<(Regex, String, bool)>,
    slang: HashMap<&'static str, &'static str>, generic: HashSet<&'static str>, protected: HashSet<&'static str>,
}
static W: LazyLock<Words> = LazyLock::new(|| {
    let d = &*DATA;
    let mut canon = HashMap::new();
    for m in ["syn", "extra"] { for (c, ws) in d[m].as_object().unwrap() { for w in strs(ws) { canon.insert(w, c.as_str()); } } }
    let phrases = d["phrases"].as_array().unwrap().iter().map(|p| {
        let (src, to) = (p[0].as_str().unwrap(), p[1].as_str().unwrap());
        // "followed by": what follows is matched as well, but not replaced
        let ahead = src.find("(?=").map(|at| js_re(&format!("({})({}", &src[..at], &src[at + 3..])));
        let is_ahead = ahead.is_some();
        (ahead.unwrap_or_else(|| js_re(src)), to.replace("$1", "${1}"), is_ahead)
    }).collect();
    Words {
        stop: strs(&d["stop"]).into_iter().collect(), canon, phrases, slang: d["slang"].as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect(),
        suffixes: d["suffixes"].as_array().unwrap().iter().map(|x| (x[0].as_str().unwrap(), x[1].as_u64().unwrap() as usize)).collect(),
        generic: strs(&d["generic"]).into_iter().collect(), protected: strs(&d["protect"]).into_iter().collect(),
    }
});

/// "connecting", "connection" and "connected" meet in the middle.
fn stem(w: &str) -> String {
    if let Some(c) = W.canon.get(w) { return c.to_string(); }
    let mut st = w;
    for (suffix, min) in &W.suffixes {
        if let Some(rest) = w.strip_suffix(suffix) && len16(rest) >= *min { st = rest; break; }
    }
    W.canon.get(st).copied().unwrap_or(st).to_string()
}
/// "laaag" -> "lag"
fn unstretch(t: &str) -> String {
    let c: Vec<char> = t.chars().collect();
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    while i < c.len() {
        let mut j = i + 1;
        while j < c.len() && c[j] == c[i] { j += 1; }
        let n = if j - i >= 3 && c[i].is_alphabetic() { 1 } else { j - i };
        for _ in 0..n { out.push(c[i]); }
        i = j;
    }
    out
}
fn normalize(text: &str) -> String {
    static SLANG: LazyLock<Regex> = LazyLock::new(|| js_re(&format!(r"\b({})\b", W.slang.keys().copied().collect::<Vec<_>>().join("|"))));
    static NOT: LazyLock<Regex> = LazyLock::new(|| js_re(r"\b(wo|doesn|don|didn|ca|couldn|isn|aren|wasn)(n?)t\b"));
    let mut t: String = text.to_lowercase().chars().filter(|c| !matches!(c, '\'' | '’' | '`')).collect();
    t = unstretch(&t);
    t = SLANG.replace_all(&t, |m: &regex::Captures| W.slang[&m[1]]).into_owned();
    t = NOT.replace_all(&t, |m: &regex::Captures| match (&m[1], &m[2]) {
        ("wo", "n") => "wo n t".into(), ("ca", "n") => "can t".into(), ("wo" | "ca", _) => m[0].to_string(), (w, "") => format!("{w} t"), _ => m[0].to_string(),
    }).into_owned();
    for (re, to, ahead) in &W.phrases {
        if !re.is_match(&t) { continue; }
        if !ahead { t = re.replace_all(&t, to.as_str()).into_owned(); continue; }
        let mut out = String::new();
        let mut at = 0;
        while let Some(m) = re.captures_at(&t, at) {
            let g = m.get(1).unwrap();
            out += &t[at..g.start()];
            out += to;
            at = g.end();
        }
        out += &t[at..];
        t = out;
    }
    t
}

// ---- typos ----
/// Optimal string alignment: a swap like "crahs" counts as one mistake. Gives up past `max`.
fn distance(a: &[char], b: &[char], max: usize) -> usize {
    if a.len().abs_diff(b.len()) > max { return max + 1; }
    let (mut p2, mut p, mut c) = ([0usize; 50], [0usize; 50], [0usize; 50]);
    for (j, x) in p.iter_mut().enumerate().take(b.len() + 1) { *x = j; }
    for i in 1..=a.len() {
        c[0] = i;
        let mut least = i;
        for j in 1..=b.len() {
            let mut v = (p[j] + 1).min(c[j - 1] + 1).min(p[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] { v = v.min(p2[j - 2] + 1); }
            c[j] = v;
            least = least.min(v);
        }
        if least > max { return max + 1; }
        (p2, p, c) = (p, c, p2);
    }
    p[b.len()]
}
fn letters(w: &[char]) -> u32 { w.iter().fold(0, |m, c| m | 1 << (*c as u32 & 31)) }
struct Known { word: String, chars: Vec<char>, letters: u32 }
/// Words to correct typos towards, by length, in the order they were added.
#[derive(Default)]
struct Vocab { all: HashSet<String>, by_len: HashMap<usize, Vec<Known>>, domain: bool }
impl Vocab {
    fn add(&mut self, w: &str) {
        if !self.all.insert(w.to_string()) { return; }
        let chars: Vec<char> = w.chars().collect();
        if chars.len() <= 50 { self.by_len.entry(chars.len()).or_default().push(Known { word: w.into(), letters: letters(&chars), chars }); }
    }
    /// The closest known word: 1 mistake for 4-7 letters, 2 for longer ones. Short words and numbers are left alone.
    fn fix(&self, tok: &str) -> Option<&str> {
        if self.all.contains(tok) { return None; }
        let t: Vec<char> = tok.chars().collect();
        if t.len() < 4 || t.len() > 48 || t.iter().any(char::is_ascii_digit) { return None; }
        let limit = if t.len() >= 8 { 2 } else { 1 };
        let (mine, mut best, mut best_d) = (letters(&t), None, limit + 1);
        for len in t.len() - limit..=t.len() + limit {
            for k in self.by_len.get(&len).into_iter().flatten() {
                if (mine ^ k.letters).count_ones() as usize > 2 * limit { continue; }
                if self.domain && W.protected.contains(k.word.as_str()) { continue; } // never towards ordinary words like "beta" or "patch"
                let d = distance(&t, &k.chars, limit);
                if d >= best_d { continue; }
                if t.len() == 4 && !(k.chars.len() == 4 && { let (mut a, mut b) = (t.clone(), k.chars.clone()); a.sort(); b.sort(); a == b }) { continue; } // "pnig" -> "ping" only
                best_d = d;
                best = Some(k.word.as_str());
            }
        }
        best
    }
}
static KNOWN: LazyLock<Vocab> = LazyLock::new(|| {
    let d = &*DATA;
    let mut v = Vocab { domain: true, ..Default::default() };
    let mut add = |w: &str| if !w.contains(' ') { v.add(w); v.add(&stem(w)); };
    for m in ["syn", "extra"] {
        d[m].as_object().unwrap().keys().for_each(|w| add(w));
        d[m].as_object().unwrap().values().flat_map(strs).for_each(&mut add);
    }
    d["categories"].as_object().unwrap().values().flat_map(strs).for_each(&mut add);
    strs(&d["terms"]).into_iter().for_each(&mut add);
    strs(&d["protect"]).into_iter().for_each(&mut add);
    v
});

// ---- texts as numbers ----
struct Text { uni: Vec<u32>, words: Vec<u32>, terms: Rc<Terms> }
type Terms = Vec<(u32, f64)>;
#[derive(Default)]
struct Cache { ids: HashMap<String, u32>, names: Vec<String>, canon: HashMap<String, String>, texts: HashMap<String, Rc<Text>> }
thread_local! { static CACHE: RefCell<Cache> = RefCell::default(); }
const GAP: u32 = 1 << 31; // marks pairs of words, which have numbers of their own
impl Cache {
    fn id(&mut self, w: &str) -> u32 {
        if let Some(&n) = self.ids.get(w) { return n; }
        let n = self.names.len() as u32;
        self.names.push(w.to_string());
        self.ids.insert(w.to_string(), n);
        n
    }
    fn text(&mut self, text: &str) -> Rc<Text> {
        if let Some(t) = self.texts.get(text) { return t.clone(); }
        let mut uni = vec![];
        let clean: String = normalize(text).chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        for w in clean.split_whitespace() {
            if W.stop.contains(w) || (w.len() == 1 && w.as_bytes()[0].is_ascii_digit()) { continue; }
            let c = match self.canon.get(w) { Some(c) => c.clone(), None => {
                let st = stem(w);
                let c = stem(KNOWN.fix(&st).unwrap_or(&st));
                self.canon.insert(w.to_string(), c.clone());
                c
            } };
            uni.push(self.id(&c));
        }
        let t = Rc::new(Text { words: distinct(&uni), terms: Rc::new(self.terms(&uni)), uni });
        self.texts.insert(text.to_string(), t.clone());
        t
    }
    /// The distinct words and pairs of words with their weight, before rarity is counted in.
    fn terms(&mut self, uni: &[u32]) -> Terms {
        let mut order: Vec<(u32, f64, f64)> = vec![]; // token, how often, how much it says
        let mut at = HashMap::new();
        let dull = |c: &Cache, w: u32| W.generic.contains(c.names[w as usize].as_str());
        for &w in uni {
            let n = *at.entry(w).or_insert_with(|| { order.push((w, 0.0, if dull(self, w) { 0.3 } else { 1.0 })); order.len() - 1 });
            order[n].1 += 1.0;
        }
        for p in uni.windows(2) {
            let key = format!("{}_{}", self.names[p[0] as usize], self.names[p[1] as usize]);
            let id = self.id(&key) | GAP;
            let n = *at.entry(id).or_insert_with(|| { order.push((id, 0.0, 0.5 * if dull(self, p[0]) || dull(self, p[1]) { 0.3 } else { 1.0 })); order.len() - 1 });
            order[n].1 += 1.0;
        }
        order.into_iter().map(|(t, c, w)| (t & !GAP, (1.0 + c.ln()) * w)).collect()
    }
    fn trim(&mut self) {
        if self.names.len() > 150_000 || self.texts.len() > 6000 || self.canon.len() > 30_000 { *self = Cache::default(); }
    }
}
fn distinct(l: &[u32]) -> Vec<u32> { let mut seen = HashSet::new(); l.iter().copied().filter(|x| seen.insert(*x)).collect() }

/// How much each token says, from how many of these texts use it.
struct Rarity { df: Vec<u32>, n: f64 }
impl Rarity {
    fn new<'a>(lists: impl Iterator<Item = &'a Terms>, tokens: usize, n: usize) -> Self {
        let mut df = vec![0; tokens];
        for l in lists { for (t, _) in l { df[*t as usize] += 1; } }
        Rarity { df, n: n as f64 }
    }
    fn of(&self, t: u32) -> f64 { (1.0 + self.n / f64::from(self.df[t as usize])).ln() }
}

#[derive(Clone, Debug)]
pub struct Match { pub id: String, pub score: f64, pub shared: usize }
/// Every document with how alike it is to `query`, best first. An issue scores as well as its best report, so it doesn't get harder to match as it grows.
/// `shared`: how many meaningful words they have in common.
pub fn rank<'a>(query: &str, docs: impl Iterator<Item = (String, &'a str, &'a [String])>) -> Vec<Match> {
    CACHE.with_borrow_mut(|c| {
        c.trim();
        struct D { id: String, main: Rc<Text>, parts: Vec<Rc<Text>> }
        let docs: Vec<D> = docs.map(|(id, text, parts)| D { id, main: c.text(text), parts: parts.iter().map(|p| c.text(p)).collect() }).collect();
        if docs.is_empty() { return vec![]; }
        // Typos in the question are corrected to words the documents use, and the other way round.
        let vocab_ids = distinct(&docs.iter().flat_map(|d| d.main.words.iter().copied()).collect::<Vec<_>>());
        let have: HashSet<u32> = vocab_ids.iter().copied().collect();
        let mut vocab = None;
        let asked = c.text(query).uni.clone();
        let q_uni: Vec<u32> = asked.into_iter().map(|w| {
            if have.contains(&w) || KNOWN.all.contains(&c.names[w as usize]) { return w; }
            let v = vocab.get_or_insert_with(|| { let mut v = Vocab::default(); for &x in &vocab_ids { v.add(&c.names[x as usize]); } v });
            match v.fix(&c.names[w as usize]) { Some(f) => c.ids[f], None => w }
        }).collect();
        let mut q_vocab = Vocab::default();
        for &w in &q_uni { q_vocab.add(&c.names[w as usize]); }
        let typos: HashMap<u32, u32> = vocab_ids.iter().filter(|w| !KNOWN.all.contains(&c.names[**w as usize])).filter_map(|&w| q_vocab.fix(&c.names[w as usize]).map(|f| (w, c.ids[f]))).collect();
        let mut fixed = |t: &Rc<Text>| -> (Vec<u32>, Rc<Terms>) {
            if typos.is_empty() || !t.words.iter().any(|w| typos.contains_key(w)) { return (t.words.clone(), t.terms.clone()); }
            let uni: Vec<u32> = t.uni.iter().map(|w| *typos.get(w).unwrap_or(w)).collect();
            (distinct(&uni), Rc::new(c.terms(&uni)))
        };
        let mains: Vec<_> = docs.iter().map(|d| fixed(&d.main)).collect();
        let parts: Vec<Vec<_>> = docs.iter().map(|d| d.parts.iter().map(|p| fixed(p).1).collect()).collect();
        let q = c.terms(&q_uni);
        let idf = Rarity::new(mains.iter().map(|m| &*m.1).chain([&q]), c.names.len(), docs.len() + 1);
        // A word only found in one report by itself can't happen: the main text holds every report. After fixing typos it can, so guard.
        let rare = |t: u32| if idf.df[t as usize] == 0 { 0.0 } else { idf.of(t) };
        let q_w: HashMap<u32, f64> = q.iter().map(|&(t, w)| (t, w * rare(t))).collect();
        let q_norm = q_w.values().map(|w| w * w).sum::<f64>().sqrt();
        let q_norm = if q_norm == 0.0 { 1.0 } else { q_norm };
        let q_words: HashSet<u32> = q_uni.iter().copied().filter(|w| !W.generic.contains(c.names[*w as usize].as_str())).collect();
        let alike = |terms: &Terms| {
            let (mut dot, mut norm) = (0.0, 0.0);
            for &(t, w) in terms {
                let w = w * rare(t);
                norm += w * w;
                if let Some(x) = q_w.get(&t) { dot += w * x; }
            }
            dot / (q_norm * if norm == 0.0 { 1.0 } else { norm.sqrt() })
        };
        let mut out: Vec<Match> = docs.into_iter().enumerate().map(|(i, d)| Match {
            id: d.id, score: parts[i].iter().map(|p| alike(p)).fold(alike(&mains[i].1), f64::max), shared: mains[i].0.iter().filter(|w| q_words.contains(w)).count(),
        }).collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out
    })
}
pub fn rank_docs(query: &str, docs: &[Doc]) -> Vec<(i64, f64, usize)> {
    rank(query, docs.iter().map(|d| (d.id.to_string(), d.text.as_str(), d.parts.as_slice()))).into_iter().map(|m| (m.id.parse().unwrap(), m.score, m.shared)).collect()
}

/// Every pair of documents at least `floor` alike, best first. Only documents that share a word are ever compared.
pub fn pairs(docs: &[(i64, String)], floor: f64) -> Vec<(i64, i64, f64)> {
    if docs.len() < 2 { return vec![]; }
    CACHE.with_borrow_mut(|c| {
        c.trim();
        let texts: Vec<_> = docs.iter().map(|d| c.text(&d.1)).collect();
        let idf = Rarity::new(texts.iter().map(|t| &*t.terms), c.names.len(), docs.len());
        let mut norms = vec![0.0; docs.len()];
        let mut uses: HashMap<u32, Vec<(usize, f64)>> = HashMap::new();
        for (i, t) in texts.iter().enumerate() {
            for &(tok, w) in &*t.terms { let w = w * idf.of(tok); norms[i] += w * w; uses.entry(tok).or_default().push((i, w)); }
        }
        for n in &mut norms { *n = if *n == 0.0 { 1.0 } else { n.sqrt() }; }
        let common = (docs.len() as f64 / 2.0).max(50.0);
        let mut out = vec![];
        let mut dots = vec![0.0; docs.len()];
        for (i, t) in texts.iter().enumerate() {
            let mut met = vec![];
            for (tok, _) in &*t.terms {
                let l = &uses[tok];
                if l.len() as f64 > common { continue; }
                let at = l.partition_point(|x| x.0 < i);
                let mine = l[at].1;
                for &(j, w) in &l[at + 1..] { if dots[j] == 0.0 { met.push(j); } dots[j] += mine * w; }
            }
            for j in met {
                let score = dots[j] / (norms[i] * norms[j]);
                dots[j] = 0.0;
                if score >= floor { out.push((docs[i].0, docs[j].0, score)); }
            }
        }
        out.sort_by(|a, b| b.2.total_cmp(&a.2));
        out
    })
}

// ---------- categories ----------
pub const INSTALL_CATEGORY: &str = "Install / Setup";
pub fn categories() -> impl Iterator<Item = &'static str> { DATA["categories"].as_object().unwrap().keys().map(String::as_str) }
/// Whole words with their usual endings: "hang" also counts in "hangs", but not in "change".
pub fn detect_category(text: &str, install: bool) -> &'static str {
    static FIND: LazyLock<Vec<(&str, Vec<Regex>)>> = LazyLock::new(|| DATA["categories"].as_object().unwrap().iter().map(|(c, ws)| (c.as_str(), strs(ws).into_iter().map(|w| {
        let body = match w.strip_suffix('e') { Some(b) => format!("{b}(?:e|es|ed|er|ers|ing)"), None => format!("{w}(?:s|es|ed|er|ers|ing|y|{}(?:y|ed|er|ing))?", w.chars().last().unwrap()) };
        js_re(&format!("(?:^|[^a-z]){body}(?:[^a-z]|$)"))
    }).collect())).collect());
    if install { return INSTALL_CATEGORY; }
    let t = text.to_lowercase();
    let (mut best, mut most) = ("Other", 0);
    for (c, ws) in FIND.iter().filter(|(c, _)| *c != INSTALL_CATEGORY) {
        let n = ws.iter().filter(|w| w.is_match(&t)).count();
        if n > most { (best, most) = (c, n); }
    }
    best
}
