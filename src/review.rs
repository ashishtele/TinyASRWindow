use crate::grounding::{Catalog, Evidence};
use std::{
    borrow::Cow,
    io::{self, Write},
};

pub const DEMO: &str = include_str!("../examples/fictional-directory.csv");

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
        self.edited = None;
        self.redacted = false;
        for check in &mut self.checks {
            check.decision = Decision::Pending;
        }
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

    pub fn can_save(&self) -> bool {
        self.confirmed
            && !self.lines.is_empty()
            && self.lines.iter().all(|line| line.pending() == 0)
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
}
