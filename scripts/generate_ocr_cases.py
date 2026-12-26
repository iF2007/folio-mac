#!/usr/bin/env python3
"""Generate 10 deterministic, CC0-1.0 synthetic OCR test cases and ground-truth JSONs.

Uses local headless Google Chrome (for crisp vector HTML/CSS/KaTeX/CJK rendering),
pypdfium2 (PDF rasterization and text-layer verification), Pillow (image rotation,
degradation, and PNG/JPEG encoding), and ReportLab (image-only PDF wrapper with zero
embedded text layer). Makes zero network requests.

Usage:
    python3 scripts/generate_ocr_cases.py
    # or with the MinerU eval venv:
    <venv>/bin/python scripts/generate_ocr_cases.py --repo-root /home/antigravity/folio-mac
"""

from __future__ import annotations

import argparse
import hashlib
import html
import io
import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

import numpy as np
import pypdfium2 as pdfium
from PIL import Image, ImageDraw, ImageFilter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas as rl_canvas

LICENSE_TEXT = "CC0-1.0 (self-authored synthetic)"


def find_chrome() -> str:
    """Locate a local Chromium/Google Chrome binary."""
    candidates = [
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chromium-browser"),
        "/usr/bin/google-chrome",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ]
    for path in candidates:
        if path and Path(path).is_file():
            return path
    raise RuntimeError(
        "Google Chrome / Chromium not found. Install Chrome or pass --chrome PATH."
    )


def find_katex_dist(repo_root: Path) -> Path:
    """Locate local KaTeX dist directory bundled via node_modules."""
    katex_dir = repo_root / "node_modules" / "katex" / "dist"
    if not (katex_dir / "katex.min.js").is_file() or not (katex_dir / "katex.min.css").is_file():
        raise RuntimeError(
            f"Local KaTeX assets not found at {katex_dir}. Run `npm install` first."
        )
    return katex_dir


def render_html_to_pdf(
    chrome_bin: str,
    html_content: str,
    output_pdf: Path,
    work_dir: Path,
    tag: str,
) -> None:
    """Render self-contained HTML string to PDF via headless Chrome with no network."""
    html_path = work_dir / f"{tag}.html"
    profile_dir = work_dir / f"chrome_profile_{tag}"
    profile_dir.mkdir(parents=True, exist_ok=True)
    html_path.write_text(html_content, encoding="utf-8")

    cmd = [
        chrome_bin,
        "--headless=new",
        "--disable-gpu",
        "--no-sandbox",
        "--disable-dev-shm-usage",
        "--disable-extensions",
        "--disable-background-networking",
        "--disable-sync",
        "--no-first-run",
        f"--user-data-dir={profile_dir}",
        "--allow-file-access-from-files",
        "--no-pdf-header-footer",
        "--virtual-time-budget=5000",
        f"--print-to-pdf={output_pdf}",
        html_path.resolve().as_uri(),
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=60, check=False)
    if proc.returncode != 0 or not output_pdf.is_file() or output_pdf.stat().st_size == 0:
        raise RuntimeError(
            f"Chrome PDF render failed for {tag} (rc={proc.returncode}): {proc.stderr[-600:]}"
        )


def pdf_page_to_image(pdf_path: Path, page_idx: int = 0, dpi: int = 150) -> Image.Image:
    """Rasterize a single PDF page to an RGB Pillow image at the requested DPI."""
    doc = pdfium.PdfDocument(str(pdf_path))
    try:
        page = doc[page_idx]
        scale = dpi / 72.0
        bitmap = page.render(scale=scale)
        pil_img = bitmap.to_pil().convert("RGB")
        page.close()
        return pil_img
    finally:
        doc.close()


def extract_pdf_text_len(pdf_path: Path) -> tuple[int, int]:
    """Return (page_count, total_non_whitespace_chars) from embedded PDF text layer."""
    doc = pdfium.PdfDocument(str(pdf_path))
    try:
        n_pages = len(doc)
        total = 0
        for i in range(n_pages):
            page = doc[i]
            textpage = page.get_textpage()
            text = textpage.get_text_range()
            total += len("".join(text.split()))
            textpage.close()
            page.close()
        return n_pages, total
    finally:
        doc.close()


def wrap_image_in_pdf(img: Image.Image, output_pdf: Path, dpi: int = 150, jpeg_quality: int = 82) -> None:
    """Embed a single raster image inside a 1-page PDF with zero text layer."""
    width_pt = img.width * 72.0 / dpi
    height_pt = img.height * 72.0 / dpi
    buf = io.BytesIO()
    img.convert("RGB").save(buf, format="JPEG", quality=jpeg_quality, optimize=True)
    buf.seek(0)

    c = rl_canvas.Canvas(str(output_pdf), pagesize=(width_pt, height_pt))
    c.setAuthor("folio-mac synthetic benchmark")
    c.setTitle(output_pdf.stem)
    c.drawImage(ImageReader(buf), 0, 0, width=width_pt, height=height_pt)
    c.showPage()
    c.save()


def save_compact_png(img: Image.Image, output_path: Path, colors: int = 64) -> None:
    """Save a sharp, compact RGB/palette PNG."""
    quantized = img.convert("RGB").quantize(colors=colors, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    quantized.save(output_path, format="PNG", optimize=True)


def katex_head(katex_dir: Path) -> str:
    """Build local stylesheet + inline KaTeX render bootstrap."""
    css_uri = (katex_dir / "katex.min.css").resolve().as_uri()
    js_uri = (katex_dir / "katex.min.js").resolve().as_uri()
    return f"""
    <link rel="stylesheet" href="{css_uri}">
    <script src="{js_uri}"></script>
    """


def katex_script() -> str:
    return """
    <script>
      document.querySelectorAll('[data-tex]').forEach(function (el) {
        katex.render(el.getAttribute('data-tex'), el, {
          displayMode: el.getAttribute('data-display') === '1',
          throwOnError: true,
          strict: false
        });
      });
    </script>
    """


BASE_CSS = """
  @page { size: letter; margin: 0.6in 0.62in 0.65in 0.62in; }
  * { box-sizing: border-box; }
  body {
    margin: 0;
    padding: 0;
    color: #111418;
    background: #ffffff;
    font-family: "Liberation Serif", "Noto Serif CJK SC", "DejaVu Serif", serif;
    font-size: 10.2pt;
    line-height: 1.5;
  }
  .sans {
    font-family: "Liberation Sans", "Noto Sans CJK SC", "DejaVu Sans", sans-serif;
  }
  h1, h2, h3 {
    font-family: "Liberation Sans", "Noto Sans CJK SC", "DejaVu Sans", sans-serif;
    margin: 0 0 8pt 0;
    color: #0b0e13;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    font-family: "Liberation Sans", "Noto Sans CJK SC", "DejaVu Sans", sans-serif;
    font-size: 9pt;
  }
  th, td {
    border: 0.8pt solid #475569;
    padding: 4.5pt 6pt;
    text-align: left;
    vertical-align: middle;
  }
  th {
    background: #eef2f6;
    font-weight: 700;
  }
"""


def build_case_01_html(katex_dir: Path) -> tuple[str, dict[str, Any]]:
    eq_tex = r"L(\theta) = \sum \log p(y_i | x_i, c_i) + \lambda \|\theta\|^2"
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
{katex_head(katex_dir)}
<style>
  {BASE_CSS}
  @page {{ size: letter; margin: 0.52in 0.56in 0.52in 0.56in; }}
  .title {{ text-align: center; font-size: 16.5pt; font-weight: 700; margin-bottom: 5pt; line-height: 1.25; }}
  .authors {{ text-align: center; font-size: 9.2pt; color: #334155; margin-bottom: 14pt; }}
  .abstract {{
    border-top: 0.8pt solid #cbd5e1;
    border-bottom: 0.8pt solid #cbd5e1;
    padding: 7pt 12pt;
    margin-bottom: 13pt;
    font-size: 9.1pt;
  }}
  .cols {{
    display: grid;
    grid-template-columns: 1fr 1fr;
    column-gap: 20pt;
    align-items: start;
  }}
  h2 {{ font-size: 11pt; margin-top: 10pt; margin-bottom: 4pt; }}
  h2.first {{ margin-top: 0; }}
  p {{ margin: 0 0 7pt 0; text-align: justify; }}
  .eq-box {{
    margin: 9pt 0;
    padding: 7pt 4pt;
    text-align: center;
    font-size: 10.5pt;
  }}
  .caption {{
    font-size: 8.4pt;
    color: #334155;
    margin: 5pt 0 2pt 0;
    font-family: "Liberation Sans", sans-serif;
  }}
  .footer {{
    position: fixed;
    bottom: 0;
    left: 0;
    right: 0;
    text-align: center;
    font-size: 8.2pt;
    color: #64748b;
    font-family: "Liberation Sans", sans-serif;
  }}
  .katex-display {{ margin: 0 !important; }}
</style>
</head>
<body>
  <h1 class="title">Attention and Optimization in Local Study Systems</h1>
  <div class="authors sans">Folio Lab &nbsp;&middot;&nbsp; Synthetic OCR Verification Draft &nbsp;&middot;&nbsp; 2026-12-26</div>
  <div class="abstract">
    <strong>Abstract.</strong> Local-first document readers pair fast PDF rendering with structured layout parsing so learners can search, translate, and cross-reference dense academic pages without uploading private notes. This synthetic benchmark sheet tests two-column reading order, display equation recognition, bordered table extraction, captions, and footer separation.
  </div>
  <div class="cols">
    <div>
      <h2 class="first">1. Introduction</h2>
      <p>Modern desktop study workbenches need deterministic reading order across multi-column PDFs. Every reflowed paragraph must retain its normalized page coordinates so bidirectional highlighting links source pages directly to extracted blocks.</p>
      <p>Two-column scientific layouts expose naive text extractors that read horizontally across gutters. Accurate layout analysis must finish the left column before advancing to the right column heading.</p>
      <h2>2. Core Formulation</h2>
      <p>Given page tokens and surrounding context vectors, the regularized objective balances log-likelihood against weight decay:</p>
      <div class="eq-box" data-tex="{html.escape(eq_tex, quote=True)}" data-display="1"></div>
      <p>Here the scalar coefficient lambda controls regularization strength while context features align equations with nearby prose.</p>
    </div>
    <div>
      <h2 class="first">3. Parsing Tier Comparison</h2>
      <p>To keep memory usage bounded on 16 GB laptops, parsing pipelines separate lightweight CPU layout extraction from optional vision-language refinement. Table 1 summarizes the four execution tiers used by the reader.</p>
      <table>
        <thead>
          <tr><th>Tier</th><th>Backend</th><th>VLM</th></tr>
        </thead>
        <tbody>
          <tr><td>flash</td><td>DocVortex</td><td>None</td></tr>
          <tr><td>basic</td><td>ONNX/Torch</td><td>None</td></tr>
          <tr><td>standard</td><td>Small+VLM</td><td>1.2B</td></tr>
          <tr><td>advanced</td><td>Full VLM</td><td>1.2B</td></tr>
        </tbody>
      </table>
      <div class="caption">Table 1. Synthetic tier comparison summarizing layout backends and optional VLM size.</div>
      <h2>4. Layout Summary</h2>
      <p>Lightweight parsers preserve formula bounding boxes as cropped images when math recognition is unavailable, allowing safe fallback without silently fabricating LaTeX symbols.</p>
    </div>
  </div>
  <div class="footer">Page 1 &mdash; Synthetic Two-Column Academic Fixture</div>
{katex_script()}
</body>
</html>
"""
    gt = {
        "case_id": "01_en_two_col_academic",
        "input": "inputs/01_en_two_col_academic.pdf",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["en"],
        "has_text_layer": True,
        "category": "pdf_two_column",
        "expected_text": (
            "Attention and Optimization in Local Study Systems "
            "Folio Lab Synthetic OCR Verification Draft 2026-12-26 "
            "Abstract. Local-first document readers pair fast PDF rendering with structured layout parsing so learners can search, translate, and cross-reference dense academic pages without uploading private notes. "
            "This synthetic benchmark sheet tests two-column reading order, display equation recognition, bordered table extraction, captions, and footer separation. "
            "1. Introduction "
            "Modern desktop study workbenches need deterministic reading order across multi-column PDFs. Every reflowed paragraph must retain its normalized page coordinates so bidirectional highlighting links source pages directly to extracted blocks. "
            "Two-column scientific layouts expose naive text extractors that read horizontally across gutters. Accurate layout analysis must finish the left column before advancing to the right column heading. "
            "2. Core Formulation "
            "Given page tokens and surrounding context vectors, the regularized objective balances log-likelihood against weight decay: "
            "Here the scalar coefficient lambda controls regularization strength while context features align equations with nearby prose. "
            "3. Parsing Tier Comparison "
            "To keep memory usage bounded on 16 GB laptops, parsing pipelines separate lightweight CPU layout extraction from optional vision-language refinement. Table 1 summarizes the four execution tiers used by the reader. "
            "Tier Backend VLM flash DocVortex None basic ONNX/Torch None standard Small+VLM 1.2B advanced Full VLM 1.2B "
            "Table 1. Synthetic tier comparison summarizing layout backends and optional VLM size. "
            "4. Layout Summary "
            "Lightweight parsers preserve formula bounding boxes as cropped images when math recognition is unavailable, allowing safe fallback without silently fabricating LaTeX symbols. "
            "Page 1 — Synthetic Two-Column Academic Fixture"
        ),
        "expected_headings": [
            "Attention and Optimization in Local Study Systems",
            "1. Introduction",
            "2. Core Formulation",
            "3. Parsing Tier Comparison",
            "4. Layout Summary",
        ],
        "expected_key_terms": [
            "bidirectional highlighting",
            "DocVortex",
            "ONNX/Torch",
            "Small+VLM",
            "Full VLM",
            "1.2B",
            "lambda",
            "Table 1",
        ],
        "expected_reading_order": [
            "1. Introduction",
            "2. Core Formulation",
            "3. Parsing Tier Comparison",
            "4. Layout Summary",
        ],
        "expected_table_cells": [
            ["Tier", "Backend", "VLM"],
            ["flash", "DocVortex", "None"],
            ["basic", "ONNX/Torch", "None"],
            ["standard", "Small+VLM", "1.2B"],
            ["advanced", "Full VLM", "1.2B"],
        ],
        "expected_latex": [eq_tex],
        "min_text_similarity": 0.90,
        "bbox_invariants": {"min_blocks": 8, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_02_html(katex_dir: Path) -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
{katex_head(katex_dir)}
<style>
  {BASE_CSS}
  @page {{ size: letter; margin: 0.6in 0.66in; }}
  h1 {{ font-size: 16pt; margin-bottom: 6pt; }}
  .meta {{ font-size: 9pt; color: #475569; margin-bottom: 14pt; border-bottom: 0.8pt solid #cbd5e1; padding-bottom: 6pt; }}
  h2 {{ font-size: 11.5pt; margin-top: 13pt; margin-bottom: 5pt; }}
  p {{ margin: 0 0 8pt 0; font-size: 10.3pt; line-height: 1.65; }}
  ul {{ margin: 4pt 0 10pt 18pt; padding: 0; font-size: 10pt; line-height: 1.65; }}
  .footer {{
    position: fixed;
    bottom: 0; left: 0; right: 0;
    text-align: center; font-size: 8.2pt; color: #64748b;
    font-family: "Liberation Sans", "Noto Sans CJK SC", sans-serif;
  }}
</style>
</head>
<body>
  <h1>本地文档解析与中英混排基准说明</h1>
  <div class="meta sans">MinerU 4.5.3 合成校验样例 &nbsp;|&nbsp; 语言：简体中文 / English &nbsp;|&nbsp; 许可：CC0-1.0</div>

  <h2>1. 版面分析与检索分块</h2>
  <p>在离线研读场景中，文档解析器需要同时处理中文标点（如逗号「，」、句号「。」、分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 bbox ∈ [0, 1]，并与 SQLite FTS5 全文索引及 jieba 分词模块衔接。</p>
  <p>对于长度超过 128 个字符的长段落，重排引擎保留原始段落层级与阅读顺序；搜索耗时通常保持在 O(n log n) 级别以内，便于在 16 GB 统一内存设备上稳定运行。</p>

  <h2>2. 数学符号与量化参数</h2>
  <p>当文本包含行内符号（如正则参数 λ = 0.01、权重向量 θ，以及条件概率 p(y | x)）时，解析输出应区分普通文本与公式片段。在本地推理模式下，推荐使用 Q8_0 量化以平衡精度与显存占用。</p>
  <ul>
    <li>预览档（flash）：调用 DocVortex 快速提取原生文本层与表格框架。</li>
    <li>基础档（basic）：通过 ONNX Runtime 依次执行版面检测、OCR 与公式识别。</li>
    <li>标准档（standard）：在局部不确定区域引入 1.2B 视觉语言模型进行校验。</li>
  </ul>

  <h2>3. 标点与引用一致性</h2>
  <p>学术摘要经常混用半角括号与全角引号，例如「双向高亮（Bidirectional Highlight）」。若 OCR 将「。」误识别为「.」，或丢失「；」后的英文缩写 API，将直接影响引用定位与术语召回率。</p>
  <div class="footer">第 1 页 &mdash; 中英混排合成测试文档</div>
</body>
</html>
"""
    gt = {
        "case_id": "02_zh_en_bilingual",
        "input": "inputs/02_zh_en_bilingual.pdf",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["zh", "en"],
        "has_text_layer": True,
        "category": "pdf_bilingual",
        "expected_text": (
            "本地文档解析与中英混排基准说明 "
            "MinerU 4.5.3 合成校验样例 语言：简体中文 / English 许可：CC0-1.0 "
            "1. 版面分析与检索分块 "
            "在离线研读场景中，文档解析器需要同时处理中文标点（如逗号「，」、句号「。」、分号「；」）以及英文专业术语。版面模型 PP-DocLayoutV4 会输出归一化坐标 bbox ∈ [0, 1]，并与 SQLite FTS5 全文索引及 jieba 分词模块衔接。 "
            "对于长度超过 128 个字符的长段落，重排引擎保留原始段落层级与阅读顺序；搜索耗时通常保持在 O(n log n) 级别以内，便于在 16 GB 统一内存设备上稳定运行。 "
            "2. 数学符号与量化参数 "
            "当文本包含行内符号（如正则参数 λ = 0.01、权重向量 θ，以及条件概率 p(y | x)）时，解析输出应区分普通文本与公式片段。在本地推理模式下，推荐使用 Q8_0 量化以平衡精度与显存占用。 "
            "预览档（flash）：调用 DocVortex 快速提取原生文本层与表格框架。 "
            "基础档（basic）：通过 ONNX Runtime 依次执行版面检测、OCR 与公式识别。 "
            "标准档（standard）：在局部不确定区域引入 1.2B 视觉语言模型进行校验。 "
            "3. 标点与引用一致性 "
            "学术摘要经常混用半角括号与全角引号，例如「双向高亮（Bidirectional Highlight）」。若 OCR 将「。」误识别为「.」，或丢失「；」后的英文缩写 API，将直接影响引用定位与术语召回率。 "
            "第 1 页 — 中英混排合成测试文档"
        ),
        "expected_headings": [
            "本地文档解析与中英混排基准说明",
            "1. 版面分析与检索分块",
            "2. 数学符号与量化参数",
            "3. 标点与引用一致性",
        ],
        "expected_key_terms": [
            "PP-DocLayoutV4",
            "SQLite FTS5",
            "jieba",
            "O(n log n)",
            "Q8_0",
            "DocVortex",
            "ONNX Runtime",
            "Bidirectional Highlight",
            "API",
            "「，」",
            "「。」",
            "「；」",
        ],
        "expected_reading_order": [
            "1. 版面分析与检索分块",
            "2. 数学符号与量化参数",
            "3. 标点与引用一致性",
        ],
        "expected_table_cells": [],
        "expected_latex": [],
        "min_text_similarity": 0.90,
        "bbox_invariants": {"min_blocks": 6, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_03_html() -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: letter; margin: 0; }}
  body {{ background: #f8f6f1; color: #1c1e22; padding: 0.65in 0.7in; min-height: 11in; }}
  h1 {{ font-size: 16pt; margin-bottom: 8pt; }}
  h2 {{ font-size: 11.5pt; margin-top: 14pt; margin-bottom: 5pt; }}
  p {{ margin: 0 0 8pt 0; font-size: 10.6pt; line-height: 1.6; }}
  .tag {{ font-size: 9pt; color: #4b5563; margin-bottom: 12pt; }}
  table {{ margin-top: 8pt; font-size: 9.6pt; }}
</style>
</head>
<body>
  <h1>扫描版中英文测试页 Scanned OCR Sample</h1>
  <div class="tag sans">No embedded text layer &nbsp;|&nbsp; Rasterized at 150 DPI &nbsp;|&nbsp; 2026-12-26</div>

  <h2>1. 扫描文档说明</h2>
  <p>本页在生成时已完整栅格化为纯图像，不含任何可复制的 PDF 文本层。解析引擎必须依赖光学字符识别提取中英文内容与数字指标。</p>
  <p>Offline study tools process scanned handouts locally so private course notes stay on the laptop. Peak memory stays below the 8704 MB budget for a 16 GB machine.</p>

  <h2>2. 关键参数表</h2>
  <table>
    <thead>
      <tr><th>Metric</th><th>Value</th><th>Unit</th></tr>
    </thead>
    <tbody>
      <tr><td>ONNX Pack Size</td><td>413.15</td><td>MiB</td></tr>
      <tr><td>Safe Limit</td><td>8704</td><td>MB</td></tr>
      <tr><td>Scan Density</td><td>150</td><td>DPI</td></tr>
    </tbody>
  </table>

  <h2>3. 校验句</h2>
  <p>预期读取编号：SCAN-2026-03；精度评估采用归一化字符错误率（CER）与关键词召回率。</p>
</body>
</html>
"""
    gt = {
        "case_id": "03_scanned_en_zh_raster",
        "input": "inputs/03_scanned_en_zh_raster.pdf",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["zh", "en"],
        "has_text_layer": False,
        "category": "pdf_scanned_raster",
        "expected_text": (
            "扫描版中英文测试页 Scanned OCR Sample "
            "No embedded text layer Rasterized at 150 DPI 2026-12-26 "
            "1. 扫描文档说明 "
            "本页在生成时已完整栅格化为纯图像，不含任何可复制的 PDF 文本层。解析引擎必须依赖光学字符识别提取中英文内容与数字指标。 "
            "Offline study tools process scanned handouts locally so private course notes stay on the laptop. Peak memory stays below the 8704 MB budget for a 16 GB machine. "
            "2. 关键参数表 "
            "Metric Value Unit ONNX Pack Size 413.15 MiB Safe Limit 8704 MB Scan Density 150 DPI "
            "3. 校验句 "
            "预期读取编号：SCAN-2026-03；精度评估采用归一化字符错误率（CER）与关键词召回率。"
        ),
        "expected_headings": [
            "扫描版中英文测试页 Scanned OCR Sample",
            "1. 扫描文档说明",
            "2. 关键参数表",
            "3. 校验句",
        ],
        "expected_key_terms": [
            "Scanned OCR Sample",
            "150 DPI",
            "8704 MB",
            "413.15",
            "MiB",
            "SCAN-2026-03",
            "CER",
            "光学字符识别",
        ],
        "expected_reading_order": [
            "1. 扫描文档说明",
            "2. 关键参数表",
            "3. 校验句",
        ],
        "expected_table_cells": [
            ["Metric", "Value", "Unit"],
            ["ONNX Pack Size", "413.15", "MiB"],
            ["Safe Limit", "8704", "MB"],
            ["Scan Density", "150", "DPI"],
        ],
        "expected_latex": [],
        "min_text_similarity": 0.85,
        "bbox_invariants": {"min_blocks": 6, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_04_html() -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: letter; margin: 0.6in 0.68in 0.7in 0.68in; }}
  .page {{ page-break-after: always; position: relative; min-height: 9.2in; }}
  .page:last-child {{ page-break-after: auto; }}
  h1 {{ font-size: 16pt; margin-bottom: 6pt; }}
  h2 {{ font-size: 12pt; margin-top: 12pt; margin-bottom: 6pt; }}
  p {{ margin: 0 0 9pt 0; font-size: 10.4pt; line-height: 1.58; }}
  ul {{ margin: 6pt 0 10pt 20pt; font-size: 10.2pt; line-height: 1.6; }}
  .pfoot {{
    position: absolute; bottom: 0; left: 0; right: 0;
    text-align: center; font-size: 8.6pt; color: #64748b;
    font-family: "Liberation Sans", sans-serif;
  }}
</style>
</head>
<body>
  <section class="page">
    <h1>Multi-Page Academic Handout: Local Indexing Architecture</h1>
    <p class="sans" style="color:#475569;font-size:9pt;">Course Note 04 &nbsp;&middot;&nbsp; Synthetic 3-Page Fixture &nbsp;&middot;&nbsp; CC0-1.0</p>
    <h2>1. Overview and Page Pipeline</h2>
    <p>Interactive PDF reading separates immediate page viewing from background parsing. Page one renders first through the native viewer while the scheduler queues extraction jobs sequentially without blocking pointer input.</p>
    <p>This handout spans three pages to verify page_idx ordering (0, 1, 2), partial range queries such as page 2 extraction, per-page bounding box normalization, and linear latency scaling on CPU-only workers.</p>
    <h2>2. Paragraph Continuation</h2>
    <p>Every block record carries a zero-based page index, a normalized rectangle inside [0, 1], a coarse block type, and cleaned text or LaTeX payload. When a discussion spans across a page break, both halves remain independently addressable for citation jumps.</p>
    <div class="pfoot">Page 1 of 3</div>
  </section>

  <section class="page">
    <h2>3. Runtime Memory Budget</h2>
    <p>Continuing from section two, the table below lists synthetic reference allocations designed to verify table parsing on an interior page without title blocks.</p>
    <table>
      <thead>
        <tr><th>Component</th><th>Role</th><th>Budget MB</th></tr>
      </thead>
      <tbody>
        <tr><td>PDF Viewer</td><td>Tile cache</td><td>320</td></tr>
        <tr><td>ONNX Layout</td><td>PP-DocLayoutV4</td><td>450</td></tr>
        <tr><td>OCR Engine</td><td>PP-OCRv6 small</td><td>280</td></tr>
        <tr><td>SQLite FTS5</td><td>Search index</td><td>128</td></tr>
      </tbody>
    </table>
    <h2>4. Partial Range Verification</h2>
    <p>When a caller requests only page two, the parser must return a single-page output whose original page index maps cleanly back to slot 1 while keeping bounding boxes strictly positive and inside unit bounds.</p>
    <p>Marker token for page-two verification: MULTIPAGE-MARKER-P2.</p>
    <div class="pfoot">Page 2 of 3</div>
  </section>

  <section class="page">
    <h2>5. Validation Checklist</h2>
    <p>Before committing golden fixtures into the repository, run these automated assertions across every extracted document:</p>
    <ul>
      <li>Page count equals 3 for full parse and 1 for targeted page-range parse.</li>
      <li>Bounding boxes are finite floats with 0 &lt;= x0 &lt; x1 &lt;= 1 and 0 &lt;= y0 &lt; y1 &lt;= 1.</li>
      <li>Section headings appear strictly in ascending numerical order from section 1 to section 6.</li>
    </ul>
    <h2>6. Conclusion</h2>
    <p>Deterministic synthetic handouts allow fast regression checks after upgrading layout models, table splitters, or Rust schema normalizers. Final marker token: MULTIPAGE-MARKER-P3.</p>
    <div class="pfoot">Page 3 of 3</div>
  </section>
</body>
</html>
"""
    gt = {
        "case_id": "04_multipage_reading_order",
        "input": "inputs/04_multipage_reading_order.pdf",
        "license": LICENSE_TEXT,
        "pages": 3,
        "language": ["en"],
        "has_text_layer": True,
        "category": "pdf_multipage",
        "expected_text": (
            "Multi-Page Academic Handout: Local Indexing Architecture "
            "Course Note 04 Synthetic 3-Page Fixture CC0-1.0 "
            "1. Overview and Page Pipeline "
            "Interactive PDF reading separates immediate page viewing from background parsing. Page one renders first through the native viewer while the scheduler queues extraction jobs sequentially without blocking pointer input. "
            "This handout spans three pages to verify page_idx ordering (0, 1, 2), partial range queries such as page 2 extraction, per-page bounding box normalization, and linear latency scaling on CPU-only workers. "
            "2. Paragraph Continuation "
            "Every block record carries a zero-based page index, a normalized rectangle inside [0, 1], a coarse block type, and cleaned text or LaTeX payload. When a discussion spans across a page break, both halves remain independently addressable for citation jumps. "
            "Page 1 of 3 "
            "3. Runtime Memory Budget "
            "Continuing from section two, the table below lists synthetic reference allocations designed to verify table parsing on an interior page without title blocks. "
            "Component Role Budget MB PDF Viewer Tile cache 320 ONNX Layout PP-DocLayoutV4 450 OCR Engine PP-OCRv6 small 280 SQLite FTS5 Search index 128 "
            "4. Partial Range Verification "
            "When a caller requests only page two, the parser must return a single-page output whose original page index maps cleanly back to slot 1 while keeping bounding boxes strictly positive and inside unit bounds. "
            "Marker token for page-two verification: MULTIPAGE-MARKER-P2. "
            "Page 2 of 3 "
            "5. Validation Checklist "
            "Before committing golden fixtures into the repository, run these automated assertions across every extracted document: "
            "Page count equals 3 for full parse and 1 for targeted page-range parse. "
            "Bounding boxes are finite floats with 0 <= x0 < x1 <= 1 and 0 <= y0 < y1 <= 1. "
            "Section headings appear strictly in ascending numerical order from section 1 to section 6. "
            "6. Conclusion "
            "Deterministic synthetic handouts allow fast regression checks after upgrading layout models, table splitters, or Rust schema normalizers. Final marker token: MULTIPAGE-MARKER-P3. "
            "Page 3 of 3"
        ),
        "expected_headings": [
            "Multi-Page Academic Handout: Local Indexing Architecture",
            "1. Overview and Page Pipeline",
            "2. Paragraph Continuation",
            "3. Runtime Memory Budget",
            "4. Partial Range Verification",
            "5. Validation Checklist",
            "6. Conclusion",
        ],
        "expected_key_terms": [
            "page_idx",
            "PP-DocLayoutV4",
            "PP-OCRv6 small",
            "MULTIPAGE-MARKER-P2",
            "MULTIPAGE-MARKER-P3",
            "SQLite FTS5",
        ],
        "expected_reading_order": [
            "1. Overview and Page Pipeline",
            "2. Paragraph Continuation",
            "3. Runtime Memory Budget",
            "4. Partial Range Verification",
            "5. Validation Checklist",
            "6. Conclusion",
        ],
        "expected_table_cells": [
            ["Component", "Role", "Budget MB"],
            ["PDF Viewer", "Tile cache", "320"],
            ["ONNX Layout", "PP-DocLayoutV4", "450"],
            ["OCR Engine", "PP-OCRv6 small", "280"],
            ["SQLite FTS5", "Search index", "128"],
        ],
        "expected_latex": [],
        "min_text_similarity": 0.90,
        "bbox_invariants": {"min_blocks": 12, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_05_html() -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: 6.5in 4.2in; margin: 0.42in; }}
  h1 {{ font-size: 16pt; margin-bottom: 8pt; }}
  p {{ font-size: 10.6pt; line-height: 1.55; margin: 0 0 9pt 0; }}
  .stats {{
    margin-top: 10pt;
    padding: 8pt 12pt;
    border: 0.8pt solid #94a3b8;
    background: #f8fafc;
    font-family: "DejaVu Sans Mono", monospace;
    font-size: 9.5pt;
  }}
</style>
</head>
<body>
  <h1>Release Readiness Summary (v4.5.3)</h1>
  <p>Clean printed English screenshot testing standalone PNG ingestion through the image-to-PDF adapter. Every decimal point, currency symbol, comma separator, and identifier must survive recognition without hallucination.</p>
  <p>Batch throughput reached 16,384 tokens per second with 99.42% checksum match across 15 local weight files totaling 433,220,824 bytes.</p>
  <div class="stats">
    build_date = 2026-12-26<br>
    pi_approx  = 3.14159<br>
    unit_cost  = $42.50<br>
    engine_id  = mineru_onnx_cpu
  </div>
</body>
</html>
"""
    gt = {
        "case_id": "05_img_clean_printed",
        "input": "inputs/05_img_clean_printed.png",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["en"],
        "has_text_layer": False,
        "category": "image_clean_en",
        "expected_text": (
            "Release Readiness Summary (v4.5.3) "
            "Clean printed English screenshot testing standalone PNG ingestion through the image-to-PDF adapter. Every decimal point, currency symbol, comma separator, and identifier must survive recognition without hallucination. "
            "Batch throughput reached 16,384 tokens per second with 99.42% checksum match across 15 local weight files totaling 433,220,824 bytes. "
            "build_date = 2026-12-26 "
            "pi_approx = 3.14159 "
            "unit_cost = $42.50 "
            "engine_id = mineru_onnx_cpu"
        ),
        "expected_headings": ["Release Readiness Summary (v4.5.3)"],
        "expected_key_terms": [
            "v4.5.3",
            "16,384",
            "99.42%",
            "433,220,824",
            "2026-12-26",
            "3.14159",
            "$42.50",
            "mineru_onnx_cpu",
        ],
        "expected_reading_order": [
            "Release Readiness Summary",
            "16,384",
            "mineru_onnx_cpu",
        ],
        "expected_table_cells": [],
        "expected_latex": [],
        "min_text_similarity": 0.90,
        "bbox_invariants": {"min_blocks": 3, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_06_html(katex_dir: Path) -> tuple[str, dict[str, Any]]:
    eqs = [
        r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
        r"\mathcal{L}(\theta) = \sum_{i=1}^{N} \log p(y_i \mid x_i) + \lambda \|\theta\|_2^2",
        r"I = \int_{0}^{\infty} e^{-x^2} \, dx = \frac{\sqrt{\pi}}{2}",
        r"A = \begin{bmatrix} 1 & 2 \\ 3 & 4 \end{bmatrix}",
    ]
    labels = ["Equation 1", "Equation 2", "Equation 3", "Equation 4"]
    rows_html = "\n".join(
        f'<div class="eq-row"><span class="eq-label sans">{label}</span>'
        f'<div class="eq-math" data-tex="{html.escape(tex, quote=True)}" data-display="1"></div></div>'
        for label, tex in zip(labels, eqs)
    )
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
{katex_head(katex_dir)}
<style>
  {BASE_CSS}
  @page {{ size: 6.8in 6.4in; margin: 0.36in 0.4in; }}
  h1 {{ font-size: 14.5pt; margin-bottom: 10pt; text-align: center; }}
  .eq-row {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    border: 0.6pt solid #e2e8f0;
    padding: 9pt 14pt;
    margin-bottom: 8pt;
  }}
  .eq-label {{ font-size: 9pt; color: #475569; width: 78pt; }}
  .eq-math {{ flex: 1; text-align: center; font-size: 13pt; }}
  .katex-display {{ margin: 0 !important; }}
</style>
</head>
<body>
  <h1>Mathematical Formula Recognition Benchmark</h1>
  {rows_html}
{katex_script()}
</body>
</html>
"""
    gt = {
        "case_id": "06_img_math_block",
        "input": "inputs/06_img_math_block.png",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["en"],
        "has_text_layer": False,
        "category": "image_math_formulas",
        "expected_text": "Mathematical Formula Recognition Benchmark Equation 1 Equation 2 Equation 3 Equation 4",
        "expected_headings": ["Mathematical Formula Recognition Benchmark"],
        "expected_key_terms": ["Equation 1", "Equation 2", "Equation 3", "Equation 4"],
        "expected_reading_order": ["Equation 1", "Equation 2", "Equation 3", "Equation 4"],
        "expected_table_cells": [],
        "expected_latex": eqs,
        "min_text_similarity": 0.60,
        "bbox_invariants": {"min_blocks": 4, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_07_html() -> tuple[str, dict[str, Any]]:
    rows = [
        ["Engine", "Mode", "Format", "Status"],
        ["MinerU Flash", "DocVortex", "middle_json", "Local"],
        ["MinerU Basic", "ONNX CPU", "middle_json", "Local"],
        ["MinerU Standard", "Small+VLM", "middle_json", "VLM"],
        ["PaddleOCR-VL", "Cloud API", "rect/poly", "Remote"],
        ["Azure Layout", "Cloud v4", "inches", "Remote"],
    ]
    thead = "".join(f"<th>{c}</th>" for c in rows[0])
    tbody = "\n".join("<tr>" + "".join(f"<td>{c}</td>" for c in r) + "</tr>" for r in rows[1:])
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: 6.8in 4.2in; margin: 0.45in; }}
  h1 {{ font-size: 14.5pt; margin-bottom: 10pt; }}
  table {{ font-size: 10.2pt; }}
  th, td {{ padding: 7pt 9pt; }}
  .caption {{ margin-top: 10pt; font-size: 9pt; color: #475569; font-family: "Liberation Sans", sans-serif; }}
</style>
</head>
<body>
  <h1>OCR Engine Adapter Matrix</h1>
  <table>
    <thead><tr>{thead}</tr></thead>
    <tbody>{tbody}</tbody>
  </table>
  <div class="caption">Table 1. Structured 6x4 grid testing cell borders, header separation, and column order.</div>
</body>
</html>
"""
    gt = {
        "case_id": "07_img_table_grid",
        "input": "inputs/07_img_table_grid.png",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["en"],
        "has_text_layer": False,
        "category": "image_table",
        "expected_text": (
            "OCR Engine Adapter Matrix "
            + " ".join(" ".join(r) for r in rows)
            + " Table 1. Structured 6x4 grid testing cell borders, header separation, and column order."
        ),
        "expected_headings": ["OCR Engine Adapter Matrix"],
        "expected_key_terms": [
            "MinerU Flash",
            "MinerU Basic",
            "MinerU Standard",
            "PaddleOCR-VL",
            "Azure Layout",
            "rect/poly",
            "inches",
        ],
        "expected_reading_order": ["OCR Engine Adapter Matrix", "Table 1."],
        "expected_table_cells": rows,
        "expected_latex": [],
        "min_text_similarity": 0.90,
        "bbox_invariants": {"min_blocks": 2, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_08_html() -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: 6.6in 4.1in; margin: 0.45in; }}
  h1 {{ font-size: 15.5pt; margin-bottom: 10pt; }}
  p {{ font-size: 10.8pt; line-height: 1.72; margin: 0 0 10pt 0; }}
</style>
</head>
<body>
  <h1>双语段落与标点识别样例</h1>
  <p>本测试图片基于 MinerU 4.5.3 与 ONNX Runtime 1.32.0 评估中文识别质量。常见全角标点包括逗号「，」、句号「。」和分号「；」，并混合出现英文版本号（如 Q8_0、v2.0）与括号注记。</p>
  <p>在 16 GB 内存设备上，「本地优先」策略先执行快速预览，再按需触发高精度重排；所有推理产物均保留 normalized bbox 坐标，确保原文与重排视图严格同步。</p>
</body>
</html>
"""
    gt = {
        "case_id": "08_img_bilingual_para",
        "input": "inputs/08_img_bilingual_para.png",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["zh", "en"],
        "has_text_layer": False,
        "category": "image_bilingual",
        "expected_text": (
            "双语段落与标点识别样例 "
            "本测试图片基于 MinerU 4.5.3 与 ONNX Runtime 1.32.0 评估中文识别质量。常见全角标点包括逗号「，」、句号「。」和分号「；」，并混合出现英文版本号（如 Q8_0、v2.0）与括号注记。 "
            "在 16 GB 内存设备上，「本地优先」策略先执行快速预览，再按需触发高精度重排；所有推理产物均保留 normalized bbox 坐标，确保原文与重排视图严格同步。"
        ),
        "expected_headings": ["双语段落与标点识别样例"],
        "expected_key_terms": [
            "MinerU 4.5.3",
            "ONNX Runtime 1.32.0",
            "Q8_0",
            "v2.0",
            "normalized bbox",
            "「本地优先」",
            "「，」",
            "「。」",
            "「；」",
        ],
        "expected_reading_order": ["双语段落与标点识别样例", "MinerU 4.5.3", "normalized bbox"],
        "expected_table_cells": [],
        "expected_latex": [],
        "min_text_similarity": 0.90,
        "bbox_invariants": {"min_blocks": 2, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_09_html() -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: 6.2in 4.2in; margin: 0.45in; }}
  h1 {{ font-size: 16pt; margin-bottom: 10pt; }}
  p {{ font-size: 11.2pt; line-height: 1.65; margin: 0 0 10pt 0; }}
</style>
</head>
<body>
  <h1>Orientation Stress Test (90 deg)</h1>
  <p>This synthetic image is rotated 90 degrees clockwise to test whether the OCR pipeline detects page orientation and produces upright reading order.</p>
  <p>旋转校验文本：ROTATE-90-CHECK；预期关键词包含 Orientation 与 upright。</p>
</body>
</html>
"""
    gt = {
        "case_id": "09_img_rotated_90",
        "input": "inputs/09_img_rotated_90.png",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["en", "zh"],
        "has_text_layer": False,
        "category": "image_rotated_stress",
        "rotation_applied_deg": 90,
        "expected_text": (
            "Orientation Stress Test (90 deg) "
            "This synthetic image is rotated 90 degrees clockwise to test whether the OCR pipeline detects page orientation and produces upright reading order. "
            "旋转校验文本：ROTATE-90-CHECK；预期关键词包含 Orientation 与 upright。"
        ),
        "expected_headings": ["Orientation Stress Test (90 deg)"],
        "expected_key_terms": [
            "Orientation",
            "90 degrees clockwise",
            "upright",
            "ROTATE-90-CHECK",
        ],
        "expected_reading_order": ["Orientation Stress Test", "90 degrees clockwise", "ROTATE-90-CHECK"],
        "expected_table_cells": [],
        "expected_latex": [],
        "min_text_similarity": 0.50,
        "bbox_invariants": {"min_blocks": 1, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def build_case_10_html() -> tuple[str, dict[str, Any]]:
    doc_html = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  {BASE_CSS}
  @page {{ size: 6.2in 2.8in; margin: 0; }}
  body {{ background: #d8d8d8; color: #727272; padding: 0.38in 0.42in; min-height: 2.8in; }}
  h1 {{ font-size: 11pt; color: #6c6c6c; margin-bottom: 6pt; }}
  p {{ font-size: 8.8pt; line-height: 1.5; margin: 0 0 7pt 0; color: #727272; }}
</style>
</head>
<body>
  <h1>Low-Contrast Small Font Stress Case</h1>
  <p>This degraded paragraph uses small 9 pt typography with muted gray ink on a light gray background, compressed with JPEG quality 75 to approximate faded photocopies and aging textbook scans.</p>
  <p>Expected identifier: LOW-CONTRAST-75. Target metrics measure character error rate floor and graceful degradation rather than exact reconstruction.</p>
</body>
</html>
"""
    gt = {
        "case_id": "10_img_low_contrast_small",
        "input": "inputs/10_img_low_contrast_small.jpg",
        "license": LICENSE_TEXT,
        "pages": 1,
        "language": ["en"],
        "has_text_layer": False,
        "category": "image_low_contrast_stress",
        "jpeg_quality": 75,
        "expected_text": (
            "Low-Contrast Small Font Stress Case "
            "This degraded paragraph uses small 9 pt typography with muted gray ink on a light gray background, compressed with JPEG quality 75 to approximate faded photocopies and aging textbook scans. "
            "Expected identifier: LOW-CONTRAST-75. Target metrics measure character error rate floor and graceful degradation rather than exact reconstruction."
        ),
        "expected_headings": ["Low-Contrast Small Font Stress Case"],
        "expected_key_terms": [
            "9 pt",
            "JPEG quality 75",
            "LOW-CONTRAST-75",
            "character error rate",
        ],
        "expected_reading_order": ["Low-Contrast Small Font Stress Case", "JPEG quality 75", "LOW-CONTRAST-75"],
        "expected_table_cells": [],
        "expected_latex": [],
        "min_text_similarity": 0.50,
        "bbox_invariants": {"min_blocks": 1, "range": [0.0, 1.0], "require_positive_area": True},
    }
    return doc_html, gt


def add_subtle_scan_grain(img: Image.Image, seed: int, amplitude: int = 4) -> Image.Image:
    """Apply deterministic light Gaussian noise to simulate photocopy grain."""
    rng = np.random.default_rng(seed)
    arr = np.asarray(img.convert("RGB"), dtype=np.int16)
    noise = rng.integers(-amplitude, amplitude + 1, size=arr.shape, dtype=np.int16)
    clipped = np.clip(arr + noise, 0, 255).astype(np.uint8)
    return Image.fromarray(clipped, mode="RGB")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def generate_all(repo_root: Path, chrome_bin: str) -> None:
    random.seed(42)
    katex_dir = find_katex_dist(repo_root)
    base_dir = repo_root / "tests" / "ocr_cases"
    inputs_dir = base_dir / "inputs"
    gt_dir = base_dir / "gt"
    inputs_dir.mkdir(parents=True, exist_ok=True)
    gt_dir.mkdir(parents=True, exist_ok=True)

    manifest: list[dict[str, Any]] = []

    with tempfile.TemporaryDirectory(prefix="folio_ocr_gen_") as tmp:
        work_dir = Path(tmp)

        pdf_cases = [
            ("01_en_two_col_academic", lambda: build_case_01_html(katex_dir)),
            ("02_zh_en_bilingual", lambda: build_case_02_html(katex_dir)),
            ("04_multipage_reading_order", build_case_04_html),
        ]
        for cid, builder in pdf_cases:
            html_str, gt = builder()
            out_pdf = inputs_dir / f"{cid}.pdf"
            render_html_to_pdf(chrome_bin, html_str, out_pdf, work_dir, cid)
            pages, chars = extract_pdf_text_len(out_pdf)
            assert pages == gt["pages"], f"{cid}: expected {gt['pages']} pages, got {pages}"
            assert chars > 100, f"{cid}: expected embedded text layer, got {chars} chars"
            gt["embedded_text_chars"] = chars
            (gt_dir / f"{cid}.json").write_text(json.dumps(gt, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
            manifest.append({"case_id": cid, "file": f"inputs/{out_pdf.name}", "bytes": out_pdf.stat().st_size, "pages": pages, "text_chars": chars, "sha256": sha256_file(out_pdf), "category": gt["category"]})

        # 03: image-only rasterized PDF (ZERO embedded text layer)
        html_03, gt_03 = build_case_03_html()
        tmp_pdf_03 = work_dir / "03_src.pdf"
        render_html_to_pdf(chrome_bin, html_03, tmp_pdf_03, work_dir, "03_src")
        assert extract_pdf_text_len(tmp_pdf_03)[0] == 1, "03_src overflowed past 1 page"
        img_03 = pdf_page_to_image(tmp_pdf_03, dpi=150)
        img_03 = add_subtle_scan_grain(img_03, seed=3, amplitude=3)
        out_pdf_03 = inputs_dir / "03_scanned_en_zh_raster.pdf"
        wrap_image_in_pdf(img_03, out_pdf_03, dpi=150, jpeg_quality=80)
        pages_03, chars_03 = extract_pdf_text_len(out_pdf_03)
        assert pages_03 == 1 and chars_03 == 0, f"03_scanned_en_zh_raster must have 0 text chars, got {chars_03}"
        gt_03["embedded_text_chars"] = 0
        (gt_dir / "03_scanned_en_zh_raster.json").write_text(json.dumps(gt_03, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        manifest.append({"case_id": "03_scanned_en_zh_raster", "file": f"inputs/{out_pdf_03.name}", "bytes": out_pdf_03.stat().st_size, "pages": 1, "text_chars": 0, "sha256": sha256_file(out_pdf_03), "category": gt_03["category"]})

        # 05–08: crisp standalone PNGs
        png_cases = [
            ("05_img_clean_printed", build_case_05_html, 160, 48),
            ("06_img_math_block", lambda: build_case_06_html(katex_dir), 180, 48),
            ("07_img_table_grid", build_case_07_html, 160, 48),
            ("08_img_bilingual_para", build_case_08_html, 160, 64),
        ]
        for cid, builder, dpi, colors in png_cases:
            html_str, gt = builder()
            tmp_pdf = work_dir / f"{cid}.pdf"
            render_html_to_pdf(chrome_bin, html_str, tmp_pdf, work_dir, cid)
            assert extract_pdf_text_len(tmp_pdf)[0] == 1, f"{cid} overflowed past 1 page"
            img = pdf_page_to_image(tmp_pdf, dpi=dpi)
            out_png = inputs_dir / f"{cid}.png"
            save_compact_png(img, out_png, colors=colors)
            gt["image_size_px"] = [img.width, img.height]
            (gt_dir / f"{cid}.json").write_text(json.dumps(gt, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
            manifest.append({"case_id": cid, "file": f"inputs/{out_png.name}", "bytes": out_png.stat().st_size, "pages": 1, "text_chars": None, "sha256": sha256_file(out_png), "category": gt["category"]})

        # 09: 90° clockwise rotated image
        html_09, gt_09 = build_case_09_html()
        tmp_pdf_09 = work_dir / "09_src.pdf"
        render_html_to_pdf(chrome_bin, html_09, tmp_pdf_09, work_dir, "09_src")
        assert extract_pdf_text_len(tmp_pdf_09)[0] == 1, "09_src overflowed past 1 page"
        img_09 = pdf_page_to_image(tmp_pdf_09, dpi=160).rotate(-90, expand=True)
        out_png_09 = inputs_dir / "09_img_rotated_90.png"
        save_compact_png(img_09, out_png_09, colors=48)
        gt_09["image_size_px"] = [img_09.width, img_09.height]
        (gt_dir / "09_img_rotated_90.json").write_text(json.dumps(gt_09, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        manifest.append({"case_id": "09_img_rotated_90", "file": f"inputs/{out_png_09.name}", "bytes": out_png_09.stat().st_size, "pages": 1, "text_chars": None, "sha256": sha256_file(out_png_09), "category": gt_09["category"]})

        # 10: low-contrast small-font JPEG q=75
        html_10, gt_10 = build_case_10_html()
        tmp_pdf_10 = work_dir / "10_src.pdf"
        render_html_to_pdf(chrome_bin, html_10, tmp_pdf_10, work_dir, "10_src")
        assert extract_pdf_text_len(tmp_pdf_10)[0] == 1, "10_src overflowed past 1 page"
        img_10 = pdf_page_to_image(tmp_pdf_10, dpi=135).filter(ImageFilter.GaussianBlur(radius=0.35))
        img_10 = add_subtle_scan_grain(img_10, seed=10, amplitude=4)
        out_jpg_10 = inputs_dir / "10_img_low_contrast_small.jpg"
        img_10.convert("RGB").save(out_jpg_10, format="JPEG", quality=75, optimize=True)
        gt_10["image_size_px"] = [img_10.width, img_10.height]
        (gt_dir / "10_img_low_contrast_small.json").write_text(json.dumps(gt_10, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        manifest.append({"case_id": "10_img_low_contrast_small", "file": f"inputs/{out_jpg_10.name}", "bytes": out_jpg_10.stat().st_size, "pages": 1, "text_chars": None, "sha256": sha256_file(out_jpg_10), "category": gt_10["category"]})

    manifest.sort(key=lambda r: r["case_id"])
    total_bytes = sum(r["bytes"] for r in manifest)
    (base_dir / "manifest.json").write_text(
        json.dumps({"license": LICENSE_TEXT, "total_input_bytes": total_bytes, "cases": manifest}, indent=2) + "\n",
        encoding="utf-8",
    )

    print(f"Generated {len(manifest)} OCR test cases ({total_bytes:,} bytes / {total_bytes/1024:.1f} KiB):")
    for r in manifest:
        tc = f"text_chars={r['text_chars']}" if r["text_chars"] is not None else "image"
        print(f"  {r['case_id']:<28} {r['bytes']:>8,} B  pages={r['pages']}  {tc}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate CC0 synthetic OCR test dataset for folio-mac.")
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Path to folio-mac repository root.",
    )
    parser.add_argument("--chrome", type=str, default=None, help="Path to Google Chrome / Chromium binary.")
    args = parser.parse_args()

    chrome_bin = args.chrome or find_chrome()
    generate_all(args.repo_root.resolve(), chrome_bin)
    return 0


if __name__ == "__main__":
    sys.exit(main())
