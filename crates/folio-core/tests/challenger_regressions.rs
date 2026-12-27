use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use folio_core::{
    adler32, default_app_settings, download_verified_file_with_progress,
    effective_mineru_tier_ceiling, list_hf_repo_files, provider_presets,
    repair_parsed_document_from_native, repair_parsed_document_ocr_text,
    resolve_install_command_spec, sync_mineru_packs_from_sources, AnthropicDriver, BlockType,
    BookRecord, ChatMessage, ChatRequest, ChatRole, DbError, DbHandle, DocumentBlock, HttpClient,
    InlineSpan, JobKind, JobPriority, JobSpec, LlmGateway, MdxDictionary, MinerULaunchConfig,
    MinerUManager, MinerUPackChoice, MinerUV1Driver, ModelHubError, ModelSource, NormalizedRect,
    ParseMode, ParseTier, ParsedBlockRow, ParsedDocument, ParsedPage, PriorityScheduler,
    PypiMirror,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;

static ENV_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "folio_challenger_{prefix}_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create isolated temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct EnvGuard {
    saved: Vec<(String, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn capture(keys: &[&str]) -> Self {
        let saved = keys
            .iter()
            .map(|k| ((*k).to_string(), std::env::var_os(k)))
            .collect();
        Self { saved }
    }

    fn set(&self, key: &str, val: impl AsRef<std::ffi::OsStr>) {
        std::env::set_var(key, val);
    }

    fn remove(&self, key: &str) {
        std::env::remove_var(key);
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.saved.drain(..) {
            match v {
                Some(val) => std::env::set_var(&k, val),
                None => std::env::remove_var(&k),
            }
        }
    }
}

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// =============================================================================
// 1. Python / `uv` & Install Plan Boundary Probes (`setup.rs`)
// =============================================================================

#[cfg(unix)]
#[test]
fn probe_setup_finder_path_spaces_quotes_broken_symlinks_and_mirrors() {
    use std::os::unix::fs::PermissionsExt;

    let _lock = ENV_LOCK.blocking_lock();
    let _env = EnvGuard::capture(&["PATH", "HOME", "MINERU_HOME"]);

    let tmp = TempDirGuard::new("setup_plan");
    let fake_home = tmp.path().join("home");
    let tricky_bin = tmp.path().join("O'Connor $(echo PWNED) dir").join("bin");
    let bad_bin = tmp.path().join("bad_py").join("bin");
    let venv_bin = fake_home.join("mineru-venv").join("bin");
    let local_bin = fake_home.join(".local").join("bin");
    let miniforge_bin = fake_home.join("miniforge3").join("bin");
    for d in [&tricky_bin, &bad_bin, &venv_bin, &local_bin, &miniforge_bin] {
        std::fs::create_dir_all(d).unwrap();
    }

    // Broken symlink, non-executable file, unsupported 3.10 & 3.15, and target venv 3.12 (must be excluded)
    std::os::unix::fs::symlink("/nonexistent/folio/py312", bad_bin.join("python3.12")).unwrap();
    std::fs::write(bad_bin.join("python3.11"), "#!/bin/sh\necho '3.11.9'\n").unwrap();
    std::fs::set_permissions(
        bad_bin.join("python3.11"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    write_exec_script(&bad_bin.join("python3"), "#!/bin/sh\necho '3.15.3'\n");
    write_exec_script(&bad_bin.join("python"), "#!/bin/sh\necho '3.10.14'\n");
    write_exec_script(&venv_bin.join("python3.12"), "#!/bin/sh\necho '3.12.9'\n");
    write_exec_script(&local_bin.join("uv"), "#!/bin/sh\nexit 0\n");

    // 1) Pure Finder PATH: must discover a host Python 3.12 (either a higher-priority
    //    system 3.12 such as `/usr/local/bin/python3.12` on CI runners, or our simulated
    //    `$HOME/miniforge3/bin/python3.12`) and `uv` (system or `$HOME/.local/bin/uv`),
    //    while never picking `~/mineru-venv`.
    write_exec_script(
        &miniforge_bin.join("python3.12"),
        "#!/bin/sh\necho '3.12.12'\n",
    );
    write_exec_script(
        &miniforge_bin.join("python3.14"),
        "#!/bin/sh\necho '3.14.11'\n",
    );
    _env.set("HOME", &fake_home);
    _env.set("MINERU_HOME", tmp.path().join("mineru_home"));
    _env.set("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");

    let higher_priority_sys_dirs = [
        Path::new("/usr/bin"),
        Path::new("/bin"),
        Path::new("/usr/sbin"),
        Path::new("/sbin"),
        Path::new("/opt/homebrew/bin"),
        Path::new("/usr/local/bin"),
    ];
    let is_exec = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    };
    let expected_sys_py312 = higher_priority_sys_dirs.iter().find_map(|dir| {
        let cand = dir.join("python3.12");
        if !is_exec(&cand) {
            return None;
        }
        let out = Command::new(&cand)
            .args([
                "-c",
                "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}.{sys.version_info[2]}')",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let ver = String::from_utf8(out.stdout).ok()?;
        ver.trim().starts_with("3.12.").then_some(cand)
    });
    let expected_sys_uv = higher_priority_sys_dirs
        .iter()
        .map(|dir| dir.join("uv"))
        .find(|cand| is_exec(cand));

    let finder_plan = resolve_install_command_spec(PypiMirror::Aliyun);
    assert!(finder_plan.python_ok, "Finder PATH must find host 3.12");
    let found_py = finder_plan
        .python_bin
        .as_deref()
        .expect("Finder PATH must resolve python_bin");
    assert!(
        found_py.is_absolute(),
        "python_bin must be absolute: {found_py:?}"
    );
    assert!(
        !found_py.starts_with(fake_home.join("mineru-venv")),
        "python_bin must never reside inside target mineru-venv: {found_py:?}"
    );
    assert!(
        finder_plan
            .python_version
            .as_deref()
            .is_some_and(|v| v.starts_with("3.12.")),
        "Finder PATH must select Python 3.12.*, got {:?}",
        finder_plan.python_version
    );
    match expected_sys_py312 {
        Some(sys_py) => assert_eq!(found_py, sys_py.as_path()),
        None => {
            assert_eq!(found_py, miniforge_bin.join("python3.12").as_path());
            assert_eq!(finder_plan.python_version.as_deref(), Some("3.12.12"));
        }
    }

    let found_uv = finder_plan
        .uv_bin
        .as_deref()
        .expect("Finder PATH must resolve uv_bin");
    assert!(
        found_uv.is_absolute(),
        "uv_bin must be absolute: {found_uv:?}"
    );
    assert!(
        !found_uv.starts_with(fake_home.join("mineru-venv")),
        "uv_bin must never reside inside target mineru-venv: {found_uv:?}"
    );
    match expected_sys_uv {
        Some(sys_uv) => assert_eq!(found_uv, sys_uv.as_path()),
        None => assert_eq!(found_uv, local_bin.join("uv").as_path()),
    }

    // 2) Path with spaces, single quote, and shell metacharacters `$(...)` ahead in PATH:
    let tricky_py = tricky_bin.join("python3.12");
    write_exec_script(&tricky_py, "#!/bin/sh\necho '3.12.10'\n");
    let custom_path = std::env::join_paths([
        venv_bin.as_path(),
        bad_bin.as_path(),
        tricky_bin.as_path(),
        Path::new("/usr/bin"),
        Path::new("/bin"),
    ])
    .unwrap();
    _env.set("PATH", &custom_path);

    for (mirror, expected_flag) in [
        (
            PypiMirror::Aliyun,
            Some("-i https://mirrors.aliyun.com/pypi/simple"),
        ),
        (
            PypiMirror::Tsinghua,
            Some("-i https://pypi.tuna.tsinghua.edu.cn/simple"),
        ),
        (PypiMirror::Official, None),
    ] {
        let plan = resolve_install_command_spec(mirror);
        assert!(plan.python_ok);
        assert_eq!(plan.python_bin.as_deref(), Some(tricky_py.as_path()));
        assert!(
            plan.shell_command.contains("--clear"),
            "missing --clear: {}",
            plan.shell_command
        );
        assert!(
            plan.shell_command.contains("--no-python-downloads"),
            "missing --no-python-downloads: {}",
            plan.shell_command
        );
        assert!(
            plan.shell_command.contains("-U mineru==4.5.6"),
            "missing mineru==4.5.6: {}",
            plan.shell_command
        );
        match expected_flag {
            Some(flag) => assert!(
                plan.shell_command.contains(flag),
                "mirror {mirror:?} missing {flag}: {}",
                plan.shell_command
            ),
            None => assert!(
                !plan.shell_command.contains(" -i "),
                "Official mirror must omit -i: {}",
                plan.shell_command
            ),
        }

        // Verify valid POSIX shell syntax (`sh -n`)
        let syntax = Command::new("/bin/sh")
            .args(["-n", "-c", &plan.shell_command])
            .status()
            .unwrap();
        assert!(
            syntax.success(),
            "shell_command failed POSIX syntax check: {}",
            plan.shell_command
        );

        // Extract `--python <arg> --no-python-downloads` and expand via `/bin/sh`
        // to prove zero command injection / word splitting.
        let after_py = plan
            .shell_command
            .split("--python ")
            .nth(1)
            .expect("--python token");
        let quoted_py = after_py
            .split(" --no-python-downloads")
            .next()
            .expect("quoted py arg");
        let expanded = Command::new("/bin/sh")
            .args(["-c", &format!("printf '%s' {quoted_py}")])
            .output()
            .unwrap();
        assert!(expanded.status.success());
        assert_eq!(
            String::from_utf8_lossy(&expanded.stdout),
            tricky_py.display().to_string(),
            "POSIX shell quoting did not round-trip path safely"
        );
    }
}

#[cfg(unix)]
#[test]
fn probe_setup_target_venv_symlink_alias_exclusion_bug() {
    let _lock = ENV_LOCK.blocking_lock();
    let _env = EnvGuard::capture(&["PATH", "HOME", "MINERU_HOME"]);

    let tmp = TempDirGuard::new("setup_venv_alias");
    let real_home = tmp.path().join("real_home");
    let link_home = tmp.path().join("link_home");
    let external_py_dir = tmp.path().join("external_host_py");
    let venv_dir = real_home.join("mineru-venv");
    let venv_bin = venv_dir.join("bin");
    std::fs::create_dir_all(&venv_bin).unwrap();
    std::fs::create_dir_all(&external_py_dir).unwrap();
    std::os::unix::fs::symlink(&real_home, &link_home).unwrap();

    // External base Python 3.12 (not on PATH), symlinked from inside `mineru-venv/bin/python3.12`
    // exactly how `uv venv` / `python -m venv` creates venv interpreter symlinks on macOS.
    let ext_py = external_py_dir.join("python3.12");
    write_exec_script(&ext_py, "#!/bin/sh\necho '3.12.12'\n");
    let venv_py_symlink = venv_bin.join("python3.12");
    std::os::unix::fs::symlink(&ext_py, &venv_py_symlink).unwrap();

    // HOME points through symlink `link_home`, while PATH contains canonical `real_home/mineru-venv/bin`.
    _env.set("HOME", &link_home);
    _env.set("MINERU_HOME", tmp.path().join("mineru_home"));
    let path_val = std::env::join_paths([venv_bin.as_path(), Path::new("/usr/bin")]).unwrap();
    _env.set("PATH", &path_val);

    let plan = resolve_install_command_spec(PypiMirror::Aliyun);
    let canon_venv = std::fs::canonicalize(&venv_dir).unwrap();
    if let Some(ref picked) = plan.python_bin {
        let picked_parent_canon = picked
            .parent()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .unwrap_or_else(|| picked.clone());
        assert!(
            !picked_parent_canon.starts_with(&canon_venv),
            "BUG: resolve_install_command_spec selected interpreter inside target mineru-venv \
             ({picked:?}, canonical parent {picked_parent_canon:?} inside {canon_venv:?}); \
             `--clear` will delete this interpreter before recreating the venv!"
        );
    }
}

// =============================================================================
// 2. Exhaustive Tier Ceiling Truth Table (`mineru.rs`)
// =============================================================================

#[test]
fn probe_effective_mineru_tier_ceiling_exhaustive_768_truth_table() {
    let tiers = [
        ParseTier::Flash,
        ParseTier::Basic,
        ParseTier::Standard,
        ParseTier::Advanced,
    ];
    let pack_choices = [
        MinerUPackChoice::Recommended,
        MinerUPackChoice::SmallOnly,
        MinerUPackChoice::Later,
    ];
    let bools = [false, true];

    let mut total_cases = 0usize;
    for pack_choice in pack_choices {
        for vlm_installed in bools {
            for small_installed in bools {
                for has_external_vlm_url in bools {
                    for offline_lock in bools {
                        for default_tier in tiers {
                            for engine_ceiling in tiers {
                                total_cases += 1;
                                let requested = engine_ceiling.max(default_tier);
                                let actual = effective_mineru_tier_ceiling(
                                    engine_ceiling,
                                    default_tier,
                                    pack_choice,
                                    vlm_installed,
                                    small_installed,
                                    has_external_vlm_url,
                                    offline_lock,
                                );

                                // Invariant 1: Never exceeds max(engine_ceiling, default_tier)
                                assert!(
                                    actual <= requested,
                                    "exceeded requested {requested:?}: got {actual:?}"
                                );

                                // Invariant 2: SmallOnly or offline without VLM and without external VLM
                                // MUST NEVER escalate to Standard or Advanced.
                                let restricted = !has_external_vlm_url
                                    && !vlm_installed
                                    && (pack_choice == MinerUPackChoice::SmallOnly || offline_lock);
                                if restricted {
                                    assert!(
                                        actual <= ParseTier::Basic,
                                        "illegal escalation to {actual:?} for pack={pack_choice:?}, \
                                         vlm={vlm_installed}, small={small_installed}, ext_vlm={has_external_vlm_url}, \
                                         offline={offline_lock}, default={default_tier:?}, engine={engine_ceiling:?}"
                                    );
                                    if !small_installed {
                                        assert_eq!(
                                            actual,
                                            ParseTier::Flash,
                                            "must degrade to Flash when small pack is absent"
                                        );
                                    } else {
                                        assert_eq!(actual, requested.min(ParseTier::Basic));
                                    }
                                } else {
                                    // Invariant 3: External VLM, installed VLM, or online Recommended/Later
                                    // allows preserving requested ceiling (including Standard/Advanced).
                                    assert_eq!(
                                        actual, requested,
                                        "unexpected cap {actual:?} != {requested:?} when unrestricted \
                                         (pack={pack_choice:?}, vlm={vlm_installed}, ext_vlm={has_external_vlm_url}, offline={offline_lock})"
                                    );
                                }

                                // Invariant 4: Monotonicity under offline_lock & external VLM
                                let with_offline = effective_mineru_tier_ceiling(
                                    engine_ceiling,
                                    default_tier,
                                    pack_choice,
                                    vlm_installed,
                                    small_installed,
                                    has_external_vlm_url,
                                    true,
                                );
                                let without_offline = effective_mineru_tier_ceiling(
                                    engine_ceiling,
                                    default_tier,
                                    pack_choice,
                                    vlm_installed,
                                    small_installed,
                                    has_external_vlm_url,
                                    false,
                                );
                                assert!(with_offline <= without_offline);

                                let with_ext_vlm = effective_mineru_tier_ceiling(
                                    engine_ceiling,
                                    default_tier,
                                    pack_choice,
                                    vlm_installed,
                                    small_installed,
                                    true,
                                    offline_lock,
                                );
                                assert!(actual <= with_ext_vlm);
                                assert_eq!(with_ext_vlm, requested);
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(total_cases, 768);
}

// =============================================================================
// 3. Real HTTP / Provider Boundaries & Timeouts (`llm.rs`, `ocr.rs`, `model_hub.rs`)
// =============================================================================

#[tokio::test]
async fn probe_anthropic_driver_includes_v1_prefix_for_messages_and_models() {
    let profile = provider_presets()
        .into_iter()
        .find(|p| p.id == "anthropic")
        .expect("built-in anthropic preset");
    assert_eq!(profile.base_url, "https://api.anthropic.com");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let paths_bg = Arc::clone(&captured_paths);

    // Expect 6 requests: 3 against `http://{addr}` (preset shape) + 3 against `http://{addr}/v1`
    let server = tokio::spawn(async move {
        for _ in 0..6 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("").to_string();
            let req_path = first_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_string();
            paths_bg.lock().unwrap().push(first_line.clone());

            let (status, content_type, body) = match req_path.as_str() {
                "/v1/messages" => {
                    if req.contains("\"stream\":true") {
                        (
                            "200 OK",
                            "text/event-stream",
                            concat!(
                                "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"ok\"}}\n\n",
                                "data: {\"type\":\"message_stop\"}\n\n"
                            )
                            .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            "application/json",
                            r#"{"model":"claude-sonnet-5-6","content":[{"type":"text","text":"hello"}],"usage":{"input_tokens":3,"output_tokens":2}}"#.to_string(),
                        )
                    }
                }
                "/v1/models" => (
                    "200 OK",
                    "application/json",
                    r#"{"data":[{"id":"claude-sonnet-5-6"}]}"#.to_string(),
                ),
                _ => (
                    "404 Not Found",
                    "application/json",
                    format!(
                        r#"{{"type":"error","error":{{"type":"not_found_error","message":"Invalid path {req_path}"}}}}"#
                    ),
                ),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

    // Round 1: base URL without `/v1` (matches built-in `https://api.anthropic.com`)
    let mut drv_origin = AnthropicDriver::new(profile.clone(), Some("sk-ant-test".into()));
    drv_origin.base_url_override = Some(format!("http://{addr}"));
    let req = ChatRequest::simple(
        "claude-sonnet-5-6",
        vec![ChatMessage::text(ChatRole::User, "ping")],
    );
    let c1 = drv_origin
        .complete(req.clone(), &http, CancellationToken::new())
        .await;
    let (tx1, _rx1) = mpsc::channel(8);
    let s1 = drv_origin
        .stream_chat(req.clone(), &http, tx1, CancellationToken::new())
        .await;
    let m1 = drv_origin.list_models(&http).await;

    // Round 2: base URL already ending in `/v1` (must NOT double-prefix `/v1/v1/...`)
    let mut drv_v1 = AnthropicDriver::new(profile, Some("sk-ant-test".into()));
    drv_v1.base_url_override = Some(format!("http://{addr}/v1"));
    let c2 = drv_v1
        .complete(req.clone(), &http, CancellationToken::new())
        .await;
    let (tx2, _rx2) = mpsc::channel(8);
    let s2 = drv_v1
        .stream_chat(req, &http, tx2, CancellationToken::new())
        .await;
    let m2 = drv_v1.list_models(&http).await;

    server.await.unwrap();
    let recorded = captured_paths.lock().unwrap().clone();

    assert_eq!(
        recorded,
        vec![
            "POST /v1/messages HTTP/1.1",
            "POST /v1/messages HTTP/1.1",
            "GET /v1/models HTTP/1.1",
            "POST /v1/messages HTTP/1.1",
            "POST /v1/messages HTTP/1.1",
            "GET /v1/models HTTP/1.1",
        ],
        "BUG: AnthropicDriver path mismatch (omitted `/v1/` on origin base URL or double-prefixed `/v1/`): \
         recorded = {recorded:?}, origin_results = ({c1:?}, {s1:?}, {m1:?}), v1_results = ({c2:?}, {s2:?}, {m2:?})"
    );
    assert!(c1.is_ok() && s1.is_ok() && m1.unwrap() == vec!["claude-sonnet-5-6"]);
    assert!(c2.is_ok() && s2.is_ok() && m2.unwrap() == vec!["claude-sonnet-5-6"]);
}

#[tokio::test]
async fn probe_mineru_cancel_task_times_out_on_blackhole_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Local blackhole TCP server: accepts connection and holds it open forever without replying.
    let server = tokio::spawn(async move {
        let (_sock, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
    });

    let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
    let drv = MinerUV1Driver::local(format!("http://{addr}/v1"), Some("k".into()));

    let started = Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(6),
        drv.cancel_task("hung-task-1", &http),
    )
    .await;
    server.abort();

    assert!(
        res.is_ok(),
        "BUG: MinerUV1Driver::cancel_task hung without timeout for {:?} against blackhole TCP server \
         (will permanently deadlock parse worker slot when canceling a stuck local MinerU task!)",
        started.elapsed()
    );
    assert!(
        res.unwrap().is_err(),
        "blackhole server must return an error, not Ok(())"
    );
}

#[tokio::test]
async fn probe_list_hf_repo_files_times_out_on_blackhole_proxy() {
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::capture(&["HTTPS_PROXY", "https_proxy", "NO_PROXY", "no_proxy"]);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Local blackhole proxy: accepts TCP connection, reads CONNECT, never responds.
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });

    let proxy_url = format!("http://{addr}");
    _env.set("HTTPS_PROXY", &proxy_url);
    _env.set("https_proxy", &proxy_url);
    _env.remove("NO_PROXY");
    _env.remove("no_proxy");

    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();
    let started = Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(12),
        list_hf_repo_files(&http, ModelSource::Huggingface, "org/sample-model"),
    )
    .await;
    server.abort();

    // `HttpClient` only sets connect_timeout=15s and no request/read timeout;
    // `list_hf_repo_files` calls `http.get(&url)` + `resp.bytes().await` with ZERO per-request
    // timeout (expected <= 10s bounded timeout for metadata listing).
    assert!(
        res.is_ok(),
        "BUG: list_hf_repo_files has no bounded request timeout (hung > {:?} on blackhole proxy)",
        started.elapsed()
    );
    assert!(res.unwrap().is_err());
}

#[tokio::test]
async fn probe_download_verified_file_cancel_sha256_tamper_and_disconnect_retry() {
    let tmp = TempDirGuard::new("download_probe");
    let http = HttpClient::new(Arc::new(AtomicBool::new(false))).unwrap();

    let count_part_files = |dir: &Path| -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .count()
    };

    // 1) Cancellation mid-stream: must abort quickly and leave zero `.part` files.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\n\r\npartial-chunk")
                .await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });

        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        let target = tmp.path().join("canceled.gguf");
        let saw_chunk = Arc::new(AtomicBool::new(false));
        let saw_chunk_cb = Arc::clone(&saw_chunk);

        let started = Instant::now();
        let err = download_verified_file_with_progress(
            &http,
            ModelSource::Huggingface,
            &format!("http://{addr}/slow.gguf"),
            &target,
            Some(1_048_576),
            None,
            cancel,
            move |downloaded, _| {
                if downloaded > 0 && !saw_chunk_cb.swap(true, Ordering::SeqCst) {
                    cancel_bg.cancel();
                }
            },
        )
        .await
        .unwrap_err();
        server.abort();

        assert!(
            matches!(err, ModelHubError::Canceled),
            "expected Canceled, got {err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancel took too long: {:?}",
            started.elapsed()
        );
        assert!(!target.exists());
        assert_eq!(count_part_files(tmp.path()), 0);
    }

    // 2) Single-bit SHA-256 tamper with identical byte length: must fail ChecksumMismatch & clean `.part`.
    {
        let good_payload = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected_sha = hex::encode(Sha256::digest(good_payload));
        let mut tampered = good_payload.to_vec();
        tampered[31] ^= 0x01;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                tampered.len()
            );
            let _ = sock.write_all(header.as_bytes()).await;
            let _ = sock.write_all(&tampered).await;
        });

        let target = tmp.path().join("tampered.gguf");
        let err = download_verified_file_with_progress(
            &http,
            ModelSource::Huggingface,
            &format!("http://{addr}/tampered.gguf"),
            &target,
            Some(good_payload.len() as u64),
            Some(&expected_sha),
            CancellationToken::new(),
            |_, _| {},
        )
        .await
        .unwrap_err();
        server.await.unwrap();

        assert!(
            matches!(err, ModelHubError::ChecksumMismatch { .. }),
            "expected ChecksumMismatch, got {err:?}"
        );
        assert!(!target.exists());
        assert_eq!(count_part_files(tmp.path()), 0);
    }

    // 3) Mid-stream disconnect (attempt 1) + 503 (attempt 2) -> succeeds on attempt 3 with retries.
    {
        let payload = b"folio-retry-verified-payload-bytes-0123456789abcdef0123456789abc";
        let expected_sha = hex::encode(Sha256::digest(payload));
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_bg = Arc::clone(&attempts);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = [0u8; 1024];
                let _ = sock.read(&mut req_buf).await;
                let n = attempts_bg.fetch_add(1, Ordering::SeqCst);
                match n {
                    0 => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&payload[..10]).await;
                    }
                    1 => {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy",
                            )
                            .await;
                    }
                    _ => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(payload).await;
                    }
                }
            }
        });

        let target = tmp.path().join("retried.gguf");
        let mut progress_points = Vec::<(u64, Option<u64>)>::new();
        let outcome = download_verified_file_with_progress(
            &http,
            ModelSource::Huggingface,
            &format!("http://{addr}/retry.gguf"),
            &target,
            Some(payload.len() as u64),
            Some(&expected_sha),
            CancellationToken::new(),
            |done, total| progress_points.push((done, total)),
        )
        .await
        .expect("retry after mid-stream disconnect and 503 must succeed");
        server.await.unwrap();

        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(outcome.bytes_written, payload.len() as u64);
        assert_eq!(outcome.sha256, expected_sha);
        assert_eq!(std::fs::read(&target).unwrap(), payload);
        assert_eq!(count_part_files(tmp.path()), 0);
        assert_eq!(
            progress_points.last().copied(),
            Some((payload.len() as u64, Some(payload.len() as u64)))
        );
    }
}

#[cfg(unix)]
#[test]
fn probe_sync_mineru_packs_rejects_dangling_and_dir_symlinks() {
    let tmp = TempDirGuard::new("sync_symlink_escape");
    let src_root = tmp.path().join("src_models");
    let dest_root = tmp.path().join("dest_models");
    let outside_dir = tmp.path().join("outside");
    std::fs::create_dir_all(&outside_dir).unwrap();

    // Seed a real file under `src_root/MinerU-4.5_models_onnx/Layout/PP-DocLayoutV4/inference.yml`
    let src_file = src_root
        .join("MinerU-4.5_models_onnx")
        .join("Layout/PP-DocLayoutV4/inference.yml");
    std::fs::create_dir_all(src_file.parent().unwrap()).unwrap();
    std::fs::write(&src_file, b"model_yaml_payload").unwrap();

    let mut violations = Vec::new();

    // Case A: Dangling symlink at destination leaf pointing outside `dest_root`
    let dest_leaf_dir = dest_root
        .join("MinerU-4.5_models_onnx")
        .join("Layout/PP-DocLayoutV4");
    std::fs::create_dir_all(&dest_leaf_dir).unwrap();
    let escaped_victim = outside_dir.join("escaped_victim.yml");
    std::os::unix::fs::symlink(&escaped_victim, dest_leaf_dir.join("inference.yml")).unwrap();

    let _ = sync_mineru_packs_from_sources(&[src_root.as_path()], &dest_root);
    if escaped_victim.exists() {
        violations.push(format!(
            "Case A (dangling leaf symlink): wrote outside dest_root -> {escaped_victim:?}"
        ));
    }

    // Case B: Symlink directory at destination subdir pointing outside `dest_root`
    let dest_root_b = tmp.path().join("dest_models_b");
    let hijacked_dir = outside_dir.join("hijacked_layout");
    std::fs::create_dir_all(&hijacked_dir).unwrap();
    let pack_b = dest_root_b.join("MinerU-4.5_models_onnx");
    std::fs::create_dir_all(&pack_b).unwrap();
    std::os::unix::fs::symlink(&hijacked_dir, pack_b.join("Layout")).unwrap();

    let _ = sync_mineru_packs_from_sources(&[src_root.as_path()], &dest_root_b);
    if hijacked_dir.join("PP-DocLayoutV4/inference.yml").exists() {
        violations.push(format!(
            "Case B (dest subdir symlink): wrote files into outside dir -> {hijacked_dir:?}"
        ));
    }

    // Case C: Symlink at `src_root/MinerU-4.5_models_torch` pointing outside `src_root`
    let secret_outside = outside_dir.join("secret_src");
    std::fs::create_dir_all(&secret_outside).unwrap();
    std::fs::write(secret_outside.join("secret.txt"), b"private-secret").unwrap();
    std::os::unix::fs::symlink(&secret_outside, src_root.join("MinerU-4.5_models_torch")).unwrap();
    let dest_root_c = tmp.path().join("dest_models_c");
    let _ = sync_mineru_packs_from_sources(&[src_root.as_path()], &dest_root_c);
    if dest_root_c
        .join("MinerU-4.5_models_torch/secret.txt")
        .exists()
    {
        violations.push(
            "Case C (source top-level pack symlink): traversed symlinked pack dir and copied secret.txt".to_string(),
        );
    }

    assert!(
        violations.is_empty(),
        "BUG(s) in sync_mineru_packs / sync_model_tree symlink boundary handling:\n- {}",
        violations.join("\n- ")
    );
}

// =============================================================================
// 4. Parser & Storage Robustness (`ocr.rs`, `dict.rs`, `scheduler.rs`, `db.rs`)
// =============================================================================

#[test]
fn probe_repair_ocr_text_preserves_code_equation_and_inline_math() {
    let rect = NormalizedRect::new(0.1, 0.1, 0.9, 0.2).unwrap();
    let orig_code = "def 处理(参数, x): return (参数 + 1);";
    let orig_code_html = "<pre><code>def 处理(参数, x): return (参数 + 1);</code></pre>";
    let orig_code_body = "let 名称: &str = \"测试,1\";";
    let orig_algo = "for i in 1..n: 输出(结果, i)";
    let orig_eq = r"\text{速度(m/s)} = \frac{\text{距离,1}}{\text{时间t}}";
    let inline_math_expr = r"\text{速度(m/s)} + \text{类别,A} + \text{第1项}";

    let mut doc = ParsedDocument {
        schema_version: "docvortex.middle 2.0".into(),
        doc_id: "ocr-repair-probe".into(),
        tier: ParseTier::Basic,
        parse_mode: ParseMode::Ocr,
        engine_id: "mineru_local".into(),
        pages: vec![ParsedPage {
            page_idx: 0,
            width_pt: Some(612.0),
            height_pt: Some(792.0),
            blocks: vec![
                DocumentBlock {
                    id: "b0".into(),
                    page_idx: 0,
                    index: 0,
                    block_type: BlockType::Code,
                    bbox: rect,
                    content_html: Some(orig_code_html.into()),
                    text: orig_code.into(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                },
                DocumentBlock {
                    id: "b1".into(),
                    page_idx: 0,
                    index: 1,
                    block_type: BlockType::CodeBody,
                    bbox: rect,
                    content_html: None,
                    text: orig_code_body.into(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                },
                DocumentBlock {
                    id: "b2".into(),
                    page_idx: 0,
                    index: 2,
                    block_type: BlockType::AlgorithmBody,
                    bbox: rect,
                    content_html: None,
                    text: orig_algo.into(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                },
                DocumentBlock {
                    id: "b3".into(),
                    page_idx: 0,
                    index: 3,
                    block_type: BlockType::Equation,
                    bbox: rect,
                    content_html: None,
                    text: orig_eq.into(),
                    latex: Some(orig_eq.into()),
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                },
                DocumentBlock {
                    id: "b4".into(),
                    page_idx: 0,
                    index: 4,
                    block_type: BlockType::Text,
                    bbox: rect,
                    content_html: None,
                    text: format!("计算公式为 ${inline_math_expr}$,得到结果(如图1所示)."),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: vec![
                        InlineSpan::Text {
                            content: "计算公式为 ".into(),
                            styles: Vec::new(),
                        },
                        InlineSpan::EquationInline {
                            content: inline_math_expr.into(),
                        },
                        InlineSpan::Text {
                            content: ",得到结果(如图1所示).".into(),
                            styles: Vec::new(),
                        },
                    ],
                },
            ],
        }],
    };

    repair_parsed_document_ocr_text(&mut doc);

    let blocks = &doc.pages[0].blocks;
    let mut corruptions = Vec::new();
    if blocks[0].text != orig_code {
        corruptions.push(format!(
            "Code.text: {:?} -> {:?}",
            orig_code, blocks[0].text
        ));
    }
    if blocks[0].content_html.as_deref() != Some(orig_code_html) {
        corruptions.push(format!(
            "Code.content_html: {:?} -> {:?}",
            orig_code_html, blocks[0].content_html
        ));
    }
    if blocks[1].text != orig_code_body {
        corruptions.push(format!(
            "CodeBody.text: {:?} -> {:?}",
            orig_code_body, blocks[1].text
        ));
    }
    if blocks[2].text != orig_algo {
        corruptions.push(format!(
            "AlgorithmBody.text: {:?} -> {:?}",
            orig_algo, blocks[2].text
        ));
    }
    if blocks[3].text != orig_eq {
        corruptions.push(format!(
            "Equation.text: {:?} -> {:?}",
            orig_eq, blocks[3].text
        ));
    }
    if !blocks[4].text.contains(&format!("${inline_math_expr}$")) {
        corruptions.push(format!(
            "Text inline math `$...$` mangled: expected to keep `${inline_math_expr}$`, got {:?}",
            blocks[4].text
        ));
    }
    assert!(
        blocks[4].text.contains("，得到结果（如图 1 所示）"),
        "outer Chinese prose beside inline math should still be repaired: got {:?}",
        blocks[4].text
    );
    assert!(
        corruptions.is_empty(),
        "BUG: repair_parsed_document_ocr_text corrupted Code/Equation/inline-math content:\n- {}",
        corruptions.join("\n- ")
    );
}

#[test]
fn probe_repair_from_native_synchronizes_block_spans() {
    let rect = NormalizedRect::new(0.1, 0.1, 0.9, 0.2).unwrap();
    let mut doc = ParsedDocument {
        schema_version: "docvortex.middle 2.0".into(),
        doc_id: "native-span-probe".into(),
        tier: ParseTier::Basic,
        parse_mode: ParseMode::Ocr,
        engine_id: "mineru_local".into(),
        pages: vec![ParsedPage {
            page_idx: 0,
            width_pt: Some(612.0),
            height_pt: Some(792.0),
            blocks: vec![DocumentBlock {
                id: "b0".into(),
                page_idx: 0,
                index: 0,
                block_type: BlockType::Text,
                bbox: rect,
                content_html: None,
                text: "参考标题「$\\Gamma$」与下文说明".into(),
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans: vec![
                    InlineSpan::Text {
                        content: "参考标题「".into(),
                        styles: Vec::new(),
                    },
                    InlineSpan::EquationInline {
                        content: "\\Gamma".into(),
                    },
                    InlineSpan::Text {
                        content: "」与下文说明".into(),
                        styles: Vec::new(),
                    },
                ],
            }],
        }],
    };

    let mut native_by_page = HashMap::new();
    native_by_page.insert(
        0,
        "参考标题「；」与下文说明，这里包含足够长的原生PDF文本层内容用于触发修复".to_string(),
    );

    repair_parsed_document_from_native(&mut doc, &native_by_page);

    let blk = &doc.pages[0].blocks[0];
    assert_eq!(
        blk.text, "参考标题「；」与下文说明",
        "precondition: block.text must be repaired by native text"
    );
    assert!(
        !blk.spans
            .iter()
            .any(|s| matches!(s, InlineSpan::EquationInline { content } if content == "\\Gamma")),
        "BUG: repair_parsed_document_from_native repaired block.text to {:?}, \
         but left stale EquationInline(\\\\Gamma) in block.spans: {:?}",
        blk.text,
        blk.spans
    );
    let rebuilt: String = blk
        .spans
        .iter()
        .map(|s| match s {
            InlineSpan::Text { content, .. } => content.as_str(),
            InlineSpan::EquationInline { content } => content.as_str(),
            InlineSpan::CodeInline { content } => content.as_str(),
            InlineSpan::Hyperlink { .. } => "",
        })
        .collect();
    assert_eq!(rebuilt, blk.text);
}

fn build_synthetic_mdx_v2_two_blocks(
    declared_block0_decomp_size: u64,
    actual_block0_plain: &[u8],
    actual_block1_plain: &[u8],
    keys: &[(&str, u64)],
) -> Vec<u8> {
    let header_xml =
        "<Dictionary GeneratedByEngineVersion=\"2.0\" Encrypted=\"0\" Encoding=\"UTF-8\" Title=\"ProbeDict\" />\0";
    let header_utf16: Vec<u8> = header_xml
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();

    let mut out = Vec::new();
    out.extend_from_slice(&(header_utf16.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_utf16);
    out.extend_from_slice(&adler32(&header_utf16).to_le_bytes());

    let mut key_plain = Vec::new();
    for (word, off) in keys {
        key_plain.extend_from_slice(&off.to_be_bytes());
        key_plain.extend_from_slice(word.as_bytes());
        key_plain.push(0);
    }

    let make_zlib_block = |plain: &[u8]| -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(plain).unwrap();
        let z = enc.finish().unwrap();
        let mut blk = Vec::with_capacity(8 + z.len());
        blk.extend_from_slice(&2_u32.to_le_bytes());
        blk.extend_from_slice(&adler32(plain).to_be_bytes());
        blk.extend_from_slice(&z);
        blk
    };

    let key_block = make_zlib_block(&key_plain);
    let mut key_info_plain = Vec::new();
    key_info_plain.extend_from_slice(&(keys.len() as u64).to_be_bytes());
    let first = keys.first().unwrap().0;
    let last = keys.last().unwrap().0;
    key_info_plain.extend_from_slice(&(first.len() as u16).to_be_bytes());
    key_info_plain.extend_from_slice(first.as_bytes());
    key_info_plain.push(0);
    key_info_plain.extend_from_slice(&(last.len() as u16).to_be_bytes());
    key_info_plain.extend_from_slice(last.as_bytes());
    key_info_plain.push(0);
    key_info_plain.extend_from_slice(&(key_block.len() as u64).to_be_bytes());
    key_info_plain.extend_from_slice(&(key_plain.len() as u64).to_be_bytes());

    let key_info_block = make_zlib_block(&key_info_plain);

    let mut key_header = Vec::with_capacity(40);
    key_header.extend_from_slice(&1_u64.to_be_bytes()); // num_key_blocks
    key_header.extend_from_slice(&(keys.len() as u64).to_be_bytes()); // num_entries
    key_header.extend_from_slice(&(key_info_plain.len() as u64).to_be_bytes());
    key_header.extend_from_slice(&(key_info_block.len() as u64).to_be_bytes());
    key_header.extend_from_slice(&(key_block.len() as u64).to_be_bytes());
    out.extend_from_slice(&key_header);
    out.extend_from_slice(&adler32(&key_header).to_be_bytes());
    out.extend_from_slice(&key_info_block);
    out.extend_from_slice(&key_block);

    let rec0 = make_zlib_block(actual_block0_plain);
    let rec1 = make_zlib_block(actual_block1_plain);
    let mut rec_info = Vec::new();
    rec_info.extend_from_slice(&(rec0.len() as u64).to_be_bytes());
    rec_info.extend_from_slice(&declared_block0_decomp_size.to_be_bytes());
    rec_info.extend_from_slice(&(rec1.len() as u64).to_be_bytes());
    rec_info.extend_from_slice(&(actual_block1_plain.len() as u64).to_be_bytes());

    out.extend_from_slice(&2_u64.to_be_bytes()); // num_rec_blocks
    out.extend_from_slice(&(keys.len() as u64).to_be_bytes()); // num_rec_entries
    out.extend_from_slice(&(rec_info.len() as u64).to_be_bytes());
    out.extend_from_slice(&((rec0.len() + rec1.len()) as u64).to_be_bytes());
    out.extend_from_slice(&rec_info);
    out.extend_from_slice(&rec0);
    out.extend_from_slice(&rec1);
    out
}

#[test]
fn probe_mdx_malformed_decomp_size_never_panics() {
    let tmp = TempDirGuard::new("mdx_malformed");

    // Block 0 declares decomp_size=100 while actually decompressing to 10 bytes.
    // Key "alpha" starts at 0 and ends at 50 (start of "beta"), which triggers
    // `take_until_global (50) - decomp_start (100)` underflow panic in `append_record_slice`.
    let malformed = build_synthetic_mdx_v2_two_blocks(
        100,
        b"short_rec\0",
        b"second_block_payload\0",
        &[("alpha", 0), ("beta", 50)],
    );
    let malformed_path = tmp.path().join("malformed_decomp.mdx");
    std::fs::write(&malformed_path, &malformed).unwrap();

    let res = std::panic::catch_unwind(|| {
        let dict = MdxDictionary::open(&malformed_path)?;
        dict.lookup("alpha")
    });
    assert!(
        res.is_ok(),
        "BUG: MdxDictionary panicked on malformed .mdx with declared decomp_size > actual length!"
    );
    assert!(
        res.unwrap().is_err(),
        "malformed .mdx with mismatched decomp_size must return clean DictError, not Ok"
    );
}

#[test]
fn probe_mdx_all_truncated_prefixes_never_panic() {
    let tmp = TempDirGuard::new("mdx_trunc");
    let valid = build_synthetic_mdx_v2_two_blocks(
        10,
        b"first_rec\0",
        b"second_rec\0",
        &[("alpha", 0), ("beta", 10)],
    );
    let trunc_path = tmp.path().join("truncated.mdx");
    for len in 0..valid.len() {
        std::fs::write(&trunc_path, &valid[..len]).unwrap();
        let outcome = std::panic::catch_unwind(|| {
            if let Ok(d) = MdxDictionary::open(&trunc_path) {
                let _ = d.lookup("alpha");
                let _ = d.lookup("beta");
            }
        });
        assert!(
            outcome.is_ok(),
            "BUG: MdxDictionary panicked on truncated .mdx at prefix len={len}"
        );
    }
}

#[test]
fn probe_scheduler_bounds_finished_job_history() {
    let sched = PriorityScheduler::new(1);
    const TOTAL_JOBS: usize = 5_000;

    for i in 0..TOTAL_JOBS {
        let _ = sched.submit(JobSpec {
            book_id: "bk_stress".into(),
            page_idx: Some(i as u32),
            priority: JobPriority::P3BackgroundIndex,
            kind: JobKind::FlashPreIndex,
            tier: Some(ParseTier::Flash),
            engine_id: "mineru_local".into(),
            label: format!("page {i}"),
        });
        let lease = sched
            .try_claim_next_leased()
            .expect("queued job must be claimable");
        assert!(lease.mark_completed());
    }

    let retained = sched.list_jobs().len();
    assert!(
        retained <= 1_000,
        "BUG: PriorityScheduler retains all {retained}/{TOTAL_JOBS} finished jobs without bound \
         (unbounded memory growth + O(N^2) scans in try_claim_next/update_viewport/list_jobs)"
    );
}

#[tokio::test]
async fn probe_db_v3_migration_idempotency_batch_atomicity_concurrency_and_panic_isolation() {
    let tmp = TempDirGuard::new("db_robustness");
    let db_path = tmp.path().join("folio_probe.db");

    // 1) Migration v3 idempotency across repeated opens + upgrade from v2
    {
        let db = DbHandle::open(&db_path).unwrap();
        let migrations = db.applied_migrations().await.unwrap();
        assert_eq!(migrations.len(), 3);
        db.close().await;

        // Simulate a v2 database by dropping v3 indexes & removing schema_migrations v3 row
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "DROP INDEX IF EXISTS idx_conversations_book_updated;
                 DROP INDEX IF EXISTS idx_translations_book;
                 DROP INDEX IF EXISTS idx_tasks_book;
                 DELETE FROM schema_migrations WHERE version >= 3;",
            )
            .unwrap();
        }

        // Reopen: must upgrade v2 -> v3 cleanly and recreate all 3 indexes
        for _ in 0..3 {
            let reopened = DbHandle::open(&db_path).unwrap();
            let migs = reopened.applied_migrations().await.unwrap();
            assert_eq!(migs.len(), 3);
            assert_eq!(migs.last().unwrap().version, 3);
            let idxs: Vec<String> = reopened
                .call(|conn| {
                    let mut st = conn.prepare(
                        "SELECT name FROM sqlite_master WHERE type='index' AND name LIKE 'idx_%'",
                    )?;
                    let rows = st.query_map([], |r| r.get(0))?;
                    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
                })
                .await
                .unwrap();
            for expected in [
                "idx_conversations_book_updated",
                "idx_translations_book",
                "idx_tasks_book",
            ] {
                assert!(
                    idxs.contains(&expected.to_string()),
                    "missing v3 index {expected}"
                );
            }
            reopened.close().await;
        }
    }

    let db = DbHandle::open(&db_path).unwrap();
    let now = folio_core::unix_now_ms();
    db.upsert_book(BookRecord {
        id: "bk_atom".into(),
        title: "Atomicity".into(),
        authors_json: "[]".into(),
        file_path: "/tmp/atom.pdf".into(),
        file_sha256: "a".repeat(64),
        file_format: "pdf".into(),
        page_count: 2,
        last_page_idx: 0,
        parse_tier: "basic".into(),
        parse_mode: "auto".into(),
        engine_id: Some("mineru_local".into()),
        added_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let make_row = |id: &str, page_idx: u32, idx: u32, text: &str| ParsedBlockRow {
        id: id.to_string(),
        book_id: "bk_atom".into(),
        page_idx,
        block_index: idx,
        block_type: "text".into(),
        bbox_json: "{\"x0\":0.1,\"y0\":0.1,\"x1\":0.9,\"y1\":0.2}".into(),
        text: text.to_string(),
        tokenized_text: text.to_string(),
        content_html: None,
        latex: None,
        image_path: None,
        level: None,
        rotation_deg: 0.0,
    };

    // 2) `replace_book_blocks_batch` atomicity: page 0 valid + page 1 duplicate primary key
    //    must roll back ALL changes including page 0 blocks, FTS5, and trigram tables.
    db.replace_book_blocks_batch(
        "bk_atom".into(),
        vec![
            (0, vec![make_row("old-p0-b0", 0, 0, "原始零页稳定文本")]),
            (1, vec![make_row("old-p1-b0", 1, 0, "原始一页稳定文本")]),
        ],
    )
    .await
    .unwrap();

    let batch_err = db
        .replace_book_blocks_batch(
            "bk_atom".into(),
            vec![
                (0, vec![make_row("new-p0-b0", 0, 0, "不应被提交的新零页")]),
                (
                    1,
                    vec![
                        make_row("dup-id", 1, 0, "一页第一块"),
                        make_row("dup-id", 1, 1, "一页冲突块"),
                    ],
                ),
            ],
        )
        .await
        .unwrap_err();
    assert!(matches!(batch_err, DbError::Sqlite(_)));

    let p0_rows = db
        .list_book_blocks("bk_atom".into(), Some(0))
        .await
        .unwrap();
    assert_eq!(p0_rows.len(), 1);
    assert_eq!(p0_rows[0].id, "old-p0-b0");
    let fts_old = db
        .search_blocks_fts(Some("bk_atom".into()), "原始零页稳定文本".into(), 5)
        .await
        .unwrap();
    assert_eq!(fts_old.len(), 1);
    let fts_new = db
        .search_blocks_fts(Some("bk_atom".into()), "不应被提交的新零页".into(), 5)
        .await
        .unwrap();
    assert!(fts_new.is_empty());
    let tri_new = db
        .search_blocks_trigram(Some("bk_atom".into()), "不应被提交".into(), 5)
        .await
        .unwrap();
    assert!(tri_new.is_empty());

    // 3) Concurrent readers + writers stress on WAL file-backed DB
    let mut tasks = Vec::new();
    for i in 0..32_u32 {
        let h = db.clone();
        tasks.push(tokio::spawn(async move {
            let key = format!("conc_k_{i}");
            let val = serde_json::to_string(&default_app_settings()).unwrap();
            h.set_setting(key.clone(), val).await.unwrap();
            let got = h.get_setting(key).await.unwrap();
            assert!(got.is_some());
            let _ = h
                .search_blocks_fts(Some("bk_atom".into()), "原始零页稳定文本".into(), 5)
                .await
                .unwrap();
            let _ = h
                .search_blocks_trigram(Some("bk_atom".into()), "稳定文本".into(), 5)
                .await
                .unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }

    // 4) Panic isolation mid-transaction: must unwind/rollback tx cleanly and keep actor alive
    let panic_res: Result<(), DbError> = db
        .call(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES ('must_rollback', '1', 1)",
                [],
            )?;
            panic!("mid-transaction actor panic probe");
        })
        .await;
    assert!(
        matches!(panic_res, Err(DbError::ActorPanic(ref msg)) if msg.contains("mid-transaction")),
        "expected ActorPanic, got {panic_res:?}"
    );
    assert!(
        db.get_setting("must_rollback".into())
            .await
            .unwrap()
            .is_none(),
        "uncommitted write from panicking transaction must have rolled back"
    );
    db.set_setting("post_panic_tx".into(), "\"ok\"".into())
        .await
        .unwrap();
    assert_eq!(
        db.get_setting("post_panic_tx".into())
            .await
            .unwrap()
            .as_deref(),
        Some("\"ok\"")
    );

    db.close().await;
}

// =============================================================================
// 5. Process Group Cleanup & Reaping (`mineru.rs`)
// =============================================================================

#[cfg(unix)]
#[tokio::test]
async fn probe_mineru_manager_stop_kills_grandchild_and_sigterm_trapping_tree_within_2s() {
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::capture(&["MINERU_HOME"]);

    let tmp = TempDirGuard::new("mineru_pgid");
    let isolated_mineru_home = tmp.path().join("isolated_mineru_home");
    std::fs::create_dir_all(&isolated_mineru_home).unwrap();
    _env.set("MINERU_HOME", &isolated_mineru_home);

    let unused_port = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };

    let pid_alive = |pid: u32| -> bool {
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    let pid_stat = |pid: u32| -> String {
        Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "stat="])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    };

    for (case_name, trap_term) in [
        ("normal_grandchild", false),
        ("sigterm_trapping_tree", true),
    ] {
        let child_pid_file = tmp.path().join(format!("{case_name}_child.pid"));
        let grandchild_pid_file = tmp.path().join(format!("{case_name}_grandchild.pid"));
        let script = tmp.path().join(format!("{case_name}.sh"));

        let body = if trap_term {
            format!(
                "#!/bin/sh\ntrap '' TERM\necho $$ > '{}'\n/bin/sh -c \"trap '' TERM; sleep 60\" &\necho $! > '{}'\nwait\n",
                child_pid_file.display(),
                grandchild_pid_file.display(),
            )
        } else {
            format!(
                "#!/bin/sh\necho $$ > '{}'\nsleep 60 &\necho $! > '{}'\nwait\n",
                child_pid_file.display(),
                grandchild_pid_file.display(),
            )
        };
        write_exec_script(&script, &body);

        let mut cfg = MinerULaunchConfig::default_m1_pro_16gb(
            tmp.path().join(format!("home_{case_name}")),
            String::new(),
        );
        cfg.model_dir = tmp.path().join(format!("models_{case_name}"));
        cfg.port = unused_port;
        cfg.binary_path = script;

        let mut mgr = MinerUManager::new(cfg);
        mgr.start().unwrap();

        let mut child_pid = None;
        let mut grandchild_pid = None;
        for _ in 0..40 {
            if child_pid.is_none() {
                child_pid = std::fs::read_to_string(&child_pid_file)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok());
            }
            if grandchild_pid.is_none() {
                grandchild_pid = std::fs::read_to_string(&grandchild_pid_file)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok());
            }
            if child_pid.is_some() && grandchild_pid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let cpid = child_pid.expect("child pid recorded");
        let gpid = grandchild_pid.expect("grandchild pid recorded");
        assert!(
            pid_alive(gpid),
            "{case_name}: grandchild must be alive before stop()"
        );

        let t0 = Instant::now();
        mgr.stop().await;
        let elapsed = t0.elapsed();

        assert!(
            elapsed <= Duration::from_secs(2),
            "{case_name}: stop() exceeded 2s budget: {elapsed:?}"
        );

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !pid_alive(gpid),
            "{case_name}: grandchild PID {gpid} survived stop() (stat={:?})",
            pid_stat(gpid)
        );
        let cstat = pid_stat(cpid);
        assert!(
            cstat.is_empty() || !cstat.contains('Z'),
            "{case_name}: child PID {cpid} left zombie state: {cstat:?}"
        );
        assert!(
            !pid_alive(cpid),
            "{case_name}: child PID {cpid} still alive after stop()"
        );
    }
}
