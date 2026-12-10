// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Comparing engines: one journal block translated by several engines and models,
//! the results written side by side to a Markdown file.
//!
//! Cloud engines run in parallel; local models run one after another (they do not fit
//! in VRAM together), and afterwards the main local engine is prepared again.
//! The fallback engine is off, so every answer comes from the engine it is labelled with.

use crate::*;

/// One engine with one model.
#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) engine: String,
    pub(crate) model: Option<String>,
    /// reasoning effort from the settings (claude, agy)
    pub(crate) effort: Option<String>,
    /// shown in the list only (model size)
    pub(crate) note: String,
}

impl Target {
    /// Key saved in the settings to restore the last choice.
    pub(crate) fn id(&self) -> String {
        match &self.model {
            Some(m) => format!("{}:{m}", self.engine),
            None => self.engine.clone(),
        }
    }

    pub(crate) fn label(&self) -> String {
        match (&self.model, &self.effort) {
            (Some(m), Some(e)) => format!("{} ({m}, {e})", self.engine),
            (Some(m), None) => format!("{} ({m})", self.engine),
            (None, Some(e)) => format!("{} ({e})", self.engine),
            (None, None) => self.engine.clone(),
        }
    }

    fn local(&self) -> bool {
        HTTP_ENGINES.iter().any(|h| h.0 == self.engine)
    }
}

/// What a block can be compared on: cloud CLIs found in PATH (with the model from the
/// settings), every installed ollama model, basalt.
pub(crate) fn targets(cfg: &Config) -> Vec<Target> {
    let mut v = Vec::new();
    for e in ENGINES.into_iter().filter(|e| available(e)) {
        if e == "ollama" {
            for (m, gib) in ollama_models() {
                v.push(Target { engine: e.into(), model: Some(m), effort: None, note: format!("{gib:.0} GB") });
            }
        } else {
            let model = cfg.models.get(e).cloned()
                .or_else(|| Some(default_model(e).to_string()).filter(|m| !m.is_empty()));
            let effort = cfg.efforts.get(e).cloned().filter(|_| has_effort(e));
            v.push(Target { engine: e.into(), model, effort, note: String::new() });
        }
    }
    v
}

/// Ids checked when nothing was saved yet: the cloud engines and the main ollama model.
pub(crate) fn default_choice(cfg: &Config, all: &[Target]) -> Vec<String> {
    let main_ollama = cfg.models.get("ollama").cloned().unwrap_or_else(|| default_model("ollama").into());
    all.iter()
        .filter(|t| !t.local() || (t.engine == "ollama" && t.model.as_deref() == Some(main_ollama.as_str())))
        .map(Target::id).collect()
}

/// One translation with a fixed engine and model, no fallback. Blocks the thread.
fn translate_with(cfg: &Config, t: &Target, text: &str) -> Result<String, String> {
    let mut cfg = cfg.clone();
    cfg.engine = t.engine.clone();
    cfg.model = t.model.clone();
    cfg.effort = t.effort.clone();
    cfg.fallback = None;
    let (tx, rx) = async_channel::unbounded();
    translate(cfg, text.to_string(), 1, Arc::new(AtomicU64::new(1)), Slot::default(), tx, Cooldown::default());
    let mut out = Err("no answer".to_string());
    while let Ok(msg) = rx.try_recv() {
        if let Msg::Done { res, ok, .. } = msg {
            out = if ok { Ok(res) } else { Err(res) };
        }
    }
    out
}

/// One row of the comparison: label, the numbered answer or an error, seconds.
pub(crate) type Row = (String, Result<String, String>, Option<f64>);

/// The comparison file: a summary table, every sentence with all translations under it,
/// then each translation as a whole.
pub(crate) fn compare_markdown(text: &str, lang: &str, time: &str, rows: &[Row]) -> String {
    let sents = split_paragraphs(text).concat();
    let parsed: Vec<Option<Vec<Option<String>>>> = rows.iter()
        .map(|(_, r, _)| r.as_ref().ok().map(|raw| parse_numbered(raw, sents.len(), true))
            .filter(|tr| tr.iter().any(Option::is_some)))
        .collect();
    let mut out = format!("# Translation comparison\n\n{time} · to {lang} · {} sentences\n\n", sents.len());
    out += "| engine | time | result |\n|---|---|---|\n";
    for ((label, res, secs), p) in rows.iter().zip(&parsed) {
        let secs = secs.map_or("—".to_string(), |s| format!("{s:.1} s"));
        let state = match (res, p) {
            (Err(_), _) => "error",
            (Ok(_), None) => "answer not numbered",
            (Ok(_), Some(_)) => "ok",
        };
        out += &format!("| {label} | {secs} | {state} |\n");
    }
    out += "\n## By sentence\n";
    for (i, s) in sents.iter().enumerate() {
        out += &format!("\n### {}\n\n> {s}\n\n", i + 1);
        for ((label, _, _), p) in rows.iter().zip(&parsed) {
            if let Some(tr) = p {
                let line = tr[i].as_deref().unwrap_or("—");
                out += &format!("- **{label}:** {line}\n");
            }
        }
    }
    out += "\n## Full translations\n";
    for (label, res, _) in rows {
        let body = match res {
            Ok(raw) => entry_markdown(text, raw, false, false),
            Err(e) => format!("Error:\n\n```\n{}\n```", e.trim()),
        };
        out += &format!("\n### {label}\n\n{body}\n");
    }
    out
}

pub(crate) fn compare_dir() -> std::path::PathBuf {
    journal_path().with_file_name("compare")
}

impl State {
    /// Translate the journal block `card` with every target and save the comparison.
    pub(crate) fn start_compare(&mut self, card: &gtk::Box, chosen: Vec<Target>, open: bool) {
        let Some(e) = self.entries.iter().find(|e| e.card == *card) else { return };
        if !e.saved {
            return self.set_status(Some("the translation of this block is not finished"));
        }
        if self.comparing {
            return self.set_status(Some("a comparison is already running"));
        }
        if chosen.is_empty() {
            return;
        }
        let (text, first) = (e.text.clone(), (format!("{} (journal)", e.engine), Ok(e.raw.clone()), None));
        self.cfg.compare = chosen.iter().map(Target::id).collect();
        self.cfg.save();
        self.comparing = true;
        let n = chosen.len();
        self.set_status(Some(&format!("comparing: 0 of {n} done…")));

        let (tx, rx) = async_channel::unbounded::<(usize, Result<String, String>, f64)>();
        let (local, cloud): (Vec<_>, Vec<_>) = chosen.iter().cloned().enumerate().partition(|(_, t)| t.local());
        for (i, t) in cloud {
            let (cfg, text, tx) = (self.cfg.clone(), text.clone(), tx.clone());
            thread::spawn(move || {
                let t0 = Instant::now();
                let res = translate_with(&cfg, &t, &text);
                let _ = tx.send_blocking((i, res, t0.elapsed().as_secs_f64()));
            });
        }
        if !local.is_empty() {
            // afterwards the main local engine gets its model back (unless it was unloaded when idle)
            let main_local = HTTP_ENGINES.iter().any(|h| h.0 == self.cfg.engine) && !self.unloaded;
            let restore = main_local.then(|| (self.cfg.engine.clone(), self.cfg.model.clone()));
            let (cfg, text, tx) = (self.cfg.clone(), text.clone(), tx.clone());
            let (lock, ours) = (self.prep_lock.clone(), self.basalt_ours.clone());
            thread::spawn(move || {
                let _g = lock.lock().unwrap();
                for (i, t) in local {
                    let t0 = Instant::now();
                    let res = prepare(&t.engine, t.model.as_deref(), cfg.keep_alive(), &ours)
                        .and_then(|_| translate_with(&cfg, &t, &text));
                    let _ = tx.send_blocking((i, res, t0.elapsed().as_secs_f64()));
                }
                match restore {
                    Some((e, m)) => drop(prepare(&e, m.as_deref(), cfg.keep_alive(), &ours)),
                    // basalt started for the comparison only: free the GPU
                    None if ours.swap(false, Ordering::SeqCst) => drop(sh("systemctl", &["--user", "stop", BASALT_UNIT])),
                    None => {}
                }
            });
        }
        drop(tx);

        let me = self.me.clone();
        let labels: Vec<String> = chosen.iter().map(Target::label).collect();
        let lang = self.cfg.lang.clone();
        glib::spawn_future_local(async move {
            let mut got: Vec<Option<(Result<String, String>, f64)>> = vec![None; n];
            let mut done = 0;
            while let Ok((i, res, secs)) = rx.recv().await {
                got[i] = Some((res, secs));
                done += 1;
                if let Some(st) = me.upgrade() {
                    st.borrow().set_status(Some(&format!("comparing: {done} of {n} done…")));
                }
            }
            let mut rows = vec![first];
            for (label, r) in labels.into_iter().zip(got) {
                let (res, secs) = r.unwrap_or((Err("the engine thread stopped".into()), 0.0));
                rows.push((label, res, Some(secs)));
            }
            let stamp = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d_%H-%M-%S").ok())
                .map(|s| s.to_string()).unwrap_or_else(|| "comparison".into());
            let path = compare_dir().join(format!("{stamp}.md"));
            let md = compare_markdown(&text, &lang, &now_label(), &rows);
            let written = std::fs::create_dir_all(compare_dir()).and_then(|_| std::fs::write(&path, md));
            let Some(st) = me.upgrade() else { return };
            let mut s = st.borrow_mut();
            s.comparing = false;
            match written {
                Ok(()) => {
                    let ok = rows.iter().skip(1).filter(|r| r.1.is_ok()).count();
                    s.set_status(Some(&format!("comparison saved ({ok} of {n} ok): {}", path.display())));
                    if open {
                        gtk::FileLauncher::new(Some(&gtk::gio::File::for_path(&path)))
                            .launch(Some(&s.win), gtk::gio::Cancellable::NONE, |_| {});
                    }
                }
                Err(e) => s.set_status(Some(&format!("comparison not saved: {e}"))),
            }
        });
    }
}

/// The list of engines and models for a card, opened by its compare button.
pub(crate) fn compare_popover(button: &gtk::Button, st: &Rc<RefCell<State>>, card: &gtk::Box) {
    let (all, saved) = {
        let s = st.borrow();
        let all = targets(&s.cfg);
        let saved = if s.cfg.compare.is_empty() { default_choice(&s.cfg, &all) } else { s.cfg.compare.clone() };
        (all, saved)
    };
    let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4)
        .margin_top(8).margin_bottom(8).margin_start(8).margin_end(8).build();
    let title = gtk::Label::builder().label("Translate this block with:").xalign(0.0).build();
    title.add_css_class("heading");
    col.append(&title);
    let checks: Vec<(gtk::CheckButton, Target)> = all.into_iter().map(|t| {
        let text = if t.note.is_empty() { t.label() } else { format!("{}  ·  {}", t.label(), t.note) };
        let c = gtk::CheckButton::builder().label(text).active(saved.contains(&t.id())).build();
        col.append(&c);
        (c, t)
    }).collect();
    let open = gtk::CheckButton::builder().label("Open the file when done").active(true).margin_top(6).build();
    col.append(&open);
    let hint = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(36)
        .label("Cloud engines run in parallel, local models one after another. \
                The result is a Markdown file next to the journal.").build();
    hint.add_css_class("dim-label");
    col.append(&hint);
    let go = gtk::Button::builder().label("Translate").margin_top(6).build();
    go.add_css_class("suggested-action");
    col.append(&go);
    let busy = st.borrow().comparing;
    go.set_sensitive(!busy);
    if busy {
        go.set_label("A comparison is running…");
    }

    let pop = gtk::Popover::builder().child(&col).build();
    pop.set_parent(button);
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    let (st, card, p2) = (st.clone(), card.clone(), pop.clone());
    go.connect_clicked(move |_| {
        let chosen: Vec<Target> = checks.iter().filter(|(c, _)| c.is_active()).map(|(_, t)| t.clone()).collect();
        p2.popdown();
        st.borrow_mut().start_compare(&card, chosen, open.is_active());
    });
    pop.popup();
}
