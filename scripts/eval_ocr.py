#!/usr/bin/env python3
"""Reproducible OCR accuracy & performance benchmark harness for MinerU 4.5.3.

Runs the 10-case CC0 synthetic dataset in tests/ocr_cases/ through MinerU 4.5.3
locally (CPU ONNX for `flash`, `basic_auto`, `basic_ocr`) or against an optional
OpenAI-compatible VLM server (`--vlm-server-url`) for `standard` / `advanced`.

Uses a temporary read-only-linked MINERU_HOME and temp output directory so neither
the source --mineru-home nor the repository working tree is polluted with caches,
ZIP archives, or large binary WEBP crops.

Usage:
    # Local CPU ONNX baseline (flash, basic_auto, basic_ocr)
    <mineru_venv>/bin/python scripts/eval_ocr.py \
        --mineru-home /path/to/mineru_home \
        --save-golden

    # Apple Silicon / remote VLM comparison (standard, advanced)
    <mineru_venv>/bin/python scripts/eval_ocr.py \
        --mineru-home /path/to/mineru_home \
        --modes flash,basic_auto,basic_ocr,standard,advanced \
        --vlm-server-url http://127.0.0.1:18080/v1 \
        --vlm-model MinerU2.5-Pro-2605-1.2B \
        --output-json tests/ocr_cases/results/apple_silicon_vlm.json
"""

from __future__ import annotations

import argparse
import html
import importlib.metadata as importlib_metadata
import json
import math
import os
import platform
import re
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path
from typing import Any

STAGE_RE = re.compile(
    r"MinerU stage:\s*name=([^,\s]+),\s*elapsed_s=([0-9]+(?:\.[0-9]+)?),\s*pid=(\d+)"
)
INFER_RE = re.compile(
    r"model_list infer finished,\s*file_suffix=([^,\s]+),\s*pages=(\d+),\s*cost=([0-9]+(?:\.[0-9]+)?)s,\s*speed=([0-9]+(?:\.[0-9]+)?) page/s"
)
LATEX_TOKEN_RE = re.compile(r"\\[A-Za-z]+|\\.|[A-Za-z0-9]+|[^\s]")


def is_cjk(ch: str) -> bool:
    code = ord(ch)
    return (
        0x4E00 <= code <= 0x9FFF
        or 0x3400 <= code <= 0x4DBF
        or 0x3000 <= code <= 0x303F
        or 0xFF00 <= code <= 0xFFEF
    )


def normalize_text(text: str) -> str:
    """Collapse whitespace and remove spurious spaces adjacent to CJK chars.

    Preserves letter case and CJK fullwidth punctuation so punctuation errors
    (e.g. '。' -> '.') remain visible in CER and key-term metrics.
    """
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    text = text.replace("\u2014", "-").replace("\u2013", "-").replace("\u00a0", " ")
    text = re.sub(r"\s+", " ", text).strip()
    out: list[str] = []
    n = len(text)
    for i, ch in enumerate(text):
        if ch == " " and i > 0 and i + 1 < n:
            if is_cjk(text[i - 1]) or is_cjk(text[i + 1]):
                continue
        out.append(ch)
    return "".join(out)


def levenshtein(a: list[str] | str, b: list[str] | str) -> int:
    """Exact Wagner-Fischer edit distance (space-optimized)."""
    n, m = len(a), len(b)
    if n == 0:
        return m
    if m == 0:
        return n
    if n < m:
        a, b = b, a
        n, m = m, n
    prev = list(range(m + 1))
    for i, ca in enumerate(a, 1):
        curr = [i] + [0] * m
        for j, cb in enumerate(b, 1):
            cost = 0 if ca == cb else 1
            curr[j] = min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost)
        prev = curr
    return prev[m]


def tokenize_latex(expr: str) -> list[str]:
    norm = expr.replace("\\mid", "|").replace("\\left", "").replace("\\right", "")
    norm = norm.replace("\\,", "").replace("\\;", "").replace("\\:", "").replace("\\!", "")
    return LATEX_TOKEN_RE.findall(norm)


def canonical_latex(expr: str) -> str:
    return "".join(tokenize_latex(expr))


class _TableHTMLParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.cells: list[str] = []
        self.has_tbody = False
        self._in_cell = False
        self._buf: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        if t == "tbody":
            self.has_tbody = True
        elif t in ("td", "th"):
            self._in_cell = True
            self._buf = []

    def handle_endtag(self, tag: str) -> None:
        if tag.lower() in ("td", "th") and self._in_cell:
            raw = html.unescape("".join(self._buf))
            self.cells.append(normalize_text(raw))
            self._in_cell = False
            self._buf = []

    def handle_data(self, data: str) -> None:
        if self._in_cell:
            self._buf.append(data)


def parse_table_html(markup: str) -> tuple[list[str], bool]:
    parser = _TableHTMLParser()
    parser.feed(markup)
    parser.close()
    return parser.cells, parser.has_tbody


def extract_block_text(content: Any) -> str:
    """Recursively gather plain text from MinerU middle_json block content."""
    if content is None:
        return ""
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = [extract_block_text(item) for item in content]
        return " ".join(p for p in parts if p)
    if isinstance(content, dict):
        btype = content.get("type", "")
        inner = content.get("content", "")
        if btype == "table_body" and isinstance(inner, str):
            cells, _ = parse_table_html(inner)
            return " ".join(cells)
        return extract_block_text(inner)
    return ""


def walk_blocks_for_bbox(obj: Any, violations: list[dict[str, Any]], page_idx: int) -> None:
    if isinstance(obj, dict):
        if "bbox" in obj and obj["bbox"] is not None:
            bbox = obj["bbox"]
            valid = (
                isinstance(bbox, list)
                and len(bbox) == 4
                and all(isinstance(v, (int, float)) and math.isfinite(v) for v in bbox)
            )
            if not valid:
                violations.append({"page_idx": page_idx, "index": obj.get("index"), "bbox": bbox, "reason": "malformed"})
            else:
                x0, y0, x1, y1 = [float(v) for v in bbox]
                if not (0.0 <= x0 <= 1.0 and 0.0 <= y0 <= 1.0 and 0.0 <= x1 <= 1.0 and 0.0 <= y1 <= 1.0):
                    violations.append({"page_idx": page_idx, "index": obj.get("index"), "bbox": bbox, "reason": "out_of_range"})
                elif not (x1 > x0 and y1 > y0):
                    violations.append({"page_idx": page_idx, "index": obj.get("index"), "bbox": bbox, "reason": "non_positive_area"})
        content = obj.get("content")
        if isinstance(content, list):
            for child in content:
                walk_blocks_for_bbox(child, violations, page_idx)
    elif isinstance(obj, list):
        for item in obj:
            walk_blocks_for_bbox(item, violations, page_idx)


def evaluate_prediction(
    middle_dict: dict[str, Any],
    gt: dict[str, Any],
) -> dict[str, Any]:
    pages = middle_dict.get("pages", [])
    ordered_prose: list[str] = []
    ordered_all: list[str] = []
    heading_texts: list[str] = []
    equations: list[str] = []
    equation_empty_count = 0
    table_cells: list[str] = []
    table_has_tbody_flags: list[bool] = []
    block_types: Counter[str] = Counter()
    bbox_violations: list[dict[str, Any]] = []
    top_block_count = 0
    page_indices: list[int] = []

    for page in pages:
        pidx = page.get("page_idx", -1)
        page_indices.append(pidx)
        for blk in page.get("blocks", []):
            top_block_count += 1
            btype = str(blk.get("type", "unknown"))
            block_types[btype] += 1
            walk_blocks_for_bbox(blk, bbox_violations, pidx)

            if btype in ("equation", "interline_equation", "display_equation"):
                raw_eq = blk.get("content", "")
                if isinstance(raw_eq, str) and raw_eq.strip():
                    equations.append(raw_eq.strip())
                    ordered_all.append(raw_eq.strip())
                else:
                    equation_empty_count += 1
                continue

            if btype == "table":
                content = blk.get("content", [])
                items = content if isinstance(content, list) else [content]
                for item in items:
                    if isinstance(item, dict) and item.get("type") == "table_body" and isinstance(item.get("content"), str):
                        cells, has_tbody = parse_table_html(item["content"])
                        table_cells.extend(cells)
                        table_has_tbody_flags.append(has_tbody)
                        txt = " ".join(cells)
                    else:
                        txt = extract_block_text(item)
                    if txt:
                        ordered_prose.append(txt)
                        ordered_all.append(txt)
                continue

            txt = extract_block_text(blk.get("content"))
            if txt:
                ordered_prose.append(txt)
                ordered_all.append(txt)
                if btype in ("doc_title", "paragraph_title", "title", "heading"):
                    heading_texts.append(normalize_text(txt))

    hyp_prose_norm = normalize_text(" ".join(ordered_prose))
    hyp_all_norm = normalize_text(" ".join(ordered_all))
    ref_norm = normalize_text(gt.get("expected_text", ""))

    edit_dist = levenshtein(ref_norm, hyp_prose_norm)
    cer = edit_dist / len(ref_norm) if ref_norm else (0.0 if not hyp_prose_norm else 1.0)
    text_sim = max(0.0, 1.0 - cer)

    # Key-term recall
    key_terms = gt.get("expected_key_terms", [])
    missing_terms: list[str] = []
    for term in key_terms:
        if normalize_text(term) not in hyp_all_norm:
            missing_terms.append(term)
    term_found = len(key_terms) - len(missing_terms)
    term_recall = term_found / len(key_terms) if key_terms else None

    # Heading recall (both against title blocks and anywhere in full text)
    exp_headings = gt.get("expected_headings", [])
    joined_titles = " ".join(heading_texts)
    heading_title_hits = sum(1 for h in exp_headings if normalize_text(h) in joined_titles)
    heading_text_hits = sum(1 for h in exp_headings if normalize_text(h) in hyp_all_norm)

    # Table cell F1 (multiset comparison)
    exp_table_rows = gt.get("expected_table_cells", [])
    if exp_table_rows:
        exp_cells = [normalize_text(c) for row in exp_table_rows for c in row]
        c_exp = Counter(exp_cells)
        c_hyp = Counter(table_cells)
        tp = sum((c_exp & c_hyp).values())
        prec = tp / len(table_cells) if table_cells else 0.0
        rec = tp / len(exp_cells) if exp_cells else 0.0
        f1 = (2 * prec * rec / (prec + rec)) if (prec + rec) > 0 else 0.0
        table_metrics: dict[str, Any] | None = {
            "expected_cells": len(exp_cells),
            "predicted_cells": len(table_cells),
            "matched_cells": tp,
            "precision": round(prec, 4),
            "recall": round(rec, 4),
            "f1": round(f1, 4),
            "has_tbody": table_has_tbody_flags,
        }
    else:
        table_metrics = None

    # Formula evaluation (match each GT equation to best predicted equation by token sim)
    exp_latex = gt.get("expected_latex", [])
    if exp_latex:
        used: set[int] = set()
        details: list[dict[str, Any]] = []
        exact_matches = 0
        sims: list[float] = []
        for gt_eq in exp_latex:
            gt_toks = tokenize_latex(gt_eq)
            gt_canon = "".join(gt_toks)
            best_idx = -1
            best_sim = -1.0
            best_raw = ""
            for idx, hyp_eq in enumerate(equations):
                if idx in used:
                    continue
                hyp_toks = tokenize_latex(hyp_eq)
                dist = levenshtein(gt_toks, hyp_toks)
                denom = max(len(gt_toks), len(hyp_toks), 1)
                sim = max(0.0, 1.0 - dist / denom)
                if sim > best_sim:
                    best_sim = sim
                    best_idx = idx
                    best_raw = hyp_eq
            if best_idx >= 0:
                used.add(best_idx)
                is_exact = canonical_latex(best_raw) == gt_canon
                if is_exact:
                    exact_matches += 1
                sims.append(best_sim)
                details.append({
                    "expected": gt_eq,
                    "predicted": best_raw,
                    "token_similarity": round(best_sim, 4),
                    "exact_match": is_exact,
                })
            else:
                sims.append(0.0)
                details.append({
                    "expected": gt_eq,
                    "predicted": "",
                    "token_similarity": 0.0,
                    "exact_match": False,
                })
        formula_metrics: dict[str, Any] | None = {
            "expected_count": len(exp_latex),
            "predicted_nonempty_count": len(equations),
            "predicted_empty_count": equation_empty_count,
            "exact_matches": exact_matches,
            "mean_token_similarity": round(sum(sims) / len(sims), 4),
            "items": details,
        }
    else:
        formula_metrics = None

    # Reading-order pairwise inversions
    anchors = gt.get("expected_reading_order", [])
    positions: list[tuple[int, int]] = []
    for order_idx, anchor in enumerate(anchors):
        pos = hyp_all_norm.find(normalize_text(anchor))
        if pos >= 0:
            positions.append((order_idx, pos))
    inversions = 0
    total_pairs = 0
    for i in range(len(positions)):
        for j in range(i + 1, len(positions)):
            total_pairs += 1
            if positions[i][1] > positions[j][1]:
                inversions += 1
    order_score = (1.0 - inversions / total_pairs) if total_pairs > 0 else None

    return {
        "pages_expected": gt.get("pages", 1),
        "pages_returned": len(pages),
        "page_indices": page_indices,
        "block_count": top_block_count,
        "block_types": dict(sorted(block_types.items())),
        "ref_len": len(ref_norm),
        "hyp_len": len(hyp_prose_norm),
        "edit_distance": edit_dist,
        "cer": round(cer, 4),
        "text_similarity": round(text_sim, 4),
        "key_terms": {
            "found": term_found,
            "total": len(key_terms),
            "recall": round(term_recall, 4) if term_recall is not None else None,
            "missing": missing_terms,
        },
        "headings": {
            "expected": len(exp_headings),
            "found_in_title_blocks": heading_title_hits,
            "found_in_full_text": heading_text_hits,
        },
        "table": table_metrics,
        "formula": formula_metrics,
        "reading_order": {
            "anchors_found": len(positions),
            "anchors_total": len(anchors),
            "pairs_compared": total_pairs,
            "inversions": inversions,
            "score": round(order_score, 4) if order_score is not None else None,
        },
        "bbox_violations": len(bbox_violations),
        "bbox_violation_samples": bbox_violations[:5],
        "schema": middle_dict.get("schema"),
        "schema_version": middle_dict.get("schema_version"),
        "mineru_ext": middle_dict.get("extensions", {}).get("mineru"),
    }


def read_rss_mb() -> float:
    """Return current process RSS (MiB) from /proc/self/status when on Linux."""
    try:
        for line in Path("/proc/self/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmRSS:"):
                return round(int(line.split()[1]) / 1024.0, 2)
    except OSError:
        pass
    ru = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return round((ru / 1024.0) if sys.platform == "linux" else (ru / (1024.0 * 1024.0)), 2)


def peak_rss_mb() -> float:
    ru = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return round((ru / 1024.0) if sys.platform == "linux" else (ru / (1024.0 * 1024.0)), 2)


def prepare_scratch_mineru_home(source_mineru_home: Path, scratch_root: Path) -> Path:
    """Create a writable temp MINERU_HOME with symlinks to read-only model weights."""
    dst = scratch_root / "mineru_home"
    dst_models = dst / "models"
    dst_models.mkdir(parents=True, exist_ok=True)
    src_models = source_mineru_home / "models"
    if not src_models.is_dir():
        raise FileNotFoundError(f"Expected models directory under {src_models}")
    for entry in src_models.iterdir():
        if entry.name == ".downloads" or entry.name == ".locks":
            continue
        link = dst_models / entry.name
        if not link.exists():
            os.symlink(entry.resolve(), link)
    return dst


def collect_host_metadata() -> dict[str, Any]:
    pkgs = {}
    for name in [
        "mineru", "docvortex", "onnxruntime", "pypdfium2",
        "pillow", "numpy", "reportlab", "pypdf", "loguru",
        "fastapi", "uvicorn", "pydantic",
    ]:
        try:
            pkgs[name] = importlib_metadata.version(name)
        except importlib_metadata.PackageNotFoundError:
            pkgs[name] = None

    cpu_model = platform.processor() or "unknown"
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass

    mem_gib = None
    try:
        for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("MemTotal:"):
                mem_gib = round(int(line.split()[1]) / (1024.0 * 1024.0), 2)
                break
    except OSError:
        pass

    os_pretty = f"{platform.system()} {platform.release()}"
    try:
        for line in Path("/etc/os-release").read_text(encoding="utf-8").splitlines():
            if line.startswith("PRETTY_NAME="):
                os_pretty = line.split("=", 1)[1].strip().strip('"')
                break
    except OSError:
        pass

    return {
        "os": os_pretty,
        "kernel": platform.release(),
        "arch": platform.machine(),
        "cpu_model": cpu_model,
        "cpu_count": os.cpu_count(),
        "memory_gib": mem_gib,
        "python": platform.python_version(),
        "packages": pkgs,
    }


@dataclass(frozen=True)
class ModeSpec:
    mode_id: str
    tier: str
    parse_mode: str


MODE_SPECS: dict[str, ModeSpec] = {
    "flash": ModeSpec("flash", "flash", "auto"),
    "basic_auto": ModeSpec("basic_auto", "basic", "auto"),
    "basic_ocr": ModeSpec("basic_ocr", "basic", "ocr"),
    "standard": ModeSpec("standard", "standard", "auto"),
    "advanced": ModeSpec("advanced", "advanced", "auto"),
}


def run_benchmark(args: argparse.Namespace) -> int:
    repo_root = args.repo_root.resolve()
    cases_dir = args.cases_dir.resolve()
    manifest_path = cases_dir / "manifest.json"
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Missing {manifest_path}. Run scripts/generate_ocr_cases.py first.")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    case_ids = [c["case_id"] for c in manifest["cases"]]
    if args.cases:
        selected = {c.strip() for c in args.cases.split(",") if c.strip()}
        case_ids = [cid for cid in case_ids if cid in selected]

    requested_modes = [m.strip() for m in args.modes.split(",") if m.strip()]
    for m in requested_modes:
        if m not in MODE_SPECS:
            raise ValueError(f"Unknown mode '{m}'. Supported: {', '.join(MODE_SPECS)}")
        if m in ("standard", "advanced") and not args.vlm_server_url:
            raise ValueError(f"Mode '{m}' requires --vlm-server-url (no local VLM on CPU-only ONNX).")

    scratch_ctx = tempfile.TemporaryDirectory(prefix="folio_ocr_eval_")
    scratch_root = Path(scratch_ctx.name)
    try:
        # Isolate MINERU_HOME before importing mineru so source models dir stays untouched.
        scratch_home = prepare_scratch_mineru_home(args.mineru_home.resolve(), scratch_root)
        os.environ["MINERU_HOME"] = str(scratch_home)
        os.environ["MINERU_MODEL_SOURCE"] = "local"
        os.environ["MINERU_TELEMETRY_DISABLED"] = "1"
        os.environ["MINERU_PROFILE_STAGES"] = "1"
        os.environ["HF_HUB_OFFLINE"] = "1"

        from docvortex.export import materialize_middle
        from loguru import logger
        from mineru.config import VlmConfig, get_config
        from mineru.parser.mineru_parser import MinerUParser

        vlm_cfg: VlmConfig | None = None
        if args.vlm_server_url:
            base_vlm = get_config().model.vlm.model_copy(deep=True)
            vlm_cfg = base_vlm.model_copy(
                update={
                    "server_url": args.vlm_server_url,
                    "api_key": args.vlm_api_key or os.environ.get("FOLIO_VLM_API_KEY", ""),
                    "model_name": args.vlm_model or base_vlm.model_name,
                }
            )

        captured_lines: list[str] = []
        sink_id = logger.add(lambda msg: captured_lines.append(str(msg).rstrip("\n")), level="INFO", format="{time:YYYY-MM-DD HH:mm:ss.SSS} | {level:<8} | {name}:{function}:{line} - {message}")

        host_meta = collect_host_metadata()
        golden_root = cases_dir / "golden"
        sample_profile_log: list[str] = []
        runs: list[dict[str, Any]] = []
        seen_warm_keys: set[str] = set()

        print(f"Running MinerU {host_meta['packages']['mineru']} OCR benchmark ({len(case_ids)} cases x {len(requested_modes)} modes)...")

        for mode_id in requested_modes:
            spec = MODE_SPECS[mode_id]
            parser = MinerUParser(
                tier=spec.tier,  # type: ignore[arg-type]
                parse_mode=spec.parse_mode,  # type: ignore[arg-type]
                vlm_config=vlm_cfg,
            )
            mode_golden_dir = golden_root / f"mineru_4_5_3_{mode_id}"
            if args.save_golden:
                mode_golden_dir.mkdir(parents=True, exist_ok=True)

            for cid in case_ids:
                gt = json.loads((cases_dir / "gt" / f"{cid}.json").read_text(encoding="utf-8"))
                input_path = cases_dir / gt["input"]
                captured_lines.clear()
                rss_before = read_rss_mb()
                t0 = time.perf_counter()
                parse_error: str | None = None
                middle_dict: dict[str, Any] = {}
                asset_count = 0
                asset_bytes = 0
                try:
                    result = parser.parse(input_path)
                    middle_mat, assets = materialize_middle(result.middle_json)
                    middle_dict = middle_mat.model_dump(mode="json", exclude_none=True)
                    asset_count = len(assets)
                    asset_bytes = sum(len(v) for v in assets.values())
                except Exception as exc:
                    parse_error = f"{type(exc).__name__}: {exc}"
                wall_ms = (time.perf_counter() - t0) * 1000.0
                rss_after = read_rss_mb()
                rss_peak = peak_rss_mb()

                stages: list[dict[str, Any]] = []
                infer_summary: dict[str, Any] | None = None
                profile_lines: list[str] = []
                for line in captured_lines:
                    sm = STAGE_RE.search(line)
                    if sm:
                        stages.append({
                            "stage": sm.group(1),
                            "elapsed_s": float(sm.group(2)),
                            "duration_ms": round(float(sm.group(2)) * 1000.0, 3),
                            "pid": int(sm.group(3)),
                        })
                        profile_lines.append(line)
                    im = INFER_RE.search(line)
                    if im:
                        infer_summary = {
                            "file_suffix": im.group(1),
                            "pages": int(im.group(2)),
                            "cost_s": float(im.group(3)),
                            "speed_pages_per_s": float(im.group(4)),
                        }
                        profile_lines.append(line)

                if (
                    args.save_golden
                    and not sample_profile_log
                    and cid == args.profile_stages_sample_case
                    and mode_id == args.profile_stages_sample_mode
                    and profile_lines
                ):
                    sample_profile_log = list(profile_lines)

                warm_key = spec.tier
                is_cold = warm_key not in seen_warm_keys
                seen_warm_keys.add(warm_key)

                pages_n = max(1, int(gt.get("pages", 1)))
                metrics = evaluate_prediction(middle_dict, gt) if not parse_error else None

                if args.save_golden and not parse_error:
                    (mode_golden_dir / f"{cid}.json").write_text(
                        json.dumps(middle_dict, ensure_ascii=False, indent=2) + "\n",
                        encoding="utf-8",
                    )

                rec: dict[str, Any] = {
                    "case_id": cid,
                    "mode": mode_id,
                    "tier": spec.tier,
                    "parse_mode_requested": spec.parse_mode,
                    "input": gt["input"],
                    "input_bytes": input_path.stat().st_size,
                    "category": gt.get("category"),
                    "is_cold_tier_call": is_cold,
                    "error": parse_error,
                    "wall_ms": round(wall_ms, 2),
                    "ms_per_page": round(wall_ms / pages_n, 2),
                    "pages_per_minute": round((pages_n / (wall_ms / 60000.0)), 2) if wall_ms > 0 else 0.0,
                    "rss_before_mb": rss_before,
                    "rss_after_mb": rss_after,
                    "peak_rss_mb": rss_peak,
                    "image_asset_count": asset_count,
                    "image_asset_bytes": asset_bytes,
                    "stages": stages,
                    "infer_summary": infer_summary,
                    "metrics": metrics,
                }
                runs.append(rec)

                if parse_error:
                    print(f"  [{mode_id:<10}] {cid:<28} ERROR: {parse_error}")
                else:
                    assert metrics is not None
                    kr = metrics["key_terms"]
                    kt_str = f"{kr['found']}/{kr['total']}"
                    tbl = metrics["table"]
                    tbl_str = f"tblF1={tbl['f1']:.2f}" if tbl else "-"
                    fml = metrics["formula"]
                    fml_str = f"eqSim={fml['mean_token_similarity']:.2f}" if fml else "-"
                    print(
                        f"  [{mode_id:<10}] {cid:<28} {wall_ms:>7.1f}ms "
                        f"sim={metrics['text_similarity']:.3f} cer={metrics['cer']:.3f} "
                        f"terms={kt_str:<5} inv={metrics['reading_order']['inversions']} "
                        f"bboxErr={metrics['bbox_violations']} {tbl_str} {fml_str}"
                        f"{' (cold)' if is_cold else ''}"
                    )

        # Page-range check on 04_multipage_reading_order.pdf (--pages 2)
        page_range_check: dict[str, Any] | None = None
        if not args.skip_page_range_check and "04_multipage_reading_order" in case_ids:
            pr_mode = "basic_auto" if "basic_auto" in requested_modes else requested_modes[0]
            pr_spec = MODE_SPECS[pr_mode]
            pr_parser = MinerUParser(tier=pr_spec.tier, parse_mode=pr_spec.parse_mode, vlm_config=vlm_cfg)  # type: ignore[arg-type]
            pr_path = cases_dir / "inputs" / "04_multipage_reading_order.pdf"
            t0 = time.perf_counter()
            pr_res = pr_parser.parse(pr_path, page_range="2")
            pr_wall_ms = (time.perf_counter() - t0) * 1000.0
            pr_mat, _ = materialize_middle(pr_res.middle_json)
            pr_dict = pr_mat.model_dump(mode="json", exclude_none=True)
            pr_pages = pr_dict.get("pages", [])
            pr_text = normalize_text(
                " ".join(
                    extract_block_text(blk.get("content"))
                    for p in pr_pages
                    for blk in p.get("blocks", [])
                )
            )
            pr_viol: list[dict[str, Any]] = []
            for p in pr_pages:
                for blk in p.get("blocks", []):
                    walk_blocks_for_bbox(blk, pr_viol, p.get("page_idx", -1))
            page_range_check = {
                "case_id": "04_multipage_reading_order",
                "mode": pr_mode,
                "page_range": "2",
                "wall_ms": round(pr_wall_ms, 2),
                "pages_returned": len(pr_pages),
                "page_indices": [p.get("page_idx") for p in pr_pages],
                "has_p2_marker": "MULTIPAGE-MARKER-P2" in pr_text,
                "has_p3_marker": "MULTIPAGE-MARKER-P3" in pr_text,
                "bbox_violations": len(pr_viol),
            }
            print(f"  [page-range] 04_multipage page='2' ({pr_mode}): pages={page_range_check['pages_returned']} indices={page_range_check['page_indices']} p2={page_range_check['has_p2_marker']} p3={page_range_check['has_p3_marker']} {pr_wall_ms:.1f}ms")

        logger.remove(sink_id)

        if args.save_golden and sample_profile_log:
            golden_root.mkdir(parents=True, exist_ok=True)
            (golden_root / "sample_profile_stages.log").write_text("\n".join(sample_profile_log) + "\n", encoding="utf-8")

        # Mode aggregates
        aggregates: dict[str, dict[str, Any]] = {}
        for mode_id in requested_modes:
            mr = [r for r in runs if r["mode"] == mode_id and r["error"] is None and r["metrics"] is not None]
            warm_mr = [r for r in mr if not r["is_cold_tier_call"]]
            total_pages = sum(r["metrics"]["pages_expected"] for r in mr)
            total_wall_ms = sum(r["wall_ms"] for r in mr)
            warm_pages = sum(r["metrics"]["pages_expected"] for r in warm_mr)
            warm_wall_ms = sum(r["wall_ms"] for r in warm_mr)
            stage_totals: dict[str, float] = {}
            for r in mr:
                for st in r["stages"]:
                    stage_totals[st["stage"]] = round(stage_totals.get(st["stage"], 0.0) + st["duration_ms"], 2)
            terms_found = sum(r["metrics"]["key_terms"]["found"] for r in mr)
            terms_total = sum(r["metrics"]["key_terms"]["total"] for r in mr)
            tbl_scores = [r["metrics"]["table"]["f1"] for r in mr if r["metrics"]["table"] is not None]
            fml_scores = [r["metrics"]["formula"]["mean_token_similarity"] for r in mr if r["metrics"]["formula"] is not None]
            aggregates[mode_id] = {
                "cases_ok": len(mr),
                "cases_error": len([r for r in runs if r["mode"] == mode_id and r["error"] is not None]),
                "total_pages": total_pages,
                "total_wall_ms": round(total_wall_ms, 2),
                "avg_ms_per_page_all": round(total_wall_ms / total_pages, 2) if total_pages else 0.0,
                "avg_ms_per_page_warm": round(warm_wall_ms / warm_pages, 2) if warm_pages else 0.0,
                "pages_per_minute_warm": round(warm_pages / (warm_wall_ms / 60000.0), 2) if warm_wall_ms > 0 else 0.0,
                "mean_text_similarity": round(sum(r["metrics"]["text_similarity"] for r in mr) / len(mr), 4) if mr else 0.0,
                "mean_cer": round(sum(r["metrics"]["cer"] for r in mr) / len(mr), 4) if mr else 0.0,
                "key_term_recall": f"{terms_found}/{terms_total}",
                "key_term_recall_ratio": round(terms_found / terms_total, 4) if terms_total else 0.0,
                "mean_table_f1": round(sum(tbl_scores) / len(tbl_scores), 4) if tbl_scores else None,
                "mean_formula_token_sim": round(sum(fml_scores) / len(fml_scores), 4) if fml_scores else None,
                "total_order_inversions": sum(r["metrics"]["reading_order"]["inversions"] for r in mr),
                "total_bbox_violations": sum(r["metrics"]["bbox_violations"] for r in mr),
                "stage_totals_ms": dict(sorted(stage_totals.items(), key=lambda kv: -kv[1])),
                "max_peak_rss_mb": max((r["peak_rss_mb"] for r in mr), default=0.0),
            }

        payload = {
            "benchmark": "folio-mac OCR evaluation",
            "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "execution_mode": "vlm_server" if args.vlm_server_url else "cpu_onnx_only_in_process",
            "vlm_server_url": args.vlm_server_url or None,
            "vlm_model": args.vlm_model or None,
            "host": host_meta,
            "dataset_total_input_bytes": manifest["total_input_bytes"],
            "modes": requested_modes,
            "aggregates": aggregates,
            "page_range_check": page_range_check,
            "runs": runs,
        }

        out_json = args.output_json.resolve()
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

        print("\n=== Mode Aggregates ===")
        print("| Mode | Cases | Mean Sim | Mean CER | Key Terms | Table F1 | Formula Sim | Inversions | BBox Err | Warm ms/p | Warm p/min | Peak RSS |")
        print("| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |")
        for m in requested_modes:
            a = aggregates[m]
            tf1 = f"{a['mean_table_f1']:.3f}" if a["mean_table_f1"] is not None else "-"
            fs = f"{a['mean_formula_token_sim']:.3f}" if a["mean_formula_token_sim"] is not None else "-"
            print(
                f"| `{m}` | {a['cases_ok']}/{a['cases_ok']+a['cases_error']} | "
                f"{a['mean_text_similarity']:.3f} | {a['mean_cer']:.3f} | {a['key_term_recall']} | "
                f"{tf1} | {fs} | {a['total_order_inversions']} | {a['total_bbox_violations']} | "
                f"{a['avg_ms_per_page_warm']:.1f} | {a['pages_per_minute_warm']:.1f} | {a['max_peak_rss_mb']:.1f} MB |"
            )
        print(f"\nSaved results to {out_json}")
        return 0
    finally:
        scratch_ctx.cleanup()


def main() -> int:
    parser = argparse.ArgumentParser(description="Evaluate MinerU 4.5.3 OCR accuracy and latency on folio-mac test cases.")
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--cases-dir", type=Path, default=Path(__file__).resolve().parent.parent / "tests" / "ocr_cases")
    parser.add_argument("--mineru-home", type=Path, required=True, help="Directory containing models/MinerU-4.5_models_onnx (never modified).")
    parser.add_argument("--modes", type=str, default="flash,basic_auto,basic_ocr")
    parser.add_argument("--cases", type=str, default=None, help="Optional comma-separated subset of case IDs.")
    parser.add_argument("--vlm-server-url", type=str, default=None, help="Optional OpenAI-compatible VLM endpoint for standard/advanced.")
    parser.add_argument("--vlm-api-key", type=str, default=None)
    parser.add_argument("--vlm-model", type=str, default=None)
    parser.add_argument("--output-json", type=Path, default=Path(__file__).resolve().parent.parent / "tests" / "ocr_cases" / "results" / "mineru_4_5_3_cpu_onnx.json")
    parser.add_argument("--save-golden", action="store_true", help="Write compact golden middle_json.json files and sample_profile_stages.log.")
    parser.add_argument("--profile-stages-sample-case", type=str, default="01_en_two_col_academic")
    parser.add_argument("--profile-stages-sample-mode", type=str, default="basic_auto")
    parser.add_argument("--skip-page-range-check", action="store_true")
    args = parser.parse_args()
    return run_benchmark(args)


if __name__ == "__main__":
    sys.exit(main())
