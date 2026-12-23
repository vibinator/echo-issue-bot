//! Built-in answers, and which answers fit what a player wrote.
use crate::db::Article;
use crate::similarity::rank;
use crate::util::{DATA, env_num, js_re, strs};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

pub struct Answer { #[allow(dead_code)] pub id: &'static str, pub key: String, pub title: &'static str, pub symptoms: &'static str, pub fix: &'static str, pub source: &'static str, pub text: String, pattern: Option<Regex>, install: bool }
pub static KB: LazyLock<Vec<Answer>> = LazyLock::new(|| {
    let install: HashSet<&str> = strs(&DATA["install_ids"]).into_iter().collect();
    DATA["kb"].as_array().unwrap().iter().map(|e| {
        let t = |k: &str| e[k].as_str().unwrap();
        Answer { id: t("id"), key: format!("kb:{}", t("id")), title: t("title"), symptoms: t("symptoms"), fix: t("fix"), source: t("source"), text: format!("{} {}", t("title"), t("symptoms")),
            pattern: e["pattern"].as_str().map(|p| js_re(&format!("(?i){p}"))), install: install.contains(t("id")) }
    }).collect()
});
pub fn built_in(key: &str) -> Option<&'static Answer> { KB.iter().find(|e| e.key == key) }

const THRESHOLD: f64 = 0.15;
const ONE_WORD: f64 = 0.22; // one shared word can be a coincidence, so it has to score higher
static SEM_MIN: LazyLock<f64> = LazyLock::new(|| env_num("EMBED_MIN", 0.42));

#[derive(Clone, Debug, PartialEq)]
pub struct Hint { pub id: String, pub title: String, pub fix: String, pub source: String, pub score: f64, pub custom: bool }
pub fn article_text(a: &Article) -> String { match &a.link { Some(l) if !l.is_empty() => format!("{}\n\n🔗 {l}", a.body), _ => a.body.clone() } }

fn platforms(t: &str) -> BTreeSet<u8> {
    let t = t.to_lowercase();
    [re!(r"\b(quest\d?|oculus|meta|headset|standalone|apk|sideload|adb)\b"), re!(r"\b(pc|windows|steam|steamvr|computer|desktop|exe)\b"), re!(r"\b(linux|proton|wine|deck)\b")]
        .iter().enumerate().filter(|(_, r)| r.is_match(&t)).map(|(n, _)| n as u8).collect()
}
#[derive(Default)]
pub struct Ask<'a> {
    pub articles: &'a [Article], pub learned: HashMap<i64, String>, pub max: usize,
    /// A bug report: answers about installing are left out.
    pub bug: bool,
    /// Learned from how players reacted: answers that often help rank a little higher.
    pub boost: HashMap<String, f64>,
    /// How close in meaning each answer is.
    pub meaning: HashMap<String, f64>,
}
/// The answers that fit, best first. Close in meaning counts as a fit even without a shared word.
pub fn suggest(text: &str, ask: &Ask) -> Vec<Hint> {
    let lower = text.to_lowercase();
    let asked = platforms(text);
    struct P<'a> { id: String, text: String, exact: bool, article: Option<&'a Article>, kb: Option<&'static Answer> }
    let mut pool: Vec<P> = KB.iter().filter(|e| !(ask.bug && e.install)).map(|e| P { id: e.key.clone(), text: e.text.clone(), exact: e.pattern.as_ref().is_some_and(|p| p.is_match(text)), article: None, kb: Some(e) }).collect();
    pool.extend(ask.articles.iter().map(|a| P {
        id: format!("a:{}", a.id), text: format!("{} {} {}", a.title, a.symptoms, ask.learned.get(&a.id).map(String::as_str).unwrap_or("")),
        exact: a.phrases.as_deref().unwrap_or("").split('\n').map(|p| p.trim().to_lowercase()).any(|p| crate::util::len16(&p) >= 4 && lower.contains(&p)), article: Some(a), kb: None,
    }));
    let ranked: HashMap<String, (f64, usize)> = rank(text, pool.iter().map(|p| (p.id.clone(), p.text.as_str(), &[][..]))).into_iter().map(|m| (m.id, (m.score, m.shared))).collect();
    let mut out: Vec<(f64, &P)> = pool.iter().filter_map(|p| {
        let (score, shared) = ranked.get(&p.id).copied().unwrap_or_default();
        let word = if p.exact { 1.0 } else {
            let mut x = score * ask.boost.get(&p.id).unwrap_or(&1.0);
            let mine = platforms(&p.text);
            if !asked.is_empty() && !mine.is_empty() { x *= if mine.is_disjoint(&asked) { 0.6 } else { 1.15 }; }
            x.min(1.0)
        };
        let word_ok = p.exact || (shared >= 1 && word >= if shared == 1 { ONE_WORD } else { THRESHOLD });
        let min = *SEM_MIN + if p.kb.is_some() { 0.05 } else { 0.0 }; // built-in answers are lists of keywords, not sentences: a little stricter
        let sem = match ask.meaning.get(&p.id) { Some(&c) if c >= min => 0.55 + 0.45 * ((c - min) / 0.35).min(1.0) + if p.kb.is_some() { 0.0 } else { 0.04 }, _ => 0.0 };
        if !word_ok && sem == 0.0 { return None; }
        Some(((if word_ok && sem > 0.0 { word.max(sem) + 0.1 } else if word_ok { word.max(sem) } else { sem }).min(1.0), p))
    }).collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().take(ask.max).map(|(score, p)| match (p.kb, p.article) {
        (Some(e), _) => Hint { id: p.id.clone(), title: e.title.into(), fix: e.fix.into(), source: e.source.into(), score, custom: false },
        (_, Some(a)) => Hint { id: p.id.clone(), title: a.title.clone(), fix: article_text(a), source: "Server knowledge base".into(), score, custom: true },
        _ => unreachable!(),
    }).collect()
}
