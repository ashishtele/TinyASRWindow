#!/usr/bin/env python3
"""
TinyASR Stock Model Baseline Benchmark

Run this BEFORE any fine-tuning to establish your personal baseline.
Takes ~5 minutes with 20-30 clips.

Usage:
    python baseline_benchmark.py --test-dir test_audio --output baseline_results.json
    python baseline_benchmark.py --test-dir test_audio --output baseline_results.json --model-path ./models
"""

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import List, Tuple

try:
    import jiwer
except ImportError:
    print("Installing jiwer...")
    subprocess.check_call([sys.executable, "-m", "pip", "install", "jiwer"])
    import jiwer

try:
    import torchaudio
except ImportError:
    print("Installing torchaudio...")
    subprocess.check_call([sys.executable, "-m", "pip", "install", "torchaudio"])
    import torchaudio


def load_reference(ref_file: Path) -> dict:
    """Load reference transcripts from CSV: filename,text"""
    refs = {}
    if ref_file.exists():
        with open(ref_file, 'r', encoding='utf-8') as f:
            for line in f:
                line = line.strip()
                if not line or line.startswith('#'):
                    continue
                parts = line.split(',', 1)
                if len(parts) == 2:
                    refs[parts[0].strip()] = parts[1].strip()
    return refs


def transcribe_with_tinyasr(audio_path: Path, model_dir: Path = None) -> str:
    """
    Transcribe audio using TinyASR CLI.
    Assumes TinyASR.exe is in PATH or at ./target/release/TinyASR.exe
    """
    tinyasr_exe = Path("target/release/TinyASR.exe")
    if not tinyasr_exe.exists():
        tinyasr_exe = Path("TinyASR.exe")
    if not tinyasr_exe.exists():
        # Try to find in PATH
        result = subprocess.run(["where", "TinyASR.exe"], capture_output=True, text=True, shell=True)
        if result.returncode == 0:
            tinyasr_exe = Path(result.stdout.strip().split('\n')[0])
        else:
            raise FileNotFoundError("TinyASR.exe not found. Build with: cargo build --release")

    # Use --transcribe flag: TinyASR.exe --transcribe input.wav output.txt en
    output_txt = audio_path.with_suffix(".txt")
    cmd = [str(tinyasr_exe), "--transcribe", str(audio_path), str(output_txt), "en"]
    
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    
    if result.returncode != 0:
        raise RuntimeError(f"Transcription failed: {result.stderr}")
    
    if output_txt.exists():
        with open(output_txt, 'r', encoding='utf-8') as f:
            text = f.read().strip()
        output_txt.unlink()  # Clean up
        return text
    return ""


def normalize_text(text: str) -> str:
    """Normalize for WER calculation"""
    # jiwer's default normalization is pretty good
    return text


def compute_metrics(reference: str, hypothesis: str) -> dict:
    """Compute WER, CER, Substitutions, Deletions, Insertions"""
    # Word-level
    wer_result = jiwer.compute_measures(reference, hypothesis)
    # Character-level
    cer_result = jiwer.compute_measures(list(reference), list(hypothesis))
    
    return {
        "wer": wer_result["wer"],
        "cer": cer_result["wer"],  # jiwer uses 'wer' for both
        "substitutions": wer_result["substitutions"],
        "deletions": wer_result["deletions"],
        "insertions": wer_result["insertions"],
        "hits": wer_result["hits"],
        "reference_words": wer_result["references"],
        "hypothesis_words": wer_result["hypothesis"],
    }


def find_audio_files(test_dir: Path) -> List[Path]:
    """Find all audio files in test directory"""
    extensions = {'.wav', '.flac', '.mp3', '.m4a', '.ogg'}
    files = []
    for ext in extensions:
        files.extend(test_dir.rglob(f"*{ext}"))
    return sorted(files)


def main():
    parser = argparse.ArgumentParser(description="TinyASR Stock Model Baseline Benchmark")
    parser.add_argument("--test-dir", type=Path, required=True, help="Directory with test audio files")
    parser.add_argument("--ref-file", type=Path, help="CSV file with reference transcripts (filename,text)")
    parser.add_argument("--output", type=Path, default="baseline_results.json", help="Output JSON file")
    parser.add_argument("--model-path", type=Path, help="Path to model directory (for future use)")
    parser.add_argument("--list-only", action="store_true", help="Just list files that would be processed")
    args = parser.parse_args()

    test_dir = args.test_dir.resolve()
    if not test_dir.exists():
        print(f"Error: Test directory not found: {test_dir}")
        sys.exit(1)

    audio_files = find_audio_files(test_dir)
    if not audio_files:
        print(f"No audio files found in {test_dir}")
        sys.exit(1)

    print(f"Found {len(audio_files)} audio files")

    if args.list_only:
        for f in audio_files:
            print(f"  {f.relative_to(test_dir)}")
        return

    # Load references
    ref_file = args.ref_file or test_dir / "references.csv"
    references = load_reference(ref_file)
    
    if not references:
        print(f"Warning: No reference file found at {ref_file}")
        print("Create a CSV with: filename.wav,reference transcript")
        print("Example:")
        print("  clip_001.wav,Hello doctor Mira Lendell we discussed Velunexa")
        sys.exit(1)

    # Check all files have references
    missing_refs = []
    for audio_file in audio_files:
        rel_name = audio_file.name
        if rel_name not in references:
            missing_refs.append(rel_name)
    
    if missing_refs:
        print(f"Warning: {len(missing_refs)} files missing references:")
        for f in missing_refs[:10]:
            print(f"  {f}")
        if len(missing_refs) > 10:
            print(f"  ... and {len(missing_refs) - 10} more")
        print("Add them to references.csv or they'll be skipped")

    # Run transcriptions
    results = []
    total_start = time.time()
    
    print("\nRunning stock TinyASR transcriptions...")
    for i, audio_file in enumerate(audio_files, 1):
        rel_name = audio_file.name
        if rel_name not in references:
            continue
            
        reference = references[rel_name]
        print(f"[{i}/{len(audio_files)}] {rel_name}...", end=" ", flush=True)
        
        try:
            start = time.time()
            hypothesis = transcribe_with_tinyasr(audio_file, args.model_path)
            elapsed = time.time() - start
            
            if not hypothesis:
                print("EMPTY")
                results.append({
                    "file": rel_name,
                    "reference": reference,
                    "hypothesis": "",
                    "error": "Empty transcription",
                    "metrics": None,
                    "time_seconds": elapsed
                })
                continue
            
            metrics = compute_metrics(reference, hypothesis)
            print(f"WER={metrics['wer']:.2%} ({elapsed:.1f}s)")
            
            results.append({
                "file": rel_name,
                "reference": reference,
                "hypothesis": hypothesis,
                "metrics": metrics,
                "time_seconds": elapsed
            })
            
        except Exception as e:
            print(f"ERROR: {e}")
            results.append({
                "file": rel_name,
                "reference": reference,
                "hypothesis": "",
                "error": str(e),
                "metrics": None,
                "time_seconds": 0
            })

    total_time = time.time() - total_start

    # Aggregate metrics
    valid_results = [r for r in results if r["metrics"] is not None]
    if valid_results:
        agg = {
            "wer": sum(r["metrics"]["wer"] * r["metrics"]["reference_words"] for r in valid_results) / 
                   sum(r["metrics"]["reference_words"] for r in valid_results),
            "cer": sum(r["metrics"]["cer"] * r["metrics"]["reference_words"] for r in valid_results) / 
                   sum(r["metrics"]["reference_words"] for r in valid_results),
            "total_substitutions": sum(r["metrics"]["substitutions"] for r in valid_results),
            "total_deletions": sum(r["metrics"]["deletions"] for r in valid_results),
            "total_insertions": sum(r["metrics"]["insertions"] for r in valid_results),
            "total_reference_words": sum(r["metrics"]["reference_words"] for r in valid_results),
            "total_hypothesis_words": sum(r["metrics"]["hypothesis_words"] for r in valid_results),
        }
    else:
        agg = {}

    # Summary
    summary = {
        "timestamp": time.strftime("%Y-%m-%d %H:%M:%S"),
        "test_directory": str(test_dir),
        "total_files": len(audio_files),
        "processed_files": len(valid_results),
        "failed_files": len(results) - len(valid_results),
        "total_time_seconds": total_time,
        "aggregate_metrics": agg,
        "per_file": results
    }

    # Save
    with open(args.output, 'w', encoding='utf-8') as f:
        json.dump(summary, f, indent=2, ensure_ascii=False)

    print(f"\n{'='*50}")
    print(f"BASELINE COMPLETE")
    print(f"{'='*50}")
    print(f"Files processed: {len(valid_results)}/{len(audio_files)}")
    if agg:
        print(f"WER: {agg['wer']:.2%}")
        print(f"CER: {agg['cer']:.2%}")
        print(f"Substitutions: {agg['total_substitutions']}")
        print(f"Deletions: {agg['total_deletions']}")
        print(f"Insertions: {agg['total_insertions']}")
        print(f"Reference words: {agg['total_reference_words']}")
    print(f"Total time: {total_time:.1f}s")
    print(f"Results saved to: {args.output}")
    print(f"\nNext steps:")
    print(f"  1. Review errors: cat {args.output} | jq '.per_file[] | select(.metrics.wer > 0.1)'")
    print(f"  2. If high substitutions on jargon → try custom dictionary first")
    print(f"  3. If high deletions → check audio level / VAD settings")
    print(f"  4. If consistent accent errors → consider fine-tuning")
    print(f"  5. Save this file as your 'before' anchor for comparison after training")


if __name__ == "__main__":
    main()