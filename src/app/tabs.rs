//! Pinned-tab controls and editors. Dialog keys never reach the history list.
use super::*;
use crate::history::{Item, ItemKind};
use crate::storage::TabEdit;

pub(super) enum Dialog {
    Name {
        id: Option<i64>,
        text: String,
    },
    Text {
        id: Option<i64>,
        item: Item,
        original: Item,
        /// Detection still presets the password checkbox.
        detect: bool,
    },
    Pin {
        item: Item,
        name: String,
    },
    Delete(i64),
}

/// Plain arrows only; modified arrows remain text-editing commands.
fn tab_step(key: egui::Key, modifiers: egui::Modifiers, rtl: bool) -> Option<isize> {
    if modifiers != egui::Modifiers::NONE {
        return None;
    }
    let step = match key {
        egui::Key::ArrowLeft => -1,
        egui::Key::ArrowRight => 1,
        _ => return None,
    };
    Some(if rtl { -step } else { step })
}

fn destination(current: usize, count: usize, step: isize) -> usize {
    current
        .saturating_add_signed(step)
        .min(count.saturating_sub(1))
}

impl CopyApp {
    fn open_dialog(&mut self, dialog: Dialog) {
        self.tab_dialog = Some(dialog);
        self.focus_dialog = true;
    }

    pub(super) fn keys_owned_by_panel(&self) -> bool {
        self.settings_popup.open || self.tab_dialog.is_some()
    }

    fn select_tab(&mut self, tab: Option<i64>) {
        if self.selected_tab != tab {
            self.selected_tab = tab;
            // A missing history file must not cache a failure for its pinned copy.
            self.thumbs.clear();
            self.selected = 0;
            self.scroll_to_selected = true;
            self.scroll_to_tab = true;
            self.confirm_clear = false;
        }
    }

    pub(super) fn handle_tab_keys(&mut self, ctx: &egui::Context) {
        if self.keys_owned_by_panel() {
            return;
        }
        let mut steps = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                {
                    if let Some(step) = tab_step(*key, *modifiers, i18n::is_rtl()) {
                        steps.push(step);
                        return false;
                    }
                }
                true
            });
        });
        let ids: Vec<_> = std::iter::once(None)
            .chain(self.history.lock_safe().tabs.iter().map(|t| Some(t.id)))
            .collect();
        let mut pos = ids
            .iter()
            .position(|id| *id == self.selected_tab)
            .unwrap_or(0);
        for step in steps {
            pos = destination(pos, ids.len(), step);
        }
        self.select_tab(ids[pos]);
    }

    pub(super) fn edit_tab(&mut self, edit: TabEdit) -> bool {
        let result = History::edit_tabs_shared(&self.history, Some(edit));
        match result {
            Ok(()) => {
                self.prune_thumbs();
                true
            }
            Err(error) => {
                self.notify_error(t!("tabs.save_failed", error = error));
                false
            }
        }
    }

    pub(super) fn tabs_ui(&mut self, ui: &mut Ui, p: &Palette) {
        self.tabs_ui_with_direction(ui, p, i18n::is_rtl());
    }

    fn tabs_ui_with_direction(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        rtl: bool,
    ) -> (egui::Rect, egui::Rect) {
        let tabs: Vec<_> = std::iter::once((None, t!("tabs.main").to_string()))
            .chain(
                self.history
                    .lock_safe()
                    .tabs
                    .iter()
                    .map(|t| (Some(t.id), t.name.clone())),
            )
            .collect();
        let content_width = tabs
            .iter()
            .map(|(_, name)| {
                let job = widgets::bidi_job(&history::preview(name, 24), 12.5, p.text);
                ui.fonts_mut(|f| f.layout_job(job)).size().x
                    + 2.0 * ui.spacing().button_padding.x
                    + ui.spacing().item_spacing.x
            })
            .sum::<f32>()
            + 40.0;
        let width = content_width.max(ui.available_width());
        let mut selected_rect = egui::Rect::NOTHING;
        let shown = egui::ScrollArea::horizontal()
            .id_salt("pinned-tabs")
            .animated(false)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // Positive content coordinates in both directions: RTL overflow must
                // extend to the right too, otherwise ScrollArea cannot reach it.
                let layout = if rtl {
                    egui::Layout::right_to_left(egui::Align::Center)
                } else {
                    egui::Layout::left_to_right(egui::Align::Center)
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(width, ui.spacing().interact_size.y),
                    layout,
                    |ui| {
                        for (id, name) in tabs {
                            let label = history::preview(&name, 24);
                            let response = ui
                                .selectable_label(self.selected_tab == id, wt(&label, 12.5, p.text))
                                .on_hover_text(wt(&name, 12.5, p.text));
                            if response.clicked() {
                                self.select_tab(id);
                            }
                            if self.selected_tab == id {
                                selected_rect = response.rect;
                            }
                            if self.scroll_to_tab && self.selected_tab == id {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                        }
                        self.add_tab_button(ui, p);
                    },
                );
            });
        self.scroll_to_tab = false;
        if let Some(id) = self.selected_tab {
            if self.preview.is_compact() {
                self.locked_label(ui, id, p);
                ui.add_space(4.0);
                return (shown.inner_rect, selected_rect);
            }
            hwrap(ui, |ui| {
                if ghost_button(ui, t!("tabs.new_text"), p.accent, p).clicked() {
                    self.open_text_dialog(None);
                }
                if ghost_button(ui, t!("tabs.rename"), p.text_muted, p).clicked() {
                    let text = self
                        .history
                        .lock_safe()
                        .tabs
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| t.name.clone())
                        .unwrap_or_default();
                    self.open_dialog(Dialog::Name { id: Some(id), text });
                }
                if ghost_button(ui, t!("tabs.delete"), p.danger, p).clicked() {
                    self.open_dialog(Dialog::Delete(id));
                }
            });
            self.locked_label(ui, id, p);
        }
        ui.add_space(4.0);
        (shown.inner_rect, selected_rect)
    }

    fn locked_label(&self, ui: &mut Ui, tab: i64, p: &Palette) {
        let locked = self.history.lock_safe().tab_locked(tab);
        if locked > 0 {
            widgets::paragraph(ui, &t!("tabs.locked", n = locked), 12.5, p.danger);
        }
    }

    fn add_tab_button(&mut self, ui: &mut Ui, p: &Palette) {
        if ghost_button(ui, "+", p.text_muted, p)
            .on_hover_text(wt(t!("tabs.add"), 12.5, p.text))
            .clicked()
        {
            self.open_dialog(Dialog::Name {
                id: None,
                text: String::new(),
            });
        }
    }

    pub(super) fn open_pin_dialog(&mut self, index: usize) {
        let item = self.history.lock_safe().tab_item(None, index).cloned();
        if let Some(item) = item {
            self.open_dialog(Dialog::Pin {
                item,
                name: String::new(),
            });
        }
    }

    pub(super) fn open_text_dialog(&mut self, index: Option<usize>) {
        let Some(tab) = self.selected_tab else { return };
        let h = self.history.lock_safe();
        let (id, item) = match index {
            Some(index) => {
                let Some(item) = h.tab_item(Some(tab), index).cloned() else {
                    return;
                };
                if item.kind != ItemKind::Text {
                    return;
                }
                (h.pinned_id(tab, index), item)
            }
            None => (None, Item::text("", history::now_secs(), false)),
        };
        drop(h);
        let detect = id.is_none() && self.settings.detect_passwords;
        self.open_dialog(Dialog::Text {
            id,
            original: item.clone(),
            item,
            detect,
        });
    }

    pub(super) fn tab_dialog_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(mut dialog) = self.tab_dialog.take() else {
            return;
        };
        let mut close = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if close
            && matches!(&dialog, Dialog::Text { item, original, .. }
            if item.text != original.text || item.sensitive != original.sensitive)
        {
            close = false;
            self.focus_dialog = true;
            self.notify_error(t!("tabs.unsaved"));
        }
        let focus = std::mem::take(&mut self.focus_dialog);
        let alignment = if i18n::is_rtl() {
            Align2::RIGHT_TOP
        } else {
            Align2::LEFT_TOP
        };
        let title = match &dialog {
            Dialog::Name { id: None, .. } => t!("tabs.add"),
            Dialog::Name { .. } => t!("tabs.rename"),
            Dialog::Text { id: None, .. } => t!("tabs.new_text"),
            Dialog::Text { .. } => t!("tabs.edit"),
            Dialog::Pin { .. } => t!("tabs.pin"),
            Dialog::Delete(_) => t!("tabs.delete"),
        };
        egui::Modal::new(egui::Id::unique("tab-editor")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 64.0).clamp(200.0, 420.0));
            // Champs, cases et boutons ont la couleur du fond de la fenêtre : sans contour,
            // ils seraient invisibles.
            let widgets = &mut ui.visuals_mut().widgets;
            for w in [
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
            ] {
                w.bg_stroke = egui::Stroke::new(1.0_f32, p.text_muted);
            }
            ui.with_layout(widgets::column(), |ui| {
                ui.label(wt(title, 18.0, p.text));
                ui.add_space(8.0);
                match &mut dialog {
                    Dialog::Name { id, text } => {
                        ui.label(wt(t!("tabs.name"), 13.0, p.text));
                        let edit = ui.add(
                            egui::TextEdit::singleline(text)
                                .align(alignment)
                                .desired_width(f32::INFINITY),
                        );
                        if focus {
                            edit.request_focus();
                        }
                        let enter =
                            edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        hstack(ui, |ui| {
                            if ui
                                .add_enabled(
                                    !text.trim().is_empty(),
                                    egui::Button::new(wt(t!("tabs.save"), 13.0, p.text)),
                                )
                                .clicked()
                                || enter
                            {
                                let change = match id {
                                    Some(id) => TabEdit::Rename(*id, text.trim().into()),
                                    None => TabEdit::Add(text.trim().into()),
                                };
                                if self.edit_tab(change) {
                                    if id.is_none() {
                                        let last =
                                            self.history.lock_safe().tabs.last().map(|t| t.id);
                                        self.select_tab(last);
                                    }
                                    close = true;
                                } else {
                                    edit.request_focus();
                                }
                            }
                        });
                    }
                    Dialog::Text {
                        id, item, detect, ..
                    } => {
                        egui::ScrollArea::vertical()
                            .max_height((ctx.content_rect().height() - 190.0).clamp(60.0, 240.0))
                            .show(ui, |ui| {
                                let edit = ui.add(
                                    egui::TextEdit::multiline(&mut item.text)
                                        .align(alignment)
                                        .desired_rows(8)
                                        .desired_width(f32::INFINITY)
                                        .password(item.sensitive),
                                );
                                if focus {
                                    edit.request_focus();
                                }
                                if edit.changed() && *detect {
                                    item.sensitive =
                                        crate::pasteboard::looks_like_password(&item.text);
                                }
                            });
                        if ui
                            .checkbox(&mut item.sensitive, wt(t!("row.password"), 13.0, p.text))
                            .changed()
                        {
                            *detect = false;
                        }
                        if ui
                            .add_enabled(
                                !item.text.trim().is_empty(),
                                egui::Button::new(wt(t!("tabs.save"), 13.0, p.text)),
                            )
                            .clicked()
                        {
                            let saved = item.clone();
                            let edit = match id {
                                Some(id) => TabEdit::UpdateItem(*id, saved),
                                None => TabEdit::Pin(self.selected_tab.unwrap(), saved),
                            };
                            close = self.edit_tab(edit);
                            self.focus_dialog = !close;
                        }
                    }
                    Dialog::Pin { item, name } => {
                        let tabs: Vec<_> = self
                            .history
                            .lock_safe()
                            .tabs
                            .iter()
                            .map(|t| (t.id, t.name.clone()))
                            .collect();
                        egui::ScrollArea::vertical()
                            .max_height((ctx.content_rect().height() - 220.0).clamp(60.0, 200.0))
                            .show(ui, |ui| {
                                for (id, name) in tabs {
                                    if ui
                                        .button(wt(&history::preview(&name, 36), 13.0, p.text))
                                        .clicked()
                                    {
                                        close = self.edit_tab(TabEdit::Pin(id, item.clone()));
                                    }
                                }
                            });
                        ui.label(wt(t!("tabs.name"), 13.0, p.text));
                        let edit = ui.add(
                            egui::TextEdit::singleline(name)
                                .align(alignment)
                                .desired_width(f32::INFINITY),
                        );
                        if focus {
                            edit.request_focus();
                        }
                        let enter =
                            edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui
                            .add_enabled(
                                !name.trim().is_empty(),
                                egui::Button::new(wt(t!("tabs.add"), 13.0, p.text)),
                            )
                            .clicked()
                            || enter
                        {
                            if self.edit_tab(TabEdit::Add(name.trim().into())) {
                                name.clear();
                            }
                            edit.request_focus();
                        }
                    }
                    Dialog::Delete(id) => {
                        widgets::paragraph(ui, t!("tabs.delete_confirm"), 14.0, p.text);
                        self.locked_label(ui, *id, p);
                        if ui.button(wt(t!("tabs.delete"), 13.0, p.danger)).clicked()
                            && self.edit_tab(TabEdit::Delete(*id))
                        {
                            self.select_tab(None);
                            close = true;
                        }
                    }
                }
                if ui
                    .button(wt(t!("footer.cancel"), 13.0, p.text_muted))
                    .clicked()
                {
                    close = true;
                }
            });
        });
        if !close {
            self.tab_dialog = Some(dialog);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::app) fn app() -> CopyApp {
        let mut history = History::default();
        history.push("main searchable".into());
        history.tabs = vec![
            crate::storage::Tab {
                id: 1,
                name: "One".into(),
                items: vec![crate::storage::PinnedItem {
                    id: 1,
                    item: Item::text("first searchable", 1, false),
                }],
                locked: 0,
            },
            crate::storage::Tab {
                id: 2,
                name: "Two".into(),
                items: vec![crate::storage::PinnedItem {
                    id: 2,
                    item: Item::text("second searchable", 1, false),
                }],
                locked: 0,
            },
        ];
        CopyApp {
            history: Arc::new(Mutex::new(history)),
            shared: clipboard::Shared::new(false, true, true),
            clipboard: None,
            query: "searchable".into(),
            selected: 0,
            selected_tab: None,
            tab_dialog: None,
            focus_dialog: false,
            scroll_to_tab: false,
            scroll_to_selected: false,
            preview: Default::default(),
            settings: Settings::default(),
            thumbs: HashMap::new(),
            confirm_clear: false,
            open_settings_on_start: false,
            settings_popup: Default::default(),
            settings_tab: SettingsTab::General,
            limits_draft: None,
            last_expire: Instant::now(),
            login_status: login_item::Status::Unavailable,
            toast: None,
            clear_text_warned: false,
            startup_reclassify: None,
            cache: None,
            all_rows: None,
            tray: None,
            _hotkey: None,
        }
    }

    pub(in crate::app) fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// La langue est commune à tout le programme et le choix est enregistré : le test
    /// se relance dans un processus à part, avec un dossier personnel jetable.
    #[test]
    fn language_change_does_not_keep_measures_from_the_old_fonts() {
        const CHILD: &str = "VELTIPA_TEST_LANGUAGE_CHANGE";
        if std::env::var_os(CHILD).is_none() {
            let home =
                std::env::temp_dir().join(format!("veltipa-ui-language-{}", std::process::id()));
            std::fs::create_dir_all(&home).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::tabs::tests::language_change_does_not_keep_measures_from_the_old_fonts",
                ])
                .env(CHILD, "1")
                .env("HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let texts = || {
            (10..70)
                .step_by(2)
                .map(|n| Item::text("한".repeat(n), 1, false))
        };
        let history = || {
            let mut h = History::default();
            for item in texts() {
                h.push_item(item);
            }
            h.tabs = vec![crate::storage::Tab {
                id: 1,
                name: "One".into(),
                items: texts()
                    .zip(1..)
                    .map(|(item, id)| crate::storage::PinnedItem { id, item })
                    .collect(),
                locked: 0,
            }];
            Arc::new(Mutex::new(h))
        };
        for tab in [None, Some(1)] {
            i18n::set(i18n::Lang::Fr);
            let ctx = egui::Context::default();
            crate::theme::install(&ctx, i18n::Lang::Fr);
            // Liste des langues affichée en entier, sans défilement.
            ctx.all_styles_mut(|style| style.spacing.combo_height = 1_000.0);
            let mut app = app();
            app.history = history();
            app.selected_tab = tab;
            app.query.clear();
            app.settings.language = "fr".into();
            app.settings.auto_paste = false;
            app.open_settings_on_start = true;
            let frame = |app: &mut CopyApp, events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(540.0, 6_000.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest());
                });
                output.textures_delta.clear();
                output
                    .shapes
                    .into_iter()
                    .filter_map(|s| match s.shape {
                        egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let click = |app: &mut CopyApp, label: &str| {
                let shown = (0..4).map(|_| frame(app, vec![])).last().unwrap();
                let found = shown.iter().find(|(text, _)| text == label);
                let pos = found.expect(label).1 + egui::vec2(4.0, 4.0);
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                frame(
                    app,
                    vec![egui::Event::PointerMoved(pos), button(true), button(false)],
                );
            };
            click(&mut app, i18n::Lang::Fr.native_name());
            click(&mut app, i18n::Lang::Ko.native_name());
            assert_eq!(i18n::current(), i18n::Lang::Ko);

            let kept = (0..20).map(|_| frame(&mut app, vec![])).last().unwrap();
            assert!(kept.iter().any(|(text, _)| text.starts_with("한한")));
            app.history = history();
            app.all_rows = None;
            app.cache = None;
            let fresh = (0..4).map(|_| frame(&mut app, vec![])).last().unwrap();
            assert_eq!(kept, fresh, "onglet {tab:?}");
        }
    }

    #[test]
    fn pending_keychain_does_not_lock_out_new_clipboard_items() {
        for marking in [false, true] {
            let dir = std::env::temp_dir().join(format!(
                "veltipa-ui-key-wait-{marking}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let (store, _) = crate::storage::Store::open(
                dir.join("h.db"),
                None,
                None,
                Box::new(move || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok([7; 32])
                }),
            )
            .unwrap();
            let mut app = app();
            let item = Item::text("ordinary", 1, false);
            store.upsert(&item);
            app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![item])));
            assert!(app.edit_tab(TabEdit::Add("Pins".into())));
            let tab = app.history.lock_safe().tabs[0].id;
            let h = app.history.clone();
            let watcher = std::thread::spawn(move || {
                entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                let available = if let Ok(mut h) = h.try_lock() {
                    h.push("copy while keychain pending".into());
                    true
                } else {
                    false
                };
                release_tx.send(()).unwrap();
                available
            });
            if marking {
                app.toggle_sensitive(0);
            } else {
                assert!(app.edit_tab(TabEdit::Pin(tab, Item::text("secret", 1, true))));
            }
            assert!(
                watcher.join().unwrap(),
                "watcher blocked while keychain pending"
            );
            assert_eq!(
                app.history.lock_safe().items()[0].text,
                "copy while keychain pending"
            );
            if marking {
                assert!(app.history.lock_safe().items()[1].sensitive);
            }
            store.close(Duration::from_secs(5));
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn startup_detection_does_not_wait_for_the_keychain() {
        let dir = std::env::temp_dir().join(format!("veltipa-ui-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (store, _) = crate::storage::Store::open(
            dir.join("h.db"),
            None,
            None,
            Box::new(move || {
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok([7; 32])
            }),
        )
        .unwrap();
        let item = Item::text("Xk9#mL2$pQ8!vR", 1, false);
        store.upsert(&item);
        let mut app = app();
        app.settings.save_passwords = true;
        app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![item])));
        let ctx = egui::Context::default();
        app.reclassify_in_background(&ctx);
        app.housekeeping(&ctx);
        assert!(app.toast.is_none(), "the key request is still open");
        assert!(!app.history.lock_safe().items()[0].sensitive);
        release_tx.send(()).unwrap();
        let start = Instant::now();
        while app.toast.is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "no result shown");
            std::thread::sleep(Duration::from_millis(5));
            app.housekeeping(&ctx);
        }
        assert!(!app.toast.as_ref().unwrap().error);
        assert!(app.history.lock_safe().items()[0].sensitive);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mark_lost_while_waiting_for_the_key_is_reported() {
        for recopied_as_secret in [false, true] {
            let dir = std::env::temp_dir().join(format!(
                "veltipa-ui-lost-mark-{recopied_as_secret}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let (store, _) = crate::storage::Store::open(
                dir.join("h.db"),
                None,
                None,
                Box::new(move || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok([7; 32])
                }),
            )
            .unwrap();
            let item = Item::text("ordinary", 1, false);
            store.upsert(&item);
            let mut app = app();
            app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![item])));
            let h = app.history.clone();
            let watcher = std::thread::spawn(move || {
                entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                h.lock_safe().remove(0);
                h.lock_safe()
                    .push_with("ordinary".into(), recopied_as_secret);
                release_tx.send(()).unwrap();
            });
            app.toggle_sensitive(0);
            watcher.join().unwrap();
            assert_eq!(
                app.history.lock_safe().items()[0].sensitive,
                recopied_as_secret
            );
            let toast = app.toast.as_ref().expect("the outcome is always shown");
            assert_eq!(toast.error, !recopied_as_secret);
            store.close(Duration::from_secs(5));
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn refused_history_mark_shows_error_instead_of_success() {
        let dir =
            std::env::temp_dir().join(format!("veltipa-ui-refused-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (store, _) = crate::storage::Store::open(
            dir.join("h.db"),
            None,
            None,
            Box::new(|| Err("test refusal".into())),
        )
        .unwrap();
        let item = Item::text("ordinary text", 1, false);
        store.upsert(&item);
        let mut app = app();
        app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![item])));
        app.toggle_sensitive(0);
        assert!(!app.history.lock_safe().items()[0].sensitive);
        // The reason is translated and does not claim that the item left the disk.
        let toast = app.toast.as_ref().unwrap();
        assert!(toast.error);
        assert!(
            toast.message.contains(t!("error.keychain")),
            "{}",
            toast.message
        );
        assert!(!toast.message.contains("mémoire"), "{}", toast.message);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn long_messages_stay_inside_the_window() {
        // Default and minimum window widths (see `main`).
        for width in [540.0, 380.0] {
            let mut app = app();
            let ctx = egui::Context::default();
            theme::install(&ctx, i18n::Lang::En);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 360.0));
            // A short message first: its size must not constrain the next one.
            for message in ["Copied".to_string(), "a long explanation ".repeat(10)] {
                app.notify_error(message.clone());
                let mut text_rect = None;
                for _ in 0..4 {
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| app.show_toast(ui.ctx(), &theme::palette_ctx(ui.ctx())),
                    );
                    output.textures_delta.clear();
                    text_rect = output.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == message => {
                            Some(t.visual_bounding_rect())
                        }
                        _ => None,
                    });
                }
                let rect = text_rect.expect("the message is painted");
                assert!(screen.contains_rect(rect), "{width}: {rect:?}");
                assert!(rect.width() > 30.0, "{width}: {rect:?}");
            }
        }
    }

    #[test]
    fn enter_submits_tab_names_and_invalid_names_keep_focus() {
        let dir = std::env::temp_dir().join(format!("veltipa-name-enter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (store, _) =
            crate::storage::Store::open(dir.join("h.db"), None, None, Box::new(|| Ok([7; 32])))
                .unwrap();
        let mut app = app();
        app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![])));
        let ctx = egui::Context::default();
        theme::install(&ctx, i18n::Lang::En);
        let frame = |app: &mut CopyApp, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| app.tab_dialog_ui(ui.ctx(), &theme::palette_ctx(ui.ctx())),
            );
            output.textures_delta.clear();
        };
        app.open_dialog(Dialog::Name {
            id: None,
            text: String::new(),
        });
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.tab_dialog.is_some());
        assert!(ctx.memory(|m| m.focused().is_some()));
        assert!(app.toast.is_some());
        frame(&mut app, vec![egui::Event::Text("Emails".into())]);
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.tab_dialog.is_none());
        let tab = app.history.lock_safe().tabs[0].id;
        app.open_dialog(Dialog::Name {
            id: Some(tab),
            text: "Renamed".into(),
        });
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.tab_dialog.is_none());
        assert_eq!(app.history.lock_safe().tabs[0].name, "Renamed");
        app.open_text_dialog(None);
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, vec![egui::Event::Text("line".into())]);
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(
            matches!(&app.tab_dialog, Some(Dialog::Text { item, .. }) if item.text.contains('\n'))
        );
        app.open_dialog(Dialog::Pin {
            item: Item::text("copy", 1, false),
            name: String::new(),
        });
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(ctx.memory(|m| m.focused().is_some()));
        frame(&mut app, vec![egui::Event::Text("Pin destination".into())]);
        frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(app.history.lock_safe().tabs.len(), 2);
        assert_eq!(app.history.lock_safe().tabs[1].name, "Pin destination");
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn escape_keeps_unsaved_editor_text() {
        let mut app = app();
        app.select_tab(Some(1));
        let ctx = egui::Context::default();
        theme::install(&ctx, i18n::Lang::En);
        let frame = |app: &mut CopyApp, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| app.tab_dialog_ui(ui.ctx(), &theme::palette_ctx(ui.ctx())),
            );
            output.textures_delta.clear();
        };
        for existing in [None, Some(0)] {
            app.open_text_dialog(existing);
            for _ in 0..3 {
                frame(&mut app, vec![]);
            }
            frame(
                &mut app,
                vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert!(app.tab_dialog.is_none(), "unchanged editor closes");
            app.open_text_dialog(existing);
            for _ in 0..3 {
                frame(&mut app, vec![]);
            }
            frame(&mut app, vec![egui::Event::Text("unsaved draft".into())]);
            frame(
                &mut app,
                vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert!(
                matches!(&app.tab_dialog, Some(Dialog::Text { item, .. }) if item.text.contains("unsaved draft"))
            );
            assert!(app.toast.is_some(), "explain how to save or discard");
            frame(&mut app, vec![egui::Event::Text(" continued".into())]);
            assert!(
                matches!(&app.tab_dialog, Some(Dialog::Text { item, .. }) if item.text.contains("unsaved draft continued")),
                "typing goes on after a refused Escape"
            );
        }
    }

    #[test]
    fn command_backspace_preserves_pins_while_searching() {
        for (tab, query, deletes) in [
            (Some(1), "searchable", false),
            (Some(1), "", true),
            (None, "searchable", true),
        ] {
            let mut app = app();
            app.selected_tab = tab;
            app.query = query.into();
            let rows = app.rows();
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
                        key(egui::Key::Backspace, egui::Modifiers::COMMAND),
                    ],
                    ..Default::default()
                },
                |ui| {
                    assert_eq!(app.handle_keys(ui.ctx(), &rows).delete.is_some(), deletes);
                },
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn held_command_backspace_never_deletes_a_pin() {
        let mut app = app();
        app.selected_tab = Some(1);
        let ctx = egui::Context::default();
        let press = |app: &mut CopyApp, pressed: bool| {
            let rows = app.rows();
            let mut deletes = false;
            let mut event = key(egui::Key::Backspace, egui::Modifiers::COMMAND);
            if let egui::Event::Key { pressed: p, .. } = &mut event {
                *p = pressed;
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
                        event,
                    ],
                    ..Default::default()
                },
                |ui| deletes |= app.handle_keys(ui.ctx(), &rows).delete.is_some(),
            );
            output.textures_delta.clear();
            deletes
        };
        assert!(!press(&mut app, true), "the search is being edited");
        app.query.clear();
        assert!(
            !press(&mut app, true),
            "key repeat after the search is empty"
        );
        assert!(!press(&mut app, false));
        assert!(press(&mut app, true), "a fresh press deletes");
        assert!(!press(&mut app, true), "only one pin per press");
    }

    #[test]
    fn many_long_tabs_scroll_selected_into_view_in_both_directions() {
        for rtl in [false, true] {
            let mut app = app();
            app.history.lock_safe().tabs = (1..=40)
                .map(|id| crate::storage::Tab {
                    id,
                    name: format!("Long tab name {id} — بريد إلكتروني تجريبي"),
                    items: vec![],
                    locked: 0,
                })
                .collect();
            let ctx = egui::Context::default();
            theme::install(&ctx, i18n::Lang::Ar);
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                ctx.style_mut_of(theme, |s| s.animation_time = 0.0);
            }
            for selected in [None, Some(40), Some(1), None] {
                app.select_tab(selected);
                app.scroll_to_tab = true;
                let mut bounds = (egui::Rect::NOTHING, egui::Rect::NOTHING);
                for _ in 0..4 {
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(380.0, 360.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            let p = theme::palette_ctx(ui.ctx());
                            bounds = app.tabs_ui_with_direction(ui, &p, rtl);
                            assert!(
                                ui.min_rect().width() <= 380.0,
                                "bar must not grow the window"
                            );
                        },
                    );
                    out.textures_delta.clear();
                }
                assert!(
                    bounds.0.expand(1.0).contains_rect(bounds.1),
                    "rtl={rtl}, selected={selected:?}, viewport={:?}, selected rect={:?}",
                    bounds.0,
                    bounds.1
                );
            }
        }
    }

    #[test]
    fn tab_switch_consumes_plain_arrows_before_search_and_resets_selection() {
        let mut app = app();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![key(egui::Key::ArrowRight, egui::Modifiers::NONE)],
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx();
                app.selected = 9;
                app.handle_tab_keys(ctx);
                assert_eq!(app.selected_tab, Some(1));
                assert_eq!(app.selected, 0);
                assert_eq!(app.query, "searchable");
                assert!(!ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)));
            },
        );
        output.textures_delta.clear();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![key(egui::Key::ArrowLeft, egui::Modifiers::ALT)],
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx();
                app.handle_tab_keys(ctx);
                assert_eq!(app.selected_tab, Some(1));
                assert!(ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)));
            },
        );
        output.textures_delta.clear();
    }

    #[test]
    fn dialog_and_settings_own_navigation_and_destructive_keys() {
        for panel in 0..3 {
            let mut app = app();
            match panel {
                0 => {
                    app.tab_dialog = Some(Dialog::Name {
                        id: None,
                        text: String::new(),
                    })
                }
                1 => {
                    app.tab_dialog = Some(Dialog::Text {
                        id: None,
                        item: Item::default(),
                        original: Item::default(),
                        detect: false,
                    })
                }
                _ => app.settings_popup.open = true,
            }
            let rows = app.rows();
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
                        key(egui::Key::ArrowRight, egui::Modifiers::NONE),
                        key(egui::Key::Enter, egui::Modifiers::NONE),
                        key(egui::Key::Escape, egui::Modifiers::NONE),
                        key(egui::Key::Backspace, egui::Modifiers::COMMAND),
                        key(egui::Key::L, egui::Modifiers::COMMAND),
                    ],
                    ..Default::default()
                },
                |ui| {
                    let ctx = ui.ctx();
                    app.handle_tab_keys(ctx);
                    let pending = app.handle_keys(ctx, &rows);
                    assert_eq!(app.selected_tab, None);
                    assert_eq!(app.query, "searchable");
                    assert!(
                        pending.copy.is_none()
                            && pending.delete.is_none()
                            && pending.toggle.is_none()
                    );
                    assert!(ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)));
                    assert!(ctx.input(|i| i.key_pressed(egui::Key::Backspace)));
                },
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn armed_clear_keeps_the_keyboard_and_is_cancelled_by_switching_tab() {
        let mut app = app();
        app.history.lock_safe().push("searchable again".into());
        app.confirm_clear = true;
        let rows = app.rows();
        let ctx = egui::Context::default();
        let press = |app: &mut CopyApp, event| {
            let mut pending = Pending::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![event],
                    ..Default::default()
                },
                |ui| {
                    app.handle_tab_keys(ui.ctx());
                    pending = app.handle_keys(ui.ctx(), &rows);
                },
            );
            output.textures_delta.clear();
            pending
        };
        press(&mut app, key(egui::Key::ArrowDown, egui::Modifiers::NONE));
        assert_eq!(app.selected, 1);
        let pending = press(&mut app, key(egui::Key::Enter, egui::Modifiers::NONE));
        assert_eq!(pending.copy, Some(1));
        press(&mut app, key(egui::Key::Escape, egui::Modifiers::NONE));
        assert_eq!(app.query, "");
        assert!(app.confirm_clear);
        press(&mut app, key(egui::Key::ArrowRight, egui::Modifiers::NONE));
        assert_eq!(app.selected_tab, Some(1));
        assert!(!app.confirm_clear);
    }

    #[test]
    fn detection_presets_new_text_but_the_users_choice_is_saved() {
        let dir = std::env::temp_dir().join(format!("veltipa-editor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let k = crate::crypto::generate_key();
        let (store, _) =
            crate::storage::Store::open(dir.join("h.db"), None, None, Box::new(move || Ok(k)))
                .unwrap();
        let mut app = app();
        app.settings.detect_passwords = true;
        app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![])));
        assert!(app.edit_tab(TabEdit::Add("Templates".into())));
        let tab = app.history.lock_safe().tabs[0].id;
        app.select_tab(Some(tab));

        let ctx = egui::Context::default();
        theme::install(&ctx, i18n::Lang::En);
        let press = |app: &mut CopyApp, event: Option<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(480.0, 600.0),
                    )),
                    events: event.into_iter().collect(),
                    ..Default::default()
                },
                |ui| {
                    let p = theme::palette_ctx(ui.ctx());
                    app.tab_dialog_ui(ui.ctx(), &p);
                },
            );
            output.textures_delta.clear();
        };
        let plain = |k| Some(key(k, egui::Modifiers::NONE));
        let marked = |app: &CopyApp| match &app.tab_dialog {
            Some(Dialog::Text { item, .. }) => item.sensitive,
            _ => panic!("editor closed"),
        };

        app.open_text_dialog(None);
        for _ in 0..3 {
            press(&mut app, None);
        }
        press(
            &mut app,
            Some(egui::Event::Text("Ticket-2026-Alpha".into())),
        );
        assert!(marked(&app), "detection presets the checkbox");
        press(&mut app, plain(egui::Key::Tab));
        press(&mut app, None);
        press(&mut app, plain(egui::Key::Space));
        press(&mut app, None);
        assert!(!marked(&app), "the user unticks it");
        press(&mut app, plain(egui::Key::Tab));
        press(&mut app, None);
        press(&mut app, plain(egui::Key::Enter));
        press(&mut app, None);
        assert!(app.tab_dialog.is_none(), "saved");
        let saved = |app: &CopyApp| app.history.lock_safe().tabs[0].items[0].item.clone();
        assert_eq!(saved(&app).text, "Ticket-2026-Alpha");
        assert!(!saved(&app).sensitive);

        app.open_text_dialog(Some(0));
        for _ in 0..3 {
            press(&mut app, None);
        }
        press(&mut app, Some(egui::Event::Text("9".into())));
        assert!(!marked(&app), "editing never marks again");
        for _ in 0..2 {
            press(&mut app, plain(egui::Key::Tab));
            press(&mut app, None);
        }
        press(&mut app, plain(egui::Key::Enter));
        press(&mut app, None);
        assert!(app.tab_dialog.is_none(), "saved");
        assert_eq!(saved(&app).text.len(), "Ticket-2026-Alpha9".len());
        assert!(!saved(&app).sensitive);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_error_is_painted_above_every_open_dialog() {
        let text = |id| Dialog::Text {
            id,
            item: Item::text("typed", 1, false),
            original: Item::text("typed", 1, false),
            detect: false,
        };
        let name = |id| Dialog::Name {
            id,
            text: "typed".into(),
        };
        let pin = Dialog::Pin {
            item: Item::text("typed", 1, false),
            name: String::new(),
        };
        for (dialog, title) in [
            (name(None), t!("tabs.add")),
            (name(Some(1)), t!("tabs.rename")),
            (text(None), t!("tabs.new_text")),
            (text(Some(1)), t!("tabs.edit")),
            (pin, t!("tabs.pin")),
            (Dialog::Delete(1), t!("tabs.delete")),
        ] {
            let mut app = app();
            app.tab_dialog = Some(dialog);
            assert!(!app.edit_tab(TabEdit::Add("No database".into())));
            let error = app.toast.as_ref().unwrap().message.clone();
            let ctx = egui::Context::default();
            theme::install(&ctx, i18n::Lang::En);
            let mut painted = Vec::new();
            for _ in 0..4 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(380.0, 360.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let p = theme::palette_ctx(ui.ctx());
                        app.show_toast(ui.ctx(), &p);
                        app.tab_dialog_ui(ui.ctx(), &p);
                    },
                );
                output.textures_delta.clear();
                painted = output
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                        _ => None,
                    })
                    .collect();
            }
            let at = |wanted: &str| painted.iter().rposition(|t| t == wanted);
            let (title_at, error_at) = (at(title), at(&error));
            assert!(title_at.is_some(), "{title}: {painted:?}");
            assert_eq!(error_at, Some(painted.len() - 1), "{title}: {painted:?}");
        }
    }

    /// WCAG 2.1, critère 1.4.11 : le contour d'un contrôle a un contraste d'au moins 3:1.
    #[test]
    fn dialog_fields_checkbox_and_buttons_have_a_visible_outline() {
        let luminance = |c: egui::Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        let contrast = |a, b| {
            let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
            f32::max(a / b, b / a)
        };
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            for text_dialog in [false, true] {
                let mut app = app();
                app.tab_dialog = Some(if text_dialog {
                    Dialog::Text {
                        id: None,
                        item: Item::text("typed", 1, false),
                        original: Item::text("typed", 1, false),
                        detect: false,
                    }
                } else {
                    Dialog::Name {
                        id: None,
                        text: "typed".into(),
                    }
                });
                let ctx = egui::Context::default();
                theme::install(&ctx, i18n::Lang::En);
                ctx.set_theme(theme);
                let mut outlines = Vec::new();
                let mut texts = Vec::new();
                for _ in 0..4 {
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(480.0, 600.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            let p = theme::palette_ctx(ui.ctx());
                            app.tab_dialog_ui(ui.ctx(), &p);
                        },
                    );
                    output.textures_delta.clear();
                    let dialog_fill = ctx.global_style().visuals.window_fill;
                    outlines.clear();
                    texts.clear();
                    for s in &output.shapes {
                        match &s.shape {
                            egui::Shape::Rect(r)
                                if r.stroke.width >= 1.0
                                    && s.clip_rect.contains_rect(r.rect)
                                    && contrast(r.stroke.color, dialog_fill) >= 3.0 =>
                            {
                                outlines.push(r.rect)
                            }
                            egui::Shape::Text(t) => texts.push((
                                t.galley.text().to_string(),
                                t.galley.rect.translate(t.pos.to_vec2()),
                            )),
                            _ => {}
                        }
                    }
                }
                let at = |wanted: &str| texts.iter().find(|(t, _)| t == wanted).unwrap().1;
                for label in ["typed", t!("tabs.save"), t!("footer.cancel")] {
                    assert!(
                        outlines.iter().any(|r| r.contains(at(label).center())),
                        "{theme:?}, {label}: {outlines:?}"
                    );
                }
                if text_dialog {
                    let label = at(t!("row.password"));
                    assert!(
                        outlines.iter().any(|r| r.width() < 24.0
                            && r.right() <= label.left()
                            && r.y_range().contains(label.center().y)),
                        "{theme:?}, checkbox: {outlines:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn pinned_files_and_images_can_be_unmarked_but_not_marked() {
        let dir = std::env::temp_dir().join(format!("veltipa-pinned-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let k = crate::crypto::generate_key();
        let (store, _) =
            crate::storage::Store::open(dir.join("h.db"), None, None, Box::new(move || Ok(k)))
                .unwrap();
        let mut app = app();
        app.history = Arc::new(Mutex::new(History::with_store(store.clone(), vec![])));
        assert!(app.edit_tab(TabEdit::Add("Pins".into())));
        let tab = app.history.lock_safe().tabs[0].id;
        app.select_tab(Some(tab));
        let image = Item {
            text: "abc".into(),
            kind: ItemKind::Image,
            sensitive: true,
            ..Default::default()
        };
        store.upsert(&image);
        let files = Item {
            text: "/tmp/report.pdf".into(),
            kind: ItemKind::Files,
            ..image.clone()
        };
        for item in [image, files, Item::text("typed", 1, true)] {
            assert!(app.edit_tab(TabEdit::Pin(tab, item)));
        }
        let marked = |app: &CopyApp| -> Vec<bool> {
            let h = app.history.lock_safe();
            h.tab_items(Some(tab)).iter().map(|i| i.sensitive).collect()
        };
        assert_eq!(marked(&app), [true, true, true]);
        for index in 0..3 {
            app.toggle_sensitive(index);
        }
        assert_eq!(marked(&app), [false, false, false]);
        assert!(app.toast.is_none());
        for index in 0..2 {
            app.toast = None;
            app.toggle_sensitive(index);
            assert!(app.toast.is_some(), "the refusal is visible");
        }
        app.toggle_sensitive(2);
        assert_eq!(marked(&app), [false, false, true]);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn row_caches_are_scoped_to_the_selected_tab_even_with_matching_versions() {
        let mut app = app();
        let main = app.rows();
        app.select_tab(Some(1));
        let first = app.rows();
        app.select_tab(Some(2));
        let second = app.rows();
        assert!(!Arc::ptr_eq(&main, &first));
        assert!(!Arc::ptr_eq(&first, &second));
        app.query = "first".into();
        assert!(app.rows().is_empty());
        app.select_tab(Some(1));
        assert_eq!(app.rows().len(), 1);
        app.history.lock_safe().push("new main copy".into());
        assert_eq!(
            app.rows().len(),
            1,
            "new copies do not enter the pinned tab"
        );
        assert_eq!(app.history.lock_safe().len(), 2);
    }

    #[test]
    fn arrows_follow_display_order_without_wrapping() {
        assert_eq!(
            tab_step(egui::Key::ArrowLeft, egui::Modifiers::NONE, false),
            Some(-1)
        );
        assert_eq!(
            tab_step(egui::Key::ArrowLeft, egui::Modifiers::NONE, true),
            Some(1)
        );
        assert_eq!(
            tab_step(egui::Key::ArrowRight, egui::Modifiers::NONE, true),
            Some(-1)
        );
        assert_eq!(
            tab_step(egui::Key::ArrowRight, egui::Modifiers::ALT, false),
            None
        );
        assert_eq!(
            tab_step(egui::Key::ArrowLeft, egui::Modifiers::COMMAND, false),
            None
        );
        assert_eq!(destination(0, 3, -1), 0);
        assert_eq!(destination(2, 3, 1), 2);
        assert_eq!(destination(1, 3, 1), 2);
    }
}
