//! The built-in model for search by meaning. It knows a list of word pieces with 256 numbers each,
//! and the meaning of a text is the sum of its pieces. No server, no graphics card, no download.
// shortcut: the model knows English, take a multilingual one when people write notes in other languages

use std::{collections::HashMap, sync::OnceLock};

/// Stored with every note. Another name makes the Hub read all notes again.
pub const MODEL: &str = "built-in/potion-base-8M";
/// Related texts score about 0.2 to 0.6 with this model, unrelated ones around 0.
pub const MIN_LIKENESS: f32 = 0.2;

const WIDTH: usize = 256;
const ROW: usize = 4 + WIDTH; // the scale as f32, then one byte per number
static VECTORS: &[u8] = include_bytes!("../assets/potion-base-8M/vectors.i8");
static PIECES: &str = include_str!("../assets/potion-base-8M/pieces.txt");

fn piece(text: &str) -> Option<usize> {
    static IDS: OnceLock<HashMap<&str, usize>> = OnceLock::new();
    IDS.get_or_init(|| PIECES.split('\n').enumerate().map(|(i, p)| (p, i)).collect()).get(text).copied()
}

/// Splits like the model was trained: lower case, no accents, every punctuation mark on its own.
fn words(text: &str) -> Vec<String> {
    let plain = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(text);
    let mut words = vec![String::new()];
    for c in plain.chars().filter(|c| !('\u{300}'..='\u{36f}').contains(c)) {
        if c.is_alphanumeric() {
            words.last_mut().unwrap().extend(c.to_lowercase());
        } else {
            if !c.is_whitespace() && !c.is_control() {
                words.push(c.to_string());
            }
            words.push(String::new());
        }
    }
    words.retain(|w| !w.is_empty());
    words
}

/// The longest known pieces of a word from left to right, nothing when a part is unknown.
fn pieces(word: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut start = 0;
    while start < word.len() {
        let mark = if start == 0 { "" } else { "##" };
        let next = (start + 1..=word.len())
            .rev()
            .filter(|end| word.is_char_boundary(*end))
            .find_map(|end| Some((piece(&format!("{mark}{}", &word[start..end]))?, end)));
        let Some((id, end)) = next else {
            return Vec::new();
        };
        found.push(id);
        start = end;
    }
    found
}

/// `None` when the model knows no part of the text.
pub fn embed(text: &str) -> Option<Vec<f32>> {
    let mut sum = vec![0f32; WIDTH];
    let mut known = false;
    // Long words are hashes and encoded data, they mean nothing and take long to split.
    for id in words(text).iter().filter(|w| w.len() <= 100).flat_map(|w| pieces(w)).take(512) {
        let (scale, numbers) = VECTORS[id * ROW..][..ROW].split_at(4);
        let scale = f32::from_le_bytes([scale[0], scale[1], scale[2], scale[3]]);
        sum.iter_mut().zip(numbers).for_each(|(s, n)| *s += *n as i8 as f32 * scale);
        known = true;
    }
    known.then_some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn likeness(a: &str, b: &str) -> f32 {
        let (a, b) = (embed(a).unwrap(), embed(b).unwrap());
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        dot(&a, &b) / (dot(&a, &a) * dot(&b, &b)).sqrt()
    }

    #[test]
    fn same_meaning_scores_high_and_matches_the_original_model() {
        assert_eq!(VECTORS.len(), PIECES.split('\n').count() * ROW);
        // Computed with the original files at full precision.
        for (a, b, expected) in [
            ("database", "Moved user table to SQLite", 0.539),
            ("password reset", "Users can recover their account by email", 0.416),
            ("authentication", "Fixed login", 0.209),
            ("authentication", "Changed the colors of the dashboard", 0.0),
            ("password reset", "Bumped tokio to 1.40", -0.003),
        ] {
            let got = likeness(a, b);
            assert!((got - expected).abs() < 0.005, "{a} and {b}: {got}, expected {expected}");
        }
        assert!(likeness("Café, déjà vu!", "cafe , deja VU !") > 0.999);
        for nothing in ["", " \n\t", "\u{1F9F6}", &"a1b2".repeat(500)] {
            assert!(embed(nothing).is_none(), "{nothing}");
        }
    }
}
