// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Translation journal.
//!
//! Journal mode: every translated block stays as an interlinear card;
//! the journal is stored in ~/.local/share/glosslog/journal.json and exported to Markdown.

use crate::*;

/// A block translated partially: some sentences were taken from memory.
pub(crate) struct Plan {
    pub(crate) full_text: String,
    pub(crate) known: Vec<Option<String>>,
}

/// Minimum length of a selection that is looked up inside already translated blocks:
/// short ones (a word, a phrase) are usually meant to be translated on their own.
pub(crate) const CONTAINED_MIN: usize = 40;

pub(crate) const JOURNAL_MAX: usize = 1000;

/// One journal block.
pub(crate) struct Entry {
    pub(crate) time: String,
    pub(crate) engine: String,
    pub(crate) lang: String,
    /// the (cleaned) original and the numbered model answer
    pub(crate) text: String,
    pub(crate) raw: String,
    /// translation finished and written to disk (otherwise still running or failed)
    pub(crate) saved: bool,
    pub(crate) card: gtk::Box,
    pub(crate) head: gtk::Label,
    pub(crate) pane: Pane,
}

impl Entry {
    pub(crate) fn render(&self, cfg: &Config) {
        self.pane.render(&split_paragraphs(&self.text), &self.raw, true, cfg.bilingual, cfg.en_first, cfg.table);
    }
}

pub(crate) fn journal_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join(".local").join("share"));
    base.join("glosslog").join("journal.json")
}

pub(crate) fn now_label() -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format("%d.%m %H:%M").ok())
        .map(|s| s.to_string()).unwrap_or_default()
}

/// Markdown table: | original | translation |, the secondary language in italics.
pub(crate) fn entry_markdown_table(text: &str, raw: &str, en_first: bool) -> String {
    let Some(rows) = table_rows(&split_paragraphs(text), raw, true) else {
        return raw.trim().to_string();
    };
    let cell = |s: &str, dim: bool| {
        let s = s.trim().replace('|', "\\|");
        if dim { format!("*{s}*") } else { s }
    };
    let mut out = String::from("| Original | Translation |\n|---|---|");
    for (en, ru, _) in rows {
        out += &format!("\n| {} | {} |", cell(&en, !en_first), cell(&ru, en_first));
    }
    out
}

/// Interlinear Markdown: the translation with the *original* under it; without bilingual,
/// only the translation by paragraphs.
pub(crate) fn entry_markdown(text: &str, raw: &str, bilingual: bool, en_first: bool) -> String {
    let paras = split_paragraphs(text);
    let sents = paras.concat();
    let tr = parse_numbered(raw, sents.len(), true);
    if tr.iter().all(Option::is_none) {
        return raw.trim().to_string();
    }
    if bilingual {
        sents.iter().enumerate()
            .map(|(i, en)| {
                let ru = tr[i].as_deref().unwrap_or("—");
                if en_first { format!("{}  \n*{ru}*", en.trim()) } else { format!("{ru}  \n*{}*", en.trim()) }
            })
            .collect::<Vec<_>>().join("\n\n")
    } else {
        compose(&paras, raw, true, false, false).unwrap_or_default().into_iter().map(|p| p.0).collect()
    }
}

impl State {
    /// Redraw everything: the current answer and finished journal cards.
    pub(crate) fn redraw_all(&self) {
        for e in self.entries.iter().filter(|e| e.saved) {
            e.render(&self.cfg);
        }
        self.redraw();
    }

    /// New journal card (at the end of the list); returns its index.
    pub(crate) fn add_entry(&mut self, time: String, engine: String, lang: String, text: String, raw: String, saved: bool) -> usize {
        let pane = Pane::new(&self.tags, 8, 2, 6);
        let head = gtk::Label::builder().label(format!("{time} · {engine}")).xalign(0.0).hexpand(true).build();
        head.add_css_class("dim-label");
        head.add_css_class("jhead");
        let del = gtk::Button::builder().icon_name("window-close-symbolic")
            .tooltip_text("Remove the block from the journal").focusable(false).build();
        del.add_css_class("flat");
        // Breeze has a "compare" icon; other themes fall back to two panes
        let icon = gtk::gio::ThemedIcon::from_names(&["document-compareright-symbolic", "view-dual-symbolic"]);
        let cmp = gtk::Button::builder().child(&gtk::Image::from_gicon(&icon)).focusable(false)
            .tooltip_text("Compare: translate this block with other engines and models").build();
        cmp.add_css_class("flat");
        let again = gtk::Button::builder().icon_name("view-refresh-symbolic").focusable(false)
            .tooltip_text("Translate this block again with the current engine").build();
        again.add_css_class("flat");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.append(&head);
        top.append(&again);
        top.append(&cmp);
        top.append(&del);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("jcard");
        card.append(&top);
        card.append(&pane.root);
        if self.cfg.newest_first {
            self.list.prepend(&card);
        } else {
            self.list.append(&card);
        }
        let (me, c2) = (self.me.clone(), card.clone());
        del.connect_clicked(move |_| {
            if let Some(st) = me.upgrade() {
                st.borrow_mut().remove_entry(&c2);
            }
        });
        let (me, c2) = (self.me.clone(), card.clone());
        again.connect_clicked(move |_| {
            if let Some(st) = me.upgrade() {
                st.borrow_mut().retranslate_entry(&c2);
            }
        });
        let (me, c2) = (self.me.clone(), card.clone());
        cmp.connect_clicked(move |b| {
            if let Some(st) = me.upgrade() {
                compare_popover(b, &st, &c2);
            }
        });
        let e = Entry { time, engine, lang, text, raw, saved, card, head, pane };
        if saved {
            e.render(&self.cfg);
        }
        self.entries.push(e);
        self.update_count();
        self.entries.len() - 1
    }

    /// The translation of the current card is done: remember it and save the journal.
    pub(crate) fn finish_entry(&mut self, raw: &str, engine: String) {
        let Some(card) = self.cur.clone() else { return };
        if let Some(e) = self.entries.iter_mut().find(|e| e.card == card) {
            e.raw = raw.to_string();
            e.engine = engine;
            e.saved = true;
            e.lang = self.cfg.lang.clone();
            e.head.set_text(&format!("{} · {}", e.time, e.engine));
        }
        // old blocks beyond the limit go away
        while self.entries.len() > JOURNAL_MAX {
            let e = self.entries.remove(0);
            self.list.remove(&e.card);
        }
        self.save_journal();
        self.update_count();
    }

    /// The ⟳ button of a card: translate that block again (it also becomes the last
    /// selection, so the header ⟳ repeats it).
    pub(crate) fn retranslate_entry(&mut self, card: &gtk::Box) {
        let Some(text) = self.entries.iter().find(|e| e.card == *card).map(|e| e.text.clone()) else { return };
        if self.preparing != 0 {
            return self.set_status(Some("the engine is still loading, try again in a moment"));
        }
        self.start(text, true);
    }

    pub(crate) fn remove_entry(&mut self, card: &gtk::Box) {
        let Some(i) = self.entries.iter().position(|e| e.card == *card) else { return };
        if self.cur.as_ref() == Some(card) {
            // a translation was going into this block: stop it
            self.seq.fetch_add(1, Ordering::SeqCst);
            reap(&self.child);
            self.cur = None;
            self.pane = self.main_pane.clone();
            self.set_status(None);
        }
        // keep the scroll position: removing a focused child makes GTK move the focus
        // to the first card and scroll the list to the top
        let adj = self.jscroll.vadjustment();
        let pos = adj.value();
        let e = self.entries.remove(i);
        self.list.remove(&e.card);
        adj.set_value(pos);
        glib::idle_add_local_once(move || adj.set_value(pos));
        if e.text == self.last {
            self.last.clear(); // so the same selection can be translated again
        }
        // the translation of a removed block must not come back from memory
        self.cache.remove(&e.text);
        self.rebuild_mem();
        self.save_journal();
        self.update_count();
    }

    /// Remove unfinished cards (errors, interrupted translations).
    pub(crate) fn drop_unsaved(&mut self) {
        for e in self.entries.iter().filter(|e| !e.saved) {
            self.list.remove(&e.card);
        }
        self.entries.retain(|e| e.saved);
        self.cur = None;
        self.update_count();
    }

    pub(crate) fn clear_journal(&mut self) {
        self.seq.fetch_add(1, Ordering::SeqCst);
        reap(&self.child);
        for e in self.entries.drain(..) {
            self.list.remove(&e.card);
        }
        self.cur = None;
        self.pane = self.main_pane.clone();
        self.last.clear();
        self.cache.clear();
        self.order.clear();
        self.rebuild_mem();
        self.save_journal();
        self.update_count();
        self.set_status(None);
    }

    pub(crate) fn update_count(&self) {
        let n = self.entries.iter().filter(|e| e.saved).count();
        self.jcount.set_text(&if n == 0 { "Journal is empty: select text in the document".into() }
                             else { format!("Blocks: {n}") });
    }

    pub(crate) fn save_journal(&self) {
        let items: Vec<serde_json::Value> = self.entries.iter().filter(|e| e.saved)
            .map(|e| serde_json::json!({ "time": e.time, "engine": e.engine, "lang": e.lang, "text": e.text, "raw": e.raw }))
            .collect();
        let path = journal_path();
        let tmp = path.with_extension("json.tmp");
        let ok = path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&tmp, serde_json::to_string(&items).unwrap_or_default()).is_ok()
            && std::fs::rename(&tmp, &path).is_ok();
        if !ok {
            eprintln!("glosslog: failed to save the journal to {}", path.display());
        }
    }

    pub(crate) fn load_journal(&mut self) {
        let items: Vec<serde_json::Value> = std::fs::read_to_string(journal_path()).ok()
            .and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        for it in items {
            let get = |k: &str| it[k].as_str().unwrap_or_default().to_string();
            if !get("text").is_empty() && !get("raw").is_empty() {
                let lang = Some(get("lang")).filter(|l| !l.is_empty()).unwrap_or_else(|| self.cfg.lang.clone());
                self.add_entry(get("time"), get("engine"), lang, get("text"), get("raw"), true);
            }
        }
        self.rebuild_mem();
        self.update_count();
    }

    /// Remember the translation of every sentence of a block.
    pub(crate) fn learn(&mut self, text: &str, raw: &str) {
        let sents = split_paragraphs(text).concat();
        for (s, t) in sents.iter().zip(parse_numbered(raw, sents.len(), true)) {
            if let Some(t) = t {
                self.mem.insert(norm(s), t);
            }
        }
    }

    /// Rebuild the sentence memory: journal blocks in the current language + cache.
    pub(crate) fn rebuild_mem(&mut self) {
        self.mem.clear();
        let src: Vec<(String, String)> = self.entries.iter()
            .filter(|e| e.saved && e.lang == self.cfg.lang)
            .map(|e| (e.text.clone(), e.raw.clone()))
            .chain(self.cache.iter().map(|(t, r)| (t.clone(), r.clone())))
            .collect();
        for (t, r) in src {
            self.learn(&t, &r);
        }
    }

    /// Translation failed. If a journal block was being retranslated (⟳), give it
    /// back its previous translation; otherwise show the error in place of the translation.
    pub(crate) fn fail(&mut self, err: &str) {
        self.plan = None;
        self.raw.clear();
        let cur = self.cur.clone();
        if let Some(e) = self.entries.iter_mut().find(|e| Some(&e.card) == cur.as_ref() && !e.raw.is_empty()) {
            e.saved = true;
            e.render(&self.cfg);
            self.cur = None;
            let msg = format!("⚠ failed: {}", err.lines().next().unwrap_or(""));
            self.status.set_text(&msg);
            self.status.set_tooltip_text(Some(err));
            return;
        }
        self.pane.set_text(err);
    }

    pub(crate) fn markdown(&self) -> String {
        let mut out = String::from("# Interlinear translation\n");
        // the same order as on the screen
        let saved = self.entries.iter().filter(|e| e.saved);
        let ordered: Box<dyn Iterator<Item = &Entry>> =
            if self.cfg.newest_first { Box::new(saved.rev()) } else { Box::new(saved) };
        for e in ordered {
            let body = if self.cfg.bilingual && self.cfg.table {
                entry_markdown_table(&e.text, &e.raw, self.cfg.en_first)
            } else {
                entry_markdown(&e.text, &e.raw, self.cfg.bilingual, self.cfg.en_first)
            };
            out += &format!("\n## {} · {}\n\n{body}\n", e.time, e.engine);
        }
        out
    }

    /// Scroll to a card and highlight it for a second.
    pub(crate) fn flash(&self, i: usize) {
        let card = self.entries[i].card.clone();
        if let Some(p) = card.compute_point(&self.list, &gtk::graphene::Point::new(0.0, 0.0)) {
            self.jscroll.vadjustment().set_value(p.y() as f64);
        }
        card.add_css_class("flash");
        glib::timeout_add_local_once(Duration::from_millis(1200), move || card.remove_css_class("flash"));
    }

    /// The list is scrolled to the newest block (the bottom, or the top with newest_first).
    pub(crate) fn at_newest(&self) -> bool {
        let a = self.jscroll.vadjustment();
        if self.cfg.newest_first {
            a.value() <= 48.0
        } else {
            a.value() + a.page_size() >= a.upper() - 48.0
        }
    }

    pub(crate) fn scroll_to_newest(&self) {
        let a = self.jscroll.vadjustment();
        let top = self.cfg.newest_first;
        glib::idle_add_local_once(move || a.set_value(if top { 0.0 } else { a.upper() - a.page_size() }));
    }

    /// Put the cards in the order of the newest_first setting.
    pub(crate) fn reorder(&self) {
        // each card moved to the front: chronological order ends up reversed
        let cards: Vec<&gtk::Box> = self.entries.iter().map(|e| &e.card).collect();
        let iter: Box<dyn Iterator<Item = &&gtk::Box>> =
            if self.cfg.newest_first { Box::new(cards.iter()) } else { Box::new(cards.iter().rev()) };
        for c in iter {
            self.list.reorder_child_after(*c, None::<&gtk::Widget>);
        }
        self.scroll_to_newest();
    }
}
