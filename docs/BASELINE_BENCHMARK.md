# TinyASR Baseline Benchmarking Workflow

**Always measure the stock model on your own voice first.** Takes 5 minutes locally, 2-3 minutes in Colab. Prevents wasting time solving the wrong problem.

---

## Why Benchmark Stock First?

| Reason | What You Learn |
|--------|----------------|
| **You might already be happy** | Stock TinyASR ~7.8% WER on FLEURS English. If it handles your voice/mic/phrasing well, skip fine-tuning entirely. |
| **Reveals what's actually broken** | Error breakdown tells you the right lever to pull (see table below). |
| **Honest before/after anchor** | Same eval script on stock → fine-tuned catches regressions (overfitting to 7 min of audio hurts general vocab). |
| **Validates eval pipeline early** | Catch transcript typos, punctuation mismatches, normalization bugs before burning GPU. |

---

## Error Pattern → Action Mapping

| Pattern in Stock Results | Action |
|--------------------------|--------|
| High **Substitutions** on proper nouns / jargon / acronyms / physician names | **Custom dictionary (CSV vocab)** — no training needed |
| Consistent **Substitutions** on common words (your accent/cadence) | **Fine-tuning** on your voice |
| High **Deletions** / cut-off words | Check audio volume, 16kHz resampling, `silero_vad` threshold |
| High **Insertions** (hallucinated words) | VAD too sensitive, or model confusion |
| Low overall WER (<5%) | **Skip fine-tuning** — use stock + dictionary |

---

## Quick Local Baseline (Windows)

### 1. Prepare Test Audio
```
test_audio/
├── clip_001.wav
├── clip_002.wav
├── ...
└── references.csv    # filename.wav,reference transcript
```

Record **20-30 clips** (5-10 sec each) representing YOUR actual dictation:
- Normal sentences
- Numbers / dosages (\"20 mg twice daily\")
- Domain jargon (drug names: Velunexa, Meridose XR)
- Physician names (Dr. Mira Lendell, Dr. Mara Lendell)
- **Your mic, your room, your cadence**

### 2. Fill `references.csv`
```csv
clip_001.wav,Hello doctor Mira Lendell we discussed Velunexa at our last meeting
clip_002.wav,The patient is prescribed twenty milligrams of Meridose XR twice daily
clip_003.wav,Follow up on Friday with doctor Mara Lendell regarding the Valenix trial
...
```

### 3. Run Benchmark
```powershell
# Build release first (if not done)
cargo build --release

# Run baseline
python scripts/baseline_benchmark.py --test-dir test_audio --output baseline_results.json
```

### 4. Review Results
```json
{
  "aggregate_metrics": {
    "wer": 0.082,
    "cer": 0.031,
    "substitutions": 15,
    "deletions": 3,
    "insertions": 2,
    "reference_words": 234
  },
  "per_file": [
    {"file": "clip_001.wav", "reference": "...", "hypothesis": "...", "metrics": {"wer": 0.05, "substitutions": 1, ...}},
    ...
  ]
}
```

---

## Colab Quick Test (No Local Build)

Open `scripts/baseline_benchmark_colab.ipynb` in Colab:
1. Upload test audio to `/content/test_audio/`
2. Edit `references.csv`
3. Run transcriptions locally with `TinyASR.exe --transcribe` (or use the Python script)
4. Paste hypotheses into the notebook
5. Get instant WER/CER/S/D/I breakdown

---

## After Fine-Tuning: Compare Honestly

```python
import json

with open('baseline_results.json') as f:
    baseline = json.load(f)
with open('finetuned_results.json') as f:
    finetuned = json.load(f)

b = baseline['aggregate_metrics']
f = finetuned['aggregate_metrics']

print(f"WER:       {b['wer']:.2%} → {f['wer']:.2%}  ({'IMPROVED' if f['wer'] < b['wer'] else 'REGRESSION'})")
print(f"Subs:      {b['substitutions']} → {f['substitutions']}")
print(f"Deletions: {b['deletions']} → {f['deletions']}")
print(f"Insertions: {b['insertions']} → {f['insertions']}")

# CRITICAL: Check for regressions on general vocabulary
# If WER improved but Subs on common words went up → overfitting
```

---

## Files in This Repo

| File | Purpose |
|------|---------|
| `scripts/baseline_benchmark.py` | Local Python script — runs TinyASR CLI, computes jiwer metrics |
| `scripts/baseline_benchmark_colab.ipynb` | Colab notebook — same logic, cloud-friendly |
| `test_audio/references.csv` | Template for your reference transcripts |

---

## Minimal Dependencies

```bash
pip install jiwer
# torchaudio only needed if you want to resample in Python (script uses TinyASR's internal resampling)
```

The script auto-installs `jiwer` if missing.

---

## Remember

> **The stock model is your control group.** Every fine-tuning experiment needs one. If you skip this, you have no idea if your 3 hours of GPU time actually helped — or just overfit to your 7 minutes of audio.