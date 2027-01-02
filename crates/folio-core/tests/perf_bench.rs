//! Read-only performance and memory baseline benchmarks for `folio-core`.
//!
//! Run in release mode with single-threaded execution for stable RSS & wall-clock measurements:
//! ```bash
//! cargo test --release -p folio-core --test perf_bench -- --ignored --nocapture --test-threads=1
//! ```

use std::collections::HashSet;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use folio_core::engine::translate::{translate_blocks_cached_with, TranslationBackend};
use folio_core::{
    adler32, dark_filter_preserve_images, encode_png_rgba, encode_vector_f16_and_binary,
    extract_epub_chapter_at, extract_epub_chapters, hybrid_retrieve, parse_docvortex_middle_json,
    persist_parsed_document, repair_parsed_document_ocr_text, search_vectors_two_stage,
    BboxAligner, BlockType, BookRecord, DbHandle, DocumentBlock, EmbeddingRecord, EmbeddingSpace,
    HttpClient, InlineSpan, JobKind, JobPriority, JobSpec, MdxDictionary, NativeLineRect,
    NormalizedRect, ParseMode, ParseTier, ParsedDocument, ParsedPage, PriorityScheduler,
    TranslateBlockInput,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn current_rss_mb() -> f64 {
    let pid = std::process::id().to_string();
    let Ok(output) = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
    else {
        return 0.0;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let kib: f64 = text.trim().parse().unwrap_or(0.0);
    kib / 1024.0
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = (((samples.len() - 1) as f64) * p).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

fn ocr_cases_golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/ocr_cases/golden")
}

#[test]
#[ignore]
fn bench_01_parse_docvortex_middle_json() {
    let modes = [
        ("mineru_4_5_3_flash", "mineru_flash"),
        ("mineru_4_5_3_basic_auto", "mineru_basic_auto"),
        ("mineru_4_5_3_basic_ocr", "mineru_basic_ocr"),
    ];
    let cases = [
        "01_en_two_col_academic",
        "02_zh_en_bilingual",
        "03_scanned_en_zh_raster",
        "04_multipage_reading_order",
        "05_img_clean_printed",
        "06_img_math_block",
        "07_img_table_grid",
        "08_img_bilingual_para",
        "09_img_rotated_90",
        "10_img_low_contrast_small",
    ];

    let golden_root = ocr_cases_golden_dir();
    let mut payloads: Vec<(&str, &str, Vec<u8>)> = Vec::with_capacity(30);
    for (mode_dir, engine_id) in modes {
        for case_id in cases {
            let path = golden_root.join(mode_dir).join(format!("{case_id}.json"));
            let bytes = fs::read(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            payloads.push((case_id, engine_id, bytes));
        }
    }
    assert_eq!(payloads.len(), 30);

    let rss_before = current_rss_mb();
    let iterations = 100usize;
    let total_parses = iterations * payloads.len();
    let mut total_blocks = 0usize;

    let start = Instant::now();
    for _ in 0..iterations {
        for (case_id, engine_id, bytes) in &payloads {
            let doc = parse_docvortex_middle_json(case_id, engine_id, bytes).unwrap();
            total_blocks += doc.pages.iter().map(|p| p.blocks.len()).sum::<usize>();
            black_box(&doc);
        }
    }
    let elapsed = start.elapsed();
    let rss_after = current_rss_mb();
    let elapsed_ms = elapsed.as_secs_f64() * 1_000.0;
    let parses_per_sec = total_parses as f64 / elapsed.as_secs_f64().max(1e-9);

    println!(
        "[PERF] parse_docvortex_middle_json | parses={total_parses} blocks={total_blocks} | elapsed_ms={elapsed_ms:.2} | throughput={parses_per_sec:.1} docs/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}"
    );
}

#[tokio::test]
#[ignore]
async fn bench_02_persist_and_hybrid_retrieve() {
    let db = DbHandle::open_in_memory().unwrap();
    let book_id = "perf-book-500";
    db.upsert_book(BookRecord {
        id: book_id.into(),
        title: "Perf Synthetic Academic Volume".into(),
        authors_json: "[\"Folio Bench\"]".into(),
        file_path: "/tmp/perf.pdf".into(),
        file_sha256: "a".repeat(64),
        file_format: "pdf".into(),
        page_count: 25,
        last_page_idx: 0,
        parse_tier: "standard".into(),
        parse_mode: "auto".into(),
        engine_id: Some("mineru_local".into()),
        added_at: 1,
        updated_at: 1,
    })
    .await
    .unwrap();

    let topics = [
        "深度学习与注意力机制优化可以降低信息熵并提升局部重排精度",
        "梯度下降算法在大规模神经网络训练中结合动量与学习率衰减保持收敛",
        "版面检测模型 PP-DocLayoutV4 输出归一化坐标 bbox 并严格保持阅读顺序",
        "双阶段向量检索先以二值汉明距离粗召回，再使用半精度余弦相似度精确重排",
        "本地离线优先策略在 16GB 统一内存 Apple Silicon 上控制并发窗口为 1",
    ];
    let mut pages = Vec::with_capacity(25);
    for p in 0..25_u32 {
        let mut blocks = Vec::with_capacity(20);
        for b in 0..20_u32 {
            let idx = (p * 20 + b) as usize;
            let text = format!(
                "第 {} 页第 {} 段：{}。补充指标 latency={}ms，样本编号 CASE-{:04}，Transformer attention benchmark。",
                p + 1,
                b + 1,
                topics[idx % topics.len()],
                10 + (idx % 90),
                idx
            );
            blocks.push(DocumentBlock {
                id: format!("{book_id}-p{p}-b{b}"),
                page_idx: p,
                index: b,
                block_type: BlockType::Text,
                bbox: NormalizedRect::new(
                    0.08,
                    0.05 + (b as f32) * 0.04,
                    0.92,
                    0.08 + (b as f32) * 0.04,
                )
                .unwrap(),
                content_html: None,
                text,
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans: Vec::new(),
            });
        }
        pages.push(ParsedPage {
            page_idx: p,
            width_pt: Some(595.0),
            height_pt: Some(842.0),
            blocks,
        });
    }
    let doc = ParsedDocument {
        schema_version: "docvortex.middle 2.0".into(),
        doc_id: book_id.into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Auto,
        engine_id: "mineru_local".into(),
        pages,
    };
    let raw_json = serde_json::to_vec(&doc).unwrap();

    let rss_before = current_rss_mb();
    let t_persist = Instant::now();
    let stored = persist_parsed_document(&db, &doc, &raw_json).await.unwrap();
    let persist_ms = t_persist.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(stored, 500);

    let queries = [
        "注意力机制",
        "梯度下降算法",
        "PP-DocLayoutV4",
        "汉明距离",
        "统一内存",
        "CASE-0245",
        "Transformer attention",
        "阅读顺序",
        "学习率衰减",
        "余弦相似度",
    ];
    let query_runs = 200usize;
    let mut latencies_ms = Vec::with_capacity(query_runs);
    let mut total_hits = 0usize;

    let t_search = Instant::now();
    for i in 0..query_runs {
        let q = queries[i % queries.len()];
        let q_start = Instant::now();
        let hits = hybrid_retrieve(&db, Some(book_id.into()), q, None, 10)
            .await
            .unwrap();
        latencies_ms.push(q_start.elapsed().as_secs_f64() * 1_000.0);
        total_hits += hits.len();
        black_box(&hits);
    }
    let search_ms = t_search.elapsed().as_secs_f64() * 1_000.0;
    let rss_after = current_rss_mb();
    let p50 = percentile_ms(&mut latencies_ms, 0.50);
    let p95 = percentile_ms(&mut latencies_ms, 0.95);
    let qps = query_runs as f64 / (search_ms / 1_000.0).max(1e-9);

    println!(
        "[PERF] persist_parsed_document | blocks={stored} | elapsed_ms={persist_ms:.2} | throughput={:.1} blocks/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}",
        stored as f64 / (persist_ms / 1_000.0).max(1e-9)
    );
    println!(
        "[PERF] hybrid_retrieve | queries={query_runs} hits={total_hits} | elapsed_ms={search_ms:.2} | p50_ms={p50:.2} p95_ms={p95:.2} | throughput={qps:.1} q/s | rss_after_mb={rss_after:.2}"
    );
}

#[test]
#[ignore]
fn bench_03_dark_filter_and_encode_png() {
    let w = 1600usize;
    let h = 2000usize;
    let mut template = vec![255u8; w * h * 4];

    // Dark monochrome text lines across the page
    for row in (40..1400).step_by(32) {
        for dy in 0..8 {
            let y = row + dy;
            for x in 120..1480 {
                if (x / 10) % 7 != 0 {
                    let idx = (y * w + x) * 4;
                    template[idx] = 24;
                    template[idx + 1] = 24;
                    template[idx + 2] = 28;
                }
            }
        }
    }
    // Colorful figure region preserved by dark filter
    for y in 1450..1850 {
        for x in 300..1300 {
            let idx = (y * w + x) * 4;
            template[idx] = ((x * 3) % 255) as u8;
            template[idx + 1] = ((y * 5) % 255) as u8;
            template[idx + 2] = (((x + y) * 7) % 255) as u8;
        }
    }

    let tiles = 20usize;
    let rss_before = current_rss_mb();
    let mut peak_rss = rss_before;
    let mut dark_ms_total = 0.0_f64;
    let mut png_ms_total = 0.0_f64;
    let mut total_png_bytes = 0usize;

    let t_all = Instant::now();
    for _ in 0..tiles {
        let mut buf = template.clone();
        let t_dark = Instant::now();
        dark_filter_preserve_images(&mut buf, w, h);
        dark_ms_total += t_dark.elapsed().as_secs_f64() * 1_000.0;

        let t_png = Instant::now();
        let png = encode_png_rgba(&buf, w as u32, h as u32).unwrap();
        png_ms_total += t_png.elapsed().as_secs_f64() * 1_000.0;

        total_png_bytes += png.len();
        black_box(&png);
    }
    let total_ms = t_all.elapsed().as_secs_f64() * 1_000.0;
    let rss_after = current_rss_mb();
    peak_rss = peak_rss.max(rss_after);

    println!(
        "[PERF] dark_filter_and_encode_png | tiles={tiles} size={w}x{h} png_bytes={total_png_bytes} | total_ms={total_ms:.2} dark_ms={dark_ms_total:.2} png_ms={png_ms_total:.2} | throughput={:.2} tiles/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2} peak_rss_mb={peak_rss:.2}",
        tiles as f64 / (total_ms / 1_000.0).max(1e-9)
    );
}

#[test]
#[ignore]
fn bench_04_search_vectors_two_stage() {
    let dim = 768usize;
    let count = 10_000usize;
    let space = EmbeddingSpace {
        model_id: "bench-embed-768".into(),
        dim: dim as u32,
        space_version: 1,
    };

    let make_vec = |seed: u64| -> Vec<f32> {
        let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let mut v = Vec::with_capacity(dim);
        for _ in 0..dim {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let bits = ((state >> 32) as u32) as f32 / (u32::MAX as f32);
            v.push(bits * 2.0 - 1.0);
        }
        v
    };

    let mut entries: Vec<(EmbeddingRecord, String, u32)> = Vec::with_capacity(count);
    for i in 0..count {
        let vec = make_vec(i as u64 + 1);
        let (f16_blob, bin_blob) = encode_vector_f16_and_binary(&vec);
        entries.push((
            EmbeddingRecord {
                block_id: format!("blk-{i}"),
                embedding_model_id: space.model_id.clone(),
                dim: space.dim,
                space_version: space.space_version,
                f16_blob,
                bin_blob,
            },
            "bk-vec".into(),
            (i / 20) as u32,
        ));
    }
    let queries: Vec<Vec<f32>> = (0..100).map(|i| make_vec(100_000 + i)).collect();

    let rss_before = current_rss_mb();
    let mut latencies_ms = Vec::with_capacity(queries.len());
    let mut total_hits = 0usize;

    let t_start = Instant::now();
    for q in &queries {
        let t_q = Instant::now();
        let hits = search_vectors_two_stage(q, &entries, &space, 128, 20).unwrap();
        latencies_ms.push(t_q.elapsed().as_secs_f64() * 1_000.0);
        total_hits += hits.len();
        black_box(&hits);
    }
    let elapsed_ms = t_start.elapsed().as_secs_f64() * 1_000.0;
    let rss_after = current_rss_mb();
    let p50 = percentile_ms(&mut latencies_ms, 0.50);
    let p95 = percentile_ms(&mut latencies_ms, 0.95);
    let qps = queries.len() as f64 / (elapsed_ms / 1_000.0).max(1e-9);

    println!(
        "[PERF] search_vectors_two_stage | vectors={count} dim={dim} queries={} hits={total_hits} | elapsed_ms={elapsed_ms:.2} | p50_ms={p50:.2} p95_ms={p95:.2} | throughput={qps:.1} q/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}",
        queries.len()
    );
}

fn write_synthetic_epub(path: &Path, num_chapters: usize) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();
    zip.start_file("META-INF/container.xml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#,
    )
    .unwrap();

    let mut manifest = String::new();
    let mut spine = String::new();
    for i in 0..num_chapters {
        manifest.push_str(&format!(
            "<item id=\"c{i}\" href=\"text/ch{i}.xhtml\" media-type=\"application/xhtml+xml\"/>\n"
        ));
        spine.push_str(&format!("<itemref idref=\"c{i}\"/>\n"));
    }
    let opf = format!(
        "<?xml version=\"1.0\"?><package><manifest>{manifest}</manifest><spine>{spine}</spine></package>"
    );
    zip.start_file("OEBPS/content.opf", deflated).unwrap();
    zip.write_all(opf.as_bytes()).unwrap();

    for i in 0..num_chapters {
        let mut html = format!(
            "<html><head><title>Chapter {i}</title><style>body{{font-size:16px;color:#222;}} .note{{display:none;}}</style></head><body><style>.inline{{margin:0}}</style><script>console.log({i});</script><h1>第 {i} 章：合成测试章节</h1>"
        );
        for p in 0..30 {
            html.push_str(&format!(
                "<p class=\"p\">第 {i}-{p} 段：研究 <em>本地阅读</em> &amp; <strong>EPUB</strong> 抽取性能，比较 a &lt; b &amp; c &gt; d&nbsp;与公式表达。</p>"
            ));
        }
        html.push_str("</body></html>");
        zip.start_file(format!("OEBPS/text/ch{i}.xhtml"), deflated)
            .unwrap();
        zip.write_all(html.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
#[ignore]
fn bench_05_epub_extract_and_html_to_text() {
    let dir = std::env::temp_dir().join(format!("folio_perf_epub_{}", folio_core::new_uuid()));
    fs::create_dir_all(&dir).unwrap();
    let epub_path = dir.join("bench_50ch.epub");
    write_synthetic_epub(&epub_path, 50);

    let rss_before = current_rss_mb();
    let runs = 20usize;
    let mut total_chars = 0usize;

    let t_full = Instant::now();
    for _ in 0..runs {
        let chapters = extract_epub_chapters(&epub_path).unwrap();
        assert_eq!(chapters.len(), 50);
        total_chars += chapters.iter().map(|c| c.text.len()).sum::<usize>();
        black_box(&chapters);
    }
    let full_ms = t_full.elapsed().as_secs_f64() * 1_000.0;

    let single_runs = 200usize;
    let t_single = Instant::now();
    for i in 0..single_runs {
        let ch = extract_epub_chapter_at(&epub_path, (i % 50) as u32).unwrap();
        black_box(&ch);
    }
    let single_ms = t_single.elapsed().as_secs_f64() * 1_000.0;
    let rss_after = current_rss_mb();

    let _ = fs::remove_dir_all(&dir);

    println!(
        "[PERF] epub_extract_all | runs={runs} chapters={} text_bytes={total_chars} | elapsed_ms={full_ms:.2} | throughput={:.1} ch/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}",
        runs * 50,
        (runs * 50) as f64 / (full_ms / 1_000.0).max(1e-9)
    );
    println!(
        "[PERF] epub_extract_chapter_at | runs={single_runs} | elapsed_ms={single_ms:.2} | throughput={:.1} ch/s",
        single_runs as f64 / (single_ms / 1_000.0).max(1e-9)
    );
}

fn build_synthetic_mdx_v2(entries: &[(String, String)], block_entries: usize) -> Vec<u8> {
    let header_xml =
        "<Dictionary GeneratedByEngineVersion=\"2.0\" Encrypted=\"0\" Encoding=\"UTF-8\" Title=\"PerfDict\" />\0";
    let header_utf16: Vec<u8> = header_xml
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(&(header_utf16.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_utf16);
    out.extend_from_slice(&adler32(&header_utf16).to_le_bytes());

    let pack_zlib = |data: &[u8]| -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(data).unwrap();
        let payload = enc.finish().unwrap();
        let csum = adler32(data).to_be_bytes();
        let mut blk = Vec::with_capacity(8 + payload.len());
        blk.extend_from_slice(&2_u32.to_le_bytes());
        blk.extend_from_slice(&csum);
        blk.extend_from_slice(&payload);
        blk
    };

    // Split into multiple record blocks and key blocks for realistic MDX layout.
    let mut rec_blocks: Vec<(Vec<u8>, usize)> = Vec::new();
    let mut key_blocks: Vec<(Vec<u8>, usize, String, String, usize)> = Vec::new();
    let mut global_rec_offset = 0_u64;

    for chunk in entries.chunks(block_entries) {
        let mut rec_plain = Vec::new();
        let mut key_plain = Vec::new();
        for (word, html) in chunk {
            let off = global_rec_offset + rec_plain.len() as u64;
            rec_plain.extend_from_slice(html.as_bytes());
            rec_plain.push(0);
            key_plain.extend_from_slice(&off.to_be_bytes());
            key_plain.extend_from_slice(word.as_bytes());
            key_plain.push(0);
        }
        global_rec_offset += rec_plain.len() as u64;
        let rec_comp = pack_zlib(&rec_plain);
        rec_blocks.push((rec_comp, rec_plain.len()));

        let key_comp = pack_zlib(&key_plain);
        key_blocks.push((
            key_comp,
            key_plain.len(),
            chunk.first().unwrap().0.clone(),
            chunk.last().unwrap().0.clone(),
            chunk.len(),
        ));
    }

    let mut info_plain = Vec::new();
    let mut key_blocks_bytes = Vec::new();
    for (comp, decomp_len, first, last, count) in &key_blocks {
        info_plain.extend_from_slice(&(*count as u64).to_be_bytes());
        info_plain.extend_from_slice(&(first.len() as u16).to_be_bytes());
        info_plain.extend_from_slice(first.as_bytes());
        info_plain.push(0);
        info_plain.extend_from_slice(&(last.len() as u16).to_be_bytes());
        info_plain.extend_from_slice(last.as_bytes());
        info_plain.push(0);
        info_plain.extend_from_slice(&(comp.len() as u64).to_be_bytes());
        info_plain.extend_from_slice(&(*decomp_len as u64).to_be_bytes());
        key_blocks_bytes.extend_from_slice(comp);
    }
    let info_comp = pack_zlib(&info_plain);

    let mut kh = Vec::with_capacity(40);
    kh.extend_from_slice(&(key_blocks.len() as u64).to_be_bytes());
    kh.extend_from_slice(&(entries.len() as u64).to_be_bytes());
    kh.extend_from_slice(&(info_plain.len() as u64).to_be_bytes());
    kh.extend_from_slice(&(info_comp.len() as u64).to_be_bytes());
    kh.extend_from_slice(&(key_blocks_bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(&kh);
    out.extend_from_slice(&adler32(&kh).to_be_bytes());
    out.extend_from_slice(&info_comp);
    out.extend_from_slice(&key_blocks_bytes);

    let rec_info_size = (rec_blocks.len() * 16) as u64;
    let rec_data_size: u64 = rec_blocks.iter().map(|(c, _)| c.len() as u64).sum();
    out.extend_from_slice(&(rec_blocks.len() as u64).to_be_bytes());
    out.extend_from_slice(&(entries.len() as u64).to_be_bytes());
    out.extend_from_slice(&rec_info_size.to_be_bytes());
    out.extend_from_slice(&rec_data_size.to_be_bytes());
    for (comp, decomp_len) in &rec_blocks {
        out.extend_from_slice(&(comp.len() as u64).to_be_bytes());
        out.extend_from_slice(&(*decomp_len as u64).to_be_bytes());
    }
    for (comp, _) in &rec_blocks {
        out.extend_from_slice(comp);
    }
    out
}

#[test]
#[ignore]
fn bench_06_mdx_open_and_lookup() {
    let dir = std::env::temp_dir().join(format!("folio_perf_mdx_{}", folio_core::new_uuid()));
    fs::create_dir_all(&dir).unwrap();
    let mdx_path = dir.join("perf_10k.mdx");

    let count = 10_000usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let word = format!("term_{i:05}");
        let html = if i % 10 == 9 {
            format!("@@@LINK=term_{:05}", i - 1)
        } else {
            format!(
                "<div class=\"entry\"><b>{word}</b>: 学术词条释义与例句说明（编号 {i}）。</div>"
            )
        };
        entries.push((word, html));
    }
    fs::write(&mdx_path, build_synthetic_mdx_v2(&entries, 250)).unwrap();

    let rss_before = current_rss_mb();
    let open_runs = 5usize;
    let t_open = Instant::now();
    let mut dict = None;
    for _ in 0..open_runs {
        dict = Some(MdxDictionary::open(&mdx_path).unwrap());
    }
    let open_avg_ms = (t_open.elapsed().as_secs_f64() * 1_000.0) / open_runs as f64;
    let dict = dict.unwrap();
    assert_eq!(dict.entry_count(), count as u64);

    let lookup_runs = 5_000usize;
    let mut found = 0usize;
    let t_lookup = Instant::now();
    for i in 0..lookup_runs {
        let key = if i % 20 == 0 {
            format!("missing_{i}")
        } else {
            format!("TERM_{:05}", (i * 7) % count)
        };
        if let Some(hit) = dict.lookup(&key).unwrap() {
            found += 1;
            black_box(&hit);
        }
    }
    let lookup_ms = t_lookup.elapsed().as_secs_f64() * 1_000.0;
    let rss_after = current_rss_mb();
    drop(dict);
    let _ = fs::remove_dir_all(&dir);

    println!(
        "[PERF] mdx_open | entries={count} runs={open_runs} | avg_ms={open_avg_ms:.2} | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}"
    );
    println!(
        "[PERF] mdx_lookup | lookups={lookup_runs} hits={found} | elapsed_ms={lookup_ms:.2} | throughput={:.1} lookups/s",
        lookup_runs as f64 / (lookup_ms / 1_000.0).max(1e-9)
    );
}

#[tokio::test]
#[ignore]
async fn bench_07_translate_20_blocks_mock_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let http_requests = Arc::new(AtomicUsize::new(0));
    let http_bg = Arc::clone(&http_requests);
    let simulated_rtt_ms = 5_u64;

    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let req_counter = Arc::clone(&http_bg);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut chunk = [0u8; 1024];
                let header_end = loop {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos;
                            }
                            if buf.len() > 64 * 1024 {
                                return;
                            }
                        }
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]);
                let target = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let parsed = match url::Url::parse(&format!("http://localhost{target}")) {
                    Ok(u) => u,
                    Err(_) => return,
                };
                let query_text = parsed
                    .query_pairs()
                    .find(|(k, _)| k == "q")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();

                req_counter.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(simulated_rtt_ms)).await;

                let body = serde_json::json!([
                    [[format!("译:{query_text}"), query_text, null, null, 1]],
                    null,
                    "en"
                ])
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let mut blocks = Vec::with_capacity(20);
    for i in 0..20_u32 {
        let text = match i {
            // Two oversized blocks trigger multi-chunk Google query splitting with LaTeX intact.
            4 | 14 => {
                let mut long = format!(
                    "Section {i}: 本地离线优先与注意力机制优化可以降低信息熵。Consider energy $E=mc^2$ and phase $\\alpha + \\beta = \\gamma$. "
                );
                for s in 0..16 {
                    long.push_str(&format!(
                        "Sentence {s} compares latency across unified memory buffers while preserving LaTeX symbols; "
                    ));
                }
                long.push_str("Finally evaluate $$\\int_0^1 x^2\\,dx = \\frac{1}{3}$$.");
                long
            }
            _ if i % 2 == 0 => format!(
                "Paragraph {i}: Transformer attention reduces entropy under unified memory constraints, yielding $E=mc^2$ with error $\\epsilon_{{i}} < 0.01$ and 中文术语对齐。"
            ),
            _ => format!(
                "第 {i} 段：该实验在 16GB 统一内存主机上验证局部重排与公式保护，$\\alpha + \\beta = \\gamma$，并与 baseline latency 对比。"
            ),
        };
        blocks.push(TranslateBlockInput {
            block_id: format!("tr-blk-{i:02}"),
            page_idx: i / 10,
            text,
        });
    }

    let db = DbHandle::open_in_memory().unwrap();
    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let base_url = format!("http://{addr}/translate_a/single");

    let rss_before = current_rss_mb();
    let t_cold = Instant::now();
    let cold_res = translate_blocks_cached_with(
        &db,
        TranslationBackend::GoogleFree {
            base_url: &base_url,
        },
        &http,
        Some("perf-tr-book"),
        "auto",
        "zh-CN",
        "",
        true,
        blocks.clone(),
        CancellationToken::new(),
        false,
    )
    .await
    .unwrap();
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1_000.0;
    let cold_http_reqs = http_requests.load(Ordering::SeqCst);

    assert_eq!(cold_res.len(), 20);
    assert!(cold_res.iter().all(|r| !r.from_cache));
    assert!(cold_res.iter().all(|r| !r.shield_fallback));
    assert!(cold_res[0].translated_text.contains("$E=mc^2$"));
    assert!(cold_res[4]
        .translated_text
        .contains("$$\\int_0^1 x^2\\,dx = \\frac{1}{3}$$"));
    assert!(cold_http_reqs >= 22);

    let t_warm = Instant::now();
    let warm_res = translate_blocks_cached_with(
        &db,
        TranslationBackend::GoogleFree {
            base_url: &base_url,
        },
        &http,
        Some("perf-tr-book"),
        "auto",
        "zh-CN",
        "",
        true,
        blocks,
        CancellationToken::new(),
        false,
    )
    .await
    .unwrap();
    let warm_ms = t_warm.elapsed().as_secs_f64() * 1_000.0;
    let warm_http_reqs = http_requests.load(Ordering::SeqCst) - cold_http_reqs;
    let rss_after = current_rss_mb();
    srv.abort();

    assert_eq!(warm_res.len(), 20);
    assert!(warm_res.iter().all(|r| r.from_cache));
    assert_eq!(warm_http_reqs, 0);

    println!(
        "[PERF] translate_20_blocks_mock_http | blocks=20 simulated_rtt_ms={simulated_rtt_ms} cold_http_reqs={cold_http_reqs} warm_http_reqs={warm_http_reqs} | cold_ms={cold_ms:.2} warm_ms={warm_ms:.2} | cold_throughput={:.1} blk/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}",
        20.0 / (cold_ms / 1_000.0).max(1e-9)
    );
}

#[test]
#[ignore]
fn bench_08_postprocess_repair_and_align() {
    let page_count = 10_u32;
    let blocks_per_page = 20_u32;
    let mut pages = Vec::with_capacity(page_count as usize);
    let mut native_by_page = Vec::with_capacity(page_count as usize);

    for p in 0..page_count {
        let mut blocks = Vec::with_capacity(blocks_per_page as usize);
        let mut native_lines = Vec::with_capacity((blocks_per_page * 3) as usize);
        for b in 0..blocks_per_page {
            let right_col = b >= 10;
            let row = b % 10;
            let x0 = if right_col { 0.53 } else { 0.06 };
            let x1 = if right_col { 0.94 } else { 0.47 };
            let y0 = 0.06 + (row as f32) * 0.085;

            let (block_type, text, html, spans) = if b % 9 == 8 {
                (
                    BlockType::Equation,
                    "$$\\sum_{i=1}^n x_i^2 = \\sigma^2$$".to_string(),
                    None,
                    Vec::new(),
                )
            } else if b % 2 == 0 {
                let t = format!(
                    "第 {} 页第 {} 段:研究表明,算法精度提升了 12.5%;然而 (test) 需要进一步优化. 详见 https://example.org/api/v1?a=1&b=2 与 `foo(bar);` 以及 $x_i = \\sum_{{j=1}}^n w_{{ij}} a_j$!",
                    p + 1,
                    b + 1
                );
                let h = format!(
                    "<p>第 {} 页第 {} 段:研究表明,算法精度提升了 12.5%; <code>foo(bar);</code></p>",
                    p + 1,
                    b + 1
                );
                let sp = vec![
                    InlineSpan::Text {
                        content: format!("第 {} 页第 {} 段:研究表明,精度稳定;", p + 1, b + 1),
                        styles: Vec::new(),
                    },
                    InlineSpan::EquationInline {
                        content: "x_i = w_{ij} a_j".to_string(),
                    },
                    InlineSpan::Hyperlink {
                        url: "https://example.org/doc".to_string(),
                        content: vec![InlineSpan::Text {
                            content: "参考链接(see ref).".to_string(),
                            styles: Vec::new(),
                        }],
                    },
                ];
                (BlockType::Text, t, Some(h), sp)
            } else {
                let t = format!(
                    "Section {}.{} reports bilingual alignment for Transformer attention: 中文术语与 Latin identifier foo_bar_baz, latency 18.4ms; formula $\\lambda_k > 0$ remains valid.",
                    p + 1,
                    b + 1
                );
                let h = format!("<p>{t}</p>");
                (BlockType::Text, t, Some(h), Vec::new())
            };

            blocks.push(DocumentBlock {
                id: format!("pp-p{p}-b{b}"),
                page_idx: p,
                index: b,
                block_type,
                // Start with intentionally perturbed bboxes so BboxAligner performs real alignment.
                bbox: NormalizedRect::new(0.0, 0.0, 1.0, 1.0).unwrap(),
                content_html: html,
                text: text.clone(),
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans,
            });

            // Split text into 3 synthetic native line rects per block.
            let chars: Vec<char> = text.chars().collect();
            let step = (chars.len() / 3).max(1);
            for l in 0..3 {
                let lo = (l * step).min(chars.len());
                let hi = if l == 2 {
                    chars.len()
                } else {
                    ((l + 1) * step).min(chars.len())
                };
                if lo >= hi {
                    continue;
                }
                let ly0 = y0 + (l as f32) * 0.022;
                native_lines.push(NativeLineRect {
                    text: chars[lo..hi].iter().collect(),
                    bbox: NormalizedRect::new(x0, ly0, x1, (ly0 + 0.02).min(0.99)).unwrap(),
                });
            }
        }
        pages.push(ParsedPage {
            page_idx: p,
            width_pt: Some(595.0),
            height_pt: Some(842.0),
            blocks,
        });
        native_by_page.push(native_lines);
    }

    let template = ParsedDocument {
        schema_version: "docvortex.middle 2.0".into(),
        doc_id: "perf-postprocess".into(),
        tier: ParseTier::Standard,
        parse_mode: ParseMode::Auto,
        engine_id: "mineru_local".into(),
        pages,
    };

    let iterations = 50_usize;
    let rss_before = current_rss_mb();
    let mut repair_ms_total = 0.0_f64;
    let mut align_ms_total = 0.0_f64;
    let mut total_aligned = 0_usize;

    for _ in 0..iterations {
        let mut doc = template.clone();

        let t_repair = Instant::now();
        repair_parsed_document_ocr_text(&mut doc);
        repair_ms_total += t_repair.elapsed().as_secs_f64() * 1_000.0;

        let t_align = Instant::now();
        for (idx, page) in doc.pages.iter_mut().enumerate() {
            total_aligned += BboxAligner::align_blocks(&mut page.blocks, &native_by_page[idx]);
        }
        align_ms_total += t_align.elapsed().as_secs_f64() * 1_000.0;

        black_box(&doc);
    }

    let total_ms = repair_ms_total + align_ms_total;
    let rss_after = current_rss_mb();
    let total_pages = (iterations * page_count as usize) as f64;
    assert!(total_aligned > 0);

    println!(
        "[PERF] postprocess_repair_and_align | iterations={iterations} pages={page_count} blocks_per_iter={} aligned={total_aligned} | total_ms={total_ms:.2} repair_ms={repair_ms_total:.2} align_ms={align_ms_total:.2} | throughput={:.1} pages/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}",
        page_count * blocks_per_page,
        total_pages / (total_ms / 1_000.0).max(1e-9)
    );
}

#[test]
#[ignore]
fn bench_09_scheduler_500p_enqueue() {
    let iterations = 20_usize;
    let unique_pages = 500_u32;
    let dup_submits = 100_u32;
    let priorities = [
        JobPriority::P0Interactive,
        JobPriority::P1VisiblePage,
        JobPriority::P2AdjacentPreload,
        JobPriority::P3BackgroundIndex,
    ];
    let kinds = [
        JobKind::FlashPreIndex,
        JobKind::StandardRefine,
        JobKind::AdvancedRefine,
    ];

    let rss_before = current_rss_mb();
    let mut submit_ms_total = 0.0_f64;
    let mut claim_ms_total = 0.0_f64;
    let mut total_claimed = 0_usize;

    for _ in 0..iterations {
        let scheduler = PriorityScheduler::new(4);

        let t_submit = Instant::now();
        for p in 0..unique_pages {
            let prio = priorities[(p as usize) % priorities.len()];
            let kind = kinds[(p as usize) % kinds.len()];
            scheduler.submit(JobSpec {
                book_id: "perf-book-500p".into(),
                page_idx: Some(p),
                priority: prio,
                kind,
                tier: Some(ParseTier::Standard),
                engine_id: "mineru_local".into(),
                label: format!("page-{p}"),
            });
        }
        // Submit 100 duplicate entries with upgraded priorities to exercise dedup + upgrade path.
        for d in 0..dup_submits {
            let p = (d * 5) % unique_pages;
            let upgraded = if d % 2 == 0 {
                JobPriority::P0Interactive
            } else {
                JobPriority::P1VisiblePage
            };
            scheduler.submit(JobSpec {
                book_id: "perf-book-500p".into(),
                page_idx: Some(p),
                priority: upgraded,
                kind: JobKind::StandardRefine,
                tier: Some(ParseTier::Standard),
                engine_id: "mineru_local".into(),
                label: format!("dup-page-{p}"),
            });
        }
        submit_ms_total += t_submit.elapsed().as_secs_f64() * 1_000.0;

        let mut prev_prio = JobPriority::P0Interactive;
        let mut seen_pages = HashSet::with_capacity(unique_pages as usize);
        let t_claim = Instant::now();
        while let Some(lease) = scheduler.try_claim_next_leased() {
            assert!(
                lease.snapshot.priority >= prev_prio,
                "scheduler claimed out of priority order: {:?} after {:?}",
                lease.snapshot.priority,
                prev_prio
            );
            prev_prio = lease.snapshot.priority;
            if let Some(p) = lease.snapshot.page_idx {
                seen_pages.insert(p);
            }
            lease.mark_completed();
            total_claimed += 1;
        }
        claim_ms_total += t_claim.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(seen_pages.len(), unique_pages as usize);
    }

    let total_ms = submit_ms_total + claim_ms_total;
    let rss_after = current_rss_mb();
    let total_submits = (iterations * (unique_pages + dup_submits) as usize) as f64;
    assert_eq!(total_claimed, iterations * unique_pages as usize);

    println!(
        "[PERF] scheduler_500p_enqueue | iterations={iterations} unique_pages={unique_pages} dup_submits={dup_submits} claimed={total_claimed} | total_ms={total_ms:.2} submit_ms={submit_ms_total:.2} claim_ms={claim_ms_total:.2} | submit_throughput={:.1} submits/s | rss_before_mb={rss_before:.2} rss_after_mb={rss_after:.2}",
        total_submits / (submit_ms_total / 1_000.0).max(1e-9)
    );
}
