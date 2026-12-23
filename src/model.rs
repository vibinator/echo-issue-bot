//! The sentence model (mdbr-leaf-mt, a 6-layer BERT; Apache-2.0, by MongoDB), run without any library: weights as 8-bit numbers, one CPU core.
//! It turns a text into 384 numbers; texts that mean the same end up close together.
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

const D: usize = 384;
const FF: usize = 1536;
const HEADS: usize = 12;
const LAYERS: usize = 6;
const VOCAB: usize = 30522;
const MAX_TOKENS: usize = 256;
pub const REVISION: &str = "1ed41b22ce166d66c24f88ebfc340e1f03adb20f";
const MAGIC: &[u8; 8] = b"LEAFMT01";

/// A matrix of 8-bit weights; every row has its own scale.
struct Matrix { rows: usize, cols: usize, w: Vec<i8>, scale: Vec<f32>, bias: Vec<f32> }
struct Norm { w: Vec<f32>, b: Vec<f32> }
struct Layer { q: Matrix, k: Matrix, v: Matrix, o: Matrix, n1: Norm, up: Matrix, down: Matrix, n2: Norm }
pub struct Model { words: Matrix, pos: Vec<f32>, kind: Vec<f32>, norm: Norm, layers: Vec<Layer>, vocab: HashMap<Box<str>, u32>, gelu: Gelu }

// ---------- arithmetic ----------
/// One row of input against four rows of weights at once: the input is only prepared once.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn dot4_avx2(x: &[i8], w: [&[i8]; 4]) -> [i32; 4] {
    use std::arch::x86_64::*;
    let n = x.len() / 32;
    let mut s = [_mm256_setzero_si256(); 4];
    let ones = _mm256_set1_epi16(1);
    for i in 0..n {
        // SAFETY: i * 32 + 32 <= the length, which is the same for all five slices (checked by the caller's slicing).
        let v = unsafe { _mm256_loadu_si256(x.as_ptr().add(i * 32).cast()) };
        let size = _mm256_abs_epi8(v);
        for k in 0..4 {
            let y = unsafe { _mm256_loadu_si256(w[k].as_ptr().add(i * 32).cast()) };
            // Pairs are added in 16 bits: both sides stay within 127, and 2 * 127 * 127 fits.
            s[k] = _mm256_add_epi32(s[k], _mm256_madd_epi16(_mm256_maddubs_epi16(size, _mm256_sign_epi8(y, v)), ones));
        }
    }
    std::array::from_fn(|k| {
        let mut out = [0i32; 8];
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), s[k]) };
        out.iter().sum::<i32>() + dot_plain(&x[n * 32..], &w[k][n * 32..])
    })
}
fn dot_plain(a: &[i8], b: &[i8]) -> i32 { a.iter().zip(b).map(|(x, y)| i32::from(*x) * i32::from(*y)).sum() }
#[inline(always)]
fn dot4(x: &[i8], w: [&[i8]; 4]) -> [i32; 4] {
    assert!(w.iter().all(|r| r.len() == x.len()));
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") { return unsafe { dot4_avx2(x, w) }; }
    w.map(|r| dot_plain(x, r))
}
#[inline(always)]
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = ca.remainder().iter().zip(cb.remainder()).map(|(x, y)| x * y).sum();
    for (x, y) in ca.zip(cb) { for k in 0..8 { s[k] += x[k] * y[k]; } }
    s.iter().sum::<f32>() + tail
}
impl Matrix {
    /// out[t] = w * x[t] + bias, for every token t.
    #[inline(always)]
    fn mul(&self, x: &[f32]) -> Vec<f32> {
        let (n, c) = (x.len() / self.cols, self.cols);
        let mut out = vec![0f32; n * self.rows];
        let mut q = vec![0i8; x.len()];
        let mut size = vec![0f32; n];
        for t in 0..n {
            let row = &x[t * c..(t + 1) * c];
            let top = row.iter().fold(0f32, |m, v| if v.abs() > m { v.abs() } else { m });
            if top == 0.0 { continue; }
            let k = 127.0 / top;
            for (a, b) in q[t * c..(t + 1) * c].iter_mut().zip(row) { *a = (b * k).round_ties_even() as i8; }
            size[t] = top / 127.0;
        }
        // Four rows of weights against every token, then the next four: the weights are read from memory once, not once per token.
        for r in (0..self.rows).step_by(4) { // every matrix here has a multiple of four rows
            let w = std::array::from_fn(|k| &self.w[(r + k) * c..(r + k + 1) * c]);
            for t in 0..n {
                let d = dot4(&q[t * c..(t + 1) * c], w);
                for (k, d) in d.into_iter().enumerate() { out[t * self.rows + r + k] = d as f32 * self.scale[r + k] * size[t] + self.bias[r + k]; }
            }
        }
        out
    }
}
impl Norm {
    #[inline(always)]
    fn apply(&self, x: &mut [f32]) {
        for row in x.chunks_exact_mut(D) {
            let mean = row.iter().sum::<f32>() / D as f32;
            let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / D as f32;
            let k = 1.0 / (var + 1e-12).sqrt();
            for (n, v) in row.iter_mut().enumerate() { *v = (*v - mean) * k * self.w[n] + self.b[n]; }
        }
    }
}
/// GELU, x * P(X <= x) for a normal distribution, from a table with straight lines in between.
struct Gelu(Vec<f32>);
const STEPS: f32 = 256.0;
impl Gelu {
    fn new() -> Self {
        Gelu((0..=(16.0 * STEPS) as i32 + 1).map(|i| {
            let x = i as f32 / STEPS - 8.0;
            let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
            let t = 1.0 / (1.0 + 0.327_591_1 * z);
            let erf = 1.0 - (((((1.061_405_4 * t - 1.453_152_1) * t) + 1.421_413_8) * t - 0.284_496_74) * t + 0.254_829_6) * t * (-z * z).exp();
            0.5 * x * (1.0 + if x < 0.0 { -erf } else { erf })
        }).collect())
    }
    #[inline(always)]
    fn of(&self, x: f32) -> f32 {
        if x >= 7.99 { return x; }
        if x <= -7.99 { return 0.0; }
        let at = (x + 8.0) * STEPS;
        let i = at as usize;
        self.0[i] + (self.0[i + 1] - self.0[i]) * (at - i as f32)
    }
}

impl Model {
    /// One unit vector per text.
    pub fn embed(&self, text: &str) -> Vec<f32> {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") { return unsafe { self.embed_fast(text) }; }
        self.embed_any(text)
    }
    /// The same, compiled for processors with these instructions (all since about 2015).
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    fn embed_fast(&self, text: &str) -> Vec<f32> { self.embed_any(text) }
    #[inline(always)]
    fn embed_any(&self, text: &str) -> Vec<f32> {
        let ids = self.tokens(text);
        let n = ids.len();
        let mut x = vec![0f32; n * D];
        for (t, &id) in ids.iter().enumerate() {
            let (id, row) = (id as usize, &mut x[t * D..(t + 1) * D]);
            for (k, v) in row.iter_mut().enumerate() { *v = f32::from(self.words.w[id * D + k]) * self.words.scale[id] + self.pos[t * D + k] + self.kind[k]; }
        }
        self.norm.apply(&mut x);
        let hd = D / HEADS;
        let shrink = 1.0 / (hd as f32).sqrt();
        for l in &self.layers {
            let (q, k, v) = (l.q.mul(&x), l.k.mul(&x), l.v.mul(&x));
            let mut seen = vec![0f32; n * D];
            let mut w = vec![0f32; n];
            for h in 0..HEADS {
                let part = |m: &[f32], t: usize| -> std::ops::Range<usize> { let _ = m; t * D + h * hd..t * D + (h + 1) * hd };
                for t in 0..n {
                    for (u, s) in w.iter_mut().enumerate() { *s = dot(&q[part(&q, t)], &k[part(&k, u)]) * shrink; }
                    let top = w.iter().copied().fold(f32::MIN, f32::max);
                    let mut sum = 0.0;
                    for s in &mut w { *s = (*s - top).exp(); sum += *s; }
                    let out = &mut seen[t * D + h * hd..t * D + (h + 1) * hd];
                    for (u, s) in w.iter().enumerate() { let s = s / sum; for (o, y) in out.iter_mut().zip(&v[part(&v, u)]) { *o += s * y; } }
                }
            }
            for (a, b) in x.iter_mut().zip(l.o.mul(&seen)) { *a += b; }
            l.n1.apply(&mut x);
            let mut up = l.up.mul(&x);
            for v in &mut up { *v = self.gelu.of(*v); }
            for (a, b) in x.iter_mut().zip(l.down.mul(&up)) { *a += b; }
            l.n2.apply(&mut x);
        }
        let mut out = vec![0f32; D];
        for row in x.chunks_exact(D) { for (o, v) in out.iter_mut().zip(row) { *o += v; } }
        let len = dot(&out, &out).sqrt().max(1e-9);
        for v in &mut out { *v /= len; }
        out
    }

    /// Text -> word pieces, the way BERT was taught: lower case, no accents, "controllers" -> "controllers" or "control" + "##lers".
    fn tokens(&self, text: &str) -> Vec<u32> {
        let mut words: Vec<String> = vec![String::new()];
        for c in text.to_lowercase().nfd() {
            if c == '\0' || c == '\u{fffd}' || (c.is_control() && !c.is_whitespace()) || matches!(c as u32, 0x300..=0x36f | 0x200b..=0x200f | 0x202a..=0x202e | 0xfe00..=0xfe0f | 0xfeff) { continue; }
            if c.is_whitespace() { words.push(String::new()); }
            else if c.is_ascii_punctuation() || matches!(c as u32, 0xa1 | 0xa7 | 0xab | 0xb6 | 0xb7 | 0xbb | 0xbf | 0x2010..=0x2027 | 0x2030..=0x205e | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x4e00..=0x9fff) { words.push(c.into()); words.push(String::new()); }
            else { words.last_mut().unwrap().push(c); }
        }
        let mut out = vec![101];
        for w in words.iter().filter(|w| !w.is_empty()) {
            let at: Vec<usize> = w.char_indices().map(|x| x.0).chain([w.len()]).collect();
            let mut pieces = vec![];
            let mut from = 0;
            while from + 1 < at.len() && at.len() <= 101 {
                let found = (from + 1..at.len()).rev().find_map(|to| {
                    let p = &w[at[from]..at[to]];
                    let id = if from == 0 { self.vocab.get(p) } else { self.vocab.get(format!("##{p}").as_str()) };
                    id.map(|i| (*i, to))
                });
                match found { Some((id, to)) => { pieces.push(id); from = to; } None => { pieces.clear(); break; } }
            }
            if pieces.is_empty() { pieces.push(100); } // unknown
            out.extend(pieces);
            if out.len() >= MAX_TOKENS - 1 { out.truncate(MAX_TOKENS - 1); break; }
        }
        out.push(102);
        out
    }

    // ---------- the file ----------
    pub fn load(file: &Path) -> std::io::Result<Model> {
        let mut f = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(file)?);
        let mut magic = [0u8; 8];
        f.read_exact(&mut magic)?;
        if &magic != MAGIC { return Err(std::io::Error::other("not a model file of this version")); }
        fn floats(f: &mut impl Read, n: usize) -> std::io::Result<Vec<f32>> {
            let mut b = vec![0u8; n * 4];
            f.read_exact(&mut b)?;
            Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
        }
        fn matrix(f: &mut impl Read, rows: usize, cols: usize, bias: bool) -> std::io::Result<Matrix> {
            let scale = floats(f, rows)?;
            let bias = if bias { floats(f, rows)? } else { vec![] };
            let mut w = vec![0i8; rows * cols];
            // SAFETY: i8 and u8 have the same size and every value is valid for both.
            f.read_exact(unsafe { std::slice::from_raw_parts_mut(w.as_mut_ptr().cast(), w.len()) })?;
            Ok(Matrix { rows, cols, w, scale, bias })
        }
        let norm = |f: &mut _| -> std::io::Result<Norm> { Ok(Norm { w: floats(f, D)?, b: floats(f, D)? }) };
        let words = matrix(&mut f, VOCAB, D, false)?;
        let pos = floats(&mut f, 512 * D)?;
        let kind = floats(&mut f, D)?;
        let first = norm(&mut f)?;
        let mut layers = vec![];
        for _ in 0..LAYERS {
            layers.push(Layer { q: matrix(&mut f, D, D, true)?, k: matrix(&mut f, D, D, true)?, v: matrix(&mut f, D, D, true)?, o: matrix(&mut f, D, D, true)?, n1: norm(&mut f)?, up: matrix(&mut f, FF, D, true)?, down: matrix(&mut f, D, FF, true)?, n2: norm(&mut f)? });
        }
        let mut text = String::new();
        f.read_to_string(&mut text)?;
        let vocab: HashMap<Box<str>, u32> = text.lines().enumerate().map(|(n, w)| (w.into(), n as u32)).collect();
        if vocab.len() < VOCAB - 5 { return Err(std::io::Error::other("the word list is incomplete")); }
        Ok(Model { words, pos, kind, norm: first, layers, vocab, gelu: Gelu::new() })
    }

    /// Make the bot's own compact file (23 MB) from the published weights (90 MB), a piece at a time.
    pub fn convert(weights: &Path, vocab: &Path, to: &Path) -> std::io::Result<()> {
        let bad = |m: &str| std::io::Error::other(m.to_string());
        let mut f = std::fs::File::open(weights)?;
        let mut len = [0u8; 8];
        f.read_exact(&mut len)?;
        let head = u64::from_le_bytes(len);
        if head > 1 << 20 { return Err(bad("unexpected weights file")); }
        let mut text = vec![0u8; head as usize];
        f.read_exact(&mut text)?;
        let index: serde_json::Value = serde_json::from_slice(&text)?;
        let mut get = |name: &str, n: usize| -> std::io::Result<Vec<f32>> {
            let t = &index[name];
            let (a, b) = (t["data_offsets"][0].as_u64(), t["data_offsets"][1].as_u64());
            let (Some(a), Some(b)) = (a, b) else { return Err(bad(&format!("{name} is missing"))) };
            if b - a != n as u64 * 4 || t["dtype"] != "F32" { return Err(bad(&format!("{name} has an unexpected size"))); }
            f.seek(SeekFrom::Start(8 + head + a))?;
            let mut raw = vec![0u8; n * 4];
            f.read_exact(&mut raw)?;
            Ok(raw.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
        };
        let tmp = to.with_extension("tmp");
        let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        out.write_all(MAGIC)?;
        fn floats(out: &mut impl Write, v: &[f32]) -> std::io::Result<()> { for x in v { out.write_all(&x.to_le_bytes())?; } Ok(()) }
        fn matrix(out: &mut impl Write, w: &[f32], cols: usize, bias: Option<&[f32]>) -> std::io::Result<()> {
            let scale: Vec<f32> = w.chunks_exact(cols).map(|r| r.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-12) / 127.0).collect();
            floats(out, &scale)?;
            if let Some(b) = bias { floats(out, b)?; }
            for (r, s) in w.chunks_exact(cols).zip(&scale) { out.write_all(&r.iter().map(|v| (v / s).round().clamp(-127.0, 127.0) as i8 as u8).collect::<Vec<_>>())?; }
            Ok(())
        }
        matrix(&mut out, &get("embeddings.word_embeddings.weight", VOCAB * D)?, D, None)?;
        floats(&mut out, &get("embeddings.position_embeddings.weight", 512 * D)?)?;
        floats(&mut out, &get("embeddings.token_type_embeddings.weight", 2 * D)?[..D])?;
        for part in ["weight", "bias"] { floats(&mut out, &get(&format!("embeddings.LayerNorm.{part}"), D)?)?; }
        for l in 0..LAYERS {
            let mut dense = |out: &mut _, name: &str, rows: usize, cols: usize| -> std::io::Result<()> {
                let p = format!("encoder.layer.{l}.{name}");
                let (w, b) = (get(&format!("{p}.weight"), rows * cols)?, get(&format!("{p}.bias"), rows)?);
                matrix(out, &w, cols, Some(&b))
            };
            for m in ["query", "key", "value"] { dense(&mut out, &format!("attention.self.{m}"), D, D)?; }
            dense(&mut out, "attention.output.dense", D, D)?;
            for part in ["weight", "bias"] { floats(&mut out, &get(&format!("encoder.layer.{l}.attention.output.LayerNorm.{part}"), D)?)?; }
            let mut dense = |out: &mut _, name: &str, rows: usize, cols: usize| -> std::io::Result<()> {
                let p = format!("encoder.layer.{l}.{name}");
                let (w, b) = (get(&format!("{p}.weight"), rows * cols)?, get(&format!("{p}.bias"), rows)?);
                matrix(out, &w, cols, Some(&b))
            };
            dense(&mut out, "intermediate.dense", FF, D)?;
            dense(&mut out, "output.dense", D, FF)?;
            for part in ["weight", "bias"] { floats(&mut out, &get(&format!("encoder.layer.{l}.output.LayerNorm.{part}"), D)?)?; }
        }
        out.write_all(&std::fs::read(vocab)?)?;
        out.flush()?;
        drop(out);
        std::fs::rename(tmp, to)
    }
}
