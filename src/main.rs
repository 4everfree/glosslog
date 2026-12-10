// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! glosslog: a translator and translation journal for selected text (Wayland, GTK4).
//!
//! Select text in any window (PDF, browser) and its translation appears in the window on the right.
//!
//! * `wl-paste --primary --watch` reports every new PRIMARY selection;
//!   nothing is polled while idle;
//! * debounce: while the selection is being dragged, only the settled one is translated;
//! * the translator is an external CLI (claude/agy) started for one request
//!   or a local HTTP engine (ollama/basalt); answers are streamed;
//! * a new selection kills an unfinished translation; finished translations are cached;
//! * selections inside the translator window are ignored (the translation can be copied).
//!
//! Modules: `config` settings; `text` cleaning and splitting text, the interlinear view;
//! `engines` engines and selection watching; `local` ollama/basalt;
//! `state` window state and starting translations; `journal` the journal and sentence
//! memory; `compare` one block translated by several engines; `ui` the window and the
//! settings panel.

mod compare;
mod config;
mod engines;
mod journal;
mod local;
mod state;
mod text;
mod ui;

use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) use compare::*;
pub(crate) use config::*;
pub(crate) use engines::*;
pub(crate) use journal::*;
pub(crate) use local::*;
pub(crate) use state::*;
pub(crate) use text::*;
pub(crate) use ui::*;

const USAGE: &str = "glosslog              translator window; all settings via the ⚙ button
glosslog --once TEXT  translate to the terminal (TEXT \"-\" reads stdin) with the saved settings

Options (for the window and --once):
  -e, --engine NAME  start with this engine; if the window is already open, switch it there
  -m, --model NAME   model for this engine (this run only)
      --effort LEVEL reasoning effort for claude and agy: low, medium, high, xhigh, max
                     (this run only)

Settings are stored in ~/.config/glosslog/settings.json.
Engines: claude, agy are cloud CLIs; ollama, basalt are local.";

fn die(msg: &str) -> ! {
    eprintln!("glosslog: {msg}");
    std::process::exit(2)
}

fn main() -> glib::ExitCode {
    // A text window needs no GPU: the cairo software renderer takes ~37 MB PSS
    // versus ~90 MB for GL on NVIDIA. Overridden by the GSK_RENDERER variable.
    if std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: no threads yet
        unsafe { std::env::set_var("GSK_RENDERER", "cairo") };
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut engine, mut model, mut once) = (None::<String>, None::<String>, None::<String>);
    let mut effort = None::<String>;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned()
            .unwrap_or_else(|| die(&format!("{name} needs a value\n\n{USAGE}")));
        match a.as_str() {
            "-e" | "--engine" => engine = Some(value(a)),
            "-m" | "--model" => model = Some(value(a)),
            "--effort" => effort = Some(value(a)),
            "--once" => once = Some(value(a)),
            "-h" | "--help" => {
                println!("{USAGE}");
                return glib::ExitCode::SUCCESS;
            }
            _ => die(&format!("unknown argument: {a}\n\n{USAGE}")),
        }
    }
    // after --help: only a real start moves the old tr-sel directories
    migrate_old_name();
    let mut cfg = Config::load();
    if let Some(e) = &engine {
        if !ENGINES.contains(&e.as_str()) {
            die(&format!("unknown engine {e}; engines: {}", ENGINES.join(", ")));
        }
        if !available(e) {
            die(&format!("{e} is not installed (not found in PATH)"));
        }
        cfg.set_engine(e);
    }
    if let Some(m) = model {
        cfg.model = Some(m);
    }
    if let Some(e) = effort {
        if !EFFORTS.contains(&e.as_str()) {
            die(&format!("unknown effort {e}; levels: {}", EFFORTS.join(", ")));
        }
        cfg.effort = Some(e);
    }
    if let Some(text) = once {
        return run_once_cli(cfg, text);
    }
    let watcher: Slot = Arc::default();
    let child: Slot = Arc::default();
    let app = gtk::Application::builder().application_id("io.github._4everfree.Glosslog").build();
    let basalt_ours = Arc::new(AtomicBool::new(false));
    let (w, c, b) = (watcher.clone(), child.clone(), basalt_ours.clone());
    app.connect_activate(move |app| {
        if let Some(win) = app.active_window() {
            return win.present();
        }
        build(app, cfg.clone(), w.clone(), c.clone(), b.clone());
    });
    app.connect_shutdown(move |_| {
        reap(&watcher);
        reap(&child);
        // basalt started by the window is stopped on exit to free the GPU
        if basalt_ours.load(Ordering::SeqCst) {
            sh("systemctl", &["--user", "stop", BASALT_UNIT]);
        }
    });
    // clean exit (stopping our basalt): Ctrl+Q or over D-Bus:
    // gdbus call --session --dest io.github._4everfree.Glosslog \
    //   --object-path /io/github/_4everfree/Glosslog --method org.gtk.Actions.Activate quit [] {}
    let quit = gtk::gio::SimpleAction::new("quit", None);
    let a2 = app.clone();
    quit.connect_activate(move |_, _| a2.quit());
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Ctrl>q"]);
    // the window is already open (this process is only a remote): switch its engine there
    if let Some(e) = engine {
        if app.register(gtk::gio::Cancellable::NONE).is_ok() && app.is_remote() {
            app.activate_action("engine", Some(&e.to_variant()));
        }
    }
    // our arguments are parsed already, GTK does not get them
    app.run_with_args::<&str>(&[])
}

/// --once mode: translation to the terminal (the answer to stdout, service output to stderr).
fn run_once_cli(cfg: Config, text: String) -> glib::ExitCode {
    let text = if text == "-" {
        let mut s = String::new();
        let _ = std::io::stdin().read_to_string(&mut s);
        s
    } else {
        text
    };
    let text = clean(&text);
    if HTTP_ENGINES.iter().any(|e| e.0 == cfg.engine) {
        // local engine: free VRAM and start it; basalt is left running
        // so repeated --once runs do not wait for it to load
        let t0 = Instant::now();
        eprintln!("[preparing {}…]", cfg.engine);
        match prepare(&cfg.engine, cfg.model.as_deref(), cfg.keep_alive(), &AtomicBool::new(false)) {
            Ok(None) => eprintln!("[{} ready in {:.1} s]", cfg.engine, t0.elapsed().as_secs_f64()),
            Ok(Some(note)) => eprintln!("[⚠ {note}]"),
            Err(e) => eprintln!("[⚠ {}: {e}]", cfg.engine),
        }
    }
    let (paras, bilingual) = (split_paragraphs(&text), cfg.bilingual);
    let (tx, rx) = async_channel::unbounded::<Msg>();
    let started = Instant::now();
    thread::spawn(move || translate(cfg, text, 1, Arc::new(AtomicU64::new(1)), Slot::default(),
                                    tx, Cooldown::default()));
    while let Ok(msg) = rx.recv_blocking() {
        match msg {
            Msg::Delta(_, _) => {} // the answer is numbered: print the assembled one at the end
            Msg::Retry(_, note) => {
                eprintln!("[{note}]");
            }
            Msg::Done { res, ok, via, .. } => {
                match compose(&paras, &res, true, bilingual, false).filter(|_| ok) {
                    Some(parts) => print!("{}", parts.into_iter().map(|p| p.0).collect::<String>()),
                    None => print!("{res}"),
                }
                println!();
                let via = via.map(|v| format!(", fallback {v}")).unwrap_or_default();
                eprintln!("[{:.1} s{via}]", started.elapsed().as_secs_f64());
                return if ok { glib::ExitCode::SUCCESS } else { glib::ExitCode::FAILURE };
            }
            _ => {}
        }
    }
    glib::ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_model_list() {
        let out = "Fetching available models...\n\
            gemini-4-neon-high\tGemini 4 Neon (High)\n\
            gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
            gemini-4-neon-low\tGemini 4 Neon (Low)\n\
            gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
            claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n";
        let v = parse_agy_models(out);
        let ids: Vec<&str> = v.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gemini-4-neon", "gemini-pro-orchestrator", "claude-sonnet-5-5"]);
        assert_eq!(v[0].name, "Gemini 4 Neon");
        assert_eq!(v[0].efforts, ["low", "high", "xhigh"]);
        // no effort suffix: the name keeps its parentheses, no levels
        assert_eq!(v[1].name, "Orchestrator (Carbon)");
        assert!(v[1].efforts.is_empty());
    }

    #[test]
    fn effort_argument() {
        let c = Config::load();
        let has = |engine: &str, effort: Option<&str>| {
            let (_, args, _) = c.command(engine, Some("m"), effort, "Hi.");
            args.windows(2).any(|w| w[0] == "--effort" && w[1] == "high")
        };
        assert!(has("claude", Some("high")));
        assert!(has("agy", Some("high")));
        assert!(!has("agy", None));
        assert!(!has("ollama", Some("high"))); // local engines take no --effort
        // -p stays last, right before the prompt
        let (_, args, _) = c.command("agy", Some("m"), Some("low"), "Hi.");
        assert_eq!(args[args.len() - 2], "-p");
    }

    #[test]
    fn normalize() {
        assert_eq!(norm("It’s a  “Test” — ok."), norm("it's a \"test\" - OK"));
        assert_ne!(norm("One."), norm("Two."));
    }

    #[test]
    fn merge_with_memory() {
        let known = vec![Some("Uno.".to_string()), None, Some("Tres.".to_string()), None];
        assert_eq!(merge(&known, "1. Dos.\n2. Cuatro.", true), "1. Uno.\n2. Dos.\n3. Tres.\n4. Cuatro.\n");
        // streaming: an unfinished model line is not shown yet
        assert_eq!(merge(&known, "1. Dos.\n2. Cuat", false), "1. Uno.\n2. Dos.\n3. Tres.\n");
        // missing sentences joined by a blank line split the same way
        let sents = split_paragraphs("Mr. Smith went home. He slept.").concat();
        assert_eq!(split_sentences(&sents.join("\n\n")), sents);
    }

    #[test]
    fn markdown_export() {
        let (text, raw) = ("One. Two.\n\nThree.", "1. Uno.\n2. Dos.\n3. Tres.");
        assert_eq!(entry_markdown(text, raw, true, false), "Uno.  \n*One.*\n\nDos.  \n*Two.*\n\nTres.  \n*Three.*");
        assert_eq!(entry_markdown(text, raw, false, false), "Uno. Dos.\n\nTres.");
        assert_eq!(entry_markdown("One.", "1. Uno.", true, true), "One.  \n*Uno.*");
        let en_first: String = compose(&split_paragraphs(text), raw, true, true, true).unwrap()
            .into_iter().map(|p| p.0).collect();
        assert_eq!(en_first, "One.\nUno.\n\nTwo.\nDos.\n\nThree.\nTres.");
    }

    #[test]
    fn table_view() {
        let rows = table_rows(&split_paragraphs("One. Two.\n\nThree."), "1. Uno.\n2. Dos.\n3. Tres.", true).unwrap();
        assert_eq!(rows, [("One.".into(), "Uno.".into(), false), ("Two.".into(), "Dos.".into(), false),
                          ("Three.".into(), "Tres.".into(), true)]);
        // streaming: only finished lines
        assert_eq!(table_rows(&split_paragraphs("One. Two."), "1. Uno.\n2. Do", false).unwrap().len(), 1);
        assert_eq!(entry_markdown_table("A | b. C.", "1. Uno.\n2. Dos.", false),
                   "| Original | Translation |\n|---|---|\n| *A \\| b.* | Uno. |\n| *C.* | Dos. |");
    }

    #[test]
    fn compare_export() {
        let rows: Vec<Row> = vec![
            ("claude (journal)".into(), Ok("1. Uno.\n2. Dos.".into()), None),
            ("ollama (qwen)".into(), Ok("1. Una.\n2. Dos.".into()), Some(3.25)),
            ("agy".into(), Err("rate limit".into()), Some(1.0)),
        ];
        let md = compare_markdown("One. Two.", "Spanish", "07.12 10:00", &rows);
        assert!(md.contains("| ollama (qwen) | 3.2 s | ok |"));
        assert!(md.contains("| agy | 1.0 s | error |"));
        assert!(md.contains("### 1\n\n> One.\n\n- **claude (journal):** Uno.\n- **ollama (qwen):** Una.\n"));
        assert!(md.contains("### agy\n\nError:\n\n```\nrate limit\n```"));
        assert!(md.contains("### ollama (qwen)\n\nUna. Dos.\n"));
    }

    #[test]
    fn settings_roundtrip() {
        let dir = std::env::temp_dir().join(format!("glosslog-test-{}", std::process::id()));
        // SAFETY: the only test that touches the environment
        unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
        let mut c = Config::load(); // no file: defaults
        assert_eq!((c.engine.as_str(), c.lang.as_str(), c.bilingual), ("claude", "Russian", false));
        c.lang = "Spanish".into();
        c.bilingual = true;
        c.font = 20;
        c.fallback_pref = "none".into();
        c.models.insert("ollama".into(), "qwen3-coder:q6".into());
        c.set_engine("ollama");
        c.save();
        let l = Config::load();
        assert_eq!((l.engine.as_str(), l.lang.as_str(), l.bilingual, l.font), ("ollama", "Spanish", true, 20));
        assert_eq!(l.model.as_deref(), Some("qwen3-coder:q6"));
        assert_eq!(l.fallback, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn views_from_one_answer() {
        let paras = split_paragraphs("One. Two.\n\nThree.");
        let raw = "1. Uno.\n2. Dos.\n3. Tres.";
        let join = |b| compose(&paras, raw, true, b, false).unwrap().into_iter().map(|p| p.0).collect::<String>();
        assert_eq!(join(false), "Uno. Dos.\n\nTres.");
        assert_eq!(join(true), "Uno.\nOne.\n\nDos.\nTwo.\n\nTres.\nThree.");
        // streaming: the last line is still being written, only the finished part is shown
        let part = compose(&paras, "1. Uno.\n2. Do", false, false, false).unwrap();
        assert_eq!(part.into_iter().map(|p| p.0).collect::<String>(), "Uno.");
    }

    #[test]
    fn sentences() {
        assert_eq!(split_sentences("You can do it. It is easy! Is it? Yes."),
                   ["You can do it.", "It is easy!", "Is it?", "Yes."]);
        assert_eq!(split_sentences("Use tools, e.g. grep. Ask Mr. Smith. J. R. R. Tolkien wrote it."),
                   ["Use tools, e.g. grep.", "Ask Mr. Smith.", "J. R. R. Tolkien wrote it."]);
        assert_eq!(split_sentences("He said \"stop.\" Then left.\n\nNew para"),
                   ["He said \"stop.\"", "Then left.", "New para"]);
        assert_eq!(split_sentences("Version 2.5 is out. the end"), ["Version 2.5 is out. the end"]);
        assert_eq!(split_sentences("Llegó tarde. ¿Por qué? ¡No lo sé! El Sr. García habló."),
                   ["Llegó tarde.", "¿Por qué?", "¡No lo sé!", "El Sr. García habló."]);
    }

    #[test]
    fn numbered() {
        let tr = parse_numbered("1. Uno\n2) Dos\n3. Tres", 3, true);
        assert_eq!(tr, [Some("Uno".into()), Some("Dos".into()), Some("Tres".into())]);
        let partial = parse_numbered("1. Uno\n2. Do", 3, false);
        assert_eq!(partial, [Some("Uno".into()), None, None]);
    }

    #[test]
    fn pdf_artifacts() {
        assert_eq!(clean("find and fix prob-\nlems. For\nexample"), "find and fix problems. For example");
        assert_eq!(clean("a\n\n\nb"), "a\n\nb");
        assert_eq!(clean("  soft\u{ad}hyphen \r\n  x  "), "softhyphen x");
        assert_eq!(clean("well-known"), "well-known");
        assert_eq!(clean("dash -\nnext"), "dash - next");
        assert_eq!(clean("\u{fffc}ACME «VB-1066»\u{200b}\u{7}"), "ACME «VB-1066»");
    }
}
