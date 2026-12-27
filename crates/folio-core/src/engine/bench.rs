use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BenchError {
    #[error("无法解析基准日志: {0}")]
    Parse(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageTiming {
    pub stage: String,
    pub duration_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendBenchmarkReport {
    pub backend_id: String,
    pub model_label: String,
    pub quant: String,
    pub pages_tested: u32,
    pub total_ms: f64,
    pub pages_per_minute: f64,
    pub ttft_ms: f64,
    pub peak_unified_memory_mb: u32,
    pub stages: Vec<StageTiming>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkComparison {
    pub baseline_device: String,
    pub reports: Vec<BackendBenchmarkReport>,
    pub recommended_backend_id: Option<String>,
    pub reason: String,
}

/// Parse `MINERU_PROFILE_STAGES=1` output lines:
/// - Real MinerU 4.5.6 `mineru/utils/timing.py`: `MinerU stage: name=<stage>, elapsed_s=<float>, pid=<pid>`
/// - Real MinerU 4.5.6 `mineru/backend/analyze.py`: `model_list infer finished, file_suffix=<ext>, pages=<n>, cost=<float>s, speed=<float> page/s`
/// - Legacy/custom `[profile] name: 123.4ms`, `[stage] name: 1.2s`, and JSON objects (`{"stage":...,"duration_ms":...}`).
pub fn parse_mineru_profile_stages(raw: &str) -> Vec<StageTiming> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Real MinerU 4.5.6 stage_timer line (possibly prefixed with loguru metadata).
        if let Some(timing) = parse_mineru_45_stage_line(trimmed) {
            out.push(timing);
            continue;
        }
        // Real MinerU 4.5.6 infer summary line.
        if let Some(timing) = parse_mineru_45_infer_summary(trimmed) {
            out.push(timing);
            continue;
        }
        // JSON format: {"stage":"layout","duration_ms":420.5}
        if trimmed.starts_with('{') {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                let stage = val
                    .get("stage")
                    .or_else(|| val.get("name"))
                    .and_then(|v| v.as_str());
                let ms = val
                    .get("duration_ms")
                    .or_else(|| val.get("ms"))
                    .and_then(|v| v.as_f64());
                if let (Some(s), Some(d)) = (stage, ms) {
                    if d.is_finite() && d >= 0.0 {
                        out.push(StageTiming {
                            stage: s.to_string(),
                            duration_ms: d,
                        });
                        continue;
                    }
                }
            }
        }
        // Text format: [profile] layout: 420.5ms or [stage] mfr: 1.2s
        if let Some((left, right)) = trimmed.split_once(':') {
            let name = left
                .trim()
                .trim_start_matches("[profile]")
                .trim_start_matches("[stage]")
                .trim();
            let rhs = right.trim().to_ascii_lowercase();
            let num_opt = if let Some(s) = rhs.strip_suffix("ms") {
                s.trim().parse::<f64>().ok()
            } else if let Some(s) = rhs.strip_suffix('s') {
                s.trim().parse::<f64>().ok().map(|v| v * 1000.0)
            } else {
                None
            };
            if let Some(d) = num_opt {
                if !name.is_empty() && d.is_finite() && d >= 0.0 {
                    out.push(StageTiming {
                        stage: name.to_string(),
                        duration_ms: d,
                    });
                }
            }
        }
    }
    out
}

fn parse_mineru_45_stage_line(line: &str) -> Option<StageTiming> {
    const MARKER: &str = "MinerU stage:";
    let idx = line.find(MARKER)?;
    let rest = line[idx + MARKER.len()..].trim();
    let mut name: Option<String> = None;
    let mut elapsed_s: Option<f64> = None;
    for part in rest.split(',') {
        let kv = part.trim();
        if let Some(v) = kv.strip_prefix("name=") {
            let s = v.trim();
            if !s.is_empty() {
                name = Some(s.to_string());
            }
        } else if let Some(v) = kv.strip_prefix("elapsed_s=") {
            elapsed_s = v.trim().parse::<f64>().ok();
        }
    }
    let stage = name?;
    let sec = elapsed_s?;
    if !sec.is_finite() || sec < 0.0 {
        return None;
    }
    Some(StageTiming {
        stage,
        duration_ms: sec * 1000.0,
    })
}

fn parse_mineru_45_infer_summary(line: &str) -> Option<StageTiming> {
    const MARKER: &str = "model_list infer finished";
    let idx = line.find(MARKER)?;
    let rest = &line[idx + MARKER.len()..];
    let mut cost_s: Option<f64> = None;
    for part in rest.split(',') {
        let kv = part.trim();
        if let Some(v) = kv.strip_prefix("cost=") {
            let num = v.trim().strip_suffix('s').unwrap_or(v.trim()).trim();
            cost_s = num.parse::<f64>().ok();
        }
    }
    let sec = cost_s?;
    if !sec.is_finite() || sec < 0.0 {
        return None;
    }
    Some(StageTiming {
        stage: "model_list_infer".to_string(),
        duration_ms: sec * 1000.0,
    })
}

/// Build a comparison summary between `llama.cpp Metal Q8_0` and `mlx-vlm 8-bit`
/// under the 16GB M1 Pro safe application limit (`8704 MB`).
pub fn compare_backends(
    reports: Vec<BackendBenchmarkReport>,
    safe_limit_mb: u32,
) -> BenchmarkComparison {
    let eligible: Vec<&BackendBenchmarkReport> = reports
        .iter()
        .filter(|r| r.peak_unified_memory_mb <= safe_limit_mb && r.pages_per_minute > 0.0)
        .collect();

    if let Some(best) = eligible
        .into_iter()
        .max_by(|a, b| a.pages_per_minute.total_cmp(&b.pages_per_minute))
    {
        return BenchmarkComparison {
            baseline_device: "M1 Pro 16GB".to_string(),
            recommended_backend_id: Some(best.backend_id.clone()),
            reason: format!(
                "{} 在安全线 {} MB 内达到 {:.1} 页/分（峰值 {} MB，首包 {:.0} ms）。",
                best.model_label,
                safe_limit_mb,
                best.pages_per_minute,
                best.peak_unified_memory_mb,
                best.ttft_ms
            ),
            reports,
        };
    }

    BenchmarkComparison {
        baseline_device: "M1 Pro 16GB".to_string(),
        recommended_backend_id: None,
        reason: if reports.is_empty() {
            "尚无实机测量数据。请在 Apple Silicon Mac 上运行 MINERU_PROFILE_STAGES=1 采集。"
                .to_string()
        } else {
            format!(
                "全部样本均超过 {safe_limit_mb} MB 应用安全线，请降低并发窗口或改用 Q8_0 量化。"
            )
        },
        reports,
    }
}

/// Compute pages-per-minute from page count and total duration in milliseconds.
pub fn pages_per_minute(pages: u32, total_ms: f64) -> f64 {
    if pages == 0 || !total_ms.is_finite() || total_ms <= 0.0 {
        return 0.0;
    }
    (pages as f64) / (total_ms / 60_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_and_json_stage_timings() {
        let log = concat!(
            "[profile] layout: 420.5ms\n",
            "[stage] mfr: 1.2s\n",
            "{\"stage\":\"vlm\",\"duration_ms\":980.0}\n",
            "ignore unrelated line\n"
        );
        let stages = parse_mineru_profile_stages(log);
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0].stage, "layout");
        assert!((stages[0].duration_ms - 420.5).abs() < 1e-3);
        assert!((stages[1].duration_ms - 1200.0).abs() < 1e-3);
        assert_eq!(stages[2].stage, "vlm");
    }

    #[test]
    fn compare_backends_respects_safe_memory_limit() {
        let r_llama = BackendBenchmarkReport {
            backend_id: "llama_cpp_q8".into(),
            model_label: "llama.cpp Metal Q8_0".into(),
            quant: "Q8_0".into(),
            pages_tested: 16,
            total_ms: 48_000.0,
            pages_per_minute: pages_per_minute(16, 48_000.0),
            ttft_ms: 210.0,
            peak_unified_memory_mb: 4_180,
            stages: vec![],
        };
        let r_mlx = BackendBenchmarkReport {
            backend_id: "mlx_vlm_8bit".into(),
            model_label: "mlx-vlm 8-bit".into(),
            quant: "8bit".into(),
            pages_tested: 16,
            total_ms: 36_000.0,
            pages_per_minute: pages_per_minute(16, 36_000.0),
            ttft_ms: 170.0,
            peak_unified_memory_mb: 9_200,
            stages: vec![],
        };
        let cmp = compare_backends(vec![r_llama, r_mlx], 8_704);
        assert_eq!(cmp.recommended_backend_id.as_deref(), Some("llama_cpp_q8"));
    }

    #[test]
    fn parses_real_mineru_45_stage_and_summary_logs() {
        let log = concat!(
            "2026-12-26 14:10:01.234 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf_render, elapsed_s=0.125500, pid=4210\n",
            "MinerU stage: name=layout_detect, elapsed_s=1.430250, pid=4210\n",
            "2026-12-26 14:10:03.900 | INFO     | mineru.backend.analyze:_log_infer_performance:27 - model_list infer finished, file_suffix=pdf, pages=3, cost=2.665120s, speed=1.126 page/s\n",
            "MinerU stage: name=bad_negative, elapsed_s=-0.5, pid=4210\n",
            "MinerU stage: name=missing_elapsed, pid=4210\n",
            "unrelated info line: not a stage\n"
        );
        let stages = parse_mineru_profile_stages(log);
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0].stage, "pdf_render");
        assert!((stages[0].duration_ms - 125.5).abs() < 1e-3);
        assert_eq!(stages[1].stage, "layout_detect");
        assert!((stages[1].duration_ms - 1430.25).abs() < 1e-3);
        assert_eq!(stages[2].stage, "model_list_infer");
        assert!((stages[2].duration_ms - 2665.12).abs() < 1e-3);
    }
}
