// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Window settings: engines, models, language; stored in ~/.config/glosslog/settings.json.

use crate::*;

/// The model translates numbered sentences line by line: both display modes are
/// built from a single answer.
pub(crate) const PROMPT_BI: &str = "You are a professional book translator. Below are {n} numbered \
sentences. Translate each into natural, fluent {lang}. Translate every word: no source-language \
words may remain, except code, commands, file paths and identifiers. Output exactly {n} lines \
in the form `<number>. <translation>`, keeping the numbering, one line per sentence, \
nothing else.\n\n{text}";

/// Languages in the settings list (a custom one written into settings.json shows up too).
pub(crate) const LANGS: [&str; 12] = ["Russian", "English", "Spanish", "German", "French", "Ukrainian",
                           "Italian", "Portuguese", "Polish", "Turkish", "Chinese", "Japanese"];

/// How long the main engine is skipped after an error (rate limit, etc.).
pub(crate) const COOLDOWN: Duration = Duration::from_secs(600);

pub(crate) const ENGINES: [&str; 4] = ["claude", "agy", "ollama", "basalt"];

/// Local HTTP engines: (name, URL, default model). Ollama uses its native API:
/// only it accepts keep_alive (unloading the model when idle).
pub(crate) const HTTP_ENGINES: [(&str, &str, &str); 2] = [
    ("ollama", "http://127.0.0.1:11434/api/chat", "qwen3-coder:q5"),
    ("basalt", "http://127.0.0.1:33300/v1/chat/completions", "qwen4-35b-a3b"),
];

/// Ollama context: plenty for a paragraph with its translation, while a 32k KV cache
/// (the server default) would take ~2 GB more VRAM.
pub(crate) const OLLAMA_CTX: u64 = 8192;

/// Model aliases of the claude CLI (it maps them to the latest models).
pub(crate) const CLAUDE_MODELS: [&str; 4] = ["haiku", "sonnet", "opus", "fable"];

/// Reasoning effort levels of the cloud CLIs (claude and agy take `--effort`).
pub(crate) const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Engines whose CLI takes `--effort`.
pub(crate) fn has_effort(engine: &str) -> bool {
    matches!(engine, "claude" | "agy")
}

/// Default model of an engine (hint in the settings; "" means the CLI decides).
pub(crate) fn default_model(engine: &str) -> &'static str {
    match engine {
        "claude" => "haiku",
        e => HTTP_ENGINES.iter().find(|h| h.0 == e).map_or("", |h| h.2),
    }
}

/// How to parse the engine output.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Format {
    /// plain text (agy)
    Text,
    /// stream-json claude CLI
    ClaudeJson,
    /// Server-Sent Events OpenAI chat/completions (basalt)
    Sse,
    /// NDJSON of the native ollama API
    OllamaNd,
}

/// Settings (changed in the window, stored in settings.json) and values derived from them.
#[derive(Clone)]
pub(crate) struct Config {
    pub(crate) lang: String,
    pub(crate) engine: String,
    /// model of the current engine (None means default); derived from `models`
    pub(crate) model: Option<String>,
    /// reasoning effort of the current engine (None means the CLI default); derived from `efforts`
    pub(crate) effort: Option<String>,
    /// fallback engine; derived from `fallback_pref`
    pub(crate) fallback: Option<String>,
    pub(crate) delay_ms: u64,
    pub(crate) font: u32,
    /// idle minutes before the local model is unloaded (0 means never)
    pub(crate) idle_min: u64,
    /// show the translation sentence by sentence with the original under it
    pub(crate) bilingual: bool,
    /// journal mode: every translated block stays in the window
    pub(crate) journal: bool,
    /// bilingual mode with the focus on the original: it goes first and bright, the translation dimmed
    pub(crate) en_first: bool,
    /// bilingual mode as a table: the original on the left, the translation on the right
    pub(crate) table: bool,
    /// journal order: the newest block at the top (also the export order)
    pub(crate) newest_first: bool,
    /// engines and models last chosen for a comparison ("engine" or "engine:model")
    pub(crate) compare: Vec<String>,
    /// fallback engine: "auto" (claude <-> agy, claude backs up the rest), "none" or a name
    pub(crate) fallback_pref: String,
    /// model per engine; no entry means the default model
    pub(crate) models: HashMap<String, String>,
    /// reasoning effort per engine (claude, agy); no entry means the CLI default
    pub(crate) efforts: HashMap<String, String>,
}

/// The program used to be called tr-sel: its settings and journal directories are moved
/// to the new name on the first start (only if the new ones do not exist yet).
pub(crate) fn migrate_old_name() {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    for (var, default) in [("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share")] {
        let base = std::env::var_os(var).map(std::path::PathBuf::from).unwrap_or_else(|| home.join(default));
        let (old, new) = (base.join("tr-sel"), base.join("glosslog"));
        if old.is_dir() && !new.exists() {
            match std::fs::rename(&old, &new) {
                Ok(()) => eprintln!("glosslog: moved {} to {}", old.display(), new.display()),
                Err(e) => eprintln!("glosslog: failed to move {}: {e}", old.display()),
            }
        }
    }
}

pub(crate) fn settings_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("glosslog").join("settings.json")
}

impl Config {
    /// Saved settings on top of the defaults.
    pub(crate) fn load() -> Config {
        let mut c = Config {
            lang: "Russian".into(),
            engine: "claude".into(),
            model: None,
            effort: None,
            fallback: None,
            delay_ms: 700,
            font: 15,
            idle_min: 10,
            bilingual: false,
            journal: false,
            en_first: false,
            newest_first: false,
            table: false,
            compare: Vec::new(),
            fallback_pref: "auto".into(),
            models: HashMap::new(),
            efforts: HashMap::new(),
        };
        let saved: serde_json::Value = std::fs::read_to_string(settings_path()).ok()
            .and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let str_of = |k: &str| saved[k].as_str().filter(|v| !v.is_empty()).map(String::from);
        let u64_of = |k: &str| saved[k].as_u64();
        if let Some(v) = str_of("lang") { c.lang = v; }
        if let Some(v) = str_of("engine").filter(|e| ENGINES.contains(&e.as_str())) { c.engine = v; }
        if let Some(v) = str_of("fallback") { c.fallback_pref = v; }
        if let Some(v) = u64_of("delay_ms") { c.delay_ms = v.clamp(100, 5000); }
        if let Some(v) = u64_of("font") { c.font = v.clamp(8, 48) as u32; }
        if let Some(v) = u64_of("idle_min") { c.idle_min = v.min(240); }
        if let Some(v) = saved["bilingual"].as_bool() { c.bilingual = v; }
        if let Some(v) = saved["journal"].as_bool() { c.journal = v; }
        if let Some(v) = saved["en_first"].as_bool() { c.en_first = v; }
        if let Some(v) = saved["newest_first"].as_bool() { c.newest_first = v; }
        if let Some(v) = saved["table"].as_bool() { c.table = v; }
        if let Some(a) = saved["compare"].as_array() {
            c.compare = a.iter().filter_map(|v| v.as_str().map(String::from)).collect();
        }
        if let Some(m) = saved["models"].as_object() {
            for (e, v) in m {
                if let Some(v) = v.as_str().filter(|v| !v.is_empty()) {
                    c.models.insert(e.clone(), v.into());
                }
            }
        }
        if let Some(m) = saved["efforts"].as_object() {
            for (e, v) in m {
                if let Some(v) = v.as_str().filter(|v| EFFORTS.contains(v)) {
                    c.efforts.insert(e.clone(), v.into());
                }
            }
        }
        let engine = c.engine.clone();
        c.set_engine(&engine);
        c
    }

    pub(crate) fn save(&self) {
        let path = settings_path();
        let json = serde_json::json!({
            "lang": self.lang, "engine": self.engine, "fallback": self.fallback_pref,
            "models": self.models, "efforts": self.efforts, "delay_ms": self.delay_ms, "font": self.font,
            "idle_min": self.idle_min, "bilingual": self.bilingual, "journal": self.journal, "en_first": self.en_first,
            "newest_first": self.newest_first, "table": self.table, "compare": self.compare,
        });
        let tmp = path.with_extension("json.tmp");
        let ok = path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&tmp, serde_json::to_string_pretty(&json).unwrap_or_default()).is_ok()
            && std::fs::rename(&tmp, &path).is_ok();
        if !ok {
            eprintln!("glosslog: failed to save settings to {}", path.display());
        }
    }

    /// Change the main engine; recompute its model and the fallback engine.
    pub(crate) fn set_engine(&mut self, engine: &str) {
        self.engine = engine.into();
        self.model = self.models.get(engine).cloned();
        self.effort = self.efforts.get(engine).cloned().filter(|_| has_effort(engine));
        let default_fb = if engine == "claude" { "agy" } else { "claude" };
        self.fallback = match self.fallback_pref.as_str() {
            "none" => None,
            f if f != engine && ENGINES.contains(&f) => Some(f.into()),
            _ => Some(default_fb.into()),
        };
    }

    /// (program, arguments, output format) for `engine`
    pub(crate) fn command(&self, engine: &str, model: Option<&str>, effort: Option<&str>, text: &str) -> (String, Vec<String>, Format) {
        // always numbered sentences: one answer serves both display modes
        // (translation only / translation + original) and is cached once
        let sentences = split_sentences(text);
        let numbered: Vec<String> =
            sentences.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect();
        let prompt = PROMPT_BI.replace("{n}", &sentences.len().to_string())
            .replace("{lang}", &self.lang).replace("{text}", &numbered.join("\n"));
        if let Some(&(_, url, default_model)) = HTTP_ENGINES.iter().find(|e| e.0 == engine) {
            let mut body = serde_json::json!({
                "model": model.unwrap_or(default_model),
                "stream": true,
                "temperature": 0.2,
                "messages": [{"role": "user", "content": prompt}],
            });
            let format = if engine == "ollama" {
                // native API: temperature goes into options, keep_alive is how long to keep the model
                body.as_object_mut().unwrap().remove("temperature");
                body["options"] = serde_json::json!({ "temperature": 0.2, "num_ctx": OLLAMA_CTX });
                // thinking models (qwen3.5/3.6/3.8) would otherwise think before every
                // translation; models without thinking ignore the parameter
                body["think"] = false.into();
                body["keep_alive"] = self.keep_alive();
                Format::OllamaNd
            } else {
                // Qwen4 "thinks" for ~2.5 s by default; with a strong prompt and no
                // thinking the same quality arrives in ~1 s
                body["reasoning_effort"] = "none".into();
                Format::Sse
            };
            let args = ["-sS", "-N", "--fail-with-body", "--connect-timeout", "3",
                        "-H", "Content-Type: application/json", "-d", &body.to_string(), url];
            return ("curl".into(), args.map(String::from).to_vec(), format);
        }
        let mut args: Vec<String> = Vec::new();
        let format = if engine == "claude" { Format::ClaudeJson } else { Format::Text };
        if format == Format::ClaudeJson {
            for a in ["--model", model.unwrap_or("haiku"), "--tools", "", "--no-session-persistence",
                      "--output-format", "stream-json", "--include-partial-messages", "--verbose"] {
                args.push(a.into());
            }
        } else if let Some(m) = model {
            args.extend(["--model".into(), m.into()]);
        }
        if let Some(e) = effort.filter(|_| has_effort(engine)) {
            args.extend(["--effort".into(), e.into()]);
        }
        // -p strictly last and right before the prompt: agy treats the argument
        // after -p as the prompt, even if it is --model
        args.extend(["-p".into(), prompt]);
        (engine.into(), args, format)
    }

    /// keep_alive for ollama: the model unloads itself after idle_min minutes of idleness.
    pub(crate) fn keep_alive(&self) -> serde_json::Value {
        if self.idle_min == 0 { (-1).into() } else { format!("{}m", self.idle_min).into() }
    }

    /// Header label (the main engine is visible in the picker).
    pub(crate) fn label(&self) -> String {
        let model = match (&self.model, &self.effort) {
            (Some(m), Some(e)) => format!("{m} · {e} "),
            (Some(m), None) => format!("{m} "),
            (None, Some(e)) => format!("{e} "),
            (None, None) => String::new(),
        };
        match &self.fallback {
            Some(f) => format!("{model}→ {} · fallback {f}", self.lang),
            None => format!("{model}→ {}", self.lang),
        }
    }
}
