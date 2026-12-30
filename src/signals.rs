#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Signal {
    AdverseEvent,
    ProductComplaint,
    OffLabel,
    Identifier,
    Dose,
    Negation,
    Question,
    FollowUp,
    Access,
}

#[rustfmt::skip]
pub(crate) fn dose_unit(s: &str) -> bool {
    matches!(s, "mg" | "mcg" | "μg" | "µg" | "ml" | "g" | "kg" | "iu" | "units" | "unit" |
        "milligram" | "milligrams" | "microgram" | "micrograms" | "gram" | "grams" |
        "milliliter" | "milliliters" | "tablet" | "tablets" | "dose" | "doses" |
        "capsule" | "capsules")
}

fn contact(text: &str) -> bool {
    if text.contains('@')
        && text.split_whitespace().any(|part| {
            part.split_once('@')
                .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
        })
    {
        return true;
    }
    text.split(|c: char| !c.is_ascii_digit() && !" ()-.".contains(c))
        .any(|part| matches!(part.bytes().filter(u8::is_ascii_digit).count(), 10..=15))
}

fn patient_name(text: &str) -> bool {
    let mut tokens = text.split_whitespace();
    let name = |s: &str| {
        let mut chars = s.chars();
        chars.next().is_some_and(char::is_uppercase) && chars.next().is_some_and(char::is_lowercase)
    };
    while let Some(token) = tokens.next() {
        if token
            .trim_end_matches([':', ','])
            .eq_ignore_ascii_case("patient")
        {
            let mut next = tokens.clone();
            if next.next().is_some_and(name) && next.next().is_some_and(name) {
                return true;
            }
        }
    }
    false
}

// Match whole words, never rewrite the utterance or infer that a symptom occurred.
#[rustfmt::skip]
pub fn detect(text: &str) -> Vec<Signal> {
    use Signal::*;
    let lower = text.to_lowercase();
    let words: Vec<_> = lower.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty()).collect();
    let mut reaction = false;
    let mut complaint = false;
    let mut off_label = false;
    let mut private = contact(text) || (words.contains(&"patient") && patient_name(text));
    let mut dose = false;
    let mut negation = false;
    let mut follow_up = false;
    let mut access = false;
    let question = text.contains('?') || matches!(words.as_slice(),
        ["how" | "what" | "when" | "why" | "where" | "which" | "who", _, ..] |
        ["could" | "can" | "would" | "will" | "do" | "did" | "should" | "are", "we" | "you" | "they" | "i", ..]);

    for (i, &word) in words.iter().enumerate() {
        let tail = &words[i..];
        let previous = words[..i].last().copied();
        reaction |= matches!(tail,
            ["adverse", "event" | "events" | "reaction" | "reactions" | "effect" | "effects", ..] |
            ["side", "effect" | "effects", ..] | ["allergic", "reaction", ..] |
            ["shortness", "of", "breath", ..] | ["chest", "pain", ..] |
            ["dizziness" | "dizzy" | "nausea" | "nauseous" | "rash" | "hives" | "vomiting" |
             "bleeding" | "swelling" | "anaphylaxis" | "hospitalized" | "hospitalised" |
             "headache" | "headaches" | "fainted" | "overdose", ..]);
        complaint |= matches!(tail, ["product" | "quality", "complaint" | "complaints", ..] |
            ["product", "quality", "issue" | "complaint" | "problem", ..] |
            ["device", "malfunction", ..]);
        if matches!(word, "vial" | "pen" | "syringe" | "injector" | "device" | "bottle" |
            "package" | "packaging" | "seal" | "tablet" | "inhaler" | "cartridge") {
            complaint |= words[i.saturating_sub(4)..words.len().min(i + 5)].iter()
                .any(|w| matches!(*w, "broken" | "cracked" | "defective" | "damaged" | "leaks" |
                    "leaked" | "leaking" | "leaky" | "contaminated" | "malfunctioned" | "failed" | "jammed"));
        }
        off_label |= matches!(tail, ["off", "label", ..] | ["offlabel", ..] |
            ["unapproved", "use" | "indication", ..] | ["outside", "the", "approved", "indication", ..] |
            ["not", "approved", "for", ..]);
        private |= matches!(tail, ["mrn" | "dob" | "ssn", _, ..] | ["date", "of", "birth", ..] |
            ["medical", "record", "number", ..] | ["patient", "id" | "identifier" | "number" | "name" | "named", ..] |
            ["patient", "s", "name" | "address" | "phone" | "email" | "dob" | "id", ..] |
            ["social", "security", "number", ..] | ["phone", "number", ..] |
            ["email" | "home" | "street", "address", ..]);
        if previous == Some("patient") {
            private |= word.bytes().filter(u8::is_ascii_digit).count() >= 5
                && !dose_unit(word.trim_start_matches(|c: char| c.is_ascii_digit()))
                && !tail.get(1).is_some_and(|unit| dose_unit(unit));
        }
        let suffix = word.trim_start_matches(|c: char| c.is_ascii_digit());
        dose |= (suffix.len() < word.len() && (dose_unit(suffix) ||
            (suffix.is_empty() && tail.get(1).is_some_and(|unit| dose_unit(unit)))))
            || (matches!(word, "one" | "two" | "three" | "four" | "five" | "ten" | "half")
                && tail.get(1).is_some_and(|unit| dose_unit(unit)));
        negation |= matches!(word, "no" | "not" | "none" | "never" | "without" | "cannot" |
            "denies" | "denied" | "neither" | "nor") ||
            (word.ends_with('n') && tail.get(1) == Some(&"t"));
        follow_up |= matches!(tail, ["i" | "we", "will" | "ll", "send" | "share" | "call" |
             "email" | "provide" | "check" | "schedule" | "follow" | "confirm" | "forward" |
             "arrange" | "ask" | "get" | "look" | "reach" | "bring" | "contact", ..] |
            ["please", "send" | "share" | "call" | "email" | "provide" | "check" | "schedule" | "follow", ..] |
            ["could" | "can" | "would" | "will", "you", "send" | "share" | "call" | "email" |
             "provide" | "check" | "schedule" | "follow", ..] |
            ["follow", "up", "on" | "with" | "by" | "next" | "tomorrow", ..])
            && !matches!(previous, Some("not" | "t"));
        access |= matches!(tail, ["prior", "authorization" | "authorisation" | "auth", ..] |
            ["out", "of", "pocket" | "stock", ..] | ["not", "covered", ..] |
            ["insurance", "denied" | "coverage" | "rejected", ..] | ["coverage", "denied", ..] |
            ["co", "pay", ..] | ["step", "therapy", ..] |
            ["copay" | "copays" | "formulary" | "afford" | "unaffordable" | "backorder", ..]);
    }
    [(AdverseEvent, reaction), (ProductComplaint, complaint), (OffLabel, off_label),
     (Identifier, private), (Dose, dose), (Negation, negation), (Question, question),
     (FollowUp, follow_up), (Access, access)]
        .into_iter().filter_map(|(signal, hit)| hit.then_some(signal)).collect()
}

#[cfg(test)]
mod tests {
    use super::{detect, Signal::*};

    #[test]
    fn keeps_negation_with_symptoms_and_recognizes_compact_doses() {
        assert_eq!(
            detect("Patient did not experience dizziness."),
            [AdverseEvent, Negation]
        );
        for dose in ["0.25mg", "10 mL", "2.5 micrograms", "5 µg", "20 milligrams"] {
            assert_eq!(
                detect(&format!("Don't take {dose} twice.")),
                [Dose, Negation]
            );
        }
        assert_eq!(
            detect("The injection pen leaked. Was the seal broken?"),
            [ProductComplaint, Question]
        );
        assert_eq!(detect("Is that use off-label?"), [OffLabel, Question]);
    }

    #[test]
    fn identifiers_are_distinct_from_physicians_and_measurements() {
        for text in [
            "Patient ID: 92746182",
            "MRN 81-782",
            "Patient's name is Alex",
            "DOB 07/21/1975",
            "Call (202) 555-0133",
            "Email test@example.invalid",
        ] {
            assert_eq!(detect(text), [Identifier], "{text}");
        }
        assert_eq!(
            detect("[00:12:34] Dr. Mira Lendell prescribed 25 mg."),
            [Dose]
        );
        assert!(detect("The team prepared a slide deck for the meeting.").is_empty());
    }

    #[test]
    fn returns_one_tag_per_topic_in_review_order() {
        assert_eq!(
            detect("Could you send the prior authorization form and the copay details?"),
            [Question, FollowUp, Access]
        );
        assert_eq!(detect("I’ll follow up on Friday."), [FollowUp]);
        assert_eq!(detect("I will not follow up on Friday."), [Negation]);
        assert_eq!(
            detect("Patient: Jamie Example reported a rash."),
            [AdverseEvent, Identifier]
        );
        assert!(detect("We discussed the study follow-up period.").is_empty());
    }
}
