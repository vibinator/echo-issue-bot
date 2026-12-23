//! Developer tool (`--brain file.json`): answers matching questions as JSON, to compare this version with the original.
use crate::{db, embed, kb, similarity as sim};
use serde_json::{Value, json};
pub async fn run(file: &str) {
    let ask: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let on = !embed::off() && embed::warm().await;
    let texts: Vec<String> = crate::util::strs(&ask["texts"]).into_iter().map(String::from).collect();
    let docs: Vec<db::Doc> = ask["docs"].as_array().unwrap().iter().map(|d| db::Doc { id: d["id"].as_i64().unwrap(), text: d["text"].as_str().unwrap().into(), parts: crate::util::strs(&d["parts"]).into_iter().map(String::from).collect() }).collect();
    let mut out = vec![];
    for t in &texts {
        let meaning = if on { embed::answers(t, &[], &Default::default()).await } else { Default::default() };
        out.push(json!({ "rank": sim::rank_docs(t, &docs).into_iter().map(|(i, s, n)| json!([i, s, n])).collect::<Vec<_>>(), "category": sim::detect_category(t, false),
            "words": kb::suggest(t, &kb::Ask { max: 5, ..Default::default() }).into_iter().map(|h| json!([h.id, h.score])).collect::<Vec<_>>(),
            "both": kb::suggest(t, &kb::Ask { max: 5, bug: true, meaning, ..Default::default() }).into_iter().map(|h| json!([h.id, h.score])).collect::<Vec<_>>() }));
    }
    let list: Vec<(i64, String)> = docs.iter().map(|d| (d.id, d.text.clone())).collect();
    let docs: Vec<embed::IssueDoc> = docs.iter().map(|d| embed::IssueDoc { id: d.id, title: d.text.clone(), texts: d.parts.clone(), kind: "bug".into() }).collect();
    println!("{}", json!({ "each": out, "pairs": sim::pairs(&list, 0.12), "meaning": embed::issue_pairs(&docs, 0.2).await }));
}

pub fn vectors(q: &str, model: &str) {
    let q: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(q).unwrap()).unwrap();
    let m = crate::model::Model::load(std::path::Path::new(model)).unwrap();
    let t: Vec<&str> = crate::util::strs(&q["texts"]).into_iter().filter(|t| !t.is_empty()).collect();
    let at = std::time::Instant::now();
    let v: Vec<Vec<f32>> = t.iter().map(|t| m.embed(t)).collect();
    eprintln!("{:.2} ms per text", at.elapsed().as_secs_f64() * 1000.0 / t.len() as f64);
    println!("{}", serde_json::json!(v));
}
