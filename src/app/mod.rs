//! Interface egui : recherche, liste de l'historique, navigation clavier.
//!
//! - `preview` : panneau « Texte complet » de l'élément sélectionné (⌘Y) ;
//! - `row` : calcul et dessin des lignes de la liste ;
//! - `settings_panel` : panneau « Réglages » (onglets Général et Limites) ;
//! - `tabs` : onglets épinglés et leurs dialogues ;
//! - `widgets` : petits composants réutilisables.

mod preview;
mod row;
mod settings_panel;
mod tabs;
mod widgets;

pub(crate) use row::Measures;
pub(crate) use widgets::RTL_FAMILY;

use crate::history::{self, History};
use crate::logging::LockExt;
use crate::settings::Settings;
use crate::theme::{self, Palette};
use crate::{clipboard, hotkey, i18n, login_item, paste, platform, tray};
use eframe::egui::{self, Align2, Color32, FontId, Frame, Margin, RichText, Sense, Stroke, Ui};
use row::{build_row, image_hashes, load_thumbnail, row_ui, Row, RowAction};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use widgets::{
    column, empty_state, ghost_button, hstack, hwrap, paragraph, shortcut, toggle, trailing, wt,
};

const SETTINGS_POPUP: &str = "settings_popup";
/// Hauteur réservée en haut pour les boutons de fenêtre macOS (barre de titre transparente).
const TITLEBAR_HEIGHT: f32 = 28.0;

struct Toast {
    message: String,
    at: Instant,
    duration: Duration,
    error: bool,
}

/// Mots de passe gardés (ou supprimés), et nombre d'éléments concernés.
type Reclassified = (bool, Result<usize, String>);

type QueryRows = (Option<i64>, u64, String, Arc<Vec<Row>>);

pub struct CopyApp {
    history: Arc<Mutex<History>>,
    /// Réglages et états partagés avec la surveillance du presse-papiers.
    shared: clipboard::Shared,
    clipboard: Option<arboard::Clipboard>,
    query: String,
    selected: usize,
    selected_tab: Option<i64>,
    tab_dialog: Option<tabs::Dialog>,
    focus_dialog: bool,
    scroll_to_tab: bool,
    scroll_to_selected: bool,
    preview: preview::Preview,
    settings: Settings,
    /// Vignettes chargées (empreinte → texture), `None` si illisible.
    thumbs: HashMap<String, Option<egui::TextureHandle>>,
    confirm_clear: bool,
    open_settings_on_start: bool,
    /// Panneau Réglages (ouvert ou non), voir `widgets::anchored_popup`.
    settings_popup: widgets::PopupState,
    settings_tab: SettingsTab,
    /// Valeurs en cours de modification dans l'onglet « Limites ».
    limits_draft: Option<Settings>,
    last_expire: Instant,
    login_status: login_item::Status,
    toast: Option<Toast>,
    /// Avertissement déjà affiché : un ancien texte en clair peut rester dans la base.
    clear_text_warned: bool,
    /// Résultat attendu du rattrapage lancé au démarrage.
    startup_reclassify: Option<mpsc::Receiver<Reclassified>>,
    /// (onglet, version, requête) → lignes.
    cache: Option<QueryRows>,
    /// Lignes de tous les éléments (par onglet et version) : la recherche ne
    /// fait plus que filtrer, sans recalculer aperçus ni accès disque à chaque frappe.
    all_rows: Option<(Option<i64>, u64, Arc<Vec<Row>>)>,
    tray: Option<tray::Tray>,
    _hotkey: Option<global_hotkey::GlobalHotKeyManager>,
}

impl CopyApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        history: Arc<Mutex<History>>,
        settings: Settings,
        shared: clipboard::Shared,
        ui_ready: clipboard::UiReady,
    ) -> Self {
        paste::init();

        log::info!("réglages : {settings:?}");
        // Langue : réglage (« auto » = celle de macOS) ; VELTIPA_LANG la force (captures CI).
        let lang = std::env::var("VELTIPA_LANG")
            .ok()
            .and_then(|code| i18n::Lang::from_code(&code))
            .unwrap_or_else(|| i18n::resolve(&settings.language));
        i18n::set(lang);
        log::info!("langue de l'interface : {}", lang.code());
        theme::install(&cc.egui_ctx, lang);
        let _ = ui_ready.set(cc.egui_ctx.clone());
        let initial_history = history.clone();
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            if let Err(e) = History::edit_tabs_shared(&initial_history, None) {
                log::error!("onglets indisponibles : {e}");
            }
            ctx.request_repaint();
        });

        let tray = match tray::create(&cc.egui_ctx) {
            Ok(t) => Some(t),
            Err(e) => {
                log::warn!("Icône de barre des menus indisponible : {e}");
                None
            }
        };
        platform::apply_dock_icon(&cc.egui_ctx, settings.hide_dock_icon, tray.is_some());

        let mut toast = None;
        let hotkey = match hotkey::register(&cc.egui_ctx) {
            Ok(m) => Some(m),
            Err(e) => {
                log::warn!("Raccourci ⌘⇧Z indisponible : {e}");
                toast = Some(Toast {
                    message: t!("toast.hotkey_taken").into(),
                    at: Instant::now(),
                    duration: Duration::from_secs(8),
                    error: true,
                });
                None
            }
        };

        let mut app = Self {
            history,
            shared,
            clipboard: arboard::Clipboard::new().ok(),
            // Captures CI : recherche déjà saisie.
            query: std::env::var("VELTIPA_QUERY").unwrap_or_default(),
            selected: 0,
            selected_tab: None,
            tab_dialog: None,
            focus_dialog: false,
            scroll_to_tab: true,
            scroll_to_selected: false,
            preview: Default::default(),
            settings,
            thumbs: HashMap::new(),
            login_status: login_item::status(),
            confirm_clear: false,
            open_settings_on_start: std::env::var_os("VELTIPA_OPEN_SETTINGS").is_some(),
            settings_popup: Default::default(),
            settings_tab: if std::env::var("VELTIPA_OPEN_SETTINGS").as_deref() == Ok("limits") {
                SettingsTab::Limits
            } else {
                SettingsTab::General
            },
            limits_draft: None,
            last_expire: Instant::now(),
            toast,
            clear_text_warned: false,
            startup_reclassify: None,
            cache: None,
            all_rows: None,
            tray,
            _hotkey: hotkey,
        };
        // Limites choisies (dont durée de conservation).
        app.apply_limits();
        // Mots de passe copiés avant la détection (ex. depuis Dashlane) : rattrapage.
        if app.settings.detect_passwords {
            app.reclassify_in_background(&cc.egui_ctx);
        }
        app
    }

    fn rows(&mut self) -> Arc<Vec<Row>> {
        let h = self.history.lock_safe();
        let version = h.tab_version(self.selected_tab);
        if let Some((tab, cached_version, query, rows)) = &self.cache {
            if *tab == self.selected_tab && *cached_version == version && *query == self.query {
                return rows.clone();
            }
        }
        if self.all_rows.as_ref().map(|(t, v, _)| (*t, *v)) != Some((self.selected_tab, version)) {
            let all: Vec<Row> = h
                .tab_items(self.selected_tab)
                .into_iter()
                .enumerate()
                .map(|(i, it)| build_row(i, it))
                .collect();
            self.all_rows = Some((self.selected_tab, version, Arc::new(all)));
            // Vignette absente : l'image était peut-être encore en cours d'écriture.
            self.thumbs.retain(|_, t| t.is_some());
        }
        let all = self
            .all_rows
            .as_ref()
            .map(|(_, _, r)| r.clone())
            .unwrap_or_default();
        let rows: Arc<Vec<Row>> = if self.query.trim().is_empty() {
            all
        } else {
            Arc::new(
                h.search_tab(self.selected_tab, &self.query)
                    .into_iter()
                    .filter_map(|i| all.get(i).cloned())
                    .collect(),
            )
        };
        self.cache = Some((self.selected_tab, version, self.query.clone(), rows.clone()));
        rows
    }

    /// Remet l'élément dans le presse-papiers et, dans l'historique, le remonte en tête.
    fn copy_item(&mut self, ctx: &egui::Context, index: usize) {
        let item = {
            let h = self.history.lock_safe();
            match h.tab_item(self.selected_tab, index) {
                Some(it) => it.clone(),
                None => return,
            }
        };
        let Some(cb) = self.clipboard.as_mut() else {
            self.notify_error(t!("toast.clipboard_unavailable"));
            return;
        };
        if let Err(e) = clipboard::write_item(cb, &item, self.selected_tab.is_some()) {
            self.notify_error(t!("toast.copy_failed", error = e));
            return;
        }
        // Cette écriture vient de nous : la surveillance ne doit pas la réenregistrer.
        self.shared.mark_own_write();
        if self.selected_tab.is_none() {
            self.history.lock_safe().push_item(item);
        }
        self.selected = 0;
        self.scroll_to_selected = true;
        if self.settings.auto_paste {
            // Masquer d'abord : l'application d'origine reprend la main, puis ⌘V.
            self.query.clear();
            platform::hide_window(ctx);
            match paste::paste_into_previous() {
                paste::Outcome::Pasted => {}
                paste::Outcome::NotTrusted => {
                    self.notify_error(t!("toast.not_trusted"));
                }
                paste::Outcome::NoTarget => self.notify(t!("toast.copied_press_v")),
            }
            return;
        }
        self.notify(t!("toast.copied"));
        if self.settings.hide_after_copy {
            self.query.clear();
            platform::hide_window(ctx);
        }
    }

    fn delete_item(&mut self, index: usize) {
        if let Some(tab) = self.selected_tab {
            let id = self.history.lock_safe().pinned_id(tab, index);
            if let Some(id) = id {
                self.edit_tab(crate::storage::TabEdit::DeleteItem(id));
            }
        } else {
            self.history.lock_safe().remove(index);
        }
        self.prune_thumbs();
    }

    fn clear_all(&mut self) {
        self.history.lock_safe().clear();
        self.selected = 0;
        self.prune_thumbs();
    }

    /// Libère les textures des vignettes dont l'image n'est ni dans l'historique ni épinglée.
    fn prune_thumbs(&mut self) {
        if self.thumbs.is_empty() {
            return;
        }
        let history = self.history.lock_safe();
        let live = image_hashes(&history);
        let before = self.thumbs.len();
        self.thumbs.retain(|hash, _| live.contains(hash.as_str()));
        drop(history);
        if self.thumbs.len() < before {
            log::debug!("{} vignette(s) libérée(s)", before - self.thumbs.len());
        }
    }

    /// Applique les limites des réglages à l'historique et à la surveillance.
    fn apply_limits(&mut self) -> usize {
        self.shared.apply_limits(&self.settings);
        let removed = self
            .history
            .lock_safe()
            .set_limits(self.settings.limits(), history::now_secs());
        if removed > 0 {
            log::info!("limites appliquées : {removed} élément(s) supprimé(s)");
            self.prune_thumbs();
        }
        removed
    }

    fn toggle_sensitive(&mut self, index: usize) {
        if let Some(tab) = self.selected_tab {
            let edit = {
                let h = self.history.lock_safe();
                h.pinned_id(tab, index)
                    .zip(h.tab_item(Some(tab), index).cloned())
            };
            if let Some((id, mut item)) = edit {
                if item.kind != history::ItemKind::Text && !item.sensitive {
                    self.notify_error(t!("tabs.mark_text_only"));
                    return;
                }
                item.sensitive = !item.sensitive;
                item.cache = Default::default();
                self.edit_tab(crate::storage::TabEdit::UpdateItem(id, item));
            }
            return;
        }
        let Some(item) = self.history.lock_safe().items().get(index).cloned() else {
            return;
        };
        let now_sensitive =
            match History::set_sensitive_shared(&self.history, &item, !item.sensitive) {
                Ok(true) => !item.sensitive,
                Ok(false) => {
                    let done = self.history.lock_safe().items().iter().any(|it| {
                        it.kind == item.kind
                            && it.text == item.text
                            && it.sensitive != item.sensitive
                    });
                    if !done {
                        self.notify_error(t!("toast.item_changed"));
                        return;
                    }
                    !item.sensitive
                }
                Err(error) => {
                    if item.sensitive {
                        self.notify_error(t!("tabs.save_failed", error = error));
                    } else {
                        self.notify_mark_failed(error);
                    }
                    return;
                }
            };
        if now_sensitive {
            self.notify(t!("toast.marked_password"));
        } else {
            self.notify(t!("toast.shown_plain"));
        }
    }

    /// Marque refusée : l'élément reste tel quel. Le détail d'un refus du trousseau
    /// est dans le journal et les réglages.
    fn notify_mark_failed(&mut self, error: String) {
        let error = if crate::storage::encryption_error().is_some() {
            t!("error.keychain").to_string()
        } else {
            error
        };
        self.notify_error(t!("toast.mark_failed", error = error));
    }

    /// Applique la détection aux éléments déjà enregistrés.
    fn reclassify(&mut self) {
        let keep = self.settings.save_passwords;
        let result = History::reclassify_shared(&self.history, keep);
        self.report_reclassified((keep, result));
    }

    /// Au démarrage, sans retarder la fenêtre si le trousseau demande une autorisation.
    fn reclassify_in_background(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.startup_reclassify = Some(rx);
        let history = self.history.clone();
        let keep = self.settings.save_passwords;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((keep, History::reclassify_shared(&history, keep)));
            ctx.request_repaint();
        });
    }

    fn report_reclassified(&mut self, (keep, result): Reclassified) {
        let n = match result {
            Ok(n) => n,
            Err(error) => {
                self.notify_mark_failed(error);
                return;
            }
        };
        if n > 0 {
            let what = if keep {
                "chiffré(s) et masqué(s)"
            } else {
                "supprimé(s)"
            };
            log::info!("{n} mot(s) de passe probable(s) déjà enregistré(s) : {what}");
            self.notify(if keep {
                t!("toast.probable_encrypted", n = n)
            } else {
                t!("toast.probable_removed", n = n)
            });
        }
    }

    fn set_login_item(&mut self, enabled: bool) {
        match login_item::set_enabled(enabled) {
            Ok(()) => {
                self.login_status = login_item::status();
                match self.login_status {
                    login_item::Status::RequiresApproval => {
                        self.notify_error(t!("toast.login_needs_approval"))
                    }
                    login_item::Status::Enabled => self.notify(t!("toast.login_on")),
                    _ => self.notify(t!("toast.login_off")),
                }
            }
            Err(e) => {
                log::warn!("lancement au démarrage : {e}");
                self.notify_error(t!("toast.login_failed", error = e));
            }
        }
    }

    /// Change la langue de l'interface (réglage) : textes, polices, menu de l'icône.
    fn apply_language(&mut self, ctx: &egui::Context) {
        let lang = i18n::resolve(&self.settings.language);
        i18n::set(lang);
        log::info!("langue de l'interface : {}", lang.code());
        theme::install_fonts(ctx, lang);
        if let Some(tray) = &self.tray {
            tray.relabel();
        }
        // Lignes en cache : libellés (« Image », « 2 fichiers »…) à recalculer.
        self.all_rows = None;
        self.cache = None;
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.toast = Some(Toast {
            message: msg.into(),
            at: Instant::now(),
            duration: Duration::from_millis(1800),
            error: false,
        });
    }

    fn notify_error(&mut self, msg: impl Into<String>) {
        self.toast = Some(Toast {
            message: msg.into(),
            at: Instant::now(),
            duration: Duration::from_secs(5),
            error: true,
        });
    }
}

/// Actions demandées pendant l'image (clavier ou souris), exécutées à la fin,
/// une fois l'affichage terminé. Priorité : supprimer, marquer, copier,
/// épingler, puis modifier.
#[derive(Default)]
struct Pending {
    copy: Option<usize>,
    delete: Option<usize>,
    toggle: Option<usize>,
    pin: Option<usize>,
    edit: Option<usize>,
}

impl eframe::App for CopyApp {
    /// Appelée même quand la fenêtre est masquée (⌘H, réduction dans le Dock…) : elle se
    /// rouvrira sans l'aperçu.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.preview.is_open() && ctx.input(|i| i.viewport().visible() == Some(false)) {
            self.preview.close();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.housekeeping(ctx);

        let p = theme::palette_ctx(ctx);
        self.handle_tab_keys(ctx);
        let rows = self.rows();
        let total = self.history.lock_safe().tab_len(self.selected_tab);
        if self.selected >= rows.len() {
            self.selected = rows.len().saturating_sub(1);
        }

        let mut pending = self.handle_keys(ctx, &rows);
        let compact = self.preview_visible(&rows) && !self.settings_popup.open;
        self.preview
            .set_compact(compact, ctx.content_rect().height());
        let previous_tab = self.selected_tab;
        let previous_lang = i18n::current();
        self.header_ui(ui, ctx, &p, rows.len(), total);
        if self.selected_tab != previous_tab || self.keys_owned_by_panel() {
            pending = Pending::default();
        }
        let rows = self.rows();
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        let total = self.history.lock_safe().tab_len(self.selected_tab);
        self.footer_ui(ui, &p, total, self.preview_visible(&rows));
        self.preview_ui(ui, ctx, &p, &rows);
        self.list_ui(ui, ctx, &p, &rows, total, &mut pending);
        if i18n::current() != previous_lang {
            rows.iter().for_each(Row::forget_measures);
            self.preview.forget_layout();
            self.all_rows = None;
            self.cache = None;
        }
        self.show_toast(ctx, &p);
        self.tab_dialog_ui(ctx, &p);

        if let Some(i) = pending.delete {
            self.delete_item(i);
        } else if let Some(i) = pending.toggle {
            self.toggle_sensitive(i);
        } else if let Some(i) = pending.copy {
            self.copy_item(ctx, i);
        } else if let Some(i) = pending.pin {
            self.open_pin_dialog(i);
        } else if let Some(i) = pending.edit {
            self.open_text_dialog(Some(i));
        }
    }
}

impl CopyApp {
    /// Tâches de fond et événements de fenêtre, en début d'image.
    fn housekeeping(&mut self, ctx: &egui::Context) {
        // Toutes les minutes : durée de conservation, puis vignettes devenues inutiles
        // (images évincées par de nouvelles copies dans le fil de surveillance).
        if self.last_expire.elapsed() > Duration::from_secs(60) {
            self.last_expire = Instant::now();
            if self.settings.retention_days > 0 {
                let n = self.history.lock_safe().expire(history::now_secs());
                if n > 0 {
                    log::info!("{n} élément(s) expiré(s)");
                }
            }
            self.prune_thumbs();
        }
        let reclassified = self
            .startup_reclassify
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(reclassified) = reclassified {
            self.startup_reclassify = None;
            self.report_reclassified(reclassified);
        }
        let clear_text = self.history.lock_safe().clear_text_may_remain();
        if clear_text && !self.clear_text_warned {
            self.notify_error(t!("toast.clear_text_remains"));
        }
        self.clear_text_warned = clear_text;
        // Captures d'écran CI : ouvrir le panneau des réglages au démarrage.
        if std::mem::take(&mut self.open_settings_on_start) {
            self.settings_popup.open = true;
        }
        if platform::take_window_opened(ctx) {
            self.preview.close();
        }
        // Fermer la fenêtre = la masquer ; l'application reste dans la barre des menus.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            platform::hide_window(ctx);
        }
    }

    /// Navigation clavier : ↑↓, entrée, ⌘⌫, ⌘L, ⌘Y, échap.
    fn handle_keys(&mut self, ctx: &egui::Context, rows: &[Row]) -> Pending {
        if self.keys_owned_by_panel() {
            return Pending::default();
        }
        self.handle_preview_keys(ctx, rows);
        let (up, down, enter, esc, delete, fresh_delete, mark) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
                i.modifiers.command && i.key_pressed(egui::Key::Backspace),
                i.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Backspace,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                }),
                i.modifiers.command && i.key_pressed(egui::Key::L),
            )
        });
        if down && self.selected + 1 < rows.len() {
            self.selected += 1;
            self.scroll_to_selected = true;
        }
        if up && self.selected > 0 {
            self.selected -= 1;
            self.scroll_to_selected = true;
        }
        if esc {
            if self.preview_visible(rows) {
                self.preview.close();
            } else if self.query.is_empty() {
                platform::hide_window(ctx);
            } else {
                self.query.clear();
            }
        }
        let current = rows.get(self.selected).map(|r| r.index);
        Pending {
            copy: current.filter(|_| enter),
            delete: current.filter(|_| {
                delete && (self.selected_tab.is_none() || (fresh_delete && self.query.is_empty()))
            }),
            toggle: current.filter(|_| mark),
            ..Default::default()
        }
    }

    /// ⌘Y ouvre ou ferme l'aperçu, ⇞ et ⇟ le font défiler. Ces touches sont retirées avant
    /// le champ de recherche, où egui prendrait ⌘Y pour « rétablir ».
    fn handle_preview_keys(&mut self, ctx: &egui::Context, rows: &[Row]) {
        let mut toggle = false;
        let mut pages = 0.0;
        let visible = self.preview_visible(rows);
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                match key {
                    egui::Key::Y if modifiers.command && !modifiers.shift && !modifiers.alt => {
                        toggle ^= !repeat;
                    }
                    egui::Key::PageUp if visible && modifiers.is_none() => pages -= 1.0,
                    egui::Key::PageDown if visible && modifiers.is_none() => pages += 1.0,
                    _ => return true,
                }
                false
            });
        });
        if pages != 0.0 {
            self.preview.scroll_pages(pages);
        }
        if toggle && !rows.is_empty() {
            self.preview.toggle();
            self.scroll_to_selected = true;
        }
    }

    /// Sans élément à montrer, le panneau ouvert reste caché.
    fn preview_visible(&self, rows: &[Row]) -> bool {
        self.preview.is_open() && !rows.is_empty()
    }

    fn preview_ui(&mut self, root: &mut Ui, ctx: &egui::Context, p: &Palette, rows: &[Row]) {
        if !self.preview_visible(rows) {
            return;
        }
        let row = &rows[self.selected];
        self.load_thumb(ctx, row);
        let thumb = row
            .thumb
            .as_ref()
            .and_then(|hash| self.thumbs.get(hash))
            .and_then(|t| t.as_ref());
        self.scroll_to_selected |=
            self.preview
                .ui(root, row, thumb, &self.history, self.selected_tab, p);
    }

    /// Vignette d'une image : chargée une fois, puis gardée en cache.
    fn load_thumb(&mut self, ctx: &egui::Context, row: &Row) {
        if let Some(hash) = row.thumb.as_ref().filter(|h| !self.thumbs.contains_key(*h)) {
            if let Some(tex) = load_thumbnail(ctx, hash, self.selected_tab.is_some()) {
                self.thumbs.insert(hash.clone(), tex);
            }
        }
    }

    /// En-tête : zone déplaçable, barre d'onglets et barre de recherche.
    fn header_ui(
        &mut self,
        root: &mut Ui,
        ctx: &egui::Context,
        p: &Palette,
        shown: usize,
        total: usize,
    ) {
        egui::Panel::top("header")
            .show_separator_line(false)
            .frame(Frame::NONE.fill(p.bg).inner_margin(Margin {
                left: 14,
                right: 14,
                top: 0,
                bottom: 10,
            }))
            .show(root, |ui| {
                let (strip, drag) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), TITLEBAR_HEIGHT),
                    Sense::click_and_drag(),
                );
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.painter().text(
                    strip.center(),
                    Align2::CENTER_CENTER,
                    t!("app.title"),
                    FontId::proportional(12.5),
                    p.text_faint,
                );
                ui.add_space(4.0);
                self.tabs_ui(ui, p);

                Frame::NONE
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(10.0)
                    .inner_margin(Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        hstack(ui, |ui| self.search_field(ctx, ui, p, shown, total));
                    });
            });
    }

    fn search_field(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        shown: usize,
        total: usize,
    ) {
        ui.label(RichText::new("🔍").size(15.0).color(p.text_faint));
        let count = if self.query.is_empty() {
            format!("{total}")
        } else {
            format!("{shown} / {total}")
        };
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .frame(Frame::NONE)
                // Même marge intérieure qu'avant egui 0.37 : texte centré sur la loupe.
                .margin(Margin::symmetric(4, 2))
                .font(FontId::proportional(16.0))
                .text_color(p.text)
                .hint_text(wt(t!("search.hint"), 16.0, p.text_faint))
                .align(if i18n::is_rtl() {
                    Align2::RIGHT_CENTER
                } else {
                    Align2::LEFT_CENTER
                })
                .desired_width(ui.available_width() - 64.0),
        );
        if edit.changed() {
            self.selected = 0;
            self.scroll_to_selected = true;
        }
        // Garde le focus dans la recherche pour taper directement.
        if !self.keys_owned_by_panel() && ctx.memory(|m| m.focused().is_none()) {
            edit.request_focus();
        }
        ui.with_layout(trailing(), |ui| {
            ui.label(RichText::new(count).size(12.0).color(p.text_faint));
        });
    }

    /// Pied de page : pause, réglages, effacement, rappel des raccourcis.
    fn footer_ui(&mut self, root: &mut Ui, p: &Palette, total: usize, preview: bool) {
        egui::Panel::bottom("footer")
            .show_separator_line(false)
            .frame(Frame::NONE.fill(p.bg).inner_margin(Margin {
                left: 14,
                right: 14,
                top: 10,
                bottom: 10,
            }))
            .show(root, |ui| {
                let r = ui.clip_rect();
                ui.painter()
                    .hline(r.x_range(), r.top(), Stroke::new(1.0_f32, p.border));
                if self.preview.is_compact() {
                    self.shortcuts_ui(ui, p, preview);
                    return;
                }
                hstack(ui, |ui| {
                    let mut paused = self.shared.paused.load(Ordering::Relaxed);
                    if toggle(ui, &mut paused, t!("footer.pause"), p)
                        .on_hover_text(wt(t!("footer.pause_tip"), 12.5, p.text))
                        .changed()
                    {
                        self.shared.paused.store(paused, Ordering::Relaxed);
                    }
                    ui.with_layout(trailing(), |ui| {
                        self.footer_buttons(ui, p, total);
                    });
                });
                ui.add_space(6.0);
                self.shortcuts_ui(ui, p, preview);
            });
    }

    /// « Tout effacer » (avec confirmation) et bouton du panneau « Réglages ».
    fn footer_buttons(&mut self, ui: &mut Ui, p: &Palette, total: usize) {
        if self.selected_tab.is_none() && self.confirm_clear {
            if ghost_button(ui, t!("footer.cancel"), p.text_muted, p).clicked() {
                self.confirm_clear = false;
            }
            let confirm = egui::Button::new(wt(t!("footer.delete_all"), 13.0, Color32::WHITE))
                .fill(p.danger)
                .corner_radius(7.0);
            if ui.add(confirm).clicked() {
                self.clear_all();
                self.confirm_clear = false;
            }
        } else if self.selected_tab.is_none()
            && total > 0
            && ghost_button(ui, t!("footer.clear"), p.danger, p).clicked()
        {
            self.confirm_clear = true;
        }
        let button = ghost_button(ui, t!("footer.settings"), p.text_muted, p);
        let align = if i18n::is_rtl() {
            egui::RectAlign::TOP_START
        } else {
            egui::RectAlign::TOP_END
        };
        // Le panneau s'ouvre au-dessus du bouton et s'arrête sous la barre de titre, où
        // macOS garde les clics pour lui.
        let max_height = button.rect.top()
            - (TITLEBAR_HEIGHT + 8.0)
            - Frame::popup(ui.style()).total_margin().sum().y;
        let mut state = std::mem::take(&mut self.settings_popup);
        widgets::anchored_popup(
            ui,
            &button,
            egui::Id::unique(SETTINGS_POPUP),
            align,
            &mut state,
            |ui| self.settings_ui(ui, p, max_height),
        );
        self.settings_popup = state;
    }

    /// L'aperçu ouvert n'a que ses deux touches : la place va au texte.
    fn shortcuts_ui(&self, ui: &mut Ui, p: &Palette, preview: bool) {
        hwrap(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let enter = if self.settings.auto_paste {
                t!("keys.paste")
            } else {
                t!("keys.copy")
            };
            let while_reading = [("⌘Y", t!("keys.close_preview")), (t!("keys.enter"), enter)];
            let all = [
                ("⌘⇧Z", t!("keys.open")),
                ("↑↓", t!("keys.navigate")),
                ("←→", t!("tabs.navigate")),
                (t!("keys.enter"), enter),
                ("⌘Y", t!("keys.preview")),
                ("⌘⌫", t!("keys.delete")),
                ("esc", t!("keys.close")),
            ];
            let shown = if preview { &while_reading[..] } else { &all };
            for &(key, label) in shown {
                shortcut(ui, key, label, p);
                ui.add_space(6.0);
            }
        });
    }

    /// Liste des éléments (ou message si elle est vide).
    fn list_ui(
        &mut self,
        root: &mut Ui,
        ctx: &egui::Context,
        p: &Palette,
        rows: &[Row],
        total: usize,
        pending: &mut Pending,
    ) {
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(p.bg).inner_margin(Margin::symmetric(8, 0)))
            .show(root, |ui| {
                if rows.is_empty() {
                    if let Some(tab) = self.selected_tab.filter(|_| total == 0) {
                        if self.history.lock_safe().tab_locked(tab) == 0 {
                            ui.add_space(24.0);
                            widgets::paragraph(ui, t!("tabs.empty"), 14.0, p.text_muted);
                        }
                        return;
                    }
                    empty_state(ui, total == 0, &self.query, p);
                    return;
                }
                for row in rows {
                    self.load_thumb(ctx, row);
                }
                let now = history::now_secs();
                let mut clicked: Option<(usize, usize)> = None;
                // Sans animation : la hauteur change sur deux images quand l'aperçu s'ouvre, et
                // une animation déjà lancée dépasserait la ligne sélectionnée.
                egui::ScrollArea::vertical()
                    .animated(false)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (pos, row) in rows.iter().enumerate() {
                            let thumb = row
                                .thumb
                                .as_ref()
                                .and_then(|h| self.thumbs.get(h))
                                .and_then(|t| t.as_ref());
                            let action = row_ui(
                                ui,
                                row,
                                thumb,
                                pos == self.selected,
                                self.scroll_to_selected,
                                now,
                                &self.history,
                                self.selected_tab,
                                p,
                            );
                            match action {
                                RowAction::Copy => clicked = Some((pos, row.index)),
                                RowAction::Delete => pending.delete = Some(row.index),
                                RowAction::ToggleSensitive => pending.toggle = Some(row.index),
                                RowAction::Pin => pending.pin = Some(row.index),
                                RowAction::Edit => pending.edit = Some(row.index),
                                RowAction::None => {}
                            }
                        }
                        ui.add_space(6.0);
                    });
                self.scroll_to_selected = false;
                if let Some((pos, index)) = clicked {
                    self.selected = pos;
                    pending.copy = Some(index);
                }
            });
    }

    fn show_toast(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(toast) = &self.toast else { return };
        let elapsed = toast.at.elapsed();
        if elapsed >= toast.duration {
            self.toast = None;
            return;
        }
        // Fondu sur les 300 dernières ms.
        let remaining = (toast.duration - elapsed).as_secs_f32();
        let alpha = (remaining / 0.3).min(1.0);
        let dot = if toast.error { p.danger } else { p.success };
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, egui::vec2(0.0, -86.0))
            .interactable(false)
            .show(ctx, |ui| {
                // Marges du cadre (28) et de la fenêtre (28) déduites.
                let width = ctx.content_rect().width() - 56.0;
                Frame::NONE
                    .fill(p.text.gamma_multiply(alpha))
                    .corner_radius(18.0)
                    .inner_margin(Margin::symmetric(14, 11))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        // Hauteur d'une ligne de texte : la pastille reste en face.
                        ui.spacing_mut().interact_size.y = 16.0;
                        hstack(ui, |ui| {
                            ui.label(
                                RichText::new("●")
                                    .size(10.0)
                                    .color(dot.gamma_multiply(alpha)),
                            );
                            ui.with_layout(column(), |ui| {
                                paragraph(ui, &toast.message, 13.0, p.bg.gamma_multiply(alpha));
                            });
                        });
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(30));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SettingsTab {
    General,
    Limits,
}
