// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! Text: cleaning the selection, splitting into paragraphs and sentences, parsing
//! the numbered model answer, composing the interlinear view and comparing texts.

use crate::*;

/// Remove PDF layout artifacts: hyphenation and line breaks inside a paragraph.
pub(crate) fn clean(raw: &str) -> String {
    // soft hyphens, U+FFFC (the browser puts it in place of images), zero-width
    // spaces and control characters are garbage and are not sent for translation
    let junk = |c: char| matches!(c, '\u{ad}' | '\u{fffc}' | '\u{fffd}' | '\u{200b}' | '\u{200c}'
        | '\u{200d}' | '\u{2060}' | '\u{feff}') || (c.is_control() && c != '\n' && c != '\t');
    let s: Vec<char> = raw.chars().filter(|&c| !junk(c)).collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        // prob-\n  lems → problems
        if c == '-' && i > 0 && s[i - 1].is_alphanumeric() && s.get(i + 1) == Some(&'\n') {
            let mut j = i + 2;
            while j < s.len() && (s[j] == ' ' || s[j] == '\t') {
                j += 1;
            }
            if j < s.len() && s[j].is_alphanumeric() {
                i = j;
                continue;
            }
        }
        if c == '\n' {
            let mut j = i;
            while j < s.len() && s[j] == '\n' {
                j += 1;
            }
            if j - i > 1 {
                out.truncate(out.trim_end_matches(' ').len());
                out.push_str("\n\n");
            } else if !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
            i = j;
            continue;
        }
        let c = if c == '\t' { ' ' } else { c };
        if !(c == ' ' && out.ends_with([' ', '\n'])) {
            out.push(c);
        }
        i += 1;
    }
    out.trim().to_string()
}

/// Split text into paragraphs and paragraphs into sentences.
pub(crate) fn split_paragraphs(text: &str) -> Vec<Vec<String>> {
    // English and Spanish abbreviations: a period after them does not end a sentence
    const ABBR: [&str; 25] = ["e.g", "i.e", "etc", "mr", "mrs", "ms", "dr", "vs", "fig", "cf",
                              "no", "vol", "ch", "sec", "pp", "al", "sr", "sra", "srta", "dra",
                              "ud", "uds", "pág", "núm", "p.ej"];
    let closing = |c: char| matches!(c, '.' | '!' | '?' | '…' | '"' | '\'' | '”' | '’' | ')' | '»' | ']');
    // start of the next sentence: capital letter, digit, quote, Spanish ¿ ¡, dialogue dash
    let opening = |c: char| c.is_uppercase() || c.is_ascii_digit()
        || matches!(c, '"' | '“' | '‘' | '(' | '«' | '[' | '¿' | '¡' | '—' | '–');
    let mut paras = Vec::new();
    for para in text.split("\n\n") {
        let mut out = Vec::new();
        let mut push = |s: String| {
            let s = s.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
        };
        let ch: Vec<char> = para.chars().collect();
        let (mut start, mut i) = (0, 0);
        while i < ch.len() {
            if !matches!(ch[i], '.' | '!' | '?' | '…') {
                i += 1;
                continue;
            }
            let mut j = i + 1; // end of sentence including "?!", quotes, brackets
            while j < ch.len() && closing(ch[j]) {
                j += 1;
            }
            let mut k = j;
            while k < ch.len() && ch[k].is_whitespace() {
                k += 1;
            }
            // word before the period: an abbreviation (e.g., Mr.) or an initial (J.) is not a boundary
            let word: String = ch[start..i].iter().rev().take_while(|c| !c.is_whitespace())
                .collect::<Vec<_>>().into_iter().rev().collect();
            let w = word.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            let abbr = ch[i] == '.' && (ABBR.contains(&w.as_str())
                || (w.chars().count() == 1 && word.chars().any(char::is_uppercase)));
            if k > j && k < ch.len() && opening(ch[k]) && !abbr {
                push(ch[start..j].iter().collect());
                start = k;
                i = k;
            } else {
                i = j;
            }
        }
        push(ch[start..].iter().collect());
        if !out.is_empty() {
            paras.push(out);
        }
    }
    paras
}

pub(crate) fn split_sentences(text: &str) -> Vec<String> {
    split_paragraphs(text).concat()
}

/// Model answer "N. translation" → translations by number. Without `complete` the last
/// line may still be streaming, so it is skipped.
pub(crate) fn parse_numbered(raw: &str, n: usize, complete: bool) -> Vec<Option<String>> {
    let mut tr = vec![None; n];
    let lines: Vec<&str> = raw.split('\n').collect();
    let usable = if complete { lines.len() } else { lines.len().saturating_sub(1) };
    for line in &lines[..usable] {
        let l = line.trim().trim_start_matches(['*', '-', ' ']);
        let digits: String = l.chars().take_while(char::is_ascii_digit).collect();
        let rest = l[digits.len()..].trim_start_matches(['.', ')', ':']).trim();
        if let Ok(k) = digits.parse::<usize>() {
            if (1..=n).contains(&k) && !rest.is_empty() {
                tr[k - 1] = Some(rest.to_string());
            }
        }
    }
    tr
}

/// Compose the view from the numbered model answer: text pieces and an
/// "is original" flag (grey italic). bilingual: "translation / original" pairs separated
/// by a blank line; otherwise only the translation, joined back into paragraphs.
/// Without `complete`, only the finished beginning (up to the first untranslated one).
/// None means the model broke the format; the answer is shown as is.
/// en_first (bilingual only): the original first, the translation under it.
pub(crate) fn compose(paras: &[Vec<String>], raw: &str, complete: bool, bilingual: bool, en_first: bool) -> Option<Vec<(String, bool)>> {
    let n: usize = paras.iter().map(Vec::len).sum();
    let tr = parse_numbered(raw, n, complete);
    if complete && tr.iter().all(Option::is_none) {
        return None;
    }
    let shown = if complete { n } else { tr.iter().take_while(|t| t.is_some()).count() };
    let mut out = Vec::new();
    let mut i = 0;
    'outer: for para in paras {
        for (j, en) in para.iter().enumerate() {
            if i >= shown {
                break 'outer;
            }
            let ru = tr[i].clone();
            if bilingual {
                if i > 0 {
                    out.push(("\n\n".into(), false));
                }
                let ru = ru.unwrap_or_else(|| "—".into());
                if en_first {
                    out.push((en.clone() + "\n", true));
                    out.push((ru, false));
                } else {
                    out.push((ru + "\n", false));
                    out.push((en.clone(), true));
                }
            } else {
                if i > 0 {
                    out.push((if j == 0 { "\n\n" } else { " " }.into(), false));
                }
                // untranslated sentence is shown as the original so no text is lost
                match ru {
                    Some(ru) => out.push((ru, false)),
                    None => out.push((en.clone(), true)),
                }
            }
            i += 1;
        }
    }
    Some(out)
}

pub(crate) fn render(buf: &gtk::TextBuffer, paras: &[Vec<String>], raw: &str, complete: bool, bilingual: bool, en_first: bool) {
    let Some(parts) = compose(paras, raw, complete, bilingual, en_first) else {
        buf.set_text(raw);
        return;
    };
    buf.set_text("");
    for (text, en) in parts {
        let mut end = buf.end_iter();
        // the secondary language is dimmed: normally the original, with en_first the translation
        let dim = if bilingual && en_first { !en } else { en };
        if dim {
            buf.insert_with_tags_by_name(&mut end, &text, &["en"]);
        } else {
            buf.insert(&mut end, &text);
        }
    }
}

/// Rows of the table view: (original, translation, starts a new paragraph).
/// Without `complete`, only the finished beginning. None means the model broke the format.
pub(crate) fn table_rows(paras: &[Vec<String>], raw: &str, complete: bool) -> Option<Vec<(String, String, bool)>> {
    let n: usize = paras.iter().map(Vec::len).sum();
    let tr = parse_numbered(raw, n, complete);
    if complete && tr.iter().all(Option::is_none) {
        return None;
    }
    let shown = if complete { n } else { tr.iter().take_while(|t| t.is_some()).count() };
    let mut rows = Vec::new();
    for (j, en) in paras.iter().flat_map(|p| p.iter().enumerate()).take(shown) {
        let i = rows.len();
        rows.push((en.clone(), tr[i].clone().unwrap_or_else(|| "—".into()), j == 0 && i > 0));
    }
    Some(rows)
}

/// Where a translation is shown: a text view (translation only, interlinear) or a
/// two-column table (original on the left, translation on the right).
#[derive(Clone)]
pub(crate) struct Pane {
    pub(crate) buf: gtk::TextBuffer,
    view: gtk::TextView,
    grid: gtk::Grid,
    pub(crate) root: gtk::Box,
}

impl Pane {
    /// Margins: h on the sides, top and bottom.
    pub(crate) fn new(tags: &gtk::TextTagTable, h: i32, top: i32, bottom: i32) -> Pane {
        let buf = gtk::TextBuffer::new(Some(tags));
        let view = gtk::TextView::builder()
            .buffer(&buf).editable(false).cursor_visible(false).wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(h).right_margin(h).top_margin(top).bottom_margin(bottom).build();
        view.add_css_class("tr");
        let grid = gtk::Grid::builder().column_homogeneous(true).column_spacing(16).row_spacing(6)
            .margin_start(h).margin_end(h).margin_top(top).margin_bottom(bottom).visible(false).build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&view);
        root.append(&grid);
        Pane { buf, view, grid, root }
    }

    fn table_mode(&self, on: bool) {
        self.view.set_visible(!on);
        self.grid.set_visible(on);
    }

    /// Plain text (a hint, an error).
    pub(crate) fn set_text(&self, text: &str) {
        self.table_mode(false);
        self.buf.set_text(text);
    }

    pub(crate) fn render(&self, paras: &[Vec<String>], raw: &str, complete: bool, bilingual: bool, en_first: bool, table: bool) {
        let rows = (bilingual && table).then(|| table_rows(paras, raw, complete)).flatten();
        let Some(rows) = rows else {
            self.table_mode(false);
            return render(&self.buf, paras, raw, complete, bilingual, en_first);
        };
        self.table_mode(true);
        while let Some(c) = self.grid.first_child() {
            self.grid.remove(&c);
        }
        for (r, (en, ru, para)) in rows.iter().enumerate() {
            for (col, (text, is_en)) in [(en, true), (ru, false)].into_iter().enumerate() {
                let l = gtk::Label::builder().label(text.as_str()).wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).yalign(0.0)
                    .hexpand(true).selectable(true).build();
                l.add_css_class("tr");
                // the secondary language is dimmed: the original, or the translation with en_first
                if is_en != en_first {
                    l.add_css_class("tr-dim");
                }
                let cell = gtk::Box::new(gtk::Orientation::Horizontal, 2);
                cell.add_css_class("cell");
                cell.append(&l);
                cell.append(&copy_button(text));
                if *para {
                    cell.set_margin_top(12); // a new paragraph
                }
                self.grid.attach(&cell, col as i32, r as i32, 1, 1);
            }
        }
    }
}

/// A table cell button that copies its sentence to the clipboard (Ctrl+V; not the
/// primary selection, which the translator watches). Shown while the cell is hovered;
/// the icon turns into a check mark for a moment after copying.
fn copy_button(text: &str) -> gtk::Button {
    let b = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy this sentence")
        .valign(gtk::Align::Start).focus_on_click(false).build();
    b.add_css_class("flat");
    b.add_css_class("copy");
    let text = text.to_string();
    b.connect_clicked(move |b| {
        b.clipboard().set_text(&text);
        b.set_icon_name("object-select-symbolic");
        let b = b.clone();
        glib::timeout_add_local_once(Duration::from_millis(1200), move || b.set_icon_name("edit-copy-symbolic"));
    });
    b
}

/// Key for comparing texts: case, quote and dash style, whitespace and the final
/// period do not matter.
pub(crate) fn norm(s: &str) -> String {
    let t: String = s.chars().map(|c| match c {
        '‘' | '’' | '‚' | '`' | '´' | '′' => '\'',
        '“' | '”' | '„' | '«' | '»' | '″' => '"',
        '—' | '–' | '‒' | '−' | '‐' => '-',
        c => c,
    }).flat_map(char::to_lowercase).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches(['.', '…', ' ']).to_string()
}

/// Translation assembled from the sentence memory (`known`) and the model answer for
/// the missing ones (`sub`, renumbered from 1). The result is a regular numbered
/// answer for the whole block. Without `complete`, only finished lines.
pub(crate) fn merge(known: &[Option<String>], sub: &str, complete: bool) -> String {
    let missing = known.iter().filter(|k| k.is_none()).count();
    let mut fresh = parse_numbered(sub, missing, complete).into_iter();
    let mut out = String::new();
    for (i, k) in known.iter().enumerate() {
        let tr = match k {
            Some(t) => Some(t.clone()),
            None => fresh.next().flatten(),
        };
        if let Some(t) = tr {
            out += &format!("{}. {t}\n", i + 1);
        }
    }
    out
}
