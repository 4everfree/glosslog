// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Window state: the current selection, cache, starting translations, preparing
//! local engines and the idle timer.

use crate::*;

pub(crate) const CACHE_SIZE: usize = 200;

pub(crate) struct State {
    pub(crate) cfg: Config,
    pub(crate) cache: HashMap<String, String>,
    pub(crate) order: VecDeque<String>,
    pub(crate) timer: Option<glib::SourceId>,
    pub(crate) last: String,
    pub(crate) paused: bool,
    pub(crate) seq: Arc<AtomicU64>,
    pub(crate) child: Slot,
    pub(crate) down: Cooldown,
    /// the last translation was made by the fallback engine
    pub(crate) via: Option<String>,
    /// ⟳ / engine switch: the previous answer, to tell the user if the new one is the same
    pub(crate) retry_prev: Option<String>,
    /// a comparison of engines is running (one at a time)
    pub(crate) comparing: bool,
    /// number of the current engine preparation; 0 means the engine is ready
    pub(crate) preparing: u64,
    pub(crate) prep_seq: u64,
    /// preparations run strictly one at a time
    pub(crate) prep_lock: Arc<Mutex<()>>,
    /// basalt was started by this window, so the window is the one to stop it
    pub(crate) basalt_ours: Arc<AtomicBool>,
    /// preparation warning (shown in the header)
    pub(crate) note: Option<String>,
    /// idle timer: unload basalt if there were no translations for idle_min minutes
    pub(crate) idle_timer: Option<glib::SourceId>,
    /// basalt was unloaded when idle: start it again on the next selection
    pub(crate) unloaded: bool,
    /// raw (numbered) model answer, whether it is complete, and the original by paragraphs
    pub(crate) raw: String,
    pub(crate) complete: bool,
    pub(crate) paras: Vec<Vec<String>>,
    pub(crate) tx: async_channel::Sender<Msg>,
    pub(crate) win: gtk::ApplicationWindow,
    pub(crate) css: gtk::CssProvider,
    /// where the translation is written now: the single-mode view or a journal card
    pub(crate) pane: Pane,
    pub(crate) main_pane: Pane,
    pub(crate) status: gtk::Label,
    pub(crate) stack: gtk::Stack,
    pub(crate) tags: gtk::TextTagTable,
    pub(crate) entries: Vec<Entry>,
    /// the card receiving the current translation
    pub(crate) cur: Option<gtk::Box>,
    pub(crate) list: gtk::Box,
    pub(crate) jscroll: gtk::ScrolledWindow,
    pub(crate) jcount: gtk::Label,
    /// weak self-reference, for card button handlers
    pub(crate) me: std::rc::Weak<RefCell<State>>,
    /// sentence memory: norm(original) → translation (from the journal and cache)
    pub(crate) mem: HashMap<String, String>,
    /// the current translation covers only the missing sentences of a block
    pub(crate) plan: Option<Plan>,
    /// after engine preparation translate again, bypassing the journal and memory
    /// (only after a manual engine switch)
    pub(crate) ready_force: bool,
    /// stream of the model answer for the missing sentences
    pub(crate) sub_raw: String,
}

impl State {
    pub(crate) fn set_status(&self, text: Option<&str>) {
        let base = match (&self.via, &self.note) {
            (Some(e), _) => format!("⚠ {e} (fallback) → {}", self.cfg.lang),
            (None, Some(n)) => format!("⚠ {n}"),
            (None, None) => self.cfg.label(),
        };
        let s = match text {
            Some(t) => t.to_string(),
            None if self.paused => format!("⏸ {base}"),
            None => base,
        };
        self.status.set_text(&s);
        self.status.set_tooltip_text(Some(&s)); // the label is ellipsized
    }

    /// Prepare the current engine in the background; translations wait for it.
    pub(crate) fn prepare_engine(&mut self) {
        let engine = self.cfg.engine.clone();
        let busy = match engine.as_str() {
            "basalt" => "starting basalt…",
            "ollama" => "loading the ollama model…",
            _ => return,
        };
        self.prep_seq += 1;
        self.preparing = self.prep_seq;
        self.note = None;
        self.set_status(Some(busy));
        let (prep, model, keep) = (self.prep_seq, self.cfg.model.clone(), self.cfg.keep_alive());
        let (lock, ours, tx) = (self.prep_lock.clone(), self.basalt_ours.clone(), self.tx.clone());
        thread::spawn(move || {
            let _g = lock.lock().unwrap();
            let result = prepare(&engine, model.as_deref(), keep, &ours);
            let _ = tx.send_blocking(Msg::Ready { prep, result });
        });
    }

    pub(crate) fn start(&mut self, text: String, force: bool) {
        self.last = text.clone();
        if self.unloaded {
            // basalt was unloaded when idle: start it, translate after Msg::Ready
            self.unloaded = false;
            self.prepare_engine();
        }
        if self.preparing != 0 {
            // the engine is still starting: translate this selection when it is ready
            reap(&self.child);
            self.seq.fetch_add(1, Ordering::SeqCst);
            return;
        }
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        reap(&self.child);
        self.retry_prev = None;
        if force && !self.cfg.journal && !self.raw.is_empty() {
            self.retry_prev = Some(self.raw.clone());
        }
        self.raw.clear();
        self.complete = false;
        self.plan = None;
        self.sub_raw.clear();
        self.paras = split_paragraphs(&text);
        if self.cfg.journal {
            let key = norm(&text);
            if !force && key.chars().count() >= CONTAINED_MIN {
                // the selection lies entirely inside another finished block: show that one
                if let Some(i) = self.entries.iter()
                    .position(|e| e.saved && norm(&e.text) != key && norm(&e.text).contains(&key)) {
                    self.flash(i);
                    let msg = format!("part of the block from {}", self.entries[i].time);
                    self.set_status(Some(&msg));
                    return;
                }
            }
            match self.entries.iter().position(|e| norm(&e.text) == key) {
                Some(i) if !force && self.entries[i].saved => {
                    // already translated: show it instead of duplicating
                    self.flash(i);
                    self.set_status(Some("already in the journal"));
                    return;
                }
                Some(i) => {
                    // ⟳ or an engine switch: translate the same block again, showing which one
                    if self.entries[i].saved {
                        self.retry_prev = Some(self.entries[i].raw.clone());
                    }
                    self.flash(i);
                    self.entries[i].saved = false;
                    self.cur = Some(self.entries[i].card.clone());
                    self.pane = self.entries[i].pane.clone();
                }
                None => {
                    self.drop_unsaved();
                    let i = self.add_entry(now_label(), self.cfg.engine.clone(), self.cfg.lang.clone(),
                                           text.clone(), String::new(), false);
                    self.cur = Some(self.entries[i].card.clone());
                    self.pane = self.entries[i].pane.clone();
                    self.scroll_to_newest();
                }
            }
        } else {
            self.cur = None;
            self.pane = self.main_pane.clone();
        }
        if !force {
            if let Some(res) = self.cache.get(&text).cloned() {
                self.show(&res, true);
                let engine = self.cfg.engine.clone();
                self.finish_entry(&res, engine);
                self.set_status(None);
                return;
            }
        }
        let mut text = text;
        let mut status = "translating…".to_string();
        if !force {
            // sentences translated before are taken from memory
            let sents: Vec<String> = self.paras.concat();
            let known: Vec<Option<String>> = sents.iter().map(|s| self.mem.get(&norm(s)).cloned()).collect();
            let missing: Vec<&String> = sents.iter().zip(&known).filter(|(_, k)| k.is_none()).map(|p| p.0).collect();
            if missing.is_empty() && !sents.is_empty() {
                let res = merge(&known, "", true);
                self.show(&res, true);
                self.finish_entry(&res, "memory".into());
                self.remember(text, res);
                let msg = format!("from memory: {} sent.", sents.len());
                self.set_status(Some(&msg));
                return;
            }
            let sub = missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n\n");
            // the model gets exactly the missing sentences, if they split the same way
            if missing.len() < sents.len() && split_sentences(&sub).len() == missing.len() {
                status = format!("translating {} of {} sent. (the rest from memory)", missing.len(), sents.len());
                let full = std::mem::replace(&mut text, sub);
                self.plan = Some(Plan { full_text: full, known });
            }
        }
        self.pane.set_text("");
        self.set_status(Some(&status));
        let (cfg, cur, slot, tx) = (self.cfg.clone(), self.seq.clone(), self.child.clone(), self.tx.clone());
        let down = self.down.clone();
        thread::spawn(move || translate(cfg, text, seq, cur, slot, tx, down));
    }

    /// Show the answer (whole or a streamed piece) in the current mode.
    pub(crate) fn show(&mut self, res: &str, complete: bool) {
        self.raw = res.to_string();
        self.complete = complete;
        self.redraw();
    }

    /// Redraw the current answer (e.g. after switching RU / RU+EN).
    pub(crate) fn redraw(&self) {
        if !self.raw.is_empty() {
            self.pane.render(&self.paras, &self.raw, self.complete, self.cfg.bilingual, self.cfg.en_first, self.cfg.table);
        }
    }

    /// A setting changed the meaning of the translation (language, model): the cache is
    /// stale, the current selection is translated again.
    pub(crate) fn retranslate(&mut self) {
        self.cache.clear();
        self.order.clear();
        self.rebuild_mem(); // the language may have changed: memory of the same language only
        if self.preparing == 0 && !self.last.is_empty() {
            let t = self.last.clone();
            self.start(t, true);
        } else {
            self.set_status(None);
        }
    }

    pub(crate) fn remember(&mut self, text: String, res: String) {
        self.learn(&text, &res);
        if self.cache.insert(text.clone(), res).is_none() {
            self.order.push_back(text);
            if self.order.len() > CACHE_SIZE {
                if let Some(old) = self.order.pop_front() {
                    self.cache.remove(&old);
                }
            }
        }
    }
}

/// (Re)start the idle timer. Only basalt started by the window is unloaded:
/// ollama unloads its model itself (keep_alive), someone else's basalt is not ours.
pub(crate) fn arm_idle(s: &mut State, st: &Rc<RefCell<State>>) {
    if let Some(t) = s.idle_timer.take() {
        t.remove();
    }
    let idle = s.cfg.idle_min;
    if idle == 0 || s.cfg.engine != "basalt" || !s.basalt_ours.load(Ordering::SeqCst) {
        return;
    }
    let st2 = st.clone();
    s.idle_timer = Some(glib::timeout_add_local_once(Duration::from_secs(idle * 60), move || {
        let mut s = st2.borrow_mut();
        s.idle_timer = None;
        if s.cfg.engine != "basalt" || s.preparing != 0 {
            return;
        }
        s.unloaded = true;
        s.note = Some(format!("basalt unloaded after {idle} min idle; it will start on the next selection"));
        s.set_status(None);
        let (lock, ours) = (s.prep_lock.clone(), s.basalt_ours.clone());
        thread::spawn(move || {
            let _g = lock.lock().unwrap();
            if ours.swap(false, Ordering::SeqCst) {
                sh("systemctl", &["--user", "stop", BASALT_UNIT]);
            }
        });
    }));
}

/// Debug output to stderr: GLOSSLOG_DEBUG=1 glosslog
pub(crate) fn debug(msg: impl FnOnce() -> String) {
    if std::env::var_os("GLOSSLOG_DEBUG").is_some() {
        eprintln!("[glosslog] {}", msg());
    }
}

pub(crate) fn on_selection(st: &Rc<RefCell<State>>, raw: String) {
    let mut s = st.borrow_mut();
    debug(|| format!("selection {} chars; paused={} window active={} unloaded={} preparing={}",
                     raw.chars().count(), s.paused, s.win.is_active(), s.unloaded, s.preparing));
    if s.paused || s.win.is_active() {
        return; // our own window is not translated
    }
    let text = clean(&raw);
    if text.chars().count() < 2 || text == s.last {
        return;
    }
    if let Some(t) = s.timer.take() {
        t.remove();
    }
    let st2 = st.clone();
    s.timer = Some(glib::timeout_add_local_once(Duration::from_millis(s.cfg.delay_ms), move || {
        let mut s = st2.borrow_mut();
        s.timer = None;
        s.start(text, false);
    }));
}
