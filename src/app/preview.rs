//! Panneau « Texte complet » sous la liste (⌘Y) : tout l'élément sélectionné, à lire au
//! clavier avant de coller.
//!
//! Le texte n'est jamais coupé, quelle que soit sa taille : il est découpé en blocs, et
//! seuls les blocs visibles sont mis en page. La hauteur des autres est estimée, puis
//! corrigée quand ils apparaissent.

use super::row::{self, Measures, Row, TextKey};
use super::widgets::{self, single_line, wt};
use crate::history::{History, ItemKind};
use crate::i18n;
use crate::logging::LockExt;
use crate::theme::Palette;
use eframe::egui::{self, text::LayoutJob, Color32, FontId, Frame, Sense, Stroke, Ui};
use std::ops::Range;
use std::sync::{Arc, Mutex};

const TEXT_SIZE: f32 = 13.0;
const HEADER_HEIGHT: f32 = 26.0;
const MARGIN_X: f32 = 14.0;
const MARGIN_Y: f32 = 8.0;
/// Place laissée à la liste : la plus haute des lignes et l'espace qui la suit.
const LIST_MIN_HEIGHT: f32 = 78.0;
/// Taille d'un bloc : quelques écrans, mis en page en une ou deux millisecondes.
const BLOCK_BYTES: usize = 4_096;
/// Fenêtre plus basse : l'aperçu prend aussi la place des boutons secondaires.
const COMPACT_WINDOW_HEIGHT: f32 = 440.0;

#[derive(Default)]
pub(super) struct Preview {
    open: bool,
    /// Fenêtre basse : les boutons d'onglet et les réglages laissent la place au texte.
    compact: bool,
    /// Élément affiché, reconnu à ses mesures partagées (renouvelées s'il change).
    shown: Option<Arc<Mutex<Measures>>>,
    text: String,
    blocks: Vec<Block>,
    layout_key: Option<(TextKey, f32)>,
    offset: f32,
    /// `offset` a été changé ici, et non par la molette ou la barre de défilement.
    offset_changed: bool,
    view_height: f32,
    /// Hauteur de l'image ou du message, à la dernière image dessinée.
    other_height: f32,
    /// Hauteur partagée avec la liste, pour suivre la taille de la fenêtre.
    space: f32,
}

struct Block {
    range: Range<usize>,
    newlines: usize,
    chars: usize,
    /// Estimée tant que `jobs` est vide.
    height: f32,
    jobs: Vec<LayoutJob>,
}

impl Preview {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn is_compact(&self) -> bool {
        self.compact
    }

    pub(super) fn set_compact(&mut self, allowed: bool, window_height: f32) {
        self.compact = allowed && window_height < COMPACT_WINDOW_HEIGHT;
    }

    pub(super) fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
        }
    }

    /// Ferme le panneau et libère le texte.
    pub(super) fn close(&mut self) {
        *self = Self::default();
    }

    /// Mise en page faite avec des polices qui ne servent plus.
    pub(super) fn forget_layout(&mut self) {
        self.layout_key = None;
    }

    /// Avance (ou recule) d'un écran, en gardant une ligne en commun.
    pub(super) fn scroll_pages(&mut self, pages: f32) {
        let step = (self.view_height - 1.5 * TEXT_SIZE).max(TEXT_SIZE);
        let max = (self.content_height() - self.view_height).max(0.0);
        self.scroll_to((self.offset + pages * step).clamp(0.0, max));
    }

    fn scroll_to(&mut self, offset: f32) {
        self.offset = offset;
        self.offset_changed = true;
    }

    fn content_height(&self) -> f32 {
        if self.blocks.is_empty() {
            return self.other_height;
        }
        2.0 * MARGIN_Y + self.blocks.iter().map(|b| b.height).sum::<f32>()
    }

    /// Dessine le panneau en bas de `root`. Vrai si la ligne sélectionnée doit être
    /// ramenée dans la liste : autre élément, ou autre hauteur.
    pub(super) fn ui(
        &mut self,
        root: &mut Ui,
        row: &Row,
        thumb: Option<&egui::TextureHandle>,
        hist: &Mutex<History>,
        tab: Option<i64>,
        p: &Palette,
    ) -> bool {
        let space = root.available_height();
        let resized = self.space != space;
        self.space = space;
        let changed = self.follow(row, hist, tab);
        egui::Panel::bottom("preview")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(panel_height(space))
            .frame(Frame::NONE.fill(p.surface))
            .show(root, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                header_ui(ui, row, p);
                self.content_ui(ui, row, thumb, p);
            });
        resized || changed
    }

    /// Prend le contenu de la ligne sélectionnée. Vrai si l'élément affiché a changé.
    fn follow(&mut self, row: &Row, hist: &Mutex<History>, tab: Option<i64>) -> bool {
        if row.sensitive || row.thumb.is_some() {
            self.set_text(String::new());
        }
        if (self.shown.as_ref()).is_some_and(|shown| Arc::ptr_eq(shown, &row.measures)) {
            return false;
        }
        if !row.sensitive && row.thumb.is_none() {
            let h = hist.lock_safe();
            // La surveillance a pu modifier l'historique depuis le calcul des lignes : ne
            // jamais montrer un autre élément, peut-être un mot de passe. Les lignes
            // seront à jour à l'image suivante.
            let item = h
                .tab_item(tab, row.index)
                .filter(|it| !it.sensitive && Arc::ptr_eq(&it.measures(), &row.measures));
            let Some(item) = item else {
                drop(h);
                self.shown = None;
                self.set_text(String::new());
                return false;
            };
            let text = item.text.clone();
            drop(h);
            // Même texte dans des onglets relus de la base : garder la position.
            if self.shown.is_some() && text == self.text {
                self.shown = Some(row.measures.clone());
                return false;
            }
            self.set_text(text);
        }
        self.shown = Some(row.measures.clone());
        self.scroll_to(0.0);
        true
    }

    fn set_text(&mut self, text: String) {
        if text.is_empty() && self.text.is_empty() {
            return;
        }
        self.blocks = split_blocks(&text)
            .into_iter()
            .map(|range| Block {
                newlines: text[range.clone()].matches('\n').count(),
                chars: text[range.clone()].chars().count(),
                range,
                height: 0.0,
                jobs: Vec::new(),
            })
            .collect();
        self.text = text;
        self.layout_key = None;
    }

    fn content_ui(
        &mut self,
        ui: &mut Ui,
        row: &Row,
        thumb: Option<&egui::TextureHandle>,
        p: &Palette,
    ) {
        self.view_height = ui.available_height();
        let width = (ui.available_width() - 2.0 * MARGIN_X).max(40.0);
        if !self.blocks.is_empty() {
            self.prepare(ui, width);
        }
        let mut area = egui::ScrollArea::vertical()
            .id_salt("preview-content")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.offset_changed) {
            area = area.vertical_scroll_offset(self.offset);
        }
        let out = area.show_viewport(ui, |ui, viewport| {
            if self.blocks.is_empty() {
                Frame::NONE
                    .inner_margin(egui::Margin::symmetric(MARGIN_X as i8, MARGIN_Y as i8))
                    .show(ui, |ui| {
                        ui.with_layout(widgets::column(), |ui| other_content(ui, row, thumb, p));
                    });
            } else {
                self.paint_text(ui, viewport, width, p);
            }
        });
        self.offset = out.state.clamped_offset().y;
        self.other_height = out.content_size.y;
    }

    /// Met en page les blocs visibles à la position actuelle.
    fn prepare(&mut self, ui: &Ui, width: f32) {
        let key = (TextKey::current(ui), width);
        if self.layout_key != Some(key) {
            let anchor = self.layout_key.and_then(|_| self.anchor());
            let row_height = ui.fonts_mut(|f| f.row_height(&FontId::proportional(TEXT_SIZE)));
            for block in &mut self.blocks {
                block.jobs.clear();
                block.height = block.estimated_height(width, row_height);
            }
            self.layout_key = Some(key);
            if let Some((index, part)) = anchor {
                // Mesuré avant de placer la vue : la même part du bloc reste en haut.
                self.blocks[index].lay_out(ui, &self.text, width);
                let above: f32 = self.blocks[..index].iter().map(|b| b.height).sum();
                self.scroll_to(MARGIN_Y + above + part * self.blocks[index].height);
            }
        }
        let mut top = MARGIN_Y;
        for i in 0..self.blocks.len() {
            if top >= self.offset + self.view_height {
                break;
            }
            let estimated = self.blocks[i].height;
            if top + estimated > self.offset && self.blocks[i].jobs.is_empty() {
                self.blocks[i].lay_out(ui, &self.text, width);
                // Bloc entamé par le haut de la vue : son bas ne doit pas bouger.
                let change = self.blocks[i].height - estimated;
                if top < self.offset && change != 0.0 {
                    self.scroll_to((self.offset + change).max(top));
                }
            }
            top += self.blocks[i].height;
        }
    }

    /// Bloc en haut de la vue, et part de ce bloc déjà passée.
    fn anchor(&self) -> Option<(usize, f32)> {
        let mut top = MARGIN_Y;
        if self.offset <= top {
            return None;
        }
        for (i, block) in self.blocks.iter().enumerate() {
            if self.offset < top + block.height {
                return Some((i, (self.offset - top) / block.height));
            }
            top += block.height;
        }
        None
    }

    fn paint_text(&mut self, ui: &mut Ui, viewport: egui::Rect, width: f32, p: &Palette) {
        let size = egui::vec2(ui.available_width(), self.content_height());
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let x = if i18n::is_rtl() {
            rect.left() + MARGIN_X + width
        } else {
            rect.left() + MARGIN_X
        };
        let mut top = MARGIN_Y;
        for block in &mut self.blocks {
            if top >= viewport.bottom() {
                break;
            }
            if top + block.height > viewport.top() {
                if block.jobs.is_empty() {
                    block.lay_out(ui, &self.text, width);
                }
                let mut y = rect.top() + top;
                for job in &block.jobs {
                    // Gardé par egui d'une image à l'autre : rien n'est recomposé.
                    let galley = ui.fonts_mut(|f| f.layout_job(job.clone()));
                    let height = galley.size().y;
                    ui.painter().galley(egui::pos2(x, y), galley, p.text);
                    y += height;
                }
            }
            top += block.height;
        }
    }
}

impl Block {
    fn estimated_height(&self, width: f32, row_height: f32) -> f32 {
        let per_line = (width / (TEXT_SIZE * 0.5)).max(1.0);
        let newlines = self.newlines as f32;
        let wrapped = self.chars as f32 / per_line + newlines / 2.0;
        wrapped.max(newlines).max(1.0) * row_height
    }

    fn lay_out(&mut self, ui: &Ui, text: &str, width: f32) {
        self.jobs = widgets::wrapped_jobs(
            ui,
            &text[self.range.clone()],
            TEXT_SIZE,
            Color32::PLACEHOLDER,
            width,
        );
        self.height = self
            .jobs
            .iter()
            .map(|job| ui.fonts_mut(|f| f.layout_job(job.clone())).size().y)
            .sum();
    }
}

/// Le panneau prend la moitié de la place, sans jamais cacher la ligne sélectionnée.
fn panel_height(space: f32) -> f32 {
    (space / 2.0).round().min(space - LIST_MIN_HEIGHT).max(0.0)
}

/// Coupe le texte en blocs, si possible après un retour à la ligne. Une ligne plus
/// longue qu'un bloc est coupée là où elle peut passer à la ligne.
fn split_blocks(text: &str) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let rest = &text[start..];
        let mut end = rest.len();
        if end > BLOCK_BYTES {
            let limit = (1..=BLOCK_BYTES)
                .rev()
                .find(|&i| rest.is_char_boundary(i))
                .unwrap_or(rest.len());
            end = match rest[..limit].rfind('\n') {
                Some(newline) => newline + 1,
                None => widgets::line_break(rest, limit),
            };
            // « \r\n » reste d'un seul tenant.
            if rest[end..].starts_with('\n') {
                end += 1;
            }
        }
        blocks.push(start..start + end);
        start += end;
    }
    blocks
}

fn header_ui(ui: &mut Ui, row: &Row, p: &Palette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, HEADER_HEIGHT), Sense::hover());
    let plain_text = row.item_kind == ItemKind::Text && !row.sensitive;
    let (title, counts) = if plain_text {
        (t!("preview.title"), row.counts_text())
    } else {
        (row.title.as_str(), String::new())
    };
    let inner = rect.shrink2(egui::vec2(MARGIN_X, 0.0));
    let counts = single_line(ui, &counts, 12.0, p.text_muted, inner.width() * 0.6);
    let title_width = inner.width() - counts.size().x - 8.0;
    let title = single_line(ui, title, 13.0, p.text_muted, title_width);
    let (title_x, counts_x) = if i18n::is_rtl() {
        (inner.right() - title.size().x, inner.left())
    } else {
        (inner.left(), inner.right() - counts.size().x)
    };
    for (x, galley) in [(title_x, title), (counts_x, counts)] {
        let y = rect.center().y - galley.size().y / 2.0;
        ui.painter().galley(egui::pos2(x, y), galley, p.text_muted);
    }
    for y in [rect.top(), rect.bottom()] {
        ui.painter()
            .hline(rect.x_range(), y, Stroke::new(1.0_f32, p.border));
    }
}

/// Mot de passe : seulement le message habituel. Image : comme dans l'info-bulle.
fn other_content(ui: &mut Ui, row: &Row, thumb: Option<&egui::TextureHandle>, p: &Palette) {
    if row.sensitive {
        widgets::paragraph(ui, t!("row.hidden_password_tip"), TEXT_SIZE, p.text_muted);
    } else if let Some(tex) = thumb {
        row::image_details(ui, tex, &row.detail, p);
    } else if row.thumb.is_some() {
        ui.label(wt(&row.detail, 11.5, p.text));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tabs::tests::{app, key};
    use super::super::*;
    use super::*;
    use crate::history::Item;
    use eframe::egui::{Event, Key, Modifiers, Pos2, Rect, Shape, Vec2};

    const NORMAL: Vec2 = egui::vec2(540.0, 640.0);
    const SMALLEST: Vec2 = egui::vec2(380.0, 360.0);

    /// L'application entière, dessinée sans fenêtre.
    struct Screen {
        ctx: egui::Context,
        app: CopyApp,
        size: Vec2,
        time: f64,
        /// Textes dessinés : contenu, partie visible.
        texts: Vec<(String, Rect)>,
        /// Partie visible de la ligne sélectionnée.
        selected: Option<Rect>,
    }

    impl Screen {
        fn new(size: Vec2, items: &[Item]) -> Self {
            let ctx = egui::Context::default();
            theme::install(&ctx, i18n::current());
            ctx.set_theme(egui::Theme::Light);
            let mut app = app();
            app.query.clear();
            let mut history = History::default();
            for item in items.iter().rev() {
                history.push_item(item.clone());
            }
            history.tabs = std::mem::take(&mut app.history.lock_safe().tabs);
            app.history = Arc::new(Mutex::new(history));
            let mut screen = Self {
                ctx,
                app,
                size,
                time: 0.0,
                texts: vec![],
                selected: None,
            };
            screen.settle();
            screen
        }

        fn frame(&mut self, events: Vec<Event>) {
            // Temps simulé : les défilements animés finissent en quelques images.
            self.time += 0.25;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(input, |ui| {
                eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest());
            });
            out.textures_delta.clear();
            self.texts.clear();
            self.selected = None;
            for s in &out.shapes {
                match &s.shape {
                    Shape::Text(t) => {
                        let rect = t.galley.rect.translate(t.pos.to_vec2());
                        let shown = rect.intersect(s.clip_rect);
                        if shown.is_positive() {
                            self.texts.push((t.galley.text().to_string(), shown));
                        }
                    }
                    Shape::Rect(r)
                        if r.fill == theme::LIGHT.accent_soft && r.rect.height() > 40.0 =>
                    {
                        self.selected = Some(r.rect.intersect(s.clip_rect));
                    }
                    _ => {}
                }
            }
        }

        fn settle(&mut self) {
            for _ in 0..6 {
                self.frame(vec![]);
            }
        }

        fn press(&mut self, k: Key, modifiers: Modifiers) {
            self.frame(vec![Event::ModifiersChanged(modifiers), key(k, modifiers)]);
            self.release(k);
            self.settle();
        }

        /// Sans relâchement, egui prend l'appui suivant pour une répétition.
        fn release(&mut self, k: Key) {
            let mut up = key(k, Modifiers::NONE);
            if let Event::Key { pressed, .. } = &mut up {
                *pressed = false;
            }
            self.frame(vec![Event::ModifiersChanged(Modifiers::NONE), up]);
        }

        fn plain(&mut self, k: Key) {
            self.press(k, Modifiers::NONE);
        }

        fn toggle(&mut self) {
            self.press(Key::Y, Modifiers::COMMAND);
        }

        fn rect_of(&self, text: &str) -> Option<Rect> {
            self.texts.iter().find(|(t, _)| t == text).map(|t| t.1)
        }

        /// Textes dessinés sous le titre du panneau, ou `None` s'il est fermé.
        fn panel(&self) -> Option<Vec<String>> {
            let title = self.rect_of(t!("preview.title"))?;
            Some(
                self.texts
                    .iter()
                    .filter(|(_, r)| r.top() >= title.bottom())
                    .map(|(t, _)| t.clone())
                    .collect(),
            )
        }

        fn panel_shows(&self, text: &str) -> bool {
            self.panel()
                .is_some_and(|panel| panel.iter().any(|t| t == text))
        }

        /// Chaque touche du pied de page tient sur une ligne, dans la fenêtre, avec son
        /// rôle juste après elle.
        fn assert_shortcuts_are_readable(&self, lang: i18n::Lang) {
            let inside = 14.0..=self.size.x - 14.0;
            // Un rôle sur une ligne occupe au plus les 24 pt de sa rangée ; sur deux, plus.
            let one_line = |r: &Rect| {
                r.height() < 25.0 && inside.contains(&r.left()) && inside.contains(&r.right())
            };
            for (key, label) in [
                ("⌘⇧Z", "keys.open"),
                ("↑↓", "keys.navigate"),
                ("←→", "tabs.navigate"),
                ("⌘Y", "keys.preview"),
                ("⌘⌫", "keys.delete"),
                ("esc", "keys.close"),
            ] {
                let context = format!("{} {} : {key}", lang.code(), self.size.x);
                let cap = self.rect_of(key).expect(&context);
                assert!(one_line(&cap), "{context} {cap:?}");
                let label = i18n::tr_in(lang, label);
                let followed = self.texts.iter().any(|(text, r)| {
                    let beside = if lang.is_rtl() {
                        r.left() < cap.left() && r.right() > cap.left() - 13.0
                    } else {
                        text == label && r.right() > cap.right() && r.left() < cap.right() + 13.0
                    };
                    beside && one_line(r) && (r.center().y - cap.center().y).abs() < 6.0
                });
                assert!(followed, "{context} séparée de « {label} »");
            }
        }

        fn all_text(&self) -> String {
            self.texts.iter().map(|(t, _)| t.as_str()).collect()
        }
    }

    fn item(text: &str) -> Item {
        Item::text(text, 1, false)
    }

    fn long(name: &str) -> String {
        format!("{name}\nligne 2\nligne 3\n\nfin de {name}")
    }

    #[test]
    fn command_y_toggles_the_whole_text_in_history_and_pinned_tabs() {
        let text = long("premier");
        let mut screen = Screen::new(NORMAL, &[item(&text), item("second")]);
        assert!(screen.panel().is_none(), "fermé à l'ouverture");
        screen.toggle();
        assert!(screen.panel_shows(&text), "{:?}", screen.panel());
        assert!(screen.rect_of("5 lignes · 39 car.").is_some());
        assert!(screen.rect_of("fermer l'aperçu").is_some());
        assert!(
            screen.ctx.memory(|m| m.focused().is_some()),
            "la recherche garde le clavier"
        );
        screen.toggle();
        assert!(screen.panel().is_none());
        assert!(screen.app.preview.text.is_empty(), "texte libéré");

        screen.plain(Key::ArrowRight);
        assert_eq!(screen.app.selected_tab, Some(1));
        screen.toggle();
        assert!(screen.panel_shows("first searchable"));
    }

    #[test]
    fn holding_command_y_toggles_once_and_other_panels_keep_the_key() {
        let mut screen = Screen::new(NORMAL, &[item("texte")]);
        let mut held = key(Key::Y, Modifiers::COMMAND);
        if let Event::Key { repeat, .. } = &mut held {
            *repeat = true;
        }
        let first = key(Key::Y, Modifiers::COMMAND);
        screen.frame(vec![first, held.clone(), held.clone()]);
        screen.frame(vec![held]);
        assert!(screen.app.preview.is_open());
        screen.release(Key::Y);
        screen.toggle();
        screen.app.settings_popup.open = true;
        screen.toggle();
        assert!(!screen.app.preview.is_open());
    }

    #[test]
    fn escape_closes_the_panel_before_clearing_the_search() {
        let mut screen = Screen::new(NORMAL, &[item("un texte")]);
        screen.app.query = "texte".into();
        screen.toggle();
        assert!(screen.panel_shows("un texte"));
        screen.plain(Key::Escape);
        assert!(screen.panel().is_none());
        assert_eq!(screen.app.query, "texte");
        screen.plain(Key::Escape);
        assert_eq!(screen.app.query, "");
    }

    #[test]
    fn enter_still_chooses_the_selected_item() {
        let mut screen = Screen::new(NORMAL, &[item("un"), item("deux")]);
        screen.toggle();
        screen.plain(Key::ArrowDown);
        let rows = screen.app.rows();
        let ctx = screen.ctx.clone();
        let mut copied = None;
        let input = egui::RawInput {
            events: vec![key(Key::Enter, Modifiers::NONE)],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            copied = screen.app.handle_keys(ui.ctx(), &rows).copy;
        });
        out.textures_delta.clear();
        assert_eq!(copied, Some(1));
        assert!(screen.app.preview.is_open());
    }

    #[test]
    fn panel_follows_selection_tab_search_and_deletion() {
        let items = [item("alpha un"), item("beta deux"), item("alpha trois")];
        let mut screen = Screen::new(NORMAL, &items);
        screen.toggle();
        screen.press(Key::Backspace, Modifiers::COMMAND);
        assert!(screen.panel_shows("beta deux"), "élément suivant");
        screen.plain(Key::ArrowDown);
        assert!(screen.panel_shows("alpha trois"));
        screen.plain(Key::ArrowUp);
        assert!(screen.panel_shows("beta deux"));

        screen.frame(vec![Event::Text("trois".into())]);
        screen.settle();
        assert_eq!(screen.app.query, "trois", "la saisie continue");
        assert!(screen.panel_shows("alpha trois"));
        screen.app.query.clear();
        screen.plain(Key::ArrowRight);
        assert!(screen.panel_shows("first searchable"));
        screen.plain(Key::ArrowRight);
        assert!(screen.panel_shows("second searchable"));
    }

    #[test]
    fn nothing_is_shown_without_items() {
        let mut screen = Screen::new(NORMAL, &[item("seul")]);
        screen.toggle();
        screen.app.query = "introuvable".into();
        screen.settle();
        assert!(screen.panel().is_none());
        screen.plain(Key::Escape);
        assert_eq!(screen.app.query, "", "Échap agit comme sans panneau");
        assert!(screen.panel_shows("seul"));
        screen.press(Key::Backspace, Modifiers::COMMAND);
        assert!(screen.panel().is_none());

        let mut empty = Screen::new(NORMAL, &[]);
        empty.toggle();
        assert!(!empty.app.preview.is_open());
    }

    #[test]
    fn passwords_never_show_their_text_or_length() {
        let secret = "phrase secrète\nsur deux lignes";
        let mut screen = Screen::new(NORMAL, &[Item::text(secret, 1, true), item("suivant")]);
        let masked = |screen: &Screen| {
            let all = screen.all_text();
            assert!(!all.contains("secrète") && !all.contains("deux lignes"));
            assert!(!all.contains("2 lignes") && !all.contains("car."), "{all}");
            assert!(all.contains(t!("row.hidden_password_tip")));
            assert!(screen.app.preview.text.is_empty());
            assert!(screen.app.preview.blocks.is_empty());
        };
        screen.app.history.lock_safe().remove(1);
        screen.toggle();
        masked(&screen);

        // Marqué avec ⌘L pendant que son texte est affiché.
        let mut screen = Screen::new(NORMAL, &[item(secret)]);
        screen.toggle();
        assert!(screen.panel_shows(secret));
        screen.press(Key::L, Modifiers::COMMAND);
        masked(&screen);
        screen.press(Key::L, Modifiers::COMMAND);
        assert!(screen.panel_shows(secret), "démarqué : lisible de nouveau");
    }

    /// Les lignes sont calculées avant le dessin : entre les deux, la surveillance peut
    /// mettre un mot de passe à la même place.
    #[test]
    fn stale_rows_never_reveal_another_item() {
        let mut screen = Screen::new(NORMAL, &[item("ordinaire")]);
        let rows = screen.app.rows();
        let secret = Item::text("secret", 1, true);
        screen.app.history.lock_safe().push_item(secret);
        let mut preview = Preview::default();
        preview.follow(&rows[0], &screen.app.history, None);
        assert!(preview.text.is_empty() && preview.shown.is_none());
    }

    #[test]
    fn very_long_text_is_complete_but_only_the_visible_part_is_laid_out() {
        let line = "une ligne assez longue pour passer à la ligne dans le panneau de lecture";
        let mut text = String::new();
        for n in 0..60_000 {
            text += &format!("{n} {line}\n");
        }
        text += "dernière";
        assert!(text.len() > 4_000_000);
        let mut screen = Screen::new(NORMAL, &[item("court")]);
        let mut limits = Settings::default().limits();
        limits.max_text_bytes = usize::MAX;
        screen.app.history.lock_safe().set_limits(limits, 1);
        screen.app.history.lock_safe().push(text.clone());
        screen.settle();
        screen.toggle();
        let laid_out = |screen: &Screen| -> usize {
            let blocks = &screen.app.preview.blocks;
            blocks.iter().filter(|b| !b.jobs.is_empty()).count()
        };
        let blocks = &screen.app.preview.blocks;
        assert!(blocks
            .windows(2)
            .all(|b| b[0].range.end == b[1].range.start));
        assert_eq!(blocks.first().unwrap().range.start, 0);
        assert_eq!(blocks.last().unwrap().range.end, text.len());
        assert!(laid_out(&screen) <= 2);

        for _ in 0..5 {
            screen.plain(Key::PageDown);
        }
        assert!(laid_out(&screen) <= 5);
        screen.app.preview.scroll_pages(1e9);
        screen.settle();
        screen.plain(Key::PageDown);
        assert!(laid_out(&screen) <= 9);
        let panel = screen.panel().unwrap();
        assert!(
            panel.iter().any(|t| t.ends_with("dernière")),
            "lu en entier"
        );
        assert!(screen.rect_of("fermer l'aperçu").is_some());
    }

    #[test]
    fn page_keys_scroll_by_a_screen_and_keep_the_position_when_resized() {
        let text: String = (0..3_000).map(|n| format!("ligne {n}\n")).collect();
        let mut screen = Screen::new(NORMAL, &[item(&text), item("autre")]);
        screen.toggle();
        assert_eq!(screen.app.preview.offset, 0.0);
        let view = screen.app.preview.view_height;
        screen.plain(Key::PageDown);
        let page = screen.app.preview.offset;
        assert!(page > view * 0.7 && page < view, "{page} / {view}");
        screen.plain(Key::PageUp);
        assert_eq!(screen.app.preview.offset, 0.0);
        for _ in 0..40 {
            screen.plain(Key::PageDown);
        }
        let before = screen.app.preview.anchor().unwrap();
        screen.size.x = 400.0;
        screen.settle();
        let after = screen.app.preview.anchor().unwrap();
        assert_eq!(before.0, after.0);
        assert!((before.1 - after.1).abs() < 0.05, "{before:?} {after:?}");
        screen.plain(Key::ArrowDown);
        assert_eq!(screen.app.preview.offset, 0.0, "autre élément : au début");
    }

    #[test]
    fn selected_row_and_text_stay_visible_in_the_smallest_window() {
        let items: Vec<Item> = (0..12)
            .map(|n| item(&long(&format!("texte {n}"))))
            .collect();
        for pinned in [false, true] {
            let mut screen = Screen::new(SMALLEST, &items);
            if pinned {
                let pins = items.iter().zip(1..);
                screen.app.history.lock_safe().tabs[0].items = pins
                    .map(|(item, id)| crate::storage::PinnedItem {
                        id,
                        item: item.clone(),
                    })
                    .collect();
                screen.plain(Key::ArrowRight);
            }
            for _ in 0..7 {
                screen.plain(Key::ArrowDown);
            }
            screen.toggle();
            for n in [7, 8, 9] {
                let text = long(&format!("texte {n}"));
                let row = screen.selected.expect("ligne sélectionnée");
                assert!(row.height() > 73.0, "onglet {pinned}, {n} : {row:?}");
                let shown = screen.rect_of(&text).expect("texte complet");
                assert!(shown.height() > 45.0, "onglet {pinned}, {n} : {shown:?}");
                assert!(row.bottom() <= shown.top());
                screen.plain(Key::ArrowDown);
            }
        }
    }

    #[test]
    fn opening_the_panel_keeps_the_whole_selected_row_in_the_list() {
        let items: Vec<Item> = (0..12)
            .map(|n| item(&long(&format!("texte {n}"))))
            .collect();
        for n in 0..items.len() {
            let mut screen = Screen::new(NORMAL, &items);
            // Première ligne d'une liste non défilée : visible en entier.
            let whole = screen.selected.expect("première ligne").height();
            for _ in 0..n {
                screen.plain(Key::ArrowDown);
            }
            screen.toggle();
            let shown = screen.rect_of(&long(&format!("texte {n}")));
            let row = screen.selected.expect("ligne sélectionnée");
            assert!((row.height() - whole).abs() < 0.5, "{n} : {row:?}");
            assert!(row.bottom() <= shown.expect("texte complet").top());
        }
    }

    #[test]
    fn low_windows_give_the_secondary_buttons_room_to_the_text() {
        let mut screen = Screen::new(SMALLEST, &[item("texte")]);
        let settings = t!("footer.settings");
        assert!(screen.rect_of(settings).is_some());
        screen.toggle();
        assert!(screen.rect_of(settings).is_none());
        assert!(screen.rect_of("fermer l'aperçu").is_some());
        // Un onglet vide garde ses boutons, même si l'aperçu était ouvert.
        screen.app.history.lock_safe().tabs[0].items.clear();
        screen.plain(Key::ArrowRight);
        assert!(screen.rect_of(settings).is_some());
        assert!(screen.rect_of(t!("tabs.new_text")).is_some());
        screen.plain(Key::ArrowLeft);
        assert!(screen.rect_of(settings).is_none());
        screen.size.y = 640.0;
        screen.settle();
        assert!(screen.rect_of(settings).is_some());
    }

    #[test]
    fn every_language_fits_the_narrowest_window() {
        const CHILD: &str = "VELTIPA_TEST_PREVIEW_LANGUAGES";
        if std::env::var_os(CHILD).is_none() {
            // La langue est commune à tout le programme : processus à part.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::preview::tests::every_language_fits_the_narrowest_window",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        for lang in i18n::ALL {
            i18n::set(lang);
            let text = long("texte");
            Screen::new(NORMAL, &[item(&text)]).assert_shortcuts_are_readable(lang);
            let mut screen = Screen::new(SMALLEST, &[item(&text)]);
            screen.assert_shortcuts_are_readable(lang);
            for open in [false, true] {
                if open {
                    screen.toggle();
                }
                for (text, rect) in &screen.texts {
                    assert!(
                        rect.left() >= 0.0 && rect.right() <= 380.0,
                        "{} : {text} {rect:?}",
                        lang.code()
                    );
                }
                let hint = if open {
                    "keys.close_preview"
                } else {
                    "keys.preview"
                };
                let hint = i18n::tr_in(lang, hint);
                assert!(screen.rect_of(hint).is_some() || lang.is_rtl(), "{hint}");
            }
            let shown = screen.rect_of(&text).expect("texte complet");
            assert!(shown.height() > 45.0, "{} : {shown:?}", lang.code());
            let row = screen.selected.expect("ligne sélectionnée");
            assert!(row.height() > 73.0, "{} : {row:?}", lang.code());
            if lang.is_rtl() {
                assert!(shown.right() > 360.0, "aligné à droite : {shown:?}");
            } else {
                assert!(shown.left() < 20.0, "aligné à gauche : {shown:?}");
            }
        }
    }

    fn files(paths: &str) -> Item {
        Item {
            text: paths.into(),
            kind: ItemKind::Files,
            ..Default::default()
        }
    }

    #[test]
    fn files_show_every_path_even_in_a_long_list() {
        let mut screen = Screen::new(NORMAL, &[files("/nulle-part/a.mov\n/nulle-part/b.m4a")]);
        screen.toggle();
        assert!(screen
            .rect_of("/nulle-part/a.mov\n/nulle-part/b.m4a")
            .is_some());

        let mut paths: String = (0..100)
            .map(|n| format!("/nulle-part/dossier/fichier {n}.mov\n"))
            .collect();
        paths += "/nulle-part/dossier/dernier.m4a";
        assert!(paths.len() > 1_500);
        let mut screen = Screen::new(NORMAL, &[files(&paths)]);
        screen.toggle();
        for _ in 0..20 {
            screen.plain(Key::PageDown);
        }
        let (_, shown) = screen
            .texts
            .iter()
            .find(|(t, _)| t.ends_with("/nulle-part/dossier/dernier.m4a"))
            .expect("dernier chemin");
        let footer = screen.rect_of("fermer l'aperçu").unwrap();
        assert!(shown.bottom() < footer.top() - MARGIN_Y, "fin du texte");
    }

    #[test]
    fn page_keys_reach_the_end_of_a_tall_image() {
        let image = Item {
            text: "capture".into(),
            kind: ItemKind::Image,
            meta: "1284 × 2778".into(),
            ..Default::default()
        };
        let mut screen = Screen::new(NORMAL, &[]);
        let pixels = egui::ColorImage::filled([300, 650], Color32::RED);
        let texture = screen
            .ctx
            .load_texture("capture", pixels, Default::default());
        screen.app.thumbs.insert("capture".into(), Some(texture));
        // Vignette déjà en cache : la première image dessinée ne la charge pas.
        screen.app.history.lock_safe().push_item(image);
        screen.settle();
        screen.toggle();
        let description = |screen: &Screen| {
            let row = screen.selected.expect("ligne sélectionnée");
            screen
                .texts
                .iter()
                .find(|(t, r)| t.contains("1284 × 2778") && r.top() >= row.bottom())
                .map(|t| t.1)
        };
        assert!(description(&screen).is_none(), "plus haute que le panneau");
        for _ in 0..3 {
            screen.plain(Key::PageDown);
        }
        let shown = description(&screen).expect("description sous l'image");
        assert!(shown.height() > 10.0, "{shown:?}");
        for _ in 0..3 {
            screen.plain(Key::PageUp);
        }
        assert!(description(&screen).is_none(), "retour en haut");
    }

    #[test]
    fn opening_the_window_always_starts_closed() {
        let mut screen = Screen::new(NORMAL, &[item("texte")]);
        screen.toggle();
        assert!(screen.app.preview.is_open());
        platform::show_window_from_any_thread(&screen.ctx.clone());
        screen.settle();
        assert!(!screen.app.preview.is_open());

        // ⌘H ou réduction dans le Dock : seule `logic` est appelée.
        screen.toggle();
        let mut hidden = egui::RawInput::default();
        let viewport = hidden.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.occluded = Some(true);
        let app = &mut screen.app;
        let _ = screen.ctx.run_logic(&hidden, |ctx| {
            eframe::App::logic(app, ctx, &mut eframe::Frame::_new_kittest());
        });
        assert!(!screen.app.preview.is_open());
    }

    #[test]
    fn blocks_are_cut_at_line_ends_or_word_boundaries() {
        for text in [
            "mot ".repeat(5_000),
            "é".repeat(10_000),
            "ligne\r\n".repeat(3_000),
            format!("{}\r\nfin", "x".repeat(BLOCK_BYTES - 1)),
        ] {
            let blocks = split_blocks(&text);
            assert!(blocks.len() > 1);
            assert_eq!(
                blocks.iter().map(|b| &text[b.clone()]).collect::<String>(),
                text
            );
            for b in &blocks[..blocks.len() - 1] {
                let block = &text[b.clone()];
                assert!(block.len() <= BLOCK_BYTES + 1);
                assert!(!text[b.end..].starts_with('\n'));
                if text.contains([' ', '\n']) {
                    assert!(block.ends_with([' ', '\n']), "coupé au milieu d'un mot");
                }
            }
        }
        assert!(split_blocks("").is_empty());
    }
}
