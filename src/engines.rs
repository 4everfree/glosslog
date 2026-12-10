// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Translation engines: running CLI/HTTP requests, parsing streamed answers,
//! the fallback engine and watching the selection (wl-paste).

use crate::*;

pub(crate) enum Msg {
    Selection(String),
    Delta(u64, String),
    /// via: Some(engine) if the fallback engine translated it
    Done { seq: u64, text: String, res: String, ok: bool, via: Option<String> },
    /// the main engine failed, trying the next one
    Retry(u64, String),
    /// engine preparation (starting basalt / loading the ollama model) finished
    Ready { prep: u64, result: Result<Option<String>, String> },
    WatcherDied,
}

pub(crate) type Slot = Arc<Mutex<Option<Child>>>;

/// A Command whose process gets SIGKILL if glosslog dies (even by kill -9):
/// no orphaned wl-paste/claude are left behind.
pub(crate) fn command(prog: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(prog);
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    c
}

pub(crate) fn reap(slot: &Slot) {
    if let Some(mut c) = slot.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Thread: wl-paste prints "text + NUL" for every new selection.
pub(crate) fn watch(tx: async_channel::Sender<Msg>, slot: Slot) {
    let child = command("wl-paste")
        .args(["--primary", "--no-newline", "--type", "text", "--watch", "sh", "-c", "cat; printf '\\0'"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(_) => return drop(tx.send_blocking(Msg::WatcherDied)),
    };
    let mut out = child.stdout.take().unwrap();
    *slot.lock().unwrap() = Some(child);
    let (mut buf, mut chunk) = (Vec::new(), vec![0u8; 65536]);
    while let Ok(n) = out.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(end) = buf.iter().rposition(|&b| b == 0) {
            // only the last selection of a batch matters
            let start = buf[..end].iter().rposition(|&b| b == 0).map_or(0, |p| p + 1);
            let text = String::from_utf8_lossy(&buf[start..end]).into_owned();
            buf.drain(..=end);
            if tx.send_blocking(Msg::Selection(text)).is_err() {
                return;
            }
        }
    }
    let _ = tx.send_blocking(Msg::WatcherDied);
}

pub(crate) enum Outcome {
    Ok(String),
    Err(String),
    /// the request is stale (a new selection arrived): exit quietly
    Stale,
}

pub(crate) type Cooldown = Arc<Mutex<Option<Instant>>>;

/// Thread: translation with automatic switching to the fallback engine.
pub(crate) fn translate(cfg: Config, text: String, seq: u64, cur: Arc<AtomicU64>, slot: Slot,
             tx: async_channel::Sender<Msg>, down: Cooldown) {
    let mut order: Vec<(String, Option<String>, Option<String>)> =
        vec![(cfg.engine.clone(), cfg.model.clone(), cfg.effort.clone())];
    if let Some(fb) = &cfg.fallback {
        // the main engine failed recently: go straight to the fallback, main one as backup
        let cooling = down.lock().unwrap().is_some_and(|t| Instant::now() < t);
        let pos = if cooling { 0 } else { 1 };
        // the fallback uses its CLI defaults: a model-specific effort may not exist for its default model
        order.insert(pos, (fb.clone(), None, None));
    }
    let mut errors = Vec::new();
    for (i, (engine, model, effort)) in order.iter().enumerate() {
        if i > 0 {
            let note = format!("{} failed → {engine}…", order[i - 1].0);
            let _ = tx.send_blocking(Msg::Retry(seq, note));
        }
        let is_main = *engine == cfg.engine;
        let mut outcome = run_once(&cfg, engine, model.as_deref(), effort.as_deref(), &text, seq, &cur, &slot, &tx);
        // Ollama on Blackwell occasionally crashes inside CUDA ("illegal memory access") and
        // restarts the model itself; one retry usually works, no fallback needed
        let crashed = |e: &str| e.contains("CUDA error") || e.contains("while running the model");
        if matches!(&outcome, Outcome::Err(e) if crashed(e)) && HTTP_ENGINES.iter().any(|h| h.0 == engine) {
            let _ = tx.send_blocking(Msg::Retry(seq, format!("{engine}: CUDA crash, retrying…")));
            outcome = run_once(&cfg, engine, model.as_deref(), effort.as_deref(), &text, seq, &cur, &slot, &tx);
        }
        match outcome {
            Outcome::Stale => return,
            Outcome::Ok(res) => {
                if is_main {
                    *down.lock().unwrap() = None;
                }
                let via = (!is_main).then(|| engine.clone());
                let _ = tx.send_blocking(Msg::Done { seq, text, res, ok: true, via });
                return;
            }
            Outcome::Err(e) => {
                if is_main && cfg.fallback.is_some() {
                    *down.lock().unwrap() = Some(Instant::now() + COOLDOWN);
                }
                errors.push(format!("[{engine} error] {e}"));
            }
        }
    }
    let res = errors.join("\n\n");
    let _ = tx.send_blocking(Msg::Done { seq, text, res, ok: false, via: None });
}

/// One run of a CLI translator.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_once(cfg: &Config, prog: &str, model: Option<&str>, effort: Option<&str>, text: &str, seq: u64,
            cur: &AtomicU64, slot: &Slot, tx: &async_channel::Sender<Msg>) -> Outcome {
    let (exe, args, format) = cfg.command(prog, model, effort, text);
    let (stdout, stderr) = {
        let mut g = slot.lock().unwrap();
        if cur.load(Ordering::SeqCst) != seq {
            return Outcome::Stale;
        }
        let spawned = command(&exe).args(&args).current_dir("/tmp")
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => return Outcome::Err(format!("failed to start {exe}: {e}")),
        };
        let pipes = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        *g = Some(child);
        pipes
    };
    let err_reader = thread::spawn(move || {
        let mut s = String::new();
        let _ = BufReader::new(stderr).read_to_string(&mut s);
        s
    });

    let (mut out, mut result, mut error) = (String::new(), None::<String>, None::<String>);
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if cur.load(Ordering::SeqCst) != seq {
            return Outcome::Stale; // start() kills and reaps the process
        }
        if format == Format::Text {
            out.push_str(&line);
            out.push('\n');
            continue;
        }
        if format == Format::OllamaNd {
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(&line) else {
                error = Some(line.trim().to_string());
                continue;
            };
            if let Some(t) = ev["message"]["content"].as_str().filter(|t| !t.is_empty()) {
                out.push_str(t);
                let _ = tx.send_blocking(Msg::Delta(seq, t.to_string()));
            } else if let Some(e) = ev["error"].as_str() {
                error = Some(e.to_string());
            }
            continue;
        }
        if format == Format::Sse {
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                // ": keep-alive" and other SSE service fields are skipped;
                // anything else is an HTTP error body (--fail-with-body)
                let sse_field = ["event:", "id:", "retry:"].iter().any(|f| line.starts_with(f));
                if !line.trim().is_empty() && !line.starts_with(':') && !sse_field {
                    error = Some(error.unwrap_or_default() + line.trim() + " ");
                }
                continue;
            };
            if data == "[DONE]" {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(data) else { continue };
            if let Some(t) = ev["choices"][0]["delta"]["content"].as_str() {
                if !t.is_empty() {
                    out.push_str(t);
                    let _ = tx.send_blocking(Msg::Delta(seq, t.to_string()));
                }
            } else if !ev["error"].is_null() {
                error = Some(ev["error"].to_string());
            }
            continue;
        }
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        match ev["type"].as_str() {
            Some("stream_event") => {
                let d = &ev["event"]["delta"];
                if d["type"] == "text_delta" {
                    if let Some(t) = d["text"].as_str() {
                        out.push_str(t);
                        let _ = tx.send_blocking(Msg::Delta(seq, t.to_string()));
                    }
                }
            }
            Some("result") => {
                let r = ev["result"].as_str().unwrap_or_default().to_string();
                if ev["is_error"].as_bool().unwrap_or(false) {
                    error = Some(r);
                } else {
                    result = Some(r);
                }
            }
            _ => {}
        }
    }
    let err = err_reader.join().unwrap_or_default();
    let status = {
        let mut g = slot.lock().unwrap();
        if cur.load(Ordering::SeqCst) != seq {
            return Outcome::Stale;
        }
        g.take().and_then(|mut c| c.wait().ok())
    };
    let res = result.unwrap_or(out).trim().to_string();
    let code_ok = status.is_some_and(|s| s.success());
    if let Some(e) = error {
        Outcome::Err(e)
    } else if code_ok && !res.is_empty() {
        Outcome::Ok(res)
    } else {
        let code = status.and_then(|s| s.code()).map_or("?".into(), |c| c.to_string());
        let tail: String = err.trim().chars().take(800).collect();
        Outcome::Err(format!("exit code {code}: {}", if tail.is_empty() { res } else { tail }))
    }
}

/// The engine is available: local HTTP always (the server may not be started yet),
/// a CLI if the program is in PATH.
pub(crate) fn available(engine: &str) -> bool {
    HTTP_ENGINES.iter().any(|e| e.0 == engine)
        || std::env::var_os("PATH").is_some_and(|p| {
            std::env::split_paths(&p).any(|d| d.join(engine).is_file())
        })
}
