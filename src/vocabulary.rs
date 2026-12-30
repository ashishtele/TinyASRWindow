use std::collections::{BTreeMap, HashMap, HashSet};
use std::{fmt::Write, fs, io, path::Path};

#[derive(Clone, Default)]
pub struct Vocabulary {
    rules: Vec<Rule>,
    active: BTreeMap<usize, HashMap<String, usize>>,
}

#[derive(Clone)]
struct Rule {
    heard: String,
    preferred: String,
    votes: u8,
}

fn valid(s: &str) -> bool {
    s.chars().count() <= 80
        && s.chars().any(char::is_alphabetic)
        && !s.contains(['=', '\t', '\r', '\n', '\0'])
}

fn rule(heard: &str, preferred: &str, votes: u8) -> Option<Rule> {
    let (heard, preferred) = (heard.trim(), preferred.trim());
    (valid(heard) && valid(preferred)).then(|| Rule {
        heard: heard.to_owned(),
        preferred: preferred.to_owned(),
        votes,
    })
}

impl Vocabulary {
    fn reindex(&mut self) {
        self.active.clear();
        for (i, r) in self.rules.iter().enumerate().filter(|(_, r)| r.votes != 1) {
            let key = r.heard.to_lowercase();
            // Earlier (manual) rules win ties. Only probe lengths that occur.
            let group = self.active.entry(key.chars().count()).or_default();
            group.entry(key).or_insert(i);
        }
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let data = match fs::read_to_string(path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut vocab = Self::default();
        for line in data.lines() {
            let mut parts = line.splitn(3, '\t');
            let item = match (parts.next(), parts.next(), parts.next()) {
                (Some("0"), Some(a), Some(b)) => rule(a, b, 0),
                (Some("1"), Some(a), Some(b)) => rule(a, b, 1),
                (Some("2"), Some(a), Some(b)) => rule(a, b, 2),
                _ => None,
            }
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid vocabulary"))?;
            vocab.rules.push(item);
        }
        vocab.rules.sort_by_key(|r| r.votes != 0);
        vocab.reindex();
        Ok(vocab)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut data = String::new();
        for r in &self.rules {
            writeln!(data, "{}\t{}\t{}", r.votes, r.heard, r.preferred).unwrap();
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)
    }

    pub fn editor_text(&self) -> (String, String) {
        let (mut manual, mut learned) = (String::new(), String::new());
        for r in &self.rules {
            let out = if r.votes == 0 {
                &mut manual
            } else {
                &mut learned
            };
            if !out.is_empty() {
                out.push_str("\r\n");
            }
            if r.votes != 0 {
                write!(out, "{}/2   ", r.votes).unwrap();
            }
            write!(out, "{} = {}", r.heard, r.preferred).unwrap();
        }
        (manual, learned)
    }

    pub fn edit(&mut self, text: &str, clear_learned: bool) -> Result<(), usize> {
        let mut rules = Vec::new();
        let mut seen = HashSet::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let (a, b) = line.split_once('=').unwrap_or((line, line));
            let item = rule(a, b, 0).ok_or(i + 1)?;
            if !seen.insert(item.heard.to_lowercase()) {
                return Err(i + 1);
            }
            rules.push(item);
        }
        if !clear_learned {
            rules.extend(self.rules.drain(..).filter(|r| r.votes != 0));
        }
        self.rules = rules;
        self.reindex();
        Ok(())
    }

    pub fn learn(&mut self, original: &str, corrected: &str) -> bool {
        fn words(s: &str) -> Vec<&str> {
            s.split_whitespace()
                .map(|w| w.trim_matches(['.', ',', ';', ':', '!', '?', '"']))
                .collect()
        }
        let (mut a, mut b) = (&words(original)[..], &words(corrected)[..]);
        while !a.is_empty() && a.first() == b.first() {
            (a, b) = (&a[1..], &b[1..]);
        }
        while !a.is_empty() && a.last() == b.last() {
            (a, b) = (&a[..a.len() - 1], &b[..b.len() - 1]);
        }
        if !(1..=3).contains(&a.len()) || !(1..=3).contains(&b.len()) {
            return false;
        }
        let Some(mut item) = rule(&a.join(" "), &b.join(" "), 1) else {
            return false;
        };
        let key = item.heard.to_lowercase();
        if let Some(old) = self
            .rules
            .iter_mut()
            .find(|r| r.votes != 0 && r.heard.to_lowercase() == key)
        {
            if old.preferred == item.preferred {
                item.votes = 2;
            }
            *old = item;
        } else {
            self.rules.push(item);
        }
        self.reindex();
        true
    }

    pub fn apply(&self, text: &str, learning: bool) -> String {
        // Match whole phrases against the original only; never cascade replacements.
        if self.active.is_empty() {
            return text.to_owned();
        }
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
        let mut rest = text;
        let mut out = String::with_capacity(text.len());
        let mut boundary = true;
        'scan: while let Some(c) = rest.chars().next() {
            if boundary {
                for (&len, group) in self.active.iter().rev() {
                    let n = rest.char_indices().nth(len).map_or(rest.len(), |p| p.0);
                    if rest[n..].starts_with(word) {
                        continue;
                    }
                    if let Some(&id) = group.get(&rest[..n].to_lowercase()) {
                        let rule = &self.rules[id];
                        if learning || rule.votes == 0 {
                            out.push_str(&rule.preferred);
                            rest = &rest[n..];
                            boundary = false;
                            continue 'scan;
                        }
                    }
                }
            }
            out.push(c);
            boundary = !word(c);
            rest = &rest[c.len_utf8()..];
        }
        out
    }
}

pub fn continuation(previous: char, next: &str) -> String {
    let Some(first) = next.chars().next() else {
        return String::new();
    };
    let mut text = String::with_capacity(next.len() + 1);
    if !matches!(previous, '(' | '[' | '/')
        && !matches!(first, '.' | ',' | '!' | '?' | ';' | ':' | ')')
    {
        text.push(' ');
    }
    let word = next.split_whitespace().next().unwrap_or_default();
    if matches!(previous, '.' | '!' | '?') {
        text.extend(first.to_uppercase());
    } else if matches!(
        word,
        "And" | "Or" | "But" | "So" | "Because" | "Then" | "И" | "Но" | "А" | "Та" | "Але"
    ) {
        text.extend(first.to_lowercase());
    } else {
        text.push(first);
    }
    text.push_str(&next[first.len_utf8()..]);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_phrases_do_not_rewrite_substrings_or_chain() {
        let mut v = Vocabulary::default();
        v.edit(
            "tiny = small\ntiny asr = TinyASR\nTinyASR = engine\nGitHub\nсаша = Саша",
            false,
        )
        .unwrap();
        assert_eq!(
            v.apply("Tiny ASR, tiny! tinyish github саша", false),
            "TinyASR, small! tinyish GitHub Саша"
        );
        assert_eq!(v.edit("new\nbad =", false), Err(2));
        assert_eq!(v.apply("tiny", false), "small");
    }

    #[test]
    fn two_corrections_survive_reload_and_manual_rules_take_priority() {
        let path = std::env::temp_dir().join(format!("tinyasr-words-{}.txt", std::process::id()));
        let mut v = Vocabulary::default();
        assert!(v.learn("Open get hub.", "Open GitHub."));
        assert_eq!(v.apply("get hub", true), "get hub");
        v.save(&path).unwrap();
        let mut v = Vocabulary::load(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert!(v.learn("Try get hub today", "Try GitHub today"));
        assert_eq!(v.apply("get hub", true), "GitHub");
        assert_eq!(v.apply("get hub", false), "get hub");
        v.edit("get hub = custom", false).unwrap();
        assert_eq!(v.apply("get hub", true), "custom");
        assert!(!v.learn("hello", "hello there"));
        assert!(!v.learn("hello", "hello!"));
    }

    #[test]
    fn joins_only_when_spacing_is_needed() {
        assert_eq!(continuation('.', "next step"), " Next step");
        assert_eq!(continuation('e', "And two"), " and two");
        assert_eq!(continuation('e', "GitHub"), " GitHub");
        assert_eq!(continuation('е', ", далее"), ", далее");
    }

    #[test]
    fn edits_and_changed_votes_invalidate_only_the_affected_rules() {
        let mut v = Vocabulary::default();
        v.edit("élan = short", false).unwrap();
        assert!(v.learn("élan vital", "long"));
        assert!(v.learn("ÉLAN VITAL", "long"));
        assert_eq!(v.apply("Élan vital", true), "long");
        assert_eq!(v.apply("Élan vital", false), "short vital");
        assert_eq!(v.edit("Élan\nélan", true), Err(2));
        assert_eq!(v.apply("Élan vital", true), "long");
        assert!(v.learn("élan vital", "changed"));
        assert_eq!(v.apply("Élan vital", true), "short vital");
        v.edit("", true).unwrap();
        assert_eq!(v.apply("Élan vital", true), "Élan vital");
    }
}
