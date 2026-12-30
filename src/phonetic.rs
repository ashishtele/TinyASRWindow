//! English sound-alike retrieval for directory review, not automatic correction.
use crate::grounding::Kind;
use std::collections::HashMap;

const MAX_LEN: usize = 48;
const MAX_BUCKET: usize = 32;

#[derive(Debug)]
struct Form {
    id: usize,
    kind: Kind,
    sounds: Box<[u8]>,
}

#[derive(Debug, Default)]
pub(crate) struct PhoneticIndex {
    buckets: HashMap<Vec<u8>, Vec<Form>>,
}

fn vowel(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u' | b'?')
}

// Keep vowel positions for scoring, but omit internal vowels from the lookup key.
fn encode(phrase: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let phrase = phrase.strip_prefix("dr ").unwrap_or(phrase);
    if !(6..=MAX_LEN).contains(&phrase.len()) || phrase.split_whitespace().count() > 5 {
        return None;
    }
    let mut letters = [0; MAX_LEN];
    let mut len = 0;
    for c in phrase.bytes().filter(|&c| c != b' ') {
        if !c.is_ascii_lowercase() {
            return None;
        }
        letters[len] = c;
        len += 1;
    }
    if len < 6 {
        return None;
    }
    let mut sounds = Vec::with_capacity(len);
    let mut key = Vec::with_capacity(len);
    let mut rest = &letters[..len];
    while let Some(&first) = rest.first() {
        let (sound, skip) = match rest {
            [b'p', b'h', ..] => (b'f', 2),
            [b't', b'h', ..] => (b't', 2),
            [b'c', b'k', ..] | [b'q', b'u', ..] => (b'k', 2),
            [b'e', b'e', ..] | [b'e', b'a', ..] => (b'i', 2),
            [b'o', b'o', ..] => (b'u', 2),
            // A diphthong alone shouldn't decide between similar names.
            [b'a', b'i' | b'y', ..] | [b'e', b'i', ..] => (b'?', 2),
            // In non-rhotic speech "aw" can represent "or" (e.g. saw / sore).
            [b'a', b'w', ..] => {
                sounds.push(b'o');
                (b'r', 2)
            }
            [b'c', b'e' | b'i' | b'y', ..] => (b's', 1),
            [b'k', b'w', ..] => (b'k', 2),
            [b'x', ..] if sounds.is_empty() => (b's', 1),
            [b'x', ..] => {
                key.push(b'k');
                sounds.push(b'k');
                (b's', 1)
            }
            [b'c' | b'g' | b'q', ..] => (b'k', 1),
            [b'z', ..] => (b's', 1),
            [b'w', ..] => (b'v', 1),
            [b'y', ..] => (b'i', 1),
            [b'h'] => break,
            _ => (first, 1),
        };
        rest = &rest[skip..];
        if sounds.last() == Some(&sound) {
            continue;
        }
        if vowel(sound) {
            if sounds.last().is_some_and(|&c| vowel(c)) {
                continue;
            }
            if sounds.is_empty() {
                key.push(b'_');
            }
        } else {
            key.push(sound);
        }
        sounds.push(sound);
    }
    // A final /ks/ is sometimes transcribed as /k/. Keep the difference in the score.
    if key.ends_with(b"ks") {
        key.pop();
    }
    (key.len() >= 4 && sounds.len() <= MAX_LEN).then_some((key, sounds))
}

fn penalty(a: &[u8], b: &[u8]) -> usize {
    let cost = |c| if vowel(c) { 2 } else { 3 };
    let mut row = [0; MAX_LEN + 1];
    for (j, &y) in b.iter().enumerate() {
        row[j + 1] = row[j] + cost(y);
    }
    for &x in a {
        let mut prior = row[0];
        row[0] += cost(x);
        for (j, &y) in b.iter().enumerate() {
            let replace = match (x, y) {
                _ if x == y => 0,
                _ if vowel(x) && vowel(y) => 1,
                _ => 5,
            };
            let next = (prior + replace)
                .min(row[j] + cost(y))
                .min(row[j + 1] + cost(x));
            prior = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

impl PhoneticIndex {
    pub(crate) fn insert(&mut self, id: usize, kind: Kind, phrase: &str) {
        let Some((key, sounds)) = encode(phrase) else {
            return;
        };
        let bucket = self.buckets.entry(key).or_default();
        // One overflow entry marks an ambiguous bucket; never rank a truncated list.
        if bucket.len() <= MAX_BUCKET && !bucket.iter().any(|f| f.id == id) {
            bucket.push(Form {
                id,
                kind,
                sounds: sounds.into_boxed_slice(),
            });
        }
    }

    pub(crate) fn candidates(&self, phrase: &str, kind: Option<Kind>) -> Vec<(usize, usize)> {
        let Some((key, sounds)) = encode(phrase) else {
            return Vec::new();
        };
        let Some(bucket) = self.buckets.get(&key) else {
            return Vec::new();
        };
        if bucket.len() > MAX_BUCKET {
            return Vec::new();
        }
        bucket
            .iter()
            .filter(|f| kind.is_none_or(|k| k == f.kind))
            .filter_map(|f| {
                let d = penalty(&sounds, &f.sounds);
                let limit = f.sounds.len().div_ceil(2).clamp(3, 6);
                (d <= limit).then_some((f.id, d))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowded_sound_patterns_abstain_instead_of_favoring_import_order() {
        let mut index = PhoneticIndex::default();
        for (i, a) in ["a", "e", "i", "o", "u"].iter().enumerate() {
            for (j, b) in ["a", "e", "i", "o", "u"].iter().enumerate() {
                for (k, c) in ["a", "e"].iter().enumerate() {
                    let name = format!("b{a}r{b}n{c}l");
                    index.insert(10 * i + 2 * j + k, Kind::Drug, &name);
                }
            }
        }
        assert!(index.candidates("barinel", None).is_empty());
    }
}
