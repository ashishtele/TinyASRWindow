use crate::{
    grounding::{Catalog, Evidence},
    signals::{detect, Signal},
    UiLanguage,
};
use std::{
    borrow::Cow,
    io::{self, Write},
};

pub const DEMO: &str = include_str!("../examples/fictional-directory.csv");

impl Signal {
    fn safety(self) -> bool {
        !matches!(self, Self::Question | Self::FollowUp | Self::Access)
    }

    fn label(self, ui: UiLanguage) -> &'static str {
        match self {
            Self::AdverseEvent => ui.choose("реакция", "reaction"),
            Self::ProductComplaint => ui.choose("качество", "product quality"),
            Self::OffLabel => ui.choose("вне инструкции", "off-label"),
            Self::Identifier => ui.choose("личные данные", "personal details"),
            Self::Dose => ui.choose("доза", "dose"),
            Self::Negation => ui.choose("отрицание", "negation"),
            Self::Question => ui.choose("вопрос", "question"),
            Self::FollowUp => ui.choose("действие", "follow-up"),
            Self::Access => ui.choose("доступ", "access"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Pending,
    Original,
    Use(usize),
}

pub struct Check {
    pub span: std::ops::Range<usize>,
    pub candidates: Vec<usize>,
    pub evidence: Evidence,
    pub decision: Decision,
}

#[derive(Default)]
pub struct Line {
    pub millis: u64,
    pub source: &'static str,
    pub original: String,
    pub checks: Vec<Check>,
    pub marked: bool,
    pub redacted: bool,
    pub edited: Option<String>,
    signals: Vec<Signal>,
    pub flags_reviewed: bool,
    pub include: Option<bool>,
}

impl Line {
    pub fn new(
        millis: u64,
        source: &'static str,
        original: String,
        catalog: Option<&Catalog>,
        selected: &[usize],
    ) -> Self {
        let checks = catalog
            .into_iter()
            .flat_map(|c| c.suggest(&original, selected))
            .map(|s| Check {
                span: s.start..s.end,
                candidates: s.candidates,
                evidence: s.evidence,
                decision: Decision::Pending,
            })
            .collect();
        Self {
            millis,
            source,
            signals: detect(&original),
            original,
            checks,
            ..Self::default()
        }
    }

    pub fn pending(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| !self.redacted && c.decision == Decision::Pending)
            .count()
    }

    pub fn has_flags(&self) -> bool {
        !self.redacted && self.signals.iter().any(|s| s.safety())
    }

    pub fn needs_review(&self) -> bool {
        self.has_flags() && !self.flags_reviewed
    }

    pub fn labels(&self, ui: UiLanguage, safety_only: bool) -> String {
        self.signals
            .iter()
            .filter(|s| !safety_only || s.safety())
            .map(|s| s.label(ui))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn refresh(&mut self, catalog: Option<&Catalog>) {
        self.signals = detect(&self.rendered(catalog));
        self.flags_reviewed = false;
    }

    pub fn report_allowed(&self) -> bool {
        !self.redacted && !self.signals.contains(&Signal::Identifier)
    }

    pub fn included(&self) -> bool {
        self.report_allowed()
            && self.include.unwrap_or_else(|| {
                self.marked
                    || self
                        .signals
                        .iter()
                        .any(|s| !matches!(s, Signal::Dose | Signal::Negation))
                    || (self.edited.is_none()
                        && self
                            .checks
                            .iter()
                            .any(|c| matches!(c.decision, Decision::Use(_))))
            })
    }

    pub fn rendered(&self, catalog: Option<&Catalog>) -> Cow<'_, str> {
        if self.redacted {
            return "[redacted]".into();
        }
        if let Some(edited) = &self.edited {
            return edited.as_str().into();
        }
        if !self
            .checks
            .iter()
            .any(|c| matches!(c.decision, Decision::Use(_)))
        {
            return self.original.as_str().into();
        }
        let mut text = String::with_capacity(self.original.len());
        let mut start = 0;
        for check in &self.checks {
            if let (Some(catalog), Decision::Use(id)) = (catalog, check.decision) {
                text.push_str(&self.original[start..check.span.start]);
                text.push_str(&catalog.entries[id].name);
                start = check.span.end;
            }
        }
        text.push_str(&self.original[start..]);
        text.into()
    }

    pub fn reset(&mut self) {
        self.include = None;
        self.edited = None;
        self.redacted = false;
        for check in &mut self.checks {
            check.decision = Decision::Pending;
        }
        self.refresh(None);
    }
}

pub fn timestamp(millis: u64) -> String {
    let s = millis / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

#[derive(Default)]
pub struct Review {
    pub lines: Vec<Line>,
    pub demo: bool,
    pub incomplete: bool,
    pub confirmed: bool,
}

impl Review {
    pub fn pending(&self) -> usize {
        self.lines.iter().map(Line::pending).sum()
    }

    pub fn ready(&self) -> bool {
        !self.lines.is_empty()
            && self
                .lines
                .iter()
                .all(|line| line.pending() == 0 && !line.needs_review())
    }

    pub fn can_save(&self) -> bool {
        self.confirmed && self.ready()
    }

    pub fn report(&self, catalog: Option<&Catalog>) -> io::Result<String> {
        if !self.ready() {
            return Err(io::Error::other("Review is not complete"));
        }
        let mut sections: [Vec<&Line>; 5] = Default::default();
        for line in self.lines.iter().filter(|l| l.included()) {
            let section = if line.signals.iter().any(|s| {
                matches!(
                    s,
                    Signal::AdverseEvent | Signal::OffLabel | Signal::ProductComplaint
                )
            }) {
                0
            } else if line.signals.contains(&Signal::FollowUp) {
                1
            } else if line.signals.contains(&Signal::Question) {
                2
            } else if line.signals.contains(&Signal::Access) {
                3
            } else {
                4
            };
            sections[section].push(line);
        }
        if sections.iter().all(Vec::is_empty) {
            return Err(io::Error::other(
                "Select at least one line to include in the report.",
            ));
        }
        let mut text = String::from("TinyASR | HCP call report\r\n");
        if self.demo {
            text.push_str("FICTIONAL DEMO - not a real conversation\r\n");
        }
        if self.incomplete {
            text.push_str("INCOMPLETE - capture was interrupted\r\n");
        }
        text.push_str("Selected excerpts only. Labels are audio sources, not speakers.\r\nTopics are prompts, not findings. Follow your safety reporting procedure.\r\n");
        let headings = [
            "Possible reactions, product complaints and off-label discussion",
            "Follow-ups and requests",
            "Questions",
            "Access and coverage",
            "Discussion highlights",
        ];
        for (heading, lines) in headings.into_iter().zip(sections) {
            if lines.is_empty() {
                continue;
            }
            use std::fmt::Write;
            write!(text, "\r\n{heading}\r\n").unwrap();
            for line in lines {
                write!(text, "[{}] {}", timestamp(line.millis), line.source).unwrap();
                if line.marked {
                    text.push_str(" [bookmark]");
                }
                if !line.signals.is_empty() {
                    write!(text, " ({})", line.labels(UiLanguage::English, false)).unwrap();
                }
                text.push_str(": ");
                text.push_str(&line.rendered(catalog));
                text.push_str("\r\n");
            }
        }
        Ok(text)
    }

    pub fn write(&self, catalog: Option<&Catalog>, out: &mut impl Write) -> io::Result<()> {
        if !self.can_save() {
            return Err(io::Error::other("Review is not complete"));
        }
        if self.demo {
            writeln!(out, "FICTIONAL DEMO - not a real conversation")?;
        }
        if self.incomplete {
            writeln!(out, "INCOMPLETE - capture was interrupted")?;
        }
        writeln!(out, "TinyASR | Reviewed transcript | Labels indicate audio sources, not speaker identity.\n")?;
        for line in &self.lines {
            writeln!(
                out,
                "[{}] {}: {}",
                timestamp(line.millis),
                line.source,
                line.rendered(catalog)
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unseen_soundalikes_are_reviewed_without_aliases_or_automatic_edits() {
        let catalog = Catalog::parse(
            "kind,name,aliases\ndrug,Velunexa,\nphysician,Dr. Mira Lendell,\nphysician,Dr. Mara Lendell,",
        )
        .unwrap();
        let text = "Hello, Dr. Mairo Landel. Do not take Valenix 10 mg twice daily.";
        let mut line = Line::new(0, "WAV", text.into(), Some(&catalog), &[2]);
        assert_eq!(line.pending(), 2);
        assert_eq!(line.rendered(Some(&catalog)), text);
        assert!(line
            .checks
            .iter()
            .all(|c| matches!(c.evidence, Evidence::Phonetic(_))));
        assert_eq!(line.checks[0].candidates, [2, 1]);
        let other = Line::new(0, "Mic", text.into(), Some(&catalog), &[1]);
        assert_eq!(other.checks[0].candidates, [1, 2]);
        assert_eq!(line.checks[1].candidates, [0]);
        line.checks[0].decision = Decision::Use(1);
        line.checks[1].decision = Decision::Use(0);
        assert_eq!(
            line.rendered(Some(&catalog)),
            "Hello, Dr. Mira Lendell. Do not take Velunexa 10 mg twice daily."
        );
        line.reset();
        assert_eq!(line.rendered(Some(&catalog)), text);
    }

    #[test]
    fn require_individual_decisions_then_explicit_confirmation() {
        let catalog = Catalog::parse(DEMO).unwrap();
        let text = "Do not change vel you nexa 20 mg or ori vanta.";
        let mut line = Line::new(67_000, "Mic", text.into(), Some(&catalog), &[]);
        assert_eq!(line.pending(), 2);
        assert_eq!(line.rendered(Some(&catalog)), text);
        for check in &mut line.checks {
            check.decision = Decision::Use(check.candidates[0]);
        }
        assert_eq!(
            line.rendered(Some(&catalog)),
            "Do not change Velunexa 20 mg or Orivanta."
        );
        assert_eq!(line.original, text);
        line.checks[1].decision = Decision::Original;
        line.flags_reviewed = true;
        let mut review = Review {
            lines: vec![line],
            ..Default::default()
        };
        let mut data = Vec::new();
        assert!(review.write(Some(&catalog), &mut data).is_err());
        assert!(data.is_empty());
        review.confirmed = true;
        review.write(Some(&catalog), &mut data).unwrap();
        let output = String::from_utf8(data).unwrap();
        assert!(output.contains("[00:01:07] Mic: Do not change Velunexa 20 mg or ori vanta."));
        assert!(!output.contains("vel you nexa"));
        review.lines[0].reset();
        assert!(!review.can_save());
    }

    #[test]
    fn redaction_never_exports_original_edits_or_unused_directory_names() {
        let catalog = Catalog::parse(DEMO).unwrap();
        let mut line = Line::new(
            0,
            "WAV",
            "doctor mirror lend all".into(),
            Some(&catalog),
            &[],
        );
        assert!(line.pending() > 0);
        line.edited = Some("Private revision".into());
        line.redacted = true;
        let review = Review {
            lines: vec![line],
            confirmed: true,
            demo: true,
            incomplete: true,
        };
        let mut data = Vec::new();
        review.write(Some(&catalog), &mut data).unwrap();
        let output = String::from_utf8(data).unwrap();
        assert!(output.contains("FICTIONAL DEMO") && output.contains("INCOMPLETE"));
        assert!(output.ends_with("WAV: [redacted]\n"));
        for forbidden in ["mirror", "revision", "Lendell", "Velunexa"] {
            assert!(!output.contains(forbidden));
        }
    }

    #[test]
    fn flagged_edits_require_another_check_and_identifiers_never_enter_the_report() {
        let mut line = Line::new(0, "Mic", "I will send the form.".into(), None, &[]);
        line.marked = true;
        let mut review = Review {
            lines: vec![line],
            confirmed: true,
            ..Review::default()
        };
        let mut private = Line::new(9000, "Teams", "Patient ID: 92746182".into(), None, &[]);
        private.include = Some(true);
        assert!(private.needs_review() && !private.included());
        review.lines.push(private);
        assert!(review.report(None).is_err());
        assert!(!review.can_save());
        review.lines[1].flags_reviewed = true;
        let text = review.report(None).unwrap();
        assert!(!text.contains("92746182"));
        review.lines[1].edited = Some("Do not change the 5 mg dose.".into());
        review.lines[1].refresh(None);
        assert!(!review.can_save());
        assert!(review.report(None).is_err());
        review.lines[1].redacted = true;
        let text = review.report(None).unwrap();
        assert!(!text.contains("5 mg") && !text.contains("92746182"));
        assert!(text.contains("send the form"));
    }
}
