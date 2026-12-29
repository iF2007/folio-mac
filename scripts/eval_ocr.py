#!/usr/bin/env python3
"""Reproducible OCR accuracy & performance benchmark harness for MinerU 4.5.x and OvisOCR 3.0.

Runs the 10-case CC0 synthetic dataset in tests/ocr_cases/ through either:
  - `--engine mineru` (default): MinerU 4.5.x locally (ONNX for `flash`,
    `basic_auto`, `basic_ocr`; local `llama-cpp` Metal VLM via `--local-vlm`
    or an OpenAI-compatible VLM server via `--vlm-server-url` for `standard`
    / `advanced`).
  - `--engine ovis_ocr3`: OvisOCR 3.0 (`OvisOCR3-GGUF`) via bundled
    `llama-server` Metal (`structured` / `markdown` modes, `--parallel 2`,
    `--dpi 120`, `--image-max-tokens 1024`).

Uses a temporary read-only-linked MINERU_HOME and temp output directory so
neither the source --model-dir / --mineru-home nor the repository working tree
is polluted with caches, ZIP archives, or large binary WEBP crops.

Usage:
    # Local ONNX (flash, basic_auto, basic_ocr) using Folio's default model directory
    ~/mineru-venv/bin/python scripts/eval_ocr.py \
        --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
        --modes flash,basic_auto,basic_ocr \
        --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json

    # Local OvisOCR 3.0 (Metal llama-server, Q4_K_M + mmproj-bf16)
    ~/mineru-venv/bin/python scripts/eval_ocr.py \
        --engine ovis_ocr3 \
        --modes structured,markdown \
        --parallel 2 \
        --output-json tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json

    # Local llama-cpp Metal VLM (standard, simple single-page cases only on 16 GB)
    ~/mineru-venv/bin/python scripts/eval_ocr.py \
        --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
        --modes standard \
        --cases 05_img_clean_printed,08_img_bilingual_para \
        --local-vlm \
        --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json

    # External OpenAI-compatible VLM server
    ~/mineru-venv/bin/python scripts/eval_ocr.py \
        --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
        --modes flash,basic_auto,basic_ocr,standard \
        --vlm-server-url http://127.0.0.1:18080/v1 \
        --vlm-model MinerU2.5-Pro-2605-1.2B \
        --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_vlm.json
"""

from __future__ import annotations

import argparse
import base64
import concurrent.futures
import html
import importlib.metadata as importlib_metadata
import io
import json
import math
import os
import platform
import re
import resource
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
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


def _snapshot_process_table() -> list[tuple[int, int, int]]:
    """Return list of (pid, ppid, rss_kib) across the host via `ps`."""
    try:
        out = subprocess.check_output(
            ["ps", "-eo", "pid=,ppid=,rss="],
            text=True,
            stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.SubprocessError):
        return []
    rows: list[tuple[int, int, int]] = []
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 3:
            continue
        try:
            rows.append((int(parts[0]), int(parts[1]), int(parts[2])))
        except ValueError:
            continue
    return rows


def collect_descendant_pids(root_pid: int) -> list[int]:
    """Return all descendant PIDs (excluding root_pid) using `ps`."""
    rows = _snapshot_process_table()
    children: dict[int, list[int]] = {}
    for pid, ppid, _ in rows:
        children.setdefault(ppid, []).append(pid)
    descendants: list[int] = []
    stack = list(children.get(root_pid, []))
    seen: set[int] = {root_pid}
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        descendants.append(pid)
        stack.extend(children.get(pid, []))
    return descendants


def read_process_tree_rss_mb(root_pid: int | None = None) -> tuple[float, float]:
    """Return (self_rss_mb, process_tree_rss_mb) including all child/descendant processes."""
    pid_target = root_pid if root_pid is not None else os.getpid()
    rows = _snapshot_process_table()
    if rows:
        rss_by_pid: dict[int, int] = {}
        children: dict[int, list[int]] = {}
        for pid, ppid, rss_kib in rows:
            rss_by_pid[pid] = rss_kib
            children.setdefault(ppid, []).append(pid)
        tree_pids: set[int] = set()
        stack = [pid_target]
        while stack:
            cur = stack.pop()
            if cur in tree_pids:
                continue
            tree_pids.add(cur)
            stack.extend(children.get(cur, []))
        self_mb = round(rss_by_pid.get(pid_target, 0) / 1024.0, 2)
        tree_mb = round(sum(rss_by_pid.get(p, 0) for p in tree_pids) / 1024.0, 2)
        if self_mb > 0.0 or tree_mb > 0.0:
            return self_mb, tree_mb

    self_rss = read_rss_mb()
    return self_rss, self_rss


def read_rss_mb() -> float:
    """Return current process RSS (MiB) on macOS."""
    try:
        out = subprocess.check_output(
            ["ps", "-o", "rss=", "-p", str(os.getpid())],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        if out:
            return round(int(out) / 1024.0, 2)
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    ru = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return round(ru / (1024.0 * 1024.0), 2)


def peak_rss_mb() -> float:
    ru = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return round(ru / (1024.0 * 1024.0), 2)


class _TreeRssSampler:
    """Background sampler capturing peak process-tree RSS during a parse call."""

    def __init__(self, root_pid: int, interval_s: float = 0.08) -> None:
        self._root_pid = root_pid
        self._interval_s = interval_s
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.peak_tree_rss_mb = 0.0
        self.peak_self_rss_mb = 0.0

    def sample_once(self) -> tuple[float, float]:
        self_mb, tree_mb = read_process_tree_rss_mb(self._root_pid)
        if self_mb > self.peak_self_rss_mb:
            self.peak_self_rss_mb = self_mb
        if tree_mb > self.peak_tree_rss_mb:
            self.peak_tree_rss_mb = tree_mb
        return self_mb, tree_mb

    def _run(self) -> None:
        while not self._stop.wait(self._interval_s):
            self.sample_once()

    def __enter__(self) -> "_TreeRssSampler":
        self.sample_once()
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=1.0)
        self.sample_once()


def _pid_command_line(pid: int) -> str:
    try:
        return subprocess.check_output(
            ["ps", "-p", str(pid), "-o", "command="],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def terminate_descendant_processes(root_pid: int | None = None, timeout_s: float = 3.0) -> None:
    """Cleanly terminate any child/descendant processes (e.g. llama-server / mineru-llama-cpp)."""
    pid_target = root_pid if root_pid is not None else os.getpid()

    def _killable_descendants() -> list[int]:
        return [
            pid
            for pid in collect_descendant_pids(pid_target)
            if "multiprocessing.resource_tracker" not in _pid_command_line(pid)
        ]

    pids = _killable_descendants()
    if not pids:
        return
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        remaining = _killable_descendants()
        if not remaining:
            return
        time.sleep(0.1)
    for pid in _killable_descendants():
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass


def _resolve_source_models_dir(model_dir: Path | None, mineru_home: Path | None) -> Path:
    """Resolve the read-only source directory containing model pack folders."""
    if model_dir is not None:
        resolved = model_dir.expanduser().resolve()
        if not resolved.is_dir():
            raise FileNotFoundError(f"Expected --model-dir directory at {resolved}")
        nested = resolved / "models"
        if nested.is_dir() and not (resolved / "MinerU-4.5_models_onnx").is_dir():
            return nested
        return resolved
    if mineru_home is not None:
        resolved = mineru_home.expanduser().resolve()
        src_models = resolved / "models"
        if src_models.is_dir():
            return src_models
        if (resolved / "MinerU-4.5_models_onnx").is_dir():
            return resolved
        raise FileNotFoundError(f"Expected models directory under {src_models}")
    raise ValueError("Provide either --model-dir or --mineru-home.")


def _link_pack_with_manifest(src_pack: Path, dst_pack: Path) -> None:
    """Link a model pack into scratch MINERU_HOME/models.

    - Packs with built-in release manifests (`MinerU-4.5_models_onnx`, `MinerU-4.5_models_torch`)
      or an existing `.mineru_complete` are symlinked at the directory level so ONNXRuntime's
      external-data realpath check (`weights.data` alongside `.onnx`) stays within one directory.
    - Other packs missing `.mineru_complete` (e.g. `MinerU2.5-Pro-2605-1.2B-GGUF` downloaded
      without MinerU's own CLI) get file-level symlinks plus a synthesized v1 `.mineru_complete`
      in the scratch directory without mutating `--model-dir`.
    """
    if (
        src_pack.name in ("MinerU-4.5_models_onnx", "MinerU-4.5_models_torch")
        or (src_pack / ".mineru_complete").is_file()
    ):
        if not dst_pack.exists():
            os.symlink(src_pack, dst_pack)
        return

    dst_pack.mkdir(parents=True, exist_ok=True)
    files_manifest: dict[str, int] = {}
    for root, dirs, files in os.walk(src_pack):
        dirs[:] = sorted(d for d in dirs if d not in (".cache", "._____temp", ".downloads", ".locks"))
        root_path = Path(root)
        for name in sorted(files):
            src_file = root_path / name
            rel = src_file.relative_to(src_pack).as_posix()
            dst_file = dst_pack / rel
            dst_file.parent.mkdir(parents=True, exist_ok=True)
            if not dst_file.exists():
                os.symlink(src_file.resolve(), dst_file)
            if name not in (".mineru_files.json", ".msc", ".mdl", ".mv") and not name.startswith(".mineru_complete."):
                try:
                    files_manifest[rel] = src_file.stat().st_size
                except OSError:
                    pass
    if files_manifest:
        marker_path = dst_pack / ".mineru_complete"
        marker_path.write_text(
            json.dumps({"version": 1, "files": files_manifest}, ensure_ascii=False, sort_keys=True) + "\n",
            encoding="utf-8",
        )


def prepare_scratch_mineru_home(
    source_models_dir: Path,
    scratch_root: Path,
    small_backend: str = "onnx",
    vlm_engine: str = "llama-cpp",
) -> Path:
    """Create a writable temp MINERU_HOME with read-only symlinks and MinerU 4.5.6 config.yaml."""
    dst = scratch_root / "mineru_home"
    dst_models = dst / "models"
    dst_models.mkdir(parents=True, exist_ok=True)
    for entry in source_models_dir.iterdir():
        if entry.name in (".downloads", ".locks") or entry.name.startswith("."):
            continue
        dst_entry = dst_models / entry.name
        if entry.is_dir():
            _link_pack_with_manifest(entry.resolve(), dst_entry)
        elif not dst_entry.exists():
            os.symlink(entry.resolve(), dst_entry)

    base_dir_escaped = str(dst_models).replace("\\", "\\\\").replace('"', '\\"')
    config_yaml = (
        "model:\n"
        f'  base_dir: "{base_dir_escaped}"\n'
        "  source: local\n"
        f"  small_backend: {small_backend}\n"
        "  vlm:\n"
        f"    engine: {vlm_engine}\n"
    )
    (dst / "config.yaml").write_text(config_yaml, encoding="utf-8")
    return dst


def _run_cmd_line(cmd: list[str]) -> str | None:
    try:
        out = subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL).strip()
        return out or None
    except (OSError, subprocess.SubprocessError):
        return None


def collect_host_metadata() -> dict[str, Any]:
    pkgs = {}
    for name in [
        "mineru", "docvortex", "mineru-vl-utils", "mineru-llama-cpp",
        "onnxruntime", "pypdfium2", "pillow", "numpy", "reportlab",
        "pypdf", "loguru", "fastapi", "uvicorn", "pydantic",
    ]:
        try:
            pkgs[name] = importlib_metadata.version(name)
        except importlib_metadata.PackageNotFoundError:
            pkgs[name] = None

    cpu_model = platform.processor() or "unknown"
    mem_gib: float | None = None
    os_pretty = f"{platform.system()} {platform.release()}"

    brand = _run_cmd_line(["sysctl", "-n", "machdep.cpu.brand_string"])
    if brand:
        cpu_model = brand
    mem_raw = _run_cmd_line(["sysctl", "-n", "hw.memsize"])
    if mem_raw and mem_raw.isdigit():
        mem_gib = round(int(mem_raw) / (1024.0 ** 3), 2)
    prod_name = _run_cmd_line(["sw_vers", "-productName"]) or "macOS"
    prod_ver = _run_cmd_line(["sw_vers", "-productVersion"])
    build_ver = _run_cmd_line(["sw_vers", "-buildVersion"])
    if prod_ver:
        os_pretty = f"{prod_name} {prod_ver}" + (f" ({build_ver})" if build_ver else "")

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


def build_vlm_config(
    base_vlm: Any,
    server_url: str | None,
    api_key: str | None,
    vlm_model: str | None,
) -> Any:
    """Build a MinerU VlmConfig supporting `model` and legacy `model_name` fields across 4.5.x."""
    model_fields = getattr(type(base_vlm), "model_fields", {})
    if "model" in model_fields or hasattr(base_vlm, "model"):
        model_field = "model"
    elif "model_name" in model_fields or hasattr(base_vlm, "model_name"):
        model_field = "model_name"
    else:
        model_field = "model"

    updates: dict[str, Any] = {}
    if server_url:
        updates["server_url"] = server_url
    if api_key is not None:
        updates["api_key"] = api_key
    existing_model = getattr(base_vlm, model_field, None)
    if vlm_model:
        updates[model_field] = vlm_model
    elif existing_model is not None:
        updates[model_field] = existing_model

    model_cls = type(base_vlm)
    model_validate = getattr(model_cls, "model_validate", None)
    model_dump = getattr(base_vlm, "model_dump", None)
    if callable(model_validate) and callable(model_dump):
        try:
            data = model_dump()
            if isinstance(data, dict):
                return model_validate({**data, **updates})
        except (AttributeError, TypeError, NotImplementedError):
            pass

    return base_vlm.model_copy(update=updates)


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

OVIS_OCR3_MODES: tuple[str, ...] = ("structured", "markdown")

OVIS_OCR3_STRUCTURED_PROMPT = """Analyze the document structure and extract text content. Return a single JSON array in natural reading order.

Each element follows this schema:
`{"bbox": [x_min, y_min, x_max, y_max], "category": "string", "content": "string"}`

Rules:
1. The bbox coordinates are integers scaled to [0, 1000).
2. The category is exactly one of:
["abstract", "algorithm", "aside_text", "chart", "content", "display_formula", "doc_title", "figure_title", "footer", "footer_image", "footnote", "formula_number", "header", "header_image", "image", "inline_formula", "number", "paragraph_title", "reference_content", "seal", "table", "text", "vertical_text", "vision_footnote"].
3. The content formatting depends on category:
- For "footer_image", "header_image", "image", or "chart": write as an HTML image tag <img src="images/bbox_{x_min}_{y_min}_{x_max}_{y_max}.jpg" />.
- For "display_formula" or "inline_formula": write in LaTeX.
- For "table": write as a standard HTML `<table>...</table>`.
- Otherwise: write in Markdown.
4. Output must be strictly valid JSON. Properly escape quotes and special characters inside content."""

OVIS_OCR3_MARKDOWN_PROMPT = (
    "Extract all readable content from the image in natural human reading order and "
    "output the result as a single Markdown document. For charts or images, represent "
    'them using an HTML image tag: <img src="images/bbox_{left}_{top}_{right}_{bottom}.jpg" />, '
    "where left, top, right, bottom are bounding box coordinates scaled to [0, 1000). "
    "Format formulas as LaTeX. Format tables as HTML: <table>...</table>. Transcribe all "
    "other text as standard Markdown. Preserve the original text without translation or paraphrasing."
)


def _sanitize_display_path(path: Path) -> str:
    home = str(Path.home())
    raw = str(path)
    if raw == home:
        return "~"
    if raw.startswith(home + os.sep):
        return "~" + raw[len(home) :]
    return raw


def _resolve_llama_server_bin(explicit: str | None = None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit).expanduser())
    env_bin = os.environ.get("FOLIO_LLAMA_SERVER_BIN", "").strip()
    if env_bin:
        candidates.append(Path(env_bin).expanduser())
    venv_roots: list[Path] = []
    for root in (
        Path(sys.executable).parent.parent,
        Path.home() / "mineru-venv",
        Path(sys.executable).resolve().parent.parent,
    ):
        if root not in venv_roots:
            venv_roots.append(root)
    for venv_root in venv_roots:
        lib_dir = venv_root / "lib"
        if lib_dir.is_dir():
            for py_dir in sorted(lib_dir.glob("python3.*")):
                candidates.append(py_dir / "site-packages" / "mineru_llama_cpp" / "bin" / "llama-server")
    for fixed in ("/opt/homebrew/bin/llama-server", "/usr/local/bin/llama-server", str(Path.home() / ".local/bin/llama-server")):
        candidates.append(Path(fixed))
    which_bin = shutil.which("llama-server")
    if which_bin:
        candidates.append(Path(which_bin))
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    raise FileNotFoundError(
        "Unable to locate executable llama-server (checked FOLIO_LLAMA_SERVER_BIN, ~/mineru-venv, Homebrew, PATH)."
    )


def _resolve_ovis_weights(model_dir: Path, requested_quant: str = "Q4_K_M") -> tuple[Path, Path]:
    roots = [
        model_dir / "OvisOCR3-GGUF",
        model_dir / "prithivMLmods--ATH-MaaS-OvisOCR3-GGUF",
        model_dir,
    ]
    models: list[Path] = []
    mmprojs: list[Path] = []
    for root in roots:
        if not root.is_dir():
            continue
        for entry in sorted(root.iterdir()):
            if not entry.is_file() or not entry.name.lower().endswith(".gguf"):
                continue
            if "mmproj" in entry.name.lower():
                mmprojs.append(entry)
            else:
                models.append(entry)
    if not models or not mmprojs:
        raise FileNotFoundError(
            f"Missing OvisOCR3 GGUF or mmproj weights under {model_dir / 'OvisOCR3-GGUF'}"
        )
    quant_low = requested_quant.lower()
    model_path = next((p for p in models if quant_low in p.name.lower()), None) or next(
        (p for p in models if "q4_k_m" in p.name.lower()), models[0]
    )
    mmproj_path = next((p for p in mmprojs if "bf16" in p.name.lower()), mmprojs[0])
    return model_path, mmproj_path


def _probe_llama_optional_flags(llama_bin: Path) -> set[str]:
    try:
        proc = subprocess.run(
            [str(llama_bin), "--help"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        help_text = f"{proc.stdout}\n{proc.stderr}"
    except (OSError, subprocess.SubprocessError):
        return set()
    return {
        flag
        for flag in (
            "--kv-unified",
            "--reasoning-budget",
            "--image-min-tokens",
            "--image-max-tokens",
            "--cache-type-k",
            "--cache-type-v",
            "--batch-size",
            "--ubatch-size",
            "--cache-reuse",
        )
        if flag in help_text
    }


def _pick_free_loopback_port(preferred: int = 18940) -> int:
    for port in (preferred, 0):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                sock.bind(("127.0.0.1", port))
                return int(sock.getsockname()[1])
            except OSError:
                continue
    raise RuntimeError("Unable to bind an ephemeral loopback port for llama-server.")


def _crop_whitespace_margins_pil(
    pil_img: Any,
    pad_px: int = 16,
    min_save_ratio: float = 0.15,
) -> tuple[Any, tuple[float, float, float, float] | None]:
    """Trim uniform paper margins when saving >= min_save_ratio pixel area; return inverse crop box."""
    import numpy as np

    rgb = pil_img.convert("RGB")
    g = np.array(rgb.convert("L"))
    h, w = g.shape
    if w < 128 or h < 128:
        return rgb, None
    border = np.concatenate([g[0, :], g[-1, :], g[:, 0], g[:, -1]])
    bg = float(np.median(border))
    thresh = 18.0 if bg >= 230.0 else 15.0
    fg = np.abs(g.astype(np.float32) - bg) > thresh
    ys = np.where(fg.sum(axis=1) > max(2, w // 500))[0]
    xs = np.where(fg.sum(axis=0) > max(2, h // 500))[0]
    if len(ys) == 0 or len(xs) == 0:
        return rgb, None
    cy0 = max(0, int(ys[0]) - pad_px)
    cy1 = min(h, int(ys[-1]) + 1 + pad_px)
    cx0 = max(0, int(xs[0]) - pad_px)
    cx1 = min(w, int(xs[-1]) + 1 + pad_px)
    cw, ch = cx1 - cx0, cy1 - cy0
    if cw < 64 or ch < 64:
        return rgb, None
    saved = 1.0 - (cw * ch) / float(w * h)
    if saved < min_save_ratio:
        return rgb, None
    return rgb.crop((cx0, cy0, cx1, cy1)), (cx0 / float(w), cy0 / float(h), cx1 / float(w), cy1 / float(h))


def _render_ovis_case_jpegs(
    case_path: Path,
    dpi: int = 120,
    jpeg_quality: int = 85,
    max_edge_px: int = 1536,
    auto_crop: bool = False,
) -> list[tuple[bytes, str, tuple[int, int]]]:
    """Mirror Folio's render_page_for_vlm: JPEG rasterization for PDFs, optional margin auto-crop."""
    from PIL import Image

    def _encode_jpeg(pil_img: Any, q: int = jpeg_quality) -> tuple[bytes, str, tuple[int, int]]:
        img = pil_img.convert("RGB")
        if auto_crop:
            img, _ = _crop_whitespace_margins_pil(img)
        w, h = img.size
        if max(w, h) > max_edge_px:
            scale = max_edge_px / float(max(w, h))
            img = img.resize((max(1, int(round(w * scale))), max(1, int(round(h * scale)))), Image.Resampling.LANCZOS)
        buf = io.BytesIO()
        img.save(buf, format="JPEG", quality=q)
        return buf.getvalue(), "image/jpeg", img.size

    if case_path.suffix.lower() == ".pdf":
        import pypdfium2 as pdfium

        pdf = pdfium.PdfDocument(str(case_path))
        pages: list[tuple[bytes, str, tuple[int, int]]] = []
        scale = dpi / 72.0
        for idx in range(len(pdf)):
            bitmap = pdf[idx].render(scale=scale)
            pages.append(_encode_jpeg(bitmap.to_pil()))
        return pages

    ext = case_path.suffix.lower()
    mime_map = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp"}
    with Image.open(case_path) as img:
        w, h = img.size
        if not auto_crop and ext in mime_map and max(w, h) <= max_edge_px:
            return [(case_path.read_bytes(), mime_map[ext], (w, h))]
        return [_encode_jpeg(img, q=88 if auto_crop else jpeg_quality)]


def _strip_ovis_think_and_fences(raw: str) -> str:
    s = raw.strip()
    if "</think>" in s:
        s = s.split("</think>", 1)[1].strip()
    s = re.sub(r"^```(?:json|markdown|md)?\s*\n?", "", s, flags=re.I)
    s = re.sub(r"\n?```\s*$", "", s)
    return s.strip()


def _strip_ovis_md_heading(text: str) -> str:
    return re.sub(r"^#{1,6}\s+", "", text.strip())


def _clean_ovis_latex(expr: str) -> str:
    s = expr.strip()
    for open_tok, close_tok in (("$$", "$$"), ("\\[", "\\]"), ("$", "$")):
        if s.startswith(open_tok) and s.endswith(close_tok) and len(s) >= len(open_tok) + len(close_tok):
            inner = s[len(open_tok) : len(s) - len(close_tok)].strip()
            if inner or len(open_tok) > 1:
                return inner
    return s


def _clean_ovis_truncated_repeats(text: str) -> str:
    n = len(text)
    if n < 24:
        return text
    for pat in range(4, min(n // 3, 200) + 1):
        tail = text[n - pat :]
        count = 1
        start = n - pat
        while start >= pat and text[start - pat : start] == tail:
            start -= pat
            count += 1
        if count >= 3 and pat * count >= 24:
            return text[: start + pat].rstrip()
    return text


def _scale_ovis_bbox(raw_bbox: Any) -> list[float]:
    if (
        isinstance(raw_bbox, list)
        and len(raw_bbox) == 4
        and all(isinstance(v, (int, float)) and math.isfinite(v) for v in raw_bbox)
    ):
        x0 = max(0.0, min(1.0, float(raw_bbox[0]) / 1000.0))
        y0 = max(0.0, min(1.0, float(raw_bbox[1]) / 1000.0))
        x1 = max(0.0, min(1.0, float(raw_bbox[2]) / 1000.0))
        y1 = max(0.0, min(1.0, float(raw_bbox[3]) / 1000.0))
        if x1 <= x0:
            x1 = min(1.0, x0 + 0.001)
        if y1 <= y0:
            y1 = min(1.0, y0 + 0.001)
        if x1 <= x0:
            x0 = max(0.0, x1 - 0.001)
        if y1 <= y0:
            y0 = max(0.0, y1 - 0.001)
        return [round(x0, 6), round(y0, 6), round(x1, 6), round(y1, 6)]
    return [0.01, 0.01, 0.99, 0.99]


def ovis_structured_to_middle_page(raw_text: str, page_idx: int) -> tuple[dict[str, Any], bool]:
    """Adapt OvisOCR 3.0 document_structured JSON array to docvortex.middle page dict."""
    cleaned = _strip_ovis_think_and_fences(raw_text)
    parsed: Any = None
    try:
        parsed = json.loads(cleaned)
    except Exception:
        m = re.search(r"\[.*\]", cleaned, flags=re.S)
        if m:
            try:
                parsed = json.loads(m.group(0))
            except Exception:
                parsed = None
    if not isinstance(parsed, list):
        return ovis_markdown_to_middle_page(raw_text, page_idx), False

    blocks: list[dict[str, Any]] = []
    for idx, item in enumerate(parsed):
        if not isinstance(item, dict):
            continue
        cat = str(item.get("category", "text")).strip().lower()
        content = str(item.get("content", "") or "")
        bbox = _scale_ovis_bbox(item.get("bbox"))
        if cat in ("display_formula", "inline_formula"):
            blocks.append({
                "type": "equation",
                "index": idx,
                "bbox": bbox,
                "content": _clean_ovis_latex(content),
            })
        elif cat == "table":
            blocks.append({
                "type": "table",
                "index": idx,
                "bbox": bbox,
                "content": [{"type": "table_body", "content": content}],
            })
        elif cat in ("doc_title", "paragraph_title"):
            blocks.append({
                "type": cat,
                "index": idx,
                "bbox": bbox,
                "content": _strip_ovis_md_heading(content),
            })
        elif cat in ("image", "chart", "header_image", "footer_image", "seal"):
            blocks.append({
                "type": "image",
                "index": idx,
                "bbox": bbox,
                "content": "",
            })
        else:
            blocks.append({
                "type": "text",
                "index": idx,
                "bbox": bbox,
                "content": _strip_ovis_md_heading(content),
            })
    return {"page_idx": page_idx, "blocks": blocks}, True


def ovis_markdown_to_middle_page(raw_text: str, page_idx: int) -> dict[str, Any]:
    """Adapt OvisOCR 3.0 document_markdown output to docvortex.middle page dict."""
    cleaned = _clean_ovis_truncated_repeats(_strip_ovis_think_and_fences(raw_text))
    blocks: list[dict[str, Any]] = []
    # Match only real `<table ...>` / `<table>` tags (never `<tablet>`).
    pattern = re.compile(r"(<table(?=[\s>])[^>]*>.*?</table>|\$\$.*?\$\$|\\\[.*?\\\])", flags=re.S | re.I)
    img_bbox_re = re.compile(r"<img\b[^>]*bbox_(\d+)_(\d+)_(\d+)_(\d+)[^>]*>", flags=re.I)
    heading_re = re.compile(r"^(#{1,6})\s+(.+)$")

    def _push_prose_lines(buf: list[str]) -> None:
        text = "\n".join(buf).strip()
        buf.clear()
        if text:
            blocks.append({
                "type": "text",
                "index": len(blocks),
                "bbox": [0.05, 0.05, 0.95, 0.95],
                "content": text,
            })

    for part in pattern.split(cleaned):
        p = part.strip()
        if not p:
            continue
        if re.match(r"^<table(?=[\s>])", p, flags=re.I):
            blocks.append({
                "type": "table",
                "index": len(blocks),
                "bbox": [0.05, 0.05, 0.95, 0.95],
                "content": [{"type": "table_body", "content": p}],
            })
        elif (p.startswith("$$") and p.endswith("$$")) or (p.startswith("\\[") and p.endswith("\\]")):
            expr = _clean_ovis_latex(p)
            if expr:
                blocks.append({
                    "type": "equation",
                    "index": len(blocks),
                    "bbox": [0.05, 0.05, 0.95, 0.95],
                    "content": expr,
                })
        else:
            for chunk in re.split(r"\n\s*\n", p):
                prose_buf: list[str] = []
                for raw_line in chunk.splitlines():
                    line = raw_line.strip()
                    if not line:
                        _push_prose_lines(prose_buf)
                        continue
                    img_m = img_bbox_re.fullmatch(line)
                    if img_m:
                        _push_prose_lines(prose_buf)
                        blocks.append({
                            "type": "image",
                            "index": len(blocks),
                            "bbox": _scale_ovis_bbox([int(g) for g in img_m.groups()]),
                            "content": "",
                        })
                        continue
                    if img_bbox_re.search(line):
                        _push_prose_lines(prose_buf)
                        cursor = 0
                        for m in img_bbox_re.finditer(line):
                            before = line[cursor : m.start()].strip()
                            if before:
                                blocks.append({
                                    "type": "text",
                                    "index": len(blocks),
                                    "bbox": [0.05, 0.05, 0.95, 0.95],
                                    "content": before,
                                })
                            blocks.append({
                                "type": "image",
                                "index": len(blocks),
                                "bbox": _scale_ovis_bbox([int(g) for g in m.groups()]),
                                "content": "",
                            })
                            cursor = m.end()
                        after = line[cursor:].strip()
                        if after:
                            prose_buf.append(after)
                        continue
                    h_m = heading_re.match(line)
                    if h_m:
                        _push_prose_lines(prose_buf)
                        hashes, heading_text = h_m.group(1), h_m.group(2).strip()
                        if heading_text:
                            blocks.append({
                                "type": "doc_title" if len(hashes) == 1 else "paragraph_title",
                                "index": len(blocks),
                                "bbox": [0.05, 0.05, 0.95, 0.95],
                                "content": heading_text,
                            })
                        continue
                    prose_buf.append(line)
                _push_prose_lines(prose_buf)
    return {"page_idx": page_idx, "blocks": blocks}


def _call_ovis_llama_server(
    port: int,
    img_bytes: bytes,
    mime: str,
    prompt: str,
    model_id: str,
    max_tokens: int = 4096,
    text_first: bool = False,
    cache_prompt: bool = False,
) -> dict[str, Any]:
    b64 = base64.b64encode(img_bytes).decode("ascii")
    image_part = {"type": "image_url", "image_url": {"url": f"data:{mime};base64,{b64}"}}
    text_part = {"type": "text", "text": prompt}
    payload: dict[str, Any] = {
        "model": model_id,
        "messages": [
            {
                "role": "user",
                "content": [text_part, image_part] if text_first else [image_part, text_part],
            }
        ],
        "temperature": 0.0,
        "max_tokens": max_tokens,
        "chat_template_kwargs": {"enable_thinking": False},
    }
    if cache_prompt:
        payload["cache_prompt"] = True
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=data,
        headers={"Content-Type": "application/json"},
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=180) as resp:
        body = json.loads(resp.read().decode("utf-8"))
    dt_ms = (time.perf_counter() - t0) * 1000.0
    choice = body["choices"][0]
    usage = body.get("usage", {})
    timings = body.get("timings", {})
    return {
        "content": choice["message"].get("content") or "",
        "finish_reason": choice.get("finish_reason"),
        "latency_ms": dt_ms,
        "prompt_tokens": usage.get("prompt_tokens"),
        "completion_tokens": usage.get("completion_tokens"),
        "prompt_ms": timings.get("prompt_ms"),
        "predicted_ms": timings.get("predicted_ms"),
        "predicted_per_second": timings.get("predicted_per_second"),
    }


def _wait_llama_server_health(port: int, proc: subprocess.Popen[bytes], timeout_s: float = 90.0) -> float:
    t0 = time.perf_counter()
    deadline = t0 + timeout_s
    while time.perf_counter() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"llama-server exited early with rc={proc.returncode}")
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2) as resp:
                if resp.status == 200:
                    return (time.perf_counter() - t0) * 1000.0
        except Exception:
            pass
        time.sleep(0.05)
    raise TimeoutError(f"llama-server health timeout after {timeout_s:.1f}s on port {port}")


def run_ovis_ocr3_benchmark(args: argparse.Namespace) -> int:
    cases_dir = args.cases_dir.resolve()
    manifest_path = cases_dir / "manifest.json"
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Missing {manifest_path}. Run scripts/generate_ocr_cases.py first.")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    case_ids = [c["case_id"] for c in manifest["cases"]]
    if args.cases:
        selected = {c.strip() for c in args.cases.split(",") if c.strip()}
        case_ids = [cid for cid in case_ids if cid in selected]
    if not case_ids:
        raise ValueError("No matching OCR test cases selected.")

    requested_modes = [m.strip() for m in args.modes.split(",") if m.strip()]
    if requested_modes == ["flash", "basic_auto", "basic_ocr"]:
        requested_modes = ["structured", "markdown"]
    for m in requested_modes:
        if m not in OVIS_OCR3_MODES:
            raise ValueError(
                f"Unknown OvisOCR 3.0 mode '{m}'. Supported: {', '.join(OVIS_OCR3_MODES)}"
            )

    source_models_dir = _resolve_source_models_dir(args.model_dir, args.mineru_home)
    llama_bin = _resolve_llama_server_bin(args.llama_bin)
    quant = args.vlm_model or "Q4_K_M"
    model_path, mmproj_path = _resolve_ovis_weights(source_models_dir, requested_quant=quant)
    optional_flags = _probe_llama_optional_flags(llama_bin)
    port = _pick_free_loopback_port(18940)
    parallel = max(1, int(args.parallel))
    ctx_size = int(args.ctx_size) if getattr(args, "ctx_size", None) else max(8192, parallel * 2048)
    dpi = max(72, int(args.dpi))
    image_max_tokens = max(256, int(args.image_max_tokens))
    text_first = bool(getattr(args, "text_first", False))
    cache_prompt = bool(getattr(args, "cache_prompt", False))

    cmd = [
        str(llama_bin),
        "--model", str(model_path),
        "--mmproj", str(mmproj_path),
        "--host", "127.0.0.1",
        "--port", str(port),
        "--ctx-size", str(ctx_size),
        "--parallel", str(parallel),
        "-ngl", "99",
        "--flash-attn", "on",
    ]
    if "--kv-unified" in optional_flags:
        cmd.append("--kv-unified")
    kv_cache_type = getattr(args, "kv_cache_type", None)
    if kv_cache_type:
        if "--cache-type-k" in optional_flags:
            cmd.extend(["-ctk", kv_cache_type])
        if "--cache-type-v" in optional_flags:
            cmd.extend(["-ctv", kv_cache_type])
    ubatch_size = getattr(args, "ubatch_size", None)
    if ubatch_size and "--ubatch-size" in optional_flags:
        if "--batch-size" in optional_flags:
            cmd.extend(["-b", "2048"])
        cmd.extend(["-ub", str(ubatch_size)])
    if "--reasoning-budget" in optional_flags:
        cmd.extend(["--reasoning-budget", "0"])
    if "--image-min-tokens" in optional_flags:
        cmd.extend(["--image-min-tokens", "256"])
    if "--image-max-tokens" in optional_flags:
        cmd.extend(["--image-max-tokens", str(image_max_tokens)])
    auto_crop = bool(getattr(args, "auto_crop", False))

    host_meta = collect_host_metadata()
    model_id = model_path.stem.replace(".", "-")
    print(
        f"Running OvisOCR 3.0 ({model_path.name} + {mmproj_path.name}) benchmark "
        f"({len(case_ids)} cases x {len(requested_modes)} modes, dpi={dpi}, "
        f"image_max_tokens={image_max_tokens}, parallel={parallel}, "
        f"host={host_meta['cpu_model']} / {host_meta['memory_gib']} GiB)..."
    )

    root_pid = os.getpid()
    proc: subprocess.Popen[bytes] | None = None
    stderr_file: Any = None
    scratch_ctx = tempfile.TemporaryDirectory(prefix="folio_ovis_eval_")
    try:
        stderr_path = Path(scratch_ctx.name) / "llama_server.stderr.log"
        stderr_file = open(stderr_path, "wb")
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=stderr_file,
            start_new_session=True,
        )
        cold_start_ms = _wait_llama_server_health(port, proc, timeout_s=90.0)
        _, rss_after_load_mb = read_process_tree_rss_mb(proc.pid)
        print(
            f"  [llama-server] ready on 127.0.0.1:{port} in {cold_start_ms:.1f}ms "
            f"(serverRSS={rss_after_load_mb:.1f}MB)"
        )

        runs: list[dict[str, Any]] = []
        aggregates: dict[str, dict[str, Any]] = {}

        for mode_id in requested_modes:
            prompt = OVIS_OCR3_STRUCTURED_PROMPT if mode_id == "structured" else OVIS_OCR3_MARKDOWN_PROMPT
            mode_runs: list[dict[str, Any]] = []
            mode_json_valid_pages = 0
            mode_total_pages = 0
            mode_pred_tokens = 0
            mode_pred_ms = 0.0

            for case_idx, cid in enumerate(case_ids):
                gt = json.loads((cases_dir / "gt" / f"{cid}.json").read_text(encoding="utf-8"))
                input_path = cases_dir / gt["input"]
                rss_before, tree_rss_before = read_process_tree_rss_mb(root_pid)
                _, srv_rss_before = read_process_tree_rss_mb(proc.pid)
                t0 = time.perf_counter()
                parse_error: str | None = None
                middle_dict: dict[str, Any] = {}
                render_ms = 0.0
                page_timings: list[dict[str, Any]] = []
                img_sizes: list[list[int]] = []
                img_bytes_list: list[int] = []
                json_valid_count = 0

                with _TreeRssSampler(root_pid) as self_sampler, _TreeRssSampler(proc.pid) as srv_sampler:
                    try:
                        t_r0 = time.perf_counter()
                        rendered = _render_ovis_case_jpegs(
                            input_path, dpi=dpi, jpeg_quality=85, auto_crop=auto_crop
                        )
                        render_ms = (time.perf_counter() - t_r0) * 1000.0
                        img_sizes = [[w, h] for _, _, (w, h) in rendered]
                        img_bytes_list = [len(b) for b, _, _ in rendered]
                        mode_max_tok = 2048 if mode_id == "markdown" else 4096

                        if len(rendered) > 1 and parallel > 1:
                            with concurrent.futures.ThreadPoolExecutor(
                                max_workers=min(parallel, len(rendered))
                            ) as pool:
                                resps = list(
                                    pool.map(
                                        lambda item: _call_ovis_llama_server(
                                            port,
                                            item[0],
                                            item[1],
                                            prompt,
                                            model_id,
                                            max_tokens=mode_max_tok,
                                            text_first=text_first,
                                            cache_prompt=cache_prompt,
                                        ),
                                        rendered,
                                    )
                                )
                        else:
                            resps = [
                                _call_ovis_llama_server(
                                    port,
                                    b,
                                    mime,
                                    prompt,
                                    model_id,
                                    max_tokens=mode_max_tok,
                                    text_first=text_first,
                                    cache_prompt=cache_prompt,
                                )
                                for b, mime, _ in rendered
                            ]

                        middle_pages: list[dict[str, Any]] = []
                        for p_idx, resp in enumerate(resps):
                            if mode_id == "structured":
                                mp, ok = ovis_structured_to_middle_page(resp["content"], p_idx)
                                if ok:
                                    json_valid_count += 1
                            else:
                                mp = ovis_markdown_to_middle_page(resp["content"], p_idx)
                                json_valid_count += 1
                            middle_pages.append(mp)
                            if resp.get("completion_tokens"):
                                mode_pred_tokens += int(resp["completion_tokens"])
                            if resp.get("predicted_ms"):
                                mode_pred_ms += float(resp["predicted_ms"])
                            page_timings.append({
                                "latency_ms": round(float(resp["latency_ms"]), 1),
                                "prompt_tokens": resp.get("prompt_tokens"),
                                "completion_tokens": resp.get("completion_tokens"),
                                "prompt_ms": round(float(resp["prompt_ms"]), 1) if resp.get("prompt_ms") else None,
                                "predicted_ms": round(float(resp["predicted_ms"]), 1) if resp.get("predicted_ms") else None,
                                "tok_per_s": round(float(resp["predicted_per_second"]), 1)
                                if resp.get("predicted_per_second")
                                else None,
                                "finish_reason": resp.get("finish_reason"),
                            })
                        middle_dict = {
                            "schema": "docvortex.middle",
                            "schema_version": "ovisocr-3.0",
                            "pages": middle_pages,
                        }
                    except Exception as exc:
                        parse_error = f"{type(exc).__name__}: {exc}"

                wall_ms = (time.perf_counter() - t0) * 1000.0
                rss_after, tree_rss_after = read_process_tree_rss_mb(root_pid)
                _, srv_rss_after = read_process_tree_rss_mb(proc.pid)
                rss_peak = max(peak_rss_mb(), self_sampler.peak_self_rss_mb)
                peak_tree_rss = round(
                    max(
                        self_sampler.peak_tree_rss_mb,
                        tree_rss_before,
                        tree_rss_after,
                        srv_sampler.peak_tree_rss_mb,
                        srv_rss_before,
                        srv_rss_after,
                    ),
                    2,
                )
                peak_srv_rss = round(
                    max(srv_sampler.peak_tree_rss_mb, srv_rss_before, srv_rss_after), 2
                )

                pages_n = max(1, int(gt.get("pages", 1)))
                mode_total_pages += pages_n
                mode_json_valid_pages += json_valid_count
                is_cold = case_idx == 0
                metrics = evaluate_prediction(middle_dict, gt) if not parse_error else None

                rec: dict[str, Any] = {
                    "case_id": cid,
                    "mode": mode_id,
                    "tier": "standard" if mode_id == "structured" else "basic",
                    "parse_mode_requested": "ocr",
                    "input": gt["input"],
                    "input_bytes": input_path.stat().st_size,
                    "category": gt.get("category"),
                    "is_cold_tier_call": is_cold,
                    "error": parse_error,
                    "render_ms": round(render_ms, 2),
                    "wall_ms": round(wall_ms, 2),
                    "ms_per_page": round(wall_ms / pages_n, 2),
                    "pages_per_minute": round((pages_n / (wall_ms / 60000.0)), 2) if wall_ms > 0 else 0.0,
                    "img_sizes": img_sizes,
                    "img_bytes": img_bytes_list,
                    "page_timings": page_timings,
                    "json_valid_pages": f"{json_valid_count}/{pages_n}",
                    "rss_mb": rss_after,
                    "rss_before_mb": rss_before,
                    "rss_after_mb": rss_after,
                    "peak_rss_mb": rss_peak,
                    "server_peak_rss_mb": peak_srv_rss,
                    "peak_tree_rss_mb": peak_tree_rss,
                    "metrics": metrics,
                }
                runs.append(rec)
                mode_runs.append(rec)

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
                        f"bboxErr={metrics['bbox_violations']} {tbl_str} {fml_str} "
                        f"srvRSS={peak_srv_rss:.0f}MB"
                    )

            # Concurrent batch wall-time check across all cases when parallel > 1
            concurrent_batch: dict[str, Any] | None = None
            if parallel > 1 and len(case_ids) >= 2:
                all_rendered: list[tuple[str, int, bytes, str]] = []
                mode_max_tok = 2048 if mode_id == "markdown" else 4096
                for cid in case_ids:
                    gt = json.loads((cases_dir / "gt" / f"{cid}.json").read_text(encoding="utf-8"))
                    rendered = _render_ovis_case_jpegs(
                        cases_dir / gt["input"], dpi=dpi, jpeg_quality=85, auto_crop=auto_crop
                    )
                    for p_idx, (b, mime, _) in enumerate(rendered):
                        all_rendered.append((cid, p_idx, b, mime))
                t_batch0 = time.perf_counter()
                with concurrent.futures.ThreadPoolExecutor(max_workers=parallel) as pool:
                    batch_resps = list(
                        pool.map(
                            lambda item: _call_ovis_llama_server(
                                port,
                                item[2],
                                item[3],
                                prompt,
                                model_id,
                                max_tokens=mode_max_tok,
                                text_first=text_first,
                                cache_prompt=cache_prompt,
                            ),
                            all_rendered,
                        )
                    )
                batch_wall_ms = (time.perf_counter() - t_batch0) * 1000.0
                batch_pages = len(all_rendered)
                batch_ok = sum(1 for r in batch_resps if r.get("content"))
                concurrent_batch = {
                    "parallel_workers": parallel,
                    "pages": batch_pages,
                    "pages_nonempty": batch_ok,
                    "total_wall_ms": round(batch_wall_ms, 2),
                    "avg_ms_per_page": round(batch_wall_ms / max(1, batch_pages), 2),
                    "pages_per_minute": round(batch_pages / (batch_wall_ms / 60000.0), 2)
                    if batch_wall_ms > 0
                    else 0.0,
                }
                print(
                    f"  [batch p={parallel}] mode={mode_id:<10} {batch_pages}p in "
                    f"{batch_wall_ms:.1f}ms ({concurrent_batch['avg_ms_per_page']:.1f} ms/p, "
                    f"{concurrent_batch['pages_per_minute']:.1f} p/min)"
                )

            ok_mr = [r for r in mode_runs if r["error"] is None and r["metrics"] is not None]
            warm_mr = [r for r in ok_mr if not r["is_cold_tier_call"]] or ok_mr
            tot_p = sum(r["metrics"]["pages_expected"] for r in ok_mr)
            tot_w = sum(r["wall_ms"] for r in ok_mr)
            warm_p = sum(r["metrics"]["pages_expected"] for r in warm_mr)
            warm_w = sum(r["wall_ms"] for r in warm_mr)
            terms_found = sum(r["metrics"]["key_terms"]["found"] for r in ok_mr)
            terms_total = sum(r["metrics"]["key_terms"]["total"] for r in ok_mr)
            tbl_scores = [r["metrics"]["table"]["f1"] for r in ok_mr if r["metrics"]["table"] is not None]
            fml_scores = [
                r["metrics"]["formula"]["mean_token_similarity"]
                for r in ok_mr
                if r["metrics"]["formula"] is not None
            ]
            aggregates[mode_id] = {
                "cases_ok": len(ok_mr),
                "cases_error": len(mode_runs) - len(ok_mr),
                "total_pages": tot_p,
                "total_wall_ms": round(tot_w, 2),
                "total_completion_tokens": mode_pred_tokens,
                "mean_decode_tok_s": round(mode_pred_tokens / (mode_pred_ms / 1000.0), 1)
                if mode_pred_ms > 0
                else None,
                "avg_ms_per_page_all": round(tot_w / tot_p, 2) if tot_p else 0.0,
                "avg_ms_per_page_warm": round(warm_w / warm_p, 2) if warm_p else 0.0,
                "pages_per_minute_warm": round(warm_p / (warm_w / 60000.0), 2) if warm_w > 0 else 0.0,
                "mean_text_similarity": round(sum(r["metrics"]["text_similarity"] for r in ok_mr) / len(ok_mr), 4)
                if ok_mr
                else 0.0,
                "mean_cer": round(sum(r["metrics"]["cer"] for r in ok_mr) / len(ok_mr), 4) if ok_mr else 0.0,
                "key_term_recall": f"{terms_found}/{terms_total}",
                "key_term_recall_ratio": round(terms_found / terms_total, 4) if terms_total else 0.0,
                "mean_table_f1": round(sum(tbl_scores) / len(tbl_scores), 4) if tbl_scores else None,
                "mean_formula_token_sim": round(sum(fml_scores) / len(fml_scores), 4) if fml_scores else None,
                "total_order_inversions": sum(r["metrics"]["reading_order"]["inversions"] for r in ok_mr),
                "total_bbox_violations": sum(r["metrics"]["bbox_violations"] for r in ok_mr),
                "json_valid_pages": f"{mode_json_valid_pages}/{mode_total_pages}",
                "max_peak_rss_mb": max((r["peak_rss_mb"] for r in ok_mr), default=0.0),
                "max_server_peak_rss_mb": max((r["server_peak_rss_mb"] for r in ok_mr), default=0.0),
                "max_peak_tree_rss_mb": max((r["peak_tree_rss_mb"] for r in ok_mr), default=0.0),
                "concurrent_batch": concurrent_batch,
            }

        payload = {
            "benchmark": "folio-mac OCR evaluation",
            "engine": "ovis_ocr3",
            "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "execution_mode": "local_vlm_llama_server_metal",
            "llama_server_bin": _sanitize_display_path(llama_bin),
            "model_file": model_path.name,
            "mmproj_file": mmproj_path.name,
            "dpi": dpi,
            "image_max_tokens": image_max_tokens,
            "parallel": parallel,
            "cold_start_ms": round(cold_start_ms, 2),
            "server_rss_after_load_mb": round(rss_after_load_mb, 2),
            "host": host_meta,
            "dataset_total_input_bytes": manifest["total_input_bytes"],
            "modes": requested_modes,
            "cases": case_ids,
            "aggregates": aggregates,
            "runs": runs,
        }

        out_json = args.output_json.resolve()
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

        print("\n=== OvisOCR 3.0 Mode Aggregates ===")
        print("| Mode | Cases | Mean Sim | Mean CER | Key Terms | Table F1 | Formula Sim | Inv | BBox Err | Warm ms/p | Batch ms/p | Server Peak RSS |")
        print("| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |")
        for m in requested_modes:
            a = aggregates[m]
            tf1 = f"{a['mean_table_f1']:.3f}" if a["mean_table_f1"] is not None else "-"
            fs = f"{a['mean_formula_token_sim']:.3f}" if a["mean_formula_token_sim"] is not None else "-"
            bm = f"{a['concurrent_batch']['avg_ms_per_page']:.1f}" if a.get("concurrent_batch") else "-"
            print(
                f"| `{m}` | {a['cases_ok']}/{a['cases_ok']+a['cases_error']} | "
                f"{a['mean_text_similarity']:.4f} | {a['mean_cer']:.4f} | {a['key_term_recall']} | "
                f"{tf1} | {fs} | {a['total_order_inversions']} | {a['total_bbox_violations']} | "
                f"{a['avg_ms_per_page_warm']:.1f} | {bm} | {a['max_server_peak_rss_mb']:.1f} MB |"
            )
        print(f"\nSaved results to {out_json}")
        return 0
    finally:
        if proc is not None and proc.poll() is None:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
                proc.wait(timeout=3.0)
            except Exception:
                try:
                    os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
                    proc.wait(timeout=1.0)
                except Exception:
                    pass
        if stderr_file is not None:
            stderr_file.close()
        scratch_ctx.cleanup()


def run_benchmark(args: argparse.Namespace) -> int:
    cases_dir = args.cases_dir.resolve()
    manifest_path = cases_dir / "manifest.json"
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Missing {manifest_path}. Run scripts/generate_ocr_cases.py first.")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    case_ids = [c["case_id"] for c in manifest["cases"]]
    if args.cases:
        selected = {c.strip() for c in args.cases.split(",") if c.strip()}
        case_ids = [cid for cid in case_ids if cid in selected]
    if not case_ids:
        raise ValueError("No matching OCR test cases selected.")

    requested_modes = [m.strip() for m in args.modes.split(",") if m.strip()]
    if not requested_modes:
        raise ValueError(
            f"No valid modes specified in --modes. Supported: {', '.join(MODE_SPECS)}"
        )
    for m in requested_modes:
        if m not in MODE_SPECS:
            raise ValueError(f"Unknown mode '{m}'. Supported: {', '.join(MODE_SPECS)}")
        if m in ("standard", "advanced") and not (args.vlm_server_url or args.local_vlm):
            raise ValueError(
                f"Mode '{m}' requires either --local-vlm (local llama-cpp Metal) or --vlm-server-url."
            )

    source_models_dir = _resolve_source_models_dir(args.model_dir, args.mineru_home)

    root_pid = os.getpid()
    active_parsers: list[Any] = []
    scratch_ctx: tempfile.TemporaryDirectory[str] | None = None
    cleaning_up = False
    prev_handlers: dict[int, Any] = {}

    def _handle_termination_signal(signum: int, _frame: Any) -> None:
        if cleaning_up:
            return
        raise SystemExit(128 + signum)

    if threading.current_thread() is threading.main_thread():
        for sig in (signal.SIGTERM, signal.SIGINT):
            prev_handlers[sig] = signal.getsignal(sig)
            signal.signal(sig, _handle_termination_signal)

    try:
        scratch_ctx = tempfile.TemporaryDirectory(prefix="folio_ocr_eval_")
        scratch_root = Path(scratch_ctx.name)
        # Isolate MINERU_HOME before importing mineru so source models dir stays untouched.
        scratch_home = prepare_scratch_mineru_home(
            source_models_dir,
            scratch_root,
            small_backend=args.small_backend,
            vlm_engine=args.vlm_engine,
        )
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
            vlm_cfg = build_vlm_config(
                base_vlm,
                server_url=args.vlm_server_url,
                api_key=args.vlm_api_key or os.environ.get("FOLIO_VLM_API_KEY", ""),
                vlm_model=args.vlm_model,
            )
        elif args.local_vlm and args.vlm_model:
            base_vlm = get_config().model.vlm.model_copy(deep=True)
            vlm_cfg = build_vlm_config(
                base_vlm,
                server_url=None,
                api_key=None,
                vlm_model=args.vlm_model,
            )

        captured_lines: list[str] = []
        sink_id = logger.add(
            lambda msg: captured_lines.append(str(msg).rstrip("\n")),
            level="INFO",
            format="{time:YYYY-MM-DD HH:mm:ss.SSS} | {level:<8} | {name}:{function}:{line} - {message}",
        )

        host_meta = collect_host_metadata()
        mineru_ver = host_meta["packages"].get("mineru") or "unknown"
        ver_slug = re.sub(r"[^0-9A-Za-z]+", "_", mineru_ver).strip("_")
        golden_prefix = args.golden_prefix or f"mineru_{ver_slug}"
        golden_root = cases_dir / "golden"
        sample_profile_log: list[str] = []
        runs: list[dict[str, Any]] = []
        seen_warm_keys: set[str] = set()

        print(
            f"Running MinerU {mineru_ver} OCR benchmark "
            f"({len(case_ids)} cases x {len(requested_modes)} modes, "
            f"host={host_meta['cpu_model']} / {host_meta['memory_gib']} GiB)..."
        )

        for mode_id in requested_modes:
            spec = MODE_SPECS[mode_id]
            parser_kwargs: dict[str, Any] = {
                "tier": spec.tier,
                "parse_mode": spec.parse_mode,
            }
            if vlm_cfg is not None:
                parser_kwargs["vlm_config"] = vlm_cfg
            parser = MinerUParser(**parser_kwargs)
            active_parsers.append(parser)
            mode_golden_dir = golden_root / f"{golden_prefix}_{mode_id}"
            if args.save_golden:
                mode_golden_dir.mkdir(parents=True, exist_ok=True)

            for cid in case_ids:
                gt = json.loads((cases_dir / "gt" / f"{cid}.json").read_text(encoding="utf-8"))
                input_path = cases_dir / gt["input"]
                captured_lines.clear()
                rss_before, tree_rss_before = read_process_tree_rss_mb(root_pid)
                t0 = time.perf_counter()
                parse_error: str | None = None
                middle_dict: dict[str, Any] = {}
                asset_count = 0
                asset_bytes = 0
                with _TreeRssSampler(root_pid) as sampler:
                    try:
                        result = parser.parse(input_path)
                        middle_mat, assets = materialize_middle(result.middle_json)
                        middle_dict = middle_mat.model_dump(mode="json", exclude_none=True)
                        asset_count = len(assets)
                        asset_bytes = sum(len(v) for v in assets.values())
                    except Exception as exc:
                        parse_error = f"{type(exc).__name__}: {exc}"
                wall_ms = (time.perf_counter() - t0) * 1000.0
                rss_after, tree_rss_after = read_process_tree_rss_mb(root_pid)
                rss_peak = max(peak_rss_mb(), sampler.peak_self_rss_mb)
                peak_tree_rss = round(max(sampler.peak_tree_rss_mb, tree_rss_before, tree_rss_after), 2)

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
                    "rss_mb": rss_after,
                    "rss_before_mb": rss_before,
                    "rss_after_mb": rss_after,
                    "peak_rss_mb": rss_peak,
                    "tree_rss_before_mb": tree_rss_before,
                    "tree_rss_mb": tree_rss_after,
                    "peak_tree_rss_mb": peak_tree_rss,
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
                        f"bboxErr={metrics['bbox_violations']} {tbl_str} {fml_str} "
                        f"treeRSS={peak_tree_rss:.0f}MB"
                        f"{' (cold)' if is_cold else ''}"
                    )

        # Page-range check on 04_multipage_reading_order.pdf (--pages 2)
        page_range_check: dict[str, Any] | None = None
        if not args.skip_page_range_check and "04_multipage_reading_order" in case_ids:
            pr_mode = "basic_auto" if "basic_auto" in requested_modes else requested_modes[0]
            pr_spec = MODE_SPECS[pr_mode]
            pr_kwargs: dict[str, Any] = {"tier": pr_spec.tier, "parse_mode": pr_spec.parse_mode}
            if vlm_cfg is not None:
                pr_kwargs["vlm_config"] = vlm_cfg
            pr_parser = MinerUParser(**pr_kwargs)
            active_parsers.append(pr_parser)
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
            print(
                f"  [page-range] 04_multipage page='2' ({pr_mode}): "
                f"pages={page_range_check['pages_returned']} indices={page_range_check['page_indices']} "
                f"p2={page_range_check['has_p2_marker']} p3={page_range_check['has_p3_marker']} {pr_wall_ms:.1f}ms"
            )

        logger.remove(sink_id)

        if args.save_golden and sample_profile_log:
            golden_root.mkdir(parents=True, exist_ok=True)
            log_name = (
                "sample_profile_stages.log"
                if golden_prefix == "mineru_4_5_3"
                else f"sample_profile_stages_{golden_prefix}.log"
            )
            (golden_root / log_name).write_text("\n".join(sample_profile_log) + "\n", encoding="utf-8")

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
                "max_peak_tree_rss_mb": max((r["peak_tree_rss_mb"] for r in mr), default=0.0),
            }

        if args.vlm_server_url:
            execution_mode = "vlm_server"
        elif args.local_vlm:
            execution_mode = f"local_vlm_{args.vlm_engine}"
        else:
            execution_mode = f"local_{args.small_backend}_in_process"

        payload = {
            "benchmark": "folio-mac OCR evaluation",
            "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "execution_mode": execution_mode,
            "small_backend": args.small_backend,
            "vlm_engine": args.vlm_engine if (args.local_vlm or args.vlm_server_url) else None,
            "vlm_server_url": args.vlm_server_url or None,
            "vlm_model": args.vlm_model or None,
            "host": host_meta,
            "dataset_total_input_bytes": manifest["total_input_bytes"],
            "modes": requested_modes,
            "cases": case_ids,
            "aggregates": aggregates,
            "page_range_check": page_range_check,
            "runs": runs,
        }

        out_json = args.output_json.resolve()
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

        print("\n=== Mode Aggregates ===")
        print("| Mode | Cases | Mean Sim | Mean CER | Key Terms | Table F1 | Formula Sim | Inversions | BBox Err | Warm ms/p | Warm p/min | Peak Self RSS | Peak Tree RSS |")
        print("| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |")
        for m in requested_modes:
            a = aggregates[m]
            tf1 = f"{a['mean_table_f1']:.3f}" if a["mean_table_f1"] is not None else "-"
            fs = f"{a['mean_formula_token_sim']:.3f}" if a["mean_formula_token_sim"] is not None else "-"
            print(
                f"| `{m}` | {a['cases_ok']}/{a['cases_ok']+a['cases_error']} | "
                f"{a['mean_text_similarity']:.3f} | {a['mean_cer']:.3f} | {a['key_term_recall']} | "
                f"{tf1} | {fs} | {a['total_order_inversions']} | {a['total_bbox_violations']} | "
                f"{a['avg_ms_per_page_warm']:.1f} | {a['pages_per_minute_warm']:.1f} | "
                f"{a['max_peak_rss_mb']:.1f} MB | {a['max_peak_tree_rss_mb']:.1f} MB |"
            )
        print(f"\nSaved results to {out_json}")
        return 0
    finally:
        cleaning_up = True
        try:
            for p in active_parsers:
                close_fn = getattr(p, "close", None) or getattr(p, "shutdown", None)
                if callable(close_fn):
                    try:
                        close_fn()
                    except Exception:
                        pass
            terminate_descendant_processes(root_pid)
            if scratch_ctx is not None:
                scratch_ctx.cleanup()
        finally:
            for sig, handler in prev_handlers.items():
                try:
                    signal.signal(sig, handler)
                except (OSError, ValueError):
                    pass


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Evaluate MinerU 4.5.x or OvisOCR 3.0 OCR accuracy and latency on folio-mac test cases."
    )
    parser.add_argument(
        "--engine",
        type=str,
        default="mineru",
        choices=["mineru", "ovis_ocr3"],
        help="OCR engine to benchmark (default: mineru for backwards compatibility).",
    )
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument(
        "--cases-dir",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "tests" / "ocr_cases",
    )
    parser.add_argument(
        "--model-dir",
        type=Path,
        default=None,
        help="Directory containing downloaded model packs (default: ~/Library/Application Support/com.folio-mac.app/models). Makes --mineru-home optional.",
    )
    parser.add_argument(
        "--mineru-home",
        type=Path,
        default=None,
        help="Optional directory containing models/MinerU-4.5_models_onnx (never modified; optional when --model-dir is provided).",
    )
    parser.add_argument("--modes", type=str, default="flash,basic_auto,basic_ocr")
    parser.add_argument("--cases", type=str, default=None, help="Optional comma-separated subset of case IDs.")
    parser.add_argument(
        "--llama-bin",
        type=str,
        default=None,
        help="Optional explicit llama-server executable path for --engine ovis_ocr3.",
    )
    parser.add_argument(
        "--parallel",
        type=int,
        default=2,
        help="Concurrent Metal slot count for --engine ovis_ocr3 (default: 2).",
    )
    parser.add_argument(
        "--dpi",
        type=int,
        default=120,
        help="PDF rasterization DPI for --engine ovis_ocr3 (default: 120).",
    )
    parser.add_argument(
        "--image-max-tokens",
        type=int,
        default=1024,
        help="Vision token budget passed to --image-max-tokens for --engine ovis_ocr3 (default: 1024).",
    )
    parser.add_argument(
        "--kv-cache-type",
        type=str,
        default=None,
        help="Optional KV cache quantization type passed to -ctk/-ctv (e.g. q8_0) for --engine ovis_ocr3.",
    )
    parser.add_argument(
        "--ubatch-size",
        type=int,
        default=None,
        help="Optional physical microbatch size passed to -ub (e.g. 1024) for --engine ovis_ocr3.",
    )
    parser.add_argument(
        "--auto-crop",
        action="store_true",
        help="Enable whitespace margin auto-crop (>= 15%% area saved) for --engine ovis_ocr3.",
    )
    parser.add_argument(
        "--ctx-size",
        type=int,
        default=None,
        help="Optional context size passed to --ctx-size for --engine ovis_ocr3 (default: max(8192, parallel*2048)).",
    )
    parser.add_argument(
        "--text-first",
        action="store_true",
        help="Place text prompt before image_url for KV prefix caching in --engine ovis_ocr3.",
    )
    parser.add_argument(
        "--cache-prompt",
        action="store_true",
        help="Send cache_prompt=true to llama-server in --engine ovis_ocr3.",
    )
    parser.add_argument(
        "--small-backend",
        type=str,
        default="onnx",
        choices=["onnx", "torch", "auto"],
        help="MinerU small-model backend written into temporary config.yaml (default: onnx).",
    )
    parser.add_argument(
        "--vlm-engine",
        type=str,
        default="llama-cpp",
        choices=["llama-cpp", "mlx", "auto"],
        help="MinerU local VLM engine written into temporary config.yaml (default: llama-cpp).",
    )
    parser.add_argument(
        "--local-vlm",
        action="store_true",
        help="Allow standard/advanced tiers to run via local llama-cpp / mlx VLM without --vlm-server-url.",
    )
    parser.add_argument(
        "--vlm-server-url",
        type=str,
        default=None,
        help="Optional OpenAI-compatible VLM endpoint for standard/advanced.",
    )
    parser.add_argument("--vlm-api-key", type=str, default=None)
    parser.add_argument("--vlm-model", type=str, default=None)
    parser.add_argument(
        "--golden-prefix",
        type=str,
        default=None,
        help="Optional subdirectory prefix under tests/ocr_cases/golden/ when --save-golden is set (defaults to mineru_<version>, preserving existing mineru_4_5_3_* baselines).",
    )
    parser.add_argument(
        "--output-json",
        type=Path,
        default=None,
    )
    parser.add_argument(
        "--save-golden",
        action="store_true",
        help="Write compact golden middle_json.json files under tests/ocr_cases/golden/<prefix>_<mode>/.",
    )
    parser.add_argument("--profile-stages-sample-case", type=str, default="01_en_two_col_academic")
    parser.add_argument("--profile-stages-sample-mode", type=str, default="basic_auto")
    parser.add_argument("--skip-page-range-check", action="store_true")
    args = parser.parse_args()
    if args.output_json is None:
        default_name = (
            "ovisocr3_q4km_apple_silicon.json"
            if args.engine == "ovis_ocr3"
            else "mineru_4_5_6_apple_silicon_onnx.json"
        )
        args.output_json = Path(__file__).resolve().parent.parent / "tests" / "ocr_cases" / "results" / default_name
    if args.model_dir is None and args.mineru_home is None:
        default_model_dir = (
            Path.home() / "Library" / "Application Support" / "com.folio-mac.app" / "models"
        )
        legacy_model_dir = Path.home() / "Library" / "Application Support" / "Folio" / "models"
        if default_model_dir.is_dir():
            args.model_dir = default_model_dir
        elif legacy_model_dir.is_dir():
            args.model_dir = legacy_model_dir
        else:
            parser.error(
                f"Model directory not found at {default_model_dir}. Pass --model-dir or --mineru-home."
            )
    if not [m.strip() for m in args.modes.split(",") if m.strip()]:
        supported = OVIS_OCR3_MODES if args.engine == "ovis_ocr3" else tuple(MODE_SPECS)
        parser.error(
            f"--modes must specify at least one mode. Supported: {', '.join(supported)}"
        )
    if args.engine == "ovis_ocr3":
        return run_ovis_ocr3_benchmark(args)
    return run_benchmark(args)


if __name__ == "__main__":
    sys.exit(main())
