//! Offline name lookup. Suggestions are reviewable spans, never transcript edits.
use crate::phonetic::PhoneticIndex;
use std::collections::{HashMap, HashSet};

const MAX_WORDS: usize = 8;
const MAX_CHARS: usize = 120;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
const TOO_LARGE: &str = "Catalog exceeds 4 MiB";
const BAD_ROW: &str = "row too long or contains control characters";
type Row = Result<[String; 3], String>;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Drug,
    Physician,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub kind: Kind,
    pub name: String,
    pub aliases: Vec<String>,
}

// Stronger evidence wins before span length or call context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Evidence {
    Alias,
    Spelling(usize),
    Phonetic(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub start: usize,
    pub end: usize,
    pub candidates: Vec<usize>,
    pub evidence: Evidence,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    prefixes: [Vec<(Box<str>, usize)>; 2],
    // A canonical spelling (None) always vetoes aliases with the same key.
    phrases: HashMap<String, Option<Vec<usize>>>,
    forms: Vec<(usize, Box<[char]>)>,
    edges: HashMap<[char; 3], Vec<usize>>,
    phonetic: PhoneticIndex,
}

// A name must fit on one transcript line, so embedded newlines are not valid
// even inside quotes. Physical line numbers then also identify bad records.
fn fields(line: &str) -> Result<[String; 3], &'static str> {
    if line.len() > 4096 || line.chars().any(char::is_control) {
        return Err(BAD_ROW);
    }
    let mut fields: [String; 3] = Default::default();
    let mut rest = line;
    for (i, field) in fields.iter_mut().enumerate() {
        if i != 0 {
            rest = rest.strip_prefix(',').ok_or("expected three columns")?;
        }
        rest = rest.trim_start();
        if let Some(mut quoted) = rest.strip_prefix('"') {
            loop {
                let (part, tail) = quoted.split_once('"').ok_or("unterminated quote")?;
                field.push_str(part);
                if let Some(more) = tail.strip_prefix('"') {
                    field.push('"');
                    quoted = more;
                } else {
                    rest = tail.trim_start();
                    if !rest.is_empty() && !rest.starts_with(',') {
                        return Err("unexpected character after quote");
                    }
                    break;
                }
            }
        } else {
            let (part, tail) = rest.split_at(rest.find(',').unwrap_or(rest.len()));
            if part.contains('"') {
                return Err("unexpected quote");
            }
            field.push_str(part);
            rest = tail;
        }
    }
    if !rest.is_empty() {
        return Err("expected three columns");
    }
    Ok(fields)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !('\u{300}'..='\u{36f}').contains(&c))
        .filter(|s| !s.is_empty())
}

#[rustfmt::skip]
fn protected(word: &str) -> bool {
    word.chars().any(char::is_numeric)
        || matches!(word,
            "no" | "not" | "none" | "nor" | "never" | "without" | "cannot" | "t" |
            "negative" | "deny" | "denies" | "denied" | "avoid" | "stop" | "hold" |
            "zero" | "one" | "two" | "three" | "four" | "five" | "six" | "seven" |
            "eight" | "nine" | "ten" | "eleven" | "twelve" | "thirteen" | "fourteen" |
            "fifteen" | "sixteen" | "seventeen" | "eighteen" | "nineteen" | "twenty" |
            "thirty" | "forty" | "fifty" | "sixty" | "seventy" | "eighty" | "ninety" |
            "hundred" | "thousand" | "half" | "quarter" | "once" | "twice" | "daily" |
            "mg" | "mcg" | "μg" | "µg" | "ml" | "g" | "kg" | "iu" | "units" | "unit" |
            "milligram" | "milligrams" | "microgram" | "micrograms" | "gram" | "grams" |
            "milliliter" | "milliliters" | "tablet" | "tablets" | "dose" | "doses" |
            "capsule" | "capsules" | "weekly" | "monthly" | "percent" | "hourly" |
            "bid" | "tid" | "qid" | "prn" |
            "не" | "нет" | "ні" | "немає" | "без" | "никогда" | "ніколи" | "нельзя" |
            "мг" | "мкг" | "мл" | "г" | "кг" | "доза" | "дозы" | "дози" | "дозу" |
            "один" | "одна" | "два" | "две" | "дві" | "три" | "четыре" | "чотири" |
            "пять" | "шесть" | "шість" | "семь" | "сім" | "восемь" | "вісім" | "девять" |
            "десять" | "таблетка" | "таблетки" | "таблетку" | "раз" | "раза" | "рази"
        )
}

#[rustfmt::skip]
fn common(word: &str) -> bool {
    matches!(word,
        "a" | "an" | "the" | "and" | "or" | "in" | "on" | "of" | "at" | "to" | "for" |
        "with" | "from" | "is" | "are" | "was" | "be" | "it" | "this" | "that" | "can" |
        "i" | "you" | "he" | "she" | "we" | "they" | "my" | "your" | "our" | "their" |
        "all" | "have" | "will" | "would" | "could" | "should" | "about" | "today" |
        "doctor" | "dr" | "patient" | "patients" | "medicine" | "drug" | "treatment" |
        "taking" | "take" | "morning" | "evening" | "please" | "thanks" | "thank" |
        "there" | "here" | "when" | "where" | "then" | "after" | "before" | "yes" | "now"
    )
}

// Ordinary conversation can sound like a product when words are joined.
fn generic(word: &str) -> bool {
    common(word)
        || matches!(
            word,
            "more"
                | "some"
                | "any"
                | "new"
                | "other"
                | "very"
                | "many"
                | "data"
                | "study"
                | "trial"
                | "results"
                | "safety"
                | "side"
                | "effects"
                | "visit"
        )
}

// Limited spelling equivalences, not an unrestricted phonetic match.
fn sound(phrase: &str) -> Vec<char> {
    let mut key = Vec::with_capacity(phrase.len());
    for c in phrase.chars().filter(|&c| c != ' ') {
        match (key.last_mut(), c) {
            (Some(p @ 'p'), 'h') => *p = 'f',
            (Some(p @ 'c'), 'k') => *p = 'k',
            (Some(p @ 'k'), 's') => *p = 'x',
            (Some(p @ 'o'), 'o') => *p = 'u',
            (Some(p @ 'e'), 'e') => *p = 'i',
            (_, 'y') => key.push('i'),
            _ => key.push(c),
        }
    }
    key
}

fn edges(key: &[char]) -> [&[char; 3]; 2] {
    [key.first_chunk().unwrap(), key.last_chunk().unwrap()]
}

// Bounded Levenshtein distance on Unicode scalars, not UTF-8 bytes.
fn distance(mut a: &[char], mut b: &[char]) -> Option<usize> {
    if a.len() < b.len() {
        return distance(b, a);
    }
    let limit = if b.len() >= 10 { 2 } else { 1 };
    if a.len() - b.len() > limit {
        return None;
    }
    while !b.is_empty() && a.first() == b.first() {
        (a, b) = (&a[1..], &b[1..]);
    }
    while !b.is_empty() && a.last() == b.last() {
        (a, b) = (&a[..a.len() - 1], &b[..b.len() - 1]);
    }
    let n = a.len();
    if n == 2 && b == [a[1], a[0]] {
        return Some(1);
    }
    if n <= limit {
        return Some(n);
    }
    if limit == 1 {
        return None;
    }
    // Both remaining ends differ. With just two edits, each must fix one
    // end: two substitutions, one shift, or one/two deletions from a.
    let middle = &a[1..n - 1];
    match n - b.len() {
        0 => middle == &b[1..n - 1] || a[1..] == b[..n - 1] || a[..n - 1] == b[1..],
        1 => b.starts_with(middle) || b.ends_with(middle),
        _ => middle == b,
    }
    .then_some(2)
}

impl Catalog {
    pub fn parse(csv: &str) -> Result<Self, String> {
        if csv.len() > MAX_BYTES {
            return Err(TOO_LARGE.into());
        }
        let mut rows = csv
            .trim_start_matches('\u{feff}')
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(i, line)| (i, fields(line).map_err(str::to_owned)));
        let (i, header) = rows.next().unwrap_or((0, Ok(Default::default())));
        let line = i + 1;
        let header = header.map_err(|e| format!("Line {line}: {e}"))?;
        if header.map(|s| s.trim().to_ascii_lowercase()) != ["kind", "name", "aliases"] {
            return Err(format!("Line {line}: expected kind,name,aliases header"));
        }
        Self::build(rows)
    }

    pub fn from_rows(rows: impl IntoIterator<Item = Row>) -> Result<Self, String> {
        Self::build(rows.into_iter().enumerate())
    }

    fn build(rows: impl Iterator<Item = (usize, Row)>) -> Result<Self, String> {
        let mut catalog = Self::default();
        let mut seen = HashSet::new();
        let (mut count, mut total) = (0, 0);
        for (i, row) in rows {
            let error = |reason: &str| format!("Line {}: {reason}", i + 1);
            let fields = row.map_err(|e| error(&e))?;
            let size = fields.iter().map(String::len).sum::<usize>();
            total += size;
            if total > MAX_BYTES {
                return Err(TOO_LARGE.into());
            }
            if size > 4096 || fields.iter().any(|s| s.chars().any(char::is_control)) {
                return Err(error(BAD_ROW));
            }
            let [kind, mut name, aliases] = fields;
            if name.len() != name.trim().len() {
                name = name.trim().to_owned();
            }
            let kind = match kind.trim() {
                s if s.eq_ignore_ascii_case("drug") => Kind::Drug,
                s if s.eq_ignore_ascii_case("physician") => Kind::Physician,
                _ => return Err(error("kind must be drug or physician")),
            };
            let aliases: Vec<_> = aliases
                .split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let id = catalog.entries.len();
            count += 1 + aliases.len();
            if id >= 25_000 || count > 75_000 || aliases.len() > 12 {
                return Err(error(
                    "limit: 25000 entries, 12 aliases per entry, 75000 names and aliases",
                ));
            }
            if !seen.insert((kind as usize, name.to_lowercase())) {
                return Err(error("duplicate name for this kind"));
            }
            let mut name_safe = true;
            for (n, value) in std::iter::once(&name).chain(&aliases).enumerate() {
                let mut keys: Vec<_> = words(value).map(str::to_lowercase).collect();
                if !value.chars().any(char::is_alphabetic)
                    || value.chars().count() > MAX_CHARS
                    || keys.len() > MAX_WORDS
                    || value.contains('|')
                {
                    return Err(error(
                        "name and aliases need letters, at most 120 characters and 8 words",
                    ));
                }
                for start in 0..keys.len() {
                    catalog.prefixes[kind as usize]
                        .push((keys[start..].concat().into_boxed_str(), id));
                }
                let safe = name_safe
                    && !keys.iter().all(|w| common(w))
                    && !value.contains(['%', '+', '/', '='])
                    && !keys.iter().any(|w| protected(w));
                if n == 0 {
                    name_safe = safe;
                }
                if keys[0] == "doctor" {
                    keys[0].replace_range(.., "dr");
                }
                catalog.index(id, kind, &keys, n != 0, safe);
                if n == 0 && kind == Kind::Physician && keys.len() >= 3 && keys[0] == "dr" {
                    catalog.index(id, kind, &keys[1..], false, safe);
                }
            }
            catalog.entries.push(Entry {
                kind,
                name,
                aliases,
            });
        }
        if catalog.entries.is_empty() {
            return Err("Catalog contains no entries".into());
        }
        for prefixes in &mut catalog.prefixes {
            prefixes.sort_unstable();
            prefixes.dedup();
        }
        Ok(catalog)
    }

    fn index(&mut self, id: usize, kind: Kind, keys: &[String], alias: bool, safe: bool) {
        let phrase = keys.join(" ");
        if safe {
            if !alias {
                self.phonetic.insert(id, kind, &phrase);
            }
            let key = sound(&phrase);
            if (6..=MAX_CHARS).contains(&key.len()) {
                for &edge in edges(&key) {
                    self.edges.entry(edge).or_default().push(self.forms.len());
                }
                self.forms.push((id, key.into_boxed_slice()));
            }
        }
        if !alias {
            self.phrases.insert(phrase, None);
        } else if safe {
            let slot = self
                .phrases
                .entry(phrase)
                .or_insert_with(|| Some(Vec::new()));
            if let Some(ids) = slot {
                ids.push(id);
            }
        }
    }

    /// Match prefixes of names, aliases and their word suffixes (e.g. surnames).
    pub fn search(&self, query: &str, kind: Kind, limit: usize) -> Vec<usize> {
        let prefix: String = words(query).map(str::to_lowercase).collect();
        let mut seen = HashSet::new();
        let index = &self.prefixes[kind as usize];
        let start = index.partition_point(|(key, _)| key.as_ref() < prefix.as_str());
        index[start..]
            .iter()
            .take_while(|(key, _)| key.starts_with(&prefix))
            .map(|(_, id)| *id)
            .filter(|id| seen.insert(*id))
            .take(limit)
            .collect()
    }

    fn scores(
        &self,
        phrase: &str,
        fuzzy: bool,
        aliases: &[usize],
        context: Option<Kind>,
    ) -> HashMap<usize, Evidence> {
        let mut scores: HashMap<_, _> = aliases.iter().map(|&id| (id, Evidence::Alias)).collect();
        if !fuzzy || !aliases.is_empty() {
            return scores;
        }
        let key = sound(phrase);
        if key.len() >= 6 {
            for edge in edges(&key) {
                for &form in self.edges.get(edge).into_iter().flatten() {
                    let (id, candidate) = &self.forms[form];
                    if let Some(d) = distance(&key, candidate) {
                        let score = Evidence::Spelling(d);
                        let best = scores.entry(*id).or_insert(score);
                        *best = (*best).min(score);
                    }
                }
            }
        }
        // Two spelling edits can produce many unrelated names with a shared
        // drug suffix. Prefer an exact sound pattern over those weak matches.
        if scores.values().all(|&s| s == Evidence::Spelling(2)) {
            let sounds = self.phonetic.candidates(phrase, context);
            if scores.is_empty() || sounds.iter().any(|&(_, d)| d == 0) {
                scores.clear();
                for (id, penalty) in sounds {
                    scores.insert(id, Evidence::Phonetic(penalty));
                }
            }
        }
        scores
    }

    /// UTF-8 byte offsets refer to `text`. Selection breaks ties only.
    pub fn suggest(&self, text: &str, selected: &[usize]) -> Vec<Suggestion> {
        let tokens: Vec<_> = words(text)
            .map(|s| (text.substr_range(s).unwrap(), s.to_lowercase()))
            .collect();
        let mut taken = vec![false; tokens.len()];
        let mut matches = Vec::new();
        for (start, (_, token)) in tokens.iter().enumerate() {
            let first = if token == "doctor" { "dr" } else { token };
            let fuzzy_start = (!generic(first) || first == "dr") && first.chars().count() >= 2;
            let previous = start.checked_sub(1).map(|i| tokens[i].1.as_str());
            let context = match (first, previous) {
                ("dr", _) | (_, Some("doctor" | "dr")) => Some(Kind::Physician),
                (_, Some("drug" | "medicine" | "prescribed" | "taking")) => Some(Kind::Drug),
                _ => None,
            };
            let mut phrase = String::new();
            let mut safe = true;
            let mut distinctive = false;
            for end in start..tokens.len().min(start + MAX_WORDS) {
                let (span, word) = &tokens[end];
                if end != start {
                    let (prev, previous) = &tokens[end - 1];
                    let gap = &text[prev.end..span.start];
                    safe &= gap
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '-' | '\'' | '’'))
                        || (previous == "dr" && gap.trim_end_matches([' ', '\t']) == ".");
                    phrase.push(' ');
                    phrase.push_str(word);
                } else {
                    phrase.push_str(first);
                }
                if phrase.chars().count() > MAX_CHARS {
                    break;
                }
                let aliases = match self.phrases.get(&phrase) {
                    Some(None) => {
                        taken[start..=end].fill(true);
                        continue;
                    }
                    Some(Some(ids)) => ids.as_slice(),
                    None => &[],
                };
                safe &= !protected(word);
                let length = word.chars().count();
                distinctive |= length >= 3 && !common(word);
                if !safe || !distinctive || taken[start..=end].contains(&true) {
                    continue;
                }
                let fuzzy = fuzzy_start && length >= 2 && !generic(word);
                let scores = self.scores(&phrase, fuzzy, aliases, context);
                if !scores.is_empty() {
                    let mut candidates: Vec<_> = scores.keys().copied().collect();
                    candidates.sort_unstable_by_key(|id| (scores[id], !selected.contains(id), *id));
                    matches.push((scores[&candidates[0]], start, end, candidates));
                }
            }
        }

        // Protect every canonical occurrence before resolving overlaps; a later
        // correct name must also veto an earlier, longer alias or fuzzy match.
        matches.sort_unstable_by_key(|(score, start, end, _)| {
            (*score, std::cmp::Reverse(end - start), *start)
        });
        let mut out = Vec::new();
        for (score, start, end, candidates) in matches {
            if !taken[start..=end].contains(&true) {
                taken[start..=end].fill(true);
                out.push(Suggestion {
                    start: tokens[start].0.start,
                    end: tokens[end].0.end,
                    candidates,
                    evidence: score,
                });
            }
        }
        out.sort_unstable_by_key(|s| s.start);
        out
    }
}

#[cfg(test)]
#[path = "grounding/evaluation.rs"]
mod evaluation;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const SAMPLE: &str = "kind,name,aliases
drug,Velunexa,vel you nexa|velun eksa
drug,Orivanta,ori vanta
physician,Dr. Mira Lendell,doctor mirror lend all|dr mira lendel
physician,Dr. Mara Lendell,doctor mara lend all";

    #[test]
    fn excel_and_prefixes() {
        let catalog = Catalog::parse(
            "\u{feff}\"Kind\",Name,Aliases\r\n\
             physician,\"Lendell, \"\"Mira\"\"\",\"Mirror Lendel|Mira\"\r\n\
             drug,Miralexa,\r\n",
        )
        .unwrap();
        assert_eq!(catalog.entries[0].name, "Lendell, \"Mira\"");
        assert_eq!(catalog.search("mir", Kind::Physician, 3), [0]);
        assert_eq!(catalog.search("MIRROR le", Kind::Physician, 1), [0]);
        assert_eq!(catalog.search("mir", Kind::Drug, 1), [1]);
        assert_eq!(catalog.search("", Kind::Drug, 0), []);
        let sample = Catalog::parse(SAMPLE).unwrap();
        assert_eq!(sample.search("lend", Kind::Physician, 2), [2, 3]);
    }

    #[test]
    fn invalid_rows_are_located_but_never_echoed() {
        for row in [
            "unknown,PrivateValue,",
            "drug,,PrivateValue",
            "drug,PrivateValue",
            "drug,\"PrivateValue,",
            "drug,\"PrivateValue\"extra,",
            "drug,PrivateValue,,",
            "drug,PrivateValue,123",
            "drug,PrivateValue,\0",
        ] {
            let error = Catalog::parse(&format!("kind,name,aliases\n\n{row}")).unwrap_err();
            assert!(error.contains("3:") && !error.contains("PrivateValue"));
        }
        assert!(Catalog::parse("name,kind,aliases\n").is_err());
        assert!(Catalog::parse(&format!("{SAMPLE}\ndrug,velunexa,")).is_err());
        assert!(Catalog::parse(&format!("{SAMPLE}\ndrug,{},", "x".repeat(121))).is_err());
    }

    #[test]
    fn database_rows_share_csv_validation_and_indexes() {
        let rows = SAMPLE.lines().skip(1).map(|line| Ok(fields(line).unwrap()));
        let db = Catalog::from_rows(rows).unwrap();
        let csv = Catalog::parse(SAMPLE).unwrap();
        let text = "Vel you nexa, Dr. Mera Lendell, orivanta.";
        assert_eq!(db.suggest(text, &[3]), csv.suggest(text, &[3]));
        assert_eq!(db.search("lend", Kind::Physician, 3), [2, 3]);
        let row = [" Physician ", " Lendell, \"Mira\" ", " Mirror | Míra "].map(String::from);
        let db = Catalog::from_rows([Ok(row.clone())]).unwrap();
        assert_eq!(db.entries[0].name, "Lendell, \"Mira\"");
        assert_eq!(db.entries[0].aliases, ["Mirror", "Míra"]);
        for bad in [
            row.clone(),
            ["drug", "PrivateValue", "x\n"].map(String::from),
        ] {
            let err = Catalog::from_rows([Ok(row.clone()), Ok(bad)]).unwrap_err();
            assert!(err.starts_with("Line 2:") && !err.contains("PrivateValue"));
        }
        assert!(Catalog::from_rows([Ok(row), Err("read failed".into())]).is_err());
    }

    #[test]
    fn row_budget_counts_raw_bytes_across_records_before_trimming() {
        let rows = (0..=1024).map(|i| Ok(["drug".into(), format!("Demo{i:04}"), " ".repeat(4084)]));
        let exact = Catalog::from_rows(rows.clone().take(1024)).unwrap();
        assert_eq!(exact.entries.len(), 1024);
        assert_eq!(
            Catalog::from_rows(rows).unwrap_err(),
            "Catalog exceeds 4 MiB"
        );
    }

    #[test]
    fn long_spellings_allow_two_edits_but_not_two_swaps() {
        let key = sound("abcdefghij");
        for other in ["abxdeyghij", "abxcdeyghij", "abxcdeyfghij", "abdefgchij"] {
            assert_eq!(distance(&key, &sound(other)), Some(2), "{other}");
        }
        assert_eq!(distance(&key, &sound("acbdfeghij")), None);
        assert_eq!(distance(&key, &sound("abdefghj")), None);
    }

    #[test]
    fn aliases_use_original_byte_boundaries_and_longest_phrase() {
        let catalog = Catalog::parse(&format!("{SAMPLE}\ndrug,Lendavia,lend all")).unwrap();
        let text = "À 🗣: Doctor Mirror Lend All, then VEL YOU NEXA; ori vanta.";
        let hits = catalog.suggest(text, &[1]);
        assert!(hits.iter().all(|s| s.evidence == Evidence::Alias));
        let spans: Vec<_> = hits
            .iter()
            .map(|s| (&text[s.start..s.end], s.candidates[0]))
            .collect();
        assert_eq!(
            spans,
            [
                ("Doctor Mirror Lend All", 2),
                ("VEL YOU NEXA", 0),
                ("ori vanta", 1)
            ]
        );
        assert!(catalog
            .suggest("forevel you nexa; ori. vanta", &[])
            .is_empty());
    }

    #[test]
    fn conservative_noisy_spelling_and_unicode() {
        let catalog = Catalog::parse(&format!("{SAMPLE}\nphysician,Dr. Éla Nébelle,")).unwrap();
        for (text, expected) in [
            ("velunexah", 0),
            ("Velunxea", 0),
            ("Veloonexa", 0),
            ("ori vantah", 1),
            ("Orivan ta", 1),
            ("doctor Myra Lendell", 2),
            ("Mira Lendall", 2),
            ("Dr. Éla Nébell", 4),
        ] {
            let hits = catalog.suggest(text, &[]);
            assert_eq!(hits.len(), 1, "{text}");
            assert_eq!((hits[0].start, hits[0].end), (0, text.len()), "{text}");
            assert_eq!(hits[0].candidates[0], expected, "{text}");
            assert!(matches!(hits[0].evidence, Evidence::Spelling(_)));
        }
    }

    #[test]
    fn selection_only_breaks_ties_in_both_kinds() {
        let catalog = Catalog::parse(&format!("{SAMPLE}\ndrug,Velunixa,vel you nexa")).unwrap();
        let text = "vel you nexa, Dr. Mera Lendell";
        let hits = catalog.suggest(text, &[4, 3, usize::MAX]);
        assert_eq!(hits[0].candidates, [4, 0]);
        assert_eq!(hits[1].candidates, [3, 2]);
        assert_eq!(catalog.suggest(text, &[])[0].candidates, [0, 4]);
        assert_eq!(catalog.suggest("dr mira lendel", &[3])[0].candidates[0], 2);
    }

    #[test]
    fn protect_canonical_names_even_inside_longer_aliases() {
        let catalog =
            Catalog::parse(&format!("{SAMPLE}\ndrug,Velunixa,Velunexa|try Velunexa")).unwrap();
        let text = "Try VELUNEXA, Velunixa, Dr. Mira Lendell and doctor Mara Lendell.";
        assert!(catalog.suggest(text, &[4, 2]).is_empty());
    }

    #[test]
    fn soundalikes_do_not_override_names_aliases_or_protected_boundaries() {
        let catalog = Catalog::parse(
            "kind,name,aliases\ndrug,Velunexa,\ndrug,Valenix,\ndrug,Orivanta,valeniks",
        )
        .unwrap();
        assert!(catalog.suggest("Valenix and Velunexa.", &[0]).is_empty());
        let hits = catalog.suggest("valeniks", &[0]);
        assert_eq!(hits[0].evidence, Evidence::Alias);
        assert_eq!(hits[0].candidates[0], 2);
        let catalog = Catalog::parse("kind,name,aliases\ndrug,Velunexa,").unwrap();
        for text in ["Vale. Nix", "Vale not nix", "Vale 10 mg nix", "Dr. Valenix"] {
            assert!(catalog.suggest(text, &[0]).is_empty(), "{text}");
        }
    }

    #[test]
    fn generic_phrases_are_not_joined_into_product_names() {
        let catalog = Catalog::parse("kind,name,aliases\ndrug,Mordata,\ndrug,Sidafex,").unwrap();
        let text = "Please send more data on side effects.";
        assert!(catalog.suggest(text, &[0, 1]).is_empty());
    }

    #[test]
    fn synthetic_voice_variants_find_the_intended_spans_without_aliases() {
        let catalog = Catalog::parse(
            "kind,name,aliases\ndrug,Velunexa,\nphysician,Dr. Mira Lendell,\nphysician,Dr. Mara Lendell,\ndrug,Orivanta,",
        )
        .unwrap();
        for (doctor, drug) in [
            ("Dr. Mairo Landel", "Volunix"),
            ("Dr. Mairo Landel", "Valenix"),
            ("Dr. Myra Landel", "Valuniga"),
            ("Dr. Mairolandell", "Valunigza"),
        ] {
            let text = format!("Hello, {doctor}. We discussed {drug} at our last meeting.");
            let hits = catalog.suggest(&text, &[1, 0]);
            assert_eq!(hits.len(), 2, "{text}: {hits:?}");
            for (hit, (span, id)) in hits.iter().zip([(doctor, 1), (drug, 0)]) {
                assert_eq!(&text[hit.start..hit.end], span);
                assert!(hit.candidates.contains(&id), "{span}: {hit:?}");
            }
        }
    }

    #[test]
    fn never_span_doses_negation_or_generic_terms() {
        let catalog = Catalog::parse(
            "kind,name,aliases\n\
             drug,Velunexa,doctor|the patient|taking|no vella|not vella|vella 5 mg|vella twice|vella ten\n\
             drug,Orivanta 5mg,orivanna\n\
             drug,Not Orivanta,orivannu\n\
             drug,Ориванта,не ванта|ванта мг|без ванти|дві ванти",
        ).unwrap();
        let text = "Doctor, the patient is taking no vella, not vella, vella 5 mg, \
                    vella twice and vella ten. Orivanna or orivannu? Не ванта, ванта мг, без ванти, дві ванти.";
        assert!(catalog.suggest(text, &[0, 1, 2]).is_empty());
        let text = "not velunexah 10 mg";
        let hits = catalog.suggest(text, &[]);
        assert_eq!(hits.len(), 1);
        assert_eq!(&text[hits[0].start..hits[0].end], "velunexah");
    }

    #[test]
    fn synthetic_large_index_timing() {
        let mut csv = String::from(SAMPLE);
        for i in 0..10_000 {
            let code: String = [1, 26, 676]
                .map(|n| (b'a' + ((i / n) % 26) as u8) as char)
                .into_iter()
                .collect();
            csv.push_str(&format!("\ndrug,{code}zavexa,mir {code} zaveksa"));
        }
        let start = Instant::now();
        let catalog = Catalog::parse(&csv).unwrap();
        let built = start.elapsed();
        for _ in 0..50 {
            assert_eq!(catalog.search("mir aaa", Kind::Drug, 10), [4]);
            let hits = catalog.suggest("Discussed aaazavixa with Dr. Mera Lendell.", &[3]);
            assert_eq!(hits.len(), 2);
            assert_eq!(hits[0].candidates[0], 4);
            assert_eq!(hits[1].candidates[0], 3);
        }
        eprintln!(
            "10k entries: build {built:?}, 50 search + suggest {:?}",
            start.elapsed() - built
        );
    }
}
