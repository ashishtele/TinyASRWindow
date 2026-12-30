//! Fictional regression probes, not measurements on audio or estimates of clinical accuracy.
use super::*;

const DIRECTORY: &str = "kind,name,aliases
drug,Phoradexil,
drug,Phoradexin,
drug,Quilavene,
drug,Thesuvora,
drug,Brinacelle,
drug,Zymerith,
drug,Corvathene,
drug,Venquora,
drug,Travolune,
drug,Meridose XR,
drug,Silvanta Plus,
drug,Mordata,
drug,Sidafex,
drug,Inatril,
physician,Dr. Nela Vardell,
physician,Dr. Neva Vardell,
physician,Dr. Nela Varnell,
physician,Dr. Kavi Thoren,
physician,Dr. Kavya Thoren,
physician,Dr. Elin Quenby,
physician,Dr. Arlo Fenwicke,";

// [heard span|intended entry]. Every other byte is a negative, including correct
// names. Spellings approximate e.g. r loss, inserted vowels and v/w or th/t shifts.
const TURNS: &[&str] = &[
    "Rep: Did you get the sheet on [for a dex ill|Phoradexil]?",
    "HCP: I said [fora dex in|Phoradexin], not Phoradexil.",
    "Rep: I’ll send the [phoradexen|Phoradexin] data after lunch.",
    "HCP: No, we haven't tried [kwilla veen|Quilavene] yet.",
    "Rep: The coverage for [quilavean|Quilavene] changed in April.",
    "HCP: Was [tesu wora|Thesuvora] on the original list?",
    "Rep: We don't have samples of [thezuvorah|Thesuvora] here.",
    "HCP: Was that [brinna sell|Brinacelle] or [bree na cell|Brinacelle]?",
    "Rep: Sorry, I meant [burinacel|Brinacelle], the newer one.",
    "HCP: Is there a registry for [zye merith|Zymerith]?",
    "Rep: The [zimerit|Zymerith] study is still enrolling.",
    "HCP: We never discussed [cova theen|Corvathene] at that visit.",
    "Rep: Shall I leave the [korvatheen|Corvathene] brochure?",
    "HCP: I'm seeing [wen kora|Venquora] in the chart, 2.5 mg daily.",
    "Rep: It's [venquorah|Venquora], not [travo loon|Travolune].",
    "HCP: They denied [teravolun|Travolune] twice last quarter.",
    "Rep: The form says [merry dose ex are|Meridose XR] in the header.",
    "HCP: I see [meridosexr|Meridose XR] listed, but no strength.",
    "Rep: Did you mean [sil vanta plus|Silvanta Plus] or the older formulation?",
    "HCP: We didn't order [sylvantaplus|Silvanta Plus] 20 mg tablets.",
    "Rep: Could I speak with [Doctor Neela Vardel|Dr. Nela Vardell]?",
    "HCP: That's [Dr. Neeva Vardell|Dr. Neva Vardell] in the next office.",
    "Rep: I have [Nella Var Nell|Dr. Nela Varnell] down for Tuesday.",
    "HCP: [Dr. Nela Vahdell|Dr. Nela Vardell] is out until Monday.",
    "Rep: Did [Doctor Kavi Toren|Dr. Kavi Thoren] request a call?",
    "HCP: No, [Kav ya Thorin|Dr. Kavya Thoren] asked for the slides.",
    "Rep: Can [Dr. Ellen Kwenby|Dr. Elin Quenby] join remotely?",
    "HCP: [Arlo Fenick|Dr. Arlo Fenwicke] covers that clinic.",
    "Rep: [Doctor Elin Quenbee|Dr. Elin Quenby] asked about [travoloon|Travolune].",
    "HCP: No Phoradexin, just Phoradexil 10 mg once daily.",
    "Rep: Dr. Nela Vardell and Doctor Neva Vardell both attended.",
    "HCP: Nela Varnell reviewed the MERIDOSE XR and Silvanta Plus forms.",
    "HCP: It says hold Venquora, not Quilavene.",
    "Rep: Can we schedule a follow-up when there's more data?",
    "HCP: Are there any side effects we should discuss?",
    "Rep: Were those patients in a trial or on the registry?",
    "HCP: We need more detail on the size of the effect.",
    "Rep: I'll leave the forms for the next visit.",
    "HCP: We have a very full waiting room. Can you call back?",
    "Rep: Is the doctor working at the north clinic today?",
    "HCP: Never double the dose. That's not what the note says.",
    "Rep: Are you free for a day next week, or just an hour?",
    "HCP: The prescription is for ten milligrams, not twenty.",
    "Rep: My notes say Orbellatine, but I don't see it in this directory.",
    "HCP: You're thinking of Dr. Runi Venshaw at the other practice.",
];

#[derive(Default)]
struct Score {
    tp: usize,
    fp: usize,
    missed: usize,
    alternate: usize,
    ambiguous: usize,
}

impl Score {
    fn check(&mut self, catalog: &Catalog, mut marked: &str) {
        let mut text = String::new();
        let mut gold = Vec::new();
        while let Some((before, label)) = marked.split_once('[') {
            let (pair, rest) = label.split_once(']').unwrap();
            let (heard, name) = pair.split_once('|').unwrap();
            assert!(
                catalog.entries.iter().any(|entry| entry.name == name),
                "{name}"
            );
            text.push_str(before);
            gold.push((text.len(), text.len() + heard.len(), name));
            text.push_str(heard);
            marked = rest;
        }
        text.push_str(marked);

        // Strict top-1: a wrong name or wrong boundary costs both an FP and an FN.
        for hit in catalog.suggest(&text, &[]) {
            let names: Vec<_> = hit
                .candidates
                .iter()
                .map(|&id| catalog.entries[id].name.as_str())
                .collect();
            self.ambiguous += usize::from(names.len() > 1);
            if let Some(i) = gold
                .iter()
                .position(|&(a, b, _)| (a, b) == (hit.start, hit.end))
            {
                if names[0] == gold[i].2 {
                    gold.remove(i);
                    self.tp += 1;
                    continue;
                }
                self.alternate += usize::from(names.contains(&gold[i].2));
            }
            self.fp += 1;
            if self.fp <= 6 {
                eprintln!(
                    "FP {:?} -> {:?} in {text}",
                    &text[hit.start..hit.end],
                    &names[..names.len().min(4)]
                );
            }
        }
        for (a, b, name) in gold {
            self.missed += 1;
            if self.missed <= 6 {
                eprintln!("FN {:?} -> {name} in {text}", &text[a..b]);
            }
        }
    }

    fn report(&self, label: &str) {
        let predicted = self.tp + self.fp;
        let expected = self.tp + self.missed;
        let pct = |n, d| 100.0 * n as f64 / d as f64;
        eprintln!(
            "{label}: TP={} FP={} missed={} precision={:.1}% recall={:.1}% \
             multi-candidate={} correct-but-not-first={} any-rank recall={:.1}%",
            self.tp,
            self.fp,
            self.missed,
            pct(self.tp, predicted),
            pct(self.tp, expected),
            self.ambiguous,
            self.alternate,
            pct(self.tp + self.alternate, expected)
        );
    }
}

#[test]
fn phonetic_evaluation() {
    let catalog = Catalog::parse(DIRECTORY).unwrap();
    let mut manual = Score::default();
    for turn in TURNS {
        manual.check(&catalog, turn);
    }
    manual.report("Authored turns");

    // Separate positive-only stress set: 720 competing names, three distinct
    // corruptions each. Its precision is not a conversational FP estimate.
    let mut csv = String::from("kind,name,aliases\n");
    let mut cases = Vec::new();
    for (head, onset) in [
        ("Phar", "far"),
        ("Zel", "sell"),
        ("Vas", "wass"),
        ("Cyr", "seer"),
        ("Kor", "caw"),
        ("Trev", "treb"),
        ("Quin", "kwin"),
        ("Bel", "bell"),
        ("Jor", "jaw"),
        ("Thal", "tal"),
        ("Dru", "droo"),
        ("Xan", "zan"),
    ] {
        for mid in ["ano", "uri", "emi", "ola", "ida"] {
            for (tail, ending) in [
                ("vexin", "veksin"),
                ("norel", "nor ell"),
                ("dafin", "daffin"),
                ("luzan", "loozan"),
                ("teril", "teruhl"),
                ("mycin", "my sin"),
                ("prax", "pracks"),
                ("frene", "freen"),
                ("civan", "sivan"),
                ("moride", "mor eyed"),
                ("daxil", "daksil"),
                ("quine", "kween"),
            ] {
                let name = format!("{head}{mid}{tail}");
                csv.push_str(&format!("drug,{name},\n"));
                cases.push(format!("Any updates on [{onset}{mid}{tail}|{name}]?"));
                cases.push(format!(
                    "We discussed [{head}{mid}{ending}|{name}] last week."
                ));
                cases.push(format!(
                    "No samples of [{onset} {mid}{ending}|{name}] today."
                ));
            }
        }
    }
    let catalog = Catalog::parse(&csv).unwrap();
    let mut generated = Score::default();
    for case in &cases {
        generated.check(&catalog, case);
    }
    generated.report("Synthetic variants");

    for score in [manual, generated] {
        let predicted = score.tp + score.fp;
        let expected = score.tp + score.missed;
        assert!(100 * score.tp >= 95 * predicted, "precision below 95%");
        assert!(100 * score.tp >= 80 * expected, "recall below 80%");
    }
}
