// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vladislav Korobeinikov
//! The window: header bar buttons, settings panel, journal, window tiling.

use crate::*;

/// Tile windows via KWin: the last active window (the document) on the left,
/// the translator on the right.
pub(crate) fn tile_windows() {
    const SCRIPT: &str = r#"
const me = "io.github._4everfree.Glosslog";
let doc = null, tr = null;
const order = workspace.stackingOrder;
for (let i = order.length - 1; i >= 0; i--) {
    const w = order[i];
    if (!w.normalWindow || w.minimized) continue;
    if (w.resourceClass == me || w.desktopFileName == me) { if (!tr) tr = w; }
    else if (!doc) doc = w;
}
if (tr) {
    const a = workspace.clientArea(KWin.MaximizeArea, tr.output, workspace.currentDesktop);
    const lw = Math.round(a.width / 2);
    if (doc) doc.setMaximize(false, false);
    // the translator cannot be narrower than its minimum size: take the room from the document
    const rw = Math.min(a.width, Math.max(a.width - lw, tr.minSize.width));
    if (doc) doc.frameGeometry = { x: a.x, y: a.y, width: a.width - rw, height: a.height };
    tr.setMaximize(false, false);
    tr.frameGeometry = { x: a.x + a.width - rw, y: a.y, width: rw, height: a.height };
}
"#;
    thread::spawn(|| {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = dir.join("glosslog-tile.js");
        if std::fs::write(&path, SCRIPT).is_err() {
            return;
        }
        let path = path.to_string_lossy().to_string();
        let name = "glosslog-tile";
        sh("qdbus6", &["org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.unloadScript", name]);
        if let Some(id) = sh("qdbus6", &["org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.loadScript", &path, name]) {
            let obj = format!("/Scripting/Script{}", id.trim());
            sh("qdbus6", &["org.kde.KWin", &obj, "org.kde.kwin.Script.run"]);
        }
        sh("qdbus6", &["org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting.unloadScript", name]);
    });
}

pub(crate) fn css_text(font: u32) -> String {
    format!(".tr {{ font-size: {font}pt; }}
.jcard {{ border-radius: 8px; padding: 4px 6px; background-color: alpha(currentColor, 0.05); }}
.jcard.flash {{ background-color: alpha(@theme_selected_bg_color, 0.35); }}
.jhead {{ font-size: 0.85em; }}
.tr-dim {{ color: #8c8c8c; font-style: italic; }}
.cell .copy {{ opacity: 0; min-width: 24px; min-height: 24px; padding: 2px; }}
.cell:hover .copy, .cell .copy:focus-visible {{ opacity: 1; }}
.pause:checked {{ background-color: #c01c28; color: #ffffff; }}
.pause:checked:hover {{ background-color: #d6303c; }}")
}

/// Settings panel widgets.
#[derive(Clone)]
pub(crate) struct SettingsWidgets {
    pub(crate) lang: gtk::DropDown,
    pub(crate) langs: Vec<String>,
    /// model: a list for ollama (installed models), claude (aliases) and agy (`agy models`),
    /// a text entry for the rest
    pub(crate) model: gtk::Entry,
    pub(crate) model_list: gtk::DropDown,
    pub(crate) model_names: Rc<RefCell<Vec<String>>>,
    /// reasoning effort of claude and agy (hidden for the other engines)
    pub(crate) effort_label: gtk::Label,
    pub(crate) effort: gtk::DropDown,
    pub(crate) effort_names: Rc<RefCell<Vec<String>>>,
    /// the list is rebuilt programmatically; do not mistake that for a user choice
    pub(crate) updating: Rc<std::cell::Cell<bool>>,
    pub(crate) fallback: gtk::DropDown,
    pub(crate) fallbacks: Vec<String>,
    pub(crate) idle: gtk::SpinButton,
    pub(crate) delay: gtk::SpinButton,
    pub(crate) font: gtk::SpinButton,
}

pub(crate) fn model_hint(engine: &str) -> &'static str {
    match default_model(engine) {
        "" => "default",
        m => m,
    }
}

pub(crate) fn settings_panel(cfg: &Config, engines: &[&str]) -> (gtk::Grid, SettingsWidgets) {
    let grid = gtk::Grid::builder().row_spacing(8).column_spacing(12)
        .margin_top(10).margin_bottom(10).margin_start(10).margin_end(10).build();
    let mut row = 0;
    let mut add = |label: &str, tip: &str, w: &gtk::Widget| {
        let l = gtk::Label::builder().label(label).xalign(0.0).tooltip_text(tip).build();
        w.set_tooltip_text(Some(tip));
        grid.attach(&l, 0, row, 1, 1);
        grid.attach(w, 1, row, 1, 1);
        row += 1;
    };

    let mut langs: Vec<String> = LANGS.iter().map(|l| l.to_string()).collect();
    if !langs.contains(&cfg.lang) {
        langs.push(cfg.lang.clone());
    }
    let lang = gtk::DropDown::from_strings(&langs.iter().map(String::as_str).collect::<Vec<_>>());
    lang.set_selected(langs.iter().position(|l| *l == cfg.lang).unwrap_or(0) as u32);
    add("Translate to", "Target language; the source language is detected automatically", lang.upcast_ref());

    let model = gtk::Entry::builder().width_chars(18).build();
    let model_list = gtk::DropDown::from_strings(&[]);
    let model_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    model_box.append(&model);
    model_box.append(&model_list);
    add("Model", "Model of the current engine (each engine has its own). For ollama, claude and agy, \
        pick one from the list; for basalt, type a name, empty means default (applied on Enter or \
        when the settings close)", model_box.upcast_ref());

    let effort = gtk::DropDown::from_strings(&[]);
    let effort_tip = "Reasoning effort of the cloud model (claude, agy; each engine has its own). \
        Default leaves it to the CLI; higher levels think longer before translating. For agy, \
        the list shows the levels the chosen model offers";
    let effort_label = gtk::Label::builder().label("Effort").xalign(0.0).tooltip_text(effort_tip).build();
    effort.set_tooltip_text(Some(effort_tip));
    grid.attach(&effort_label, 0, row, 1, 1);
    grid.attach(&effort, 1, row, 1, 1);
    row += 1;
    let mut add = |label: &str, tip: &str, w: &gtk::Widget| {
        let l = gtk::Label::builder().label(label).xalign(0.0).tooltip_text(tip).build();
        w.set_tooltip_text(Some(tip));
        grid.attach(&l, 0, row, 1, 1);
        grid.attach(w, 1, row, 1, 1);
        row += 1;
    };

    let mut fallbacks: Vec<String> = vec!["auto".into(), "none".into()];
    fallbacks.extend(engines.iter().map(|e| e.to_string()));
    let names: Vec<&str> = fallbacks.iter().map(|f| match f.as_str() {
        "auto" => "auto",
        "none" => "none",
        e => e,
    }).collect();
    let fallback = gtk::DropDown::from_strings(&names);
    fallback.set_selected(fallbacks.iter().position(|f| *f == cfg.fallback_pref).unwrap_or(0) as u32);
    add("Fallback engine", "Where to send the translation if the main engine did not answer (rate limit, etc.). \
        Auto: claude <-> agy, claude backs up the rest", fallback.upcast_ref());

    let idle = gtk::SpinButton::with_range(0.0, 240.0, 1.0);
    idle.set_value(cfg.idle_min as f64);
    add("Unload model after, min", "Minutes without translations before the local model \
        (ollama, basalt) is unloaded from memory. 0 means never", idle.upcast_ref());

    let delay = gtk::SpinButton::with_range(0.1, 5.0, 0.1);
    delay.set_digits(1);
    delay.set_value(cfg.delay_ms as f64 / 1000.0);
    add("Delay before translating, s", "How long to wait for the selection to settle", delay.upcast_ref());

    let font = gtk::SpinButton::with_range(8.0, 48.0, 1.0);
    font.set_value(cfg.font as f64);
    add("Font size", "Translation font size, pt", font.upcast_ref());

    let w = SettingsWidgets { lang, langs, model, model_list, model_names: Rc::default(),
                              effort_label, effort, effort_names: Rc::default(),
                              updating: Rc::default(), fallback, fallbacks, idle, delay, font };
    w.refresh_model(cfg);
    (grid, w)
}

impl SettingsWidgets {
    /// Show the model choice for the current engine: a list for ollama (installed models
    /// with sizes, re-read every time the settings open), claude and agy; an entry otherwise.
    pub(crate) fn refresh_model(&self, cfg: &Config) {
        let (mut names, mut items): (Vec<String>, Vec<String>) = match cfg.engine.as_str() {
            "ollama" => ollama_models().into_iter().map(|(n, gib)| (n.clone(), format!("{n} — {gib:.1} GB"))).unzip(),
            "claude" => CLAUDE_MODELS.iter().map(|m| (m.to_string(), m.to_string())).unzip(),
            "agy" => agy_models().into_iter().map(|m| (m.id, m.name)).unzip(),
            _ => {
                self.model.set_visible(true);
                self.model_list.set_visible(false);
                self.model.set_text(cfg.model.as_deref().unwrap_or(""));
                self.model.set_placeholder_text(Some(model_hint(&cfg.engine)));
                self.refresh_effort(cfg);
                return;
            }
        };
        self.model.set_visible(false);
        self.model_list.set_visible(true);
        names.insert(0, String::new());
        items.insert(0, match default_model(&cfg.engine) {
            "" => "default".to_string(),
            m => format!("default ({m})"),
        });
        if let Some(m) = cfg.model.as_ref().filter(|m| !names.contains(m)) {
            let note = match cfg.engine.as_str() {
                "ollama" => "not installed",
                "agy" if names.len() == 1 => "loading the list…",
                _ => "custom",
            };
            items.push(format!("{m} ({note})"));
            names.push(m.clone());
        }
        let current = cfg.model.as_deref().unwrap_or("");
        let pos = names.iter().position(|n| n == current).unwrap_or(0);
        self.updating.set(true);
        let list: Vec<&str> = items.iter().map(String::as_str).collect();
        self.model_list.set_model(Some(&gtk::StringList::new(&list)));
        self.model_list.set_selected(pos as u32);
        self.updating.set(false);
        *self.model_names.borrow_mut() = names;
        self.refresh_effort(cfg);
    }

    /// Effort levels for the current engine and model; the row is hidden for engines without `--effort`.
    pub(crate) fn refresh_effort(&self, cfg: &Config) {
        let on = has_effort(&cfg.engine);
        self.effort_label.set_visible(on);
        self.effort.set_visible(on);
        if !on {
            return;
        }
        let mut names: Vec<String> = vec![String::new()];
        names.extend(effort_levels(&cfg.engine, cfg.model.as_deref()));
        let mut items: Vec<String> = names.iter()
            .map(|n| if n.is_empty() { "default".to_string() } else { n.clone() }).collect();
        if let Some(e) = cfg.effort.as_ref().filter(|e| !names.contains(e)) {
            items.push(format!("{e} (not offered by this model)"));
            names.push(e.clone());
        }
        let current = cfg.effort.as_deref().unwrap_or("");
        let pos = names.iter().position(|n| n == current).unwrap_or(0);
        self.updating.set(true);
        let list: Vec<&str> = items.iter().map(String::as_str).collect();
        self.effort.set_model(Some(&gtk::StringList::new(&list)));
        self.effort.set_selected(pos as u32);
        self.updating.set(false);
        *self.effort_names.borrow_mut() = names;
    }
}

/// Effort levels an engine offers with a model: claude takes all of them; an agy model
/// offers only its own (none for a model without levels). Unknown model: all levels.
pub(crate) fn effort_levels(engine: &str, model: Option<&str>) -> Vec<String> {
    let all = || EFFORTS.iter().map(|e| e.to_string()).collect();
    if engine != "agy" {
        return all();
    }
    match model.and_then(|m| agy_models().into_iter().find(|a| a.id == m)) {
        Some(m) => m.efforts,
        None => all(),
    }
}

/// Change the model of the current engine: save, load (local engines), translate again.
pub(crate) fn apply_model(st: &Rc<RefCell<State>>, text: &str) {
    let mut s = st.borrow_mut();
    if s.cfg.model.as_deref().unwrap_or("") == text {
        return;
    }
    let engine = s.cfg.engine.clone();
    if text.is_empty() {
        s.cfg.models.remove(&engine);
    } else {
        s.cfg.models.insert(engine.clone(), text.to_string());
    }
    // an agy model offers its own effort levels: drop one the new model does not have
    let drop_effort = s.cfg.efforts.get(&engine)
        .is_some_and(|e| !effort_levels(&engine, (!text.is_empty()).then_some(text)).contains(e));
    if drop_effort {
        s.cfg.efforts.remove(&engine);
    }
    s.cfg.set_engine(&engine);
    s.cfg.save();
    *s.down.lock().unwrap() = None;
    s.via = None;
    s.prepare_engine(); // local model: load the new one
    s.retranslate();
}

/// Change the reasoning effort of the current engine ("" means the CLI default), translate again.
pub(crate) fn apply_effort(st: &Rc<RefCell<State>>, level: &str) {
    let mut s = st.borrow_mut();
    if s.cfg.effort.as_deref().unwrap_or("") == level {
        return;
    }
    let engine = s.cfg.engine.clone();
    if level.is_empty() {
        s.cfg.efforts.remove(&engine);
    } else {
        s.cfg.efforts.insert(engine.clone(), level.to_string());
    }
    s.cfg.set_engine(&engine);
    s.cfg.save();
    *s.down.lock().unwrap() = None;
    s.via = None;
    s.retranslate();
}

/// Read `agy models` in the background (it takes seconds) and refresh the settings when it changed.
pub(crate) fn load_agy_models(st: &Rc<RefCell<State>>, w: &SettingsWidgets) {
    if !available("agy") {
        return;
    }
    let (st, w) = (st.clone(), w.clone());
    glib::spawn_future_local(async move {
        if gtk::gio::spawn_blocking(refresh_agy_models).await.unwrap_or(false) {
            let cfg = st.borrow().cfg.clone();
            if cfg.engine == "agy" {
                w.refresh_model(&cfg);
            }
        }
    });
}

/// Settings panel changes → window state + settings.json.
pub(crate) fn connect_settings(st: &Rc<RefCell<State>>, w: &SettingsWidgets, _engines: &[&str]) {
    let (s2, langs) = (st.clone(), w.langs.clone());
    w.lang.connect_selected_notify(move |dd| {
        let Some(lang) = langs.get(dd.selected() as usize) else { return };
        let mut s = s2.borrow_mut();
        s.cfg.lang = lang.clone();
        s.cfg.save();
        s.retranslate(); // translations into the previous language are no longer valid
    });

    // model entry: on Enter and when the panel closes (do not poke the engine on every keystroke)
    let s2 = st.clone();
    let w2 = w.clone();
    w.model.connect_activate(move |e| {
        apply_model(&s2, e.text().trim());
        w2.refresh_effort(&s2.borrow().cfg);
    });
    // ollama model list: applied right on selection
    let (s2, w2) = (st.clone(), w.clone());
    w.model_list.connect_selected_notify(move |dd| {
        if w2.updating.get() {
            return;
        }
        let name = w2.model_names.borrow().get(dd.selected() as usize).cloned();
        if let Some(name) = name {
            apply_model(&s2, &name);
            w2.refresh_effort(&s2.borrow().cfg); // agy: the levels of the new model
        }
    });
    let (s2, w2) = (st.clone(), w.clone());
    w.effort.connect_selected_notify(move |dd| {
        if w2.updating.get() {
            return;
        }
        let level = w2.effort_names.borrow().get(dd.selected() as usize).cloned();
        if let Some(level) = level {
            apply_effort(&s2, &level);
        }
    });
    if let Some(pop) = w.model.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
        let (s2, entry) = (st.clone(), w.model.clone());
        pop.connect_closed(move |_| if WidgetExt::is_visible(&entry) { apply_model(&s2, entry.text().trim()) });
        // on open: a fresh model list (a new one may have been downloaded)
        let (s2, w2) = (st.clone(), w.clone());
        pop.connect_show(move |_| {
            w2.refresh_model(&s2.borrow().cfg);
            if s2.borrow().cfg.engine == "agy" {
                load_agy_models(&s2, &w2); // a new model may have appeared
            }
        });
    }

    let (s2, fallbacks) = (st.clone(), w.fallbacks.clone());
    w.fallback.connect_selected_notify(move |dd| {
        let Some(f) = fallbacks.get(dd.selected() as usize) else { return };
        let mut s = s2.borrow_mut();
        s.cfg.fallback_pref = f.clone();
        let engine = s.cfg.engine.clone();
        s.cfg.set_engine(&engine);
        s.cfg.save();
        s.set_status(None);
    });

    let s2 = st.clone();
    w.idle.connect_value_changed(move |b| {
        let mut s = s2.borrow_mut();
        s.cfg.idle_min = b.value() as u64;
        s.cfg.save();
        arm_idle(&mut s, &s2); // ollama gets the new keep_alive with the next request
    });

    let s2 = st.clone();
    w.delay.connect_value_changed(move |b| {
        let mut s = s2.borrow_mut();
        s.cfg.delay_ms = (b.value() * 1000.0).round() as u64;
        s.cfg.save();
    });

    let s2 = st.clone();
    w.font.connect_value_changed(move |b| {
        let mut s = s2.borrow_mut();
        s.cfg.font = b.value() as u32;
        s.cfg.save();
        s.css.load_from_string(&css_text(s.cfg.font));
    });
}

pub(crate) fn build(app: &gtk::Application, cfg: Config, watcher: Slot, child: Slot, basalt_ours: Arc<AtomicBool>) {
    let win = gtk::ApplicationWindow::builder()
        .application(app).title("Glosslog").default_width(560).default_height(760).build();

    // shared tag table: "en" (original in grey italic) is needed by the window and the cards
    let tags = gtk::TextTagTable::new();
    tags.add(&gtk::TextTag::builder().name("en").foreground("#8c8c8c")
        .style(gtk::pango::Style::Italic).build());
    let pane = Pane::new(&tags, 16, 14, 14);
    let css = gtk::CssProvider::new();
    css.load_from_string(&css_text(cfg.font));
    gtk::style_context_add_provider_for_display(
        &WidgetExt::display(&win), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

    let hb = gtk::HeaderBar::new();
    let engines: Vec<&str> = ENGINES.iter().copied()
        .filter(|e| *e == cfg.engine || available(e)).collect();
    let picker = gtk::DropDown::from_strings(&engines);
    picker.set_tooltip_text(Some("Translation engine"));
    picker.set_selected(engines.iter().position(|e| *e == cfg.engine).unwrap_or(0) as u32);
    hb.pack_start(&picker);
    // ellipsized: a long status (an error, a saved file path) must not widen the window
    // past half the screen, or tiling pushes its right edge off the screen
    let status = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).build();
    status.add_css_class("dim-label");
    hb.pack_start(&status);
    let pause = gtk::ToggleButton::builder()
        .icon_name("media-playback-pause-symbolic")
        .tooltip_text("Pause: ignore selections").build();
    pause.add_css_class("pause"); // red while on: selections are not translated
    let retry = gtk::Button::builder()
        .icon_name("view-refresh-symbolic").tooltip_text("Translate the last selection again (bypassing the cache and the sentence memory)").build();
    let (settings, w) = settings_panel(&cfg, &engines);
    let menu = gtk::MenuButton::builder()
        .icon_name("emblem-system-symbolic").tooltip_text("Settings")
        .popover(&gtk::Popover::builder().child(&settings).build()).build();
    hb.pack_end(&menu);
    hb.pack_end(&pause);
    hb.pack_end(&retry);
    // view selector (stored as cfg.bilingual + cfg.table): (label, bilingual, table)
    const VIEWS: [(&str, bool, bool); 3] = [("Text", false, false), ("Lines", true, false), ("Table", true, true)];
    let views = gtk::DropDown::from_strings(&VIEWS.map(|v| v.0));
    views.set_selected(VIEWS.iter().position(|v| v.1 == cfg.bilingual && v.2 == (cfg.bilingual && cfg.table)).unwrap_or(0) as u32);
    views.set_tooltip_text(Some("View: Text is only the translation; Lines puts the original and the translation \
                                 one under the other; Table puts the original on the left, the translation on the right"));
    let en_first = gtk::ToggleButton::builder()
        .label("EN↑").active(cfg.en_first).sensitive(cfg.bilingual)
        .tooltip_text("Focus on the original: bright (and first in Lines), the translation dimmed").build();
    hb.pack_end(&en_first);
    hb.pack_end(&views);
    let journal = gtk::ToggleButton::builder()
        .icon_name("view-list-symbolic").active(cfg.journal)
        .tooltip_text("Journal: every translated block stays in the window as an interlinear card").build();
    hb.pack_end(&journal);
    let tile = gtk::Button::builder().icon_name("view-dual-symbolic")
        .tooltip_text("Tile windows: the document (last active window) on the left, the translator on the right").build();
    hb.pack_end(&tile);
    win.set_titlebar(Some(&hb));

    // journal page: card list + action bar
    let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8)
        .margin_top(8).margin_bottom(8).margin_start(8).margin_end(8).build();
    let jscroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build();
    let jcount = gtk::Label::new(None);
    jcount.add_css_class("dim-label");
    let export = gtk::Button::builder().icon_name("document-save-symbolic")
        .tooltip_text("Export the journal to Markdown").build();
    let clear = gtk::Button::builder().icon_name("edit-clear-all-symbolic")
        .tooltip_text("Clear the journal").build();
    let order_icon = |newest: bool| if newest { "view-sort-descending-symbolic" } else { "view-sort-ascending-symbolic" };
    let order = gtk::ToggleButton::builder().icon_name(order_icon(cfg.newest_first)).active(cfg.newest_first)
        .tooltip_text("Newest block at the top (the export keeps this order)").build();
    let bar = gtk::ActionBar::new();
    bar.pack_start(&jcount);
    bar.pack_end(&clear);
    bar.pack_end(&export);
    bar.pack_end(&order);
    let jpage = gtk::Box::new(gtk::Orientation::Vertical, 0);
    jpage.append(&jscroll);
    jpage.append(&bar);

    let stack = gtk::Stack::new();
    // no horizontal scrolling: the table columns wrap to the window width
    stack.add_named(&gtk::ScrolledWindow::builder().child(&pane.root)
        .hscrollbar_policy(gtk::PolicyType::Never).build(), Some("single"));
    stack.add_named(&jpage, Some("journal"));
    stack.set_visible_child_name(if cfg.journal { "journal" } else { "single" });
    win.set_child(Some(&stack));

    let (tx, rx) = async_channel::unbounded::<Msg>();
    let st = Rc::new(RefCell::new(State {
        cfg, cache: HashMap::new(), order: VecDeque::new(), timer: None, last: String::new(),
        paused: false, seq: Arc::new(AtomicU64::new(0)), child, down: Cooldown::default(), via: None, comparing: false, retry_prev: None,
        preparing: 0, prep_seq: 0, prep_lock: Arc::default(), basalt_ours, note: None,
        idle_timer: None, unloaded: false, raw: String::new(), complete: false, paras: Vec::new(), tx: tx.clone(),
        win: win.clone(), css: css.clone(), pane: pane.clone(), main_pane: pane.clone(), status,
        stack: stack.clone(), tags, entries: Vec::new(), cur: None, list, jscroll, jcount,
        me: std::rc::Weak::new(), mem: HashMap::new(), plan: None, ready_force: false, sub_raw: String::new(),
    }));
    st.borrow_mut().me = Rc::downgrade(&st);
    st.borrow_mut().load_journal();
    st.borrow().scroll_to_newest();

    // `glosslog --engine NAME` started while the window is open: select it in the picker,
    // which switches the engine like a manual choice
    let engine_action = gtk::gio::SimpleAction::new("engine", Some(glib::VariantTy::STRING));
    let (p2, picker_engines) = (picker.clone(), engines.clone());
    engine_action.connect_activate(move |_, v| {
        let name = v.and_then(|v| v.get::<String>()).unwrap_or_default();
        if let Some(i) = picker_engines.iter().position(|e| *e == name) {
            p2.set_selected(i as u32);
        }
    });
    app.add_action(&engine_action);

    let s2 = st.clone();
    pause.connect_toggled(move |b| {
        let mut s = s2.borrow_mut();
        s.paused = b.is_active();
        s.set_status(None);
    });
    let s2 = st.clone();
    let w2 = w.clone();
    let picker_engines = engines.clone();
    picker.connect_selected_notify(move |dd| {
        let Some(engine) = picker_engines.get(dd.selected() as usize) else { return };
        let mut s = s2.borrow_mut();
        if s.cfg.engine == *engine {
            return;
        }
        s.cfg.set_engine(engine);
        s.cfg.save();
        w2.refresh_model(&s.cfg);
        // the cache and "main engine unavailable" belonged to the previous engine
        s.cache.clear();
        s.order.clear();
        *s.down.lock().unwrap() = None;
        s.via = None;
        s.note = None;
        s.preparing = 0;
        s.unloaded = false;
        if let Some(t) = s.idle_timer.take() {
            t.remove();
        }
        s.prepare_engine(); // local engines: free VRAM, start, load
        if s.preparing != 0 {
            // translate the current selection with the new engine after Msg::Ready
            s.ready_force = true;
        } else if s.last.is_empty() {
            s.set_status(None);
        } else {
            let t = s.last.clone();
            s.start(t, true); // translate the current selection with the new engine right away
        }
    });
    // one answer serves every view: switching only redraws, no new request
    let (s2, en2) = (st.clone(), en_first.clone());
    views.connect_selected_notify(move |dd| {
        let Some(&(_, bilingual, table)) = VIEWS.get(dd.selected() as usize) else { return };
        let mut s = s2.borrow_mut();
        s.cfg.bilingual = bilingual;
        s.cfg.table = table;
        s.cfg.save();
        en2.set_sensitive(bilingual);
        s.redraw_all();
    });
    let s2 = st.clone();
    en_first.connect_toggled(move |b| {
        // the same cached answer: only the order of lines changes
        let mut s = s2.borrow_mut();
        s.cfg.en_first = b.is_active();
        s.cfg.save();
        s.redraw_all();
    });
    let s2 = st.clone();
    journal.connect_toggled(move |b| {
        let mut s = s2.borrow_mut();
        s.cfg.journal = b.is_active();
        s.cfg.save();
        s.stack.set_visible_child_name(if s.cfg.journal { "journal" } else { "single" });
        if !s.cfg.journal {
            s.drop_unsaved();
            s.pane = s.main_pane.clone();
        } else {
            s.scroll_to_newest();
        }
        s.last.clear(); // the current selection can be translated again in the new mode
    });
    let s2 = st.clone();
    order.connect_toggled(move |b| {
        let mut s = s2.borrow_mut();
        s.cfg.newest_first = b.is_active();
        s.cfg.save();
        b.set_icon_name(order_icon(s.cfg.newest_first));
        s.reorder();
    });
    tile.connect_clicked(|_| tile_windows());
    let s2 = st.clone();
    export.connect_clicked(move |_| {
        let (md, win) = { let s = s2.borrow(); (s.markdown(), s.win.clone()) };
        let dialog = gtk::FileDialog::builder().title("Export interlinear translation")
            .initial_name("interlinear.md").build();
        dialog.save(Some(&win), gtk::gio::Cancellable::NONE, move |res| {
            if let Some(path) = res.ok().and_then(|f| f.path()) {
                if let Err(e) = std::fs::write(&path, md) {
                    eprintln!("glosslog: export to {}: {e}", path.display());
                }
            }
        });
    });
    let s2 = st.clone();
    clear.connect_clicked(move |_| {
        let win = s2.borrow().win.clone();
        let dialog = gtk::AlertDialog::builder().message("Clear the journal?")
            .detail("All translated blocks will be deleted. You can save them with the export button first.")
            .buttons(["Cancel", "Clear"]).cancel_button(0).default_button(0).build();
        let s3 = s2.clone();
        dialog.choose(Some(&win), gtk::gio::Cancellable::NONE, move |r| {
            if r == Ok(1) {
                s3.borrow_mut().clear_journal();
            }
        });
    });
    connect_settings(&st, &w, &engines);
    load_agy_models(&st, &w); // the list is ready by the time agy is picked
    let s2 = st.clone();
    retry.connect_clicked(move |_| {
        let mut s = s2.borrow_mut();
        if s.last.is_empty() {
            // nothing selected since the start (or the block was removed / the journal switched)
            s.set_status(Some("nothing to translate again: select text in another window"));
        } else {
            let t = s.last.clone();
            s.start(t, true);
        }
    });

    let s2 = st.clone();
    glib::spawn_future_local(async move {
        while let Ok(msg) = rx.recv().await {
            match msg {
                Msg::Selection(raw) => on_selection(&s2, raw),
                Msg::Delta(seq, piece) => {
                    let mut s = s2.borrow_mut();
                    if seq == s.seq.load(Ordering::SeqCst) {
                        let follow = s.cfg.journal && s.at_newest();
                        let raw = match &s.plan {
                            // finished memory lines + model lines received so far;
                            // trailing \n so the last finished line is not treated as unfinished
                            Some(p) => {
                                let sub = format!("{}{piece}", s.sub_raw);
                                let merged = merge(&p.known, &sub, false);
                                s.sub_raw = sub;
                                merged + "\n"
                            }
                            None => format!("{}{piece}", s.raw),
                        };
                        s.show(&raw, false);
                        if follow {
                            s.scroll_to_newest(); // keep the growing card in view
                        }
                    }
                }
                Msg::Retry(seq, note) => {
                    let mut s = s2.borrow_mut();
                    if seq == s.seq.load(Ordering::SeqCst) {
                        s.raw.clear();
                        s.sub_raw.clear();
                        s.pane.set_text(""); // remove partial output of the failed engine
                        s.set_status(Some(&note));
                    }
                }
                Msg::Done { seq, text, res, ok, via } => {
                    let mut s = s2.borrow_mut();
                    // a stale answer (new selection or engine switch) is neither shown
                    // nor cached: it may have come from the previous engine
                    if seq == s.seq.load(Ordering::SeqCst) {
                        // translation of the missing sentences + memory = translation of the whole block
                        let (text, res) = match (ok, s.plan.take()) {
                            (true, Some(p)) => (p.full_text, merge(&p.known, &res, true)),
                            _ => (text, res),
                        };
                        if ok {
                            s.show(&res, true);
                        } else {
                            s.fail(&res);
                        }
                        if ok {
                            let engine = via.clone().unwrap_or_else(|| s.cfg.engine.clone());
                            s.finish_entry(&res, engine);
                            s.via = via;
                            s.remember(text, res);
                        }
                        match s.retry_prev.take() {
                            Some(p) if ok && p.trim() == s.raw.trim() =>
                                s.set_status(Some("translated again: the same result")),
                            _ => s.set_status(None),
                        }
                        arm_idle(&mut s, &s2); // idle time counts from the last translation
                    }
                }
                Msg::Ready { prep, result } => {
                    let mut s = s2.borrow_mut();
                    if prep != s.preparing {
                        continue; // the engine was switched again meanwhile
                    }
                    s.preparing = 0;
                    match result {
                        Ok(note) => s.note = note,
                        // translation still goes ahead: on error the fallback engine kicks in
                        Err(e) => s.note = Some(format!("{}: {e}", s.cfg.engine)),
                    }
                    s.set_status(None);
                    arm_idle(&mut s, &s2);
                    // a selection that arrived during loading goes through the usual
                    // journal checks; forced retranslation only after an engine switch
                    let force = std::mem::take(&mut s.ready_force);
                    if !s.last.is_empty() {
                        let t = s.last.clone();
                        s.start(t, force);
                    }
                }
                Msg::WatcherDied => s2.borrow().set_status(
                    Some("wl-paste is not working: selections are not tracked")),
            }
        }
    });

    st.borrow().set_status(None);
    st.borrow_mut().prepare_engine(); // in case the saved engine is basalt/ollama
    pane.set_text("Select text in any window…");
    thread::spawn(move || watch(tx, watcher));
    win.present();
    // GTK focuses the first focusable widget, a selectable table cell, and shows a text
    // cursor in it; nothing needs the focus at start
    let w2 = win.clone();
    glib::idle_add_local_once(move || GtkWindowExt::set_focus(&w2, None::<&gtk::Widget>));
}
