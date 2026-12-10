// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Managing local engines.
//!
//! Ollama (25 GB across both GPUs) and basalt (15 GB on GPU 1) do not fit in VRAM
//! together. When an engine is picked in the window, memory is freed for it. basalt
//! is stopped only if this window started it (Open WebUI and skills use it too).

use crate::*;

pub(crate) const BASALT_UNIT: &str = "basalt-inference.service";

pub(crate) const OLLAMA_API: &str = "http://127.0.0.1:11434/api";

pub(crate) const BASALT_MODELS: &str = "http://127.0.0.1:33300/v1/models";

/// Installed ollama models: (name, size in GiB), sorted by name.
pub(crate) fn ollama_models() -> Vec<(String, f64)> {
    let tags = get_json(&format!("{OLLAMA_API}/tags"));
    let mut v: Vec<(String, f64)> = tags.as_ref().and_then(|j| j["models"].as_array()).into_iter().flatten()
        .filter_map(|m| Some((m["name"].as_str()?.to_string(), m["size"].as_f64()? / (1u64 << 30) as f64)))
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// An agy model: the id without the effort suffix, its display name and the effort
/// levels it offers (agy takes them as `--model ID --effort LEVEL`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AgyModel {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) efforts: Vec<String>,
}

/// `agy models` output ("id<TAB>Name (Effort)" per line) grouped by model, in the order
/// agy lists them; levels in the EFFORTS order.
pub(crate) fn parse_agy_models(out: &str) -> Vec<AgyModel> {
    let mut v: Vec<AgyModel> = Vec::new();
    for line in out.lines() {
        let Some((id, name)) = line.split_once('\t') else { continue };
        let (id, name) = (id.trim(), name.trim());
        let (base, effort) = match EFFORTS.iter().find(|e| id.ends_with(&format!("-{e}"))) {
            Some(e) => (&id[..id.len() - e.len() - 1], Some(*e)),
            None => (id, None),
        };
        // "Gemini 4 Neon (High)" -> "Gemini 4 Neon"
        let name = match (effort, name.rsplit_once(" (")) {
            (Some(_), Some((n, _))) => n,
            _ => name,
        };
        let i = match v.iter().position(|m| m.id == base) {
            Some(i) => i,
            None => {
                v.push(AgyModel { id: base.into(), name: name.into(), efforts: Vec::new() });
                v.len() - 1
            }
        };
        if let Some(e) = effort {
            v[i].efforts.push(e.into());
        }
    }
    for m in &mut v {
        m.efforts.sort_by_key(|e| EFFORTS.iter().position(|x| x == e));
    }
    v
}

/// The last list read from `agy models` (it takes seconds: read in the background).
static AGY_MODELS: Mutex<Vec<AgyModel>> = Mutex::new(Vec::new());

pub(crate) fn agy_models() -> Vec<AgyModel> {
    AGY_MODELS.lock().unwrap().clone()
}

/// Read `agy models` again; blocks, call it off the GTK thread. true if the list changed.
pub(crate) fn refresh_agy_models() -> bool {
    let Some(out) = sh("agy", &["models"]) else { return false };
    let v = parse_agy_models(&out);
    let mut cur = AGY_MODELS.lock().unwrap();
    if v.is_empty() || *cur == v {
        return false;
    }
    *cur = v;
    true
}

/// stdout of a command if it succeeded.
pub(crate) fn sh(prog: &str, args: &[&str]) -> Option<String> {
    let out = command(prog).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) fn get_json(url: &str) -> Option<serde_json::Value> {
    serde_json::from_str(&sh("curl", &["-sS", "-m", "3", url])?).ok()
}

pub(crate) fn basalt_active() -> bool {
    sh("systemctl", &["--user", "is-active", BASALT_UNIT]).is_some_and(|s| s.trim() == "active")
}

pub(crate) fn basalt_loaded() -> bool {
    get_json(BASALT_MODELS).is_some_and(|j| j["data"][0]["status"]["value"] == "loaded")
}

pub(crate) fn wait_basalt(timeout: Duration) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if basalt_loaded() {
            return true;
        }
        if !basalt_active() {
            return false; // the service crashed while loading
        }
        thread::sleep(Duration::from_secs(1));
    }
    false
}

/// Prepare an engine for work. Ok(Some(..)) means ready, but with a warning.
pub(crate) fn prepare(engine: &str, model: Option<&str>, keep_alive: serde_json::Value, ours: &AtomicBool)
    -> Result<Option<String>, String> {
    match engine {
        "basalt" => {
            if basalt_active() {
                // already running (by the window or someone else): just wait for the model
                return if wait_basalt(Duration::from_secs(180)) { Ok(None) }
                       else { Err("basalt is running, but the model did not load".into()) };
            }
            // free VRAM: Ollama loads its models back on demand
            let loaded = get_json(&format!("{OLLAMA_API}/ps"));
            for m in loaded.as_ref().and_then(|j| j["models"].as_array()).into_iter().flatten() {
                if let Some(name) = m["name"].as_str() {
                    sh("ollama", &["stop", name]);
                }
            }
            sh("systemctl", &["--user", "start", BASALT_UNIT])
                .ok_or("failed to start basalt-inference")?;
            ours.store(true, Ordering::SeqCst);
            if wait_basalt(Duration::from_secs(180)) { Ok(None) }
            else { Err("basalt did not load the model within 3 min (journalctl --user -u basalt-inference)".into()) }
        }
        "ollama" => {
            let mut note = None;
            if basalt_active() {
                if ours.swap(false, Ordering::SeqCst) {
                    sh("systemctl", &["--user", "stop", BASALT_UNIT]);
                } else {
                    note = Some("basalt was not started by this window and occupies GPU 1; ollama may be slow".into());
                }
            }
            // preload the model so the first translation does not wait 8–48 s
            let model = model.unwrap_or(HTTP_ENGINES[0].2);
            // same num_ctx as for translations, otherwise the first translation reloads the model
            let body = serde_json::json!({ "model": model, "keep_alive": keep_alive,
                                           "options": { "num_ctx": OLLAMA_CTX } }).to_string();
            sh("curl", &["-sS", "-m", "300", "--fail", "-d", &body, &format!("{OLLAMA_API}/generate")])
                .ok_or("ollama is not responding (systemctl status ollama)")?;
            Ok(note)
        }
        _ => Ok(None), // cloud engines: local ones are left alone
    }
}
