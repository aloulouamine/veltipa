//! Lignes de la liste : calcul (aperçu, icône, statistiques) et dessin.

use super::widgets::{line_prefix, single_line};
use crate::history::{self, History, ItemKind};
use crate::logging::LockExt;
use crate::media::{self, Variant};
use crate::theme::Palette;
use crate::{icons, keychain};
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind, Ui};
use std::collections::HashSet;
use std::sync::{Mutex, Once};
use unicode_normalization::UnicodeNormalization;

const PREVIEW_CHARS: usize = 160;
const LONG_LINE_CHARS: usize = 1_024;
const TOOLTIP_CHARS: usize = 1_500;
const ROW_HEIGHT: f32 = 54.0;
const LONG_ROW_HEIGHT: f32 = 74.0;

/// Nature du contenu, pour choisir l'icône de la ligne.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Link,
    Path,
    Email,
    Multiline,
    Text,
    Secret,
    Image,
    File,
    Folder,
}

impl Kind {
    fn detect(text: &str, stats: history::TextStats) -> Self {
        let t = text.trim_start();
        let single_word = stats.single_word;
        if single_word && (t.starts_with("http://") || t.starts_with("https://")) {
            Kind::Link
        } else if single_word && (t.starts_with('/') || t.starts_with("~/")) {
            Kind::Path
        } else if single_word && t.contains('@') && t.contains('.') {
            Kind::Email
        } else if stats.lines > 1 {
            Kind::Multiline
        } else {
            Kind::Text
        }
    }

    fn paint(self, painter: &egui::Painter, center: egui::Pos2, color: Color32) {
        match self {
            Kind::Link => icons::globe(painter, center, color),
            Kind::Path => icons::folder(painter, center, color),
            Kind::Email => icons::envelope(painter, center, color),
            Kind::Multiline => icons::lines(painter, center, color),
            Kind::Secret => icons::lock(painter, center, color),
            Kind::Image => icons::photo(painter, center, color),
            Kind::File => icons::document(painter, center, color),
            Kind::Folder => icons::folder(painter, center, color),
            Kind::Text => {
                painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    "Aa",
                    FontId::proportional(12.5),
                    color,
                );
            }
        }
    }
}

/// Ligne affichée, calculée une fois puis mise en cache.
#[derive(Clone)]
pub(super) struct Row {
    pub(super) index: usize,
    title: String,
    /// Prochaine ligne non vide d'un texte multiligne.
    second_line: Option<String>,
    /// Nombre de lignes physiques après `second_line`.
    hidden_lines: usize,
    /// Le début borné d'une ligne unique a encore une suite.
    title_has_more: bool,
    kind: Kind,
    copied_at: u64,
    lines: usize,
    chars: usize,
    sensitive: bool,
    item_kind: ItemKind,
    /// Image : empreinte (vignette) ; fichiers : chemins pour l'infobulle.
    pub(super) thumb: Option<String>,
    /// Description propre aux images / fichiers.
    detail: String,
}

pub(super) enum RowAction {
    None,
    Copy,
    Delete,
    ToggleSensitive,
    Pin,
    Edit,
}

/// Dessine une ligne de l'historique façon « carte » : icône, aperçu, métadonnées.
#[allow(clippy::too_many_arguments)]
pub(super) fn row_ui(
    ui: &mut Ui,
    row: &Row,
    thumb: Option<&egui::TextureHandle>,
    selected: bool,
    scroll_to_selected: bool,
    now: u64,
    hist: &Mutex<History>,
    tab: Option<i64>,
    p: &Palette,
) -> RowAction {
    // Pour éviter tout saut au survol, les trois actions restent réservées en permanence.
    let reserved = if thumb.is_some() { 234.0 } else { 168.0 };
    let max_w = (ui.available_width() - reserved).max(40.0);
    let text_layout = layout_text(ui, row, max_w, p);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(
            ui.available_width(),
            row_height(row, text_layout.second.is_some()),
        ),
        Sense::click(),
    );
    if selected && scroll_to_selected {
        resp.scroll_to_me(None);
    }
    if !ui.is_rect_visible(rect) {
        return RowAction::None;
    }
    let hovered = ui.rect_contains_pointer(rect);
    let painter = ui.painter_at(rect);
    // Positions calculées de gauche à droite, puis mises en miroir en arabe.
    let m = Mirror::new(rect, crate::i18n::is_rtl());

    // Fond.
    if selected {
        painter.rect_filled(rect, 10.0, p.accent_soft);
        painter.rect_filled(
            m.rect(Rect::from_min_size(
                egui::pos2(rect.left() + 1.0, rect.top() + 15.0),
                egui::vec2(3.0, rect.height() - 30.0),
            )),
            2.0,
            p.accent,
        );
    } else if hovered {
        painter.rect_filled(rect, 10.0, p.surface_hover);
    }

    // Icône du type de contenu.
    let inner = rect.shrink2(egui::vec2(12.0, 0.0));
    let tile = Rect::from_center_size(
        egui::pos2(inner.left() + 15.0, rect.center().y),
        egui::vec2(30.0, 30.0),
    );
    let tile_shown = m.rect(tile);
    let text_x = if let Some(tex) = thumb {
        // Vignette, proportions respectées, dans un cadre de 96 × 60.
        let frame = Rect::from_min_size(
            egui::pos2(inner.left(), rect.center().y - 30.0),
            egui::vec2(96.0, 60.0),
        );
        let text_start = frame.right() + 12.0;
        let frame = m.rect(frame);
        let [w, h] = tex.size();
        let scale = (frame.width() / w as f32)
            .min(frame.height() / h as f32)
            .min(1.0);
        let img = Rect::from_center_size(frame.center(), egui::vec2(w as f32, h as f32) * scale);
        painter.rect_filled(frame, 6.0, p.surface_hover);
        painter.image(
            tex.id(),
            img,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        painter.rect_stroke(
            frame,
            6.0,
            Stroke::new(1.0_f32, p.border),
            StrokeKind::Inside,
        );
        text_start
    } else {
        painter.rect_filled(
            tile_shown,
            8.0,
            if selected { p.surface } else { p.surface_hover },
        );
        painter.rect_stroke(
            tile_shown,
            8.0,
            Stroke::new(1.0_f32, p.border),
            StrokeKind::Inside,
        );
        row.kind.paint(
            &painter,
            tile_shown.center(),
            if selected { p.accent } else { p.text_muted },
        );
        tile.right() + 12.0
    };

    // Texte.
    let max_w = (inner.right() - 102.0 - text_x).max(40.0);
    debug_assert!((max_w - text_layout.max_width).abs() < 0.1);
    let title = text_layout.first;
    let meta = single_line(ui, &meta_text(row, now), 11.5, p.text_faint, max_w);
    let second_h = text_layout
        .second
        .as_ref()
        .map_or(0.0, |line| line.size().y + 1.0);
    let total_h = title.size().y + second_h + 3.0 + meta.size().y;
    let top = rect.center().y - total_h / 2.0;
    let title_x = m.text_start(text_x, title.size().x);
    let meta_x = m.text_start(text_x, meta.size().x);
    painter.galley(egui::pos2(title_x, top), title.clone(), p.text);
    if let Some(pill) = text_layout.pill {
        let pill_rect = Rect::from_min_size(
            egui::pos2(text_x + max_w - pill.size().x - 14.0, top),
            egui::vec2(pill.size().x + 14.0, 18.0),
        );
        let pill_rect = m.rect(pill_rect);
        painter.rect_filled(
            pill_rect,
            9.0,
            if selected { p.surface } else { p.accent_soft },
        );
        painter.galley(
            egui::pos2(
                pill_rect.center().x - pill.size().x / 2.0,
                pill_rect.center().y - pill.size().y / 2.0,
            ),
            pill,
            p.accent_text,
        );
    }
    if let Some(second) = text_layout.second {
        let second_x = m.text_start(text_x, second.size().x);
        painter.galley(
            egui::pos2(second_x, top + title.size().y + 1.0),
            second,
            p.text_muted,
        );
    }
    painter.galley(
        egui::pos2(meta_x, top + title.size().y + second_h + 3.0),
        meta,
        p.text_faint,
    );

    // Côté droit : bouton supprimer au survol, sinon indice « ↵ » sur la sélection.
    let action_ltr = Rect::from_center_size(
        egui::pos2(inner.right() - 12.0, rect.center().y),
        egui::vec2(26.0, 26.0),
    );
    let action_rect = m.rect(action_ltr);
    let mut action = RowAction::None;
    if hovered {
        if tab.is_none() || row.item_kind == ItemKind::Text {
            let rect = m.rect(action_ltr.translate(egui::vec2(-60.0, 0.0)));
            let edit = ui
                .interact(rect, resp.id.with("pin-edit"), Sense::click())
                .on_hover_text(super::widgets::wt(
                    if tab.is_none() {
                        t!("tabs.pin")
                    } else {
                        t!("tabs.edit")
                    },
                    12.5,
                    p.text,
                ));
            if tab.is_none() {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "+",
                    FontId::proportional(17.0),
                    p.accent,
                );
            } else {
                icons::pencil(&painter, rect.center(), p.accent);
            }
            if edit.clicked() {
                action = if tab.is_none() {
                    RowAction::Pin
                } else {
                    RowAction::Edit
                };
            }
        }
        let del = ui
            .interact(action_rect, resp.id.with("delete"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(super::widgets::wt(t!("row.delete"), 12.5, p.text));
        if del.hovered() {
            painter.rect_filled(action_rect, 7.0, p.danger.gamma_multiply(0.15));
        }
        icons::trash(
            &painter,
            action_rect.center(),
            if del.hovered() {
                p.danger
            } else {
                p.text_faint
            },
        );
        if del.clicked() {
            action = RowAction::Delete;
        }

        let lock_rect = m.rect(action_ltr.translate(egui::vec2(-30.0, 0.0)));
        let lock = (row.item_kind == ItemKind::Text).then(|| {
            ui.interact(lock_rect, resp.id.with("lock"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(super::widgets::wt(
                    if row.sensitive {
                        t!("row.unmark_password")
                    } else {
                        t!("row.mark_password")
                    },
                    12.5,
                    p.text,
                ))
        });
        if let Some(lock) = lock {
            if lock.hovered() {
                painter.rect_filled(lock_rect, 7.0, p.accent.gamma_multiply(0.15));
            }
            icons::lock(
                &painter,
                lock_rect.center(),
                if lock.hovered() || row.sensitive {
                    p.accent
                } else {
                    p.text_faint
                },
            );
            if lock.clicked() {
                action = RowAction::ToggleSensitive;
            }
        }
    } else if selected {
        icons::enter(&painter, action_rect.center(), p.accent);
    }

    if matches!(action, RowAction::None) && resp.clicked() {
        action = RowAction::Copy;
    }
    resp.on_hover_ui(|ui| {
        ui.set_max_width(440.0);
        if let Some(tex) = thumb {
            let [w, h] = tex.size();
            let scale = (420.0 / w as f32).min(320.0 / h as f32).min(1.0);
            ui.add(egui::Image::new((
                tex.id(),
                egui::vec2(w as f32, h as f32) * scale,
            )));
            ui.label(super::widgets::wt(&row.detail, 11.5, p.text));
            return;
        }
        let text = if row.sensitive {
            t!("row.hidden_password_tip").to_string()
        } else {
            tooltip(hist, tab, row.index)
        };
        let color = ui.visuals().text_color();
        super::widgets::paragraph(ui, &text, 12.5, color);
    });
    action
}

/// Miroir horizontal d'une ligne pour les langues écrites de droite à gauche : le
/// dessin est calculé de gauche à droite, puis chaque position est retournée.
#[derive(Clone, Copy, Debug)]
struct Mirror {
    left: f32,
    right: f32,
    on: bool,
}

impl Mirror {
    fn new(bounds: Rect, on: bool) -> Self {
        Self {
            left: bounds.left(),
            right: bounds.right(),
            on,
        }
    }

    fn x(self, x: f32) -> f32 {
        if self.on {
            self.left + self.right - x
        } else {
            x
        }
    }

    fn rect(self, r: Rect) -> Rect {
        if !self.on {
            return r;
        }
        Rect::from_min_max(
            egui::pos2(self.x(r.right()), r.top()),
            egui::pos2(self.x(r.left()), r.bottom()),
        )
    }

    /// Position gauche d'un texte de largeur `width` qui commence, dans le sens de
    /// lecture, en `x` : il s'étend vers la gauche en arabe.
    fn text_start(self, x: f32, width: f32) -> f32 {
        if self.on {
            self.x(x) - width
        } else {
            x
        }
    }
}

fn row_height(row: &Row, has_second_line: bool) -> f32 {
    if row.thumb.is_some() {
        ROW_HEIGHT + 20.0
    } else if has_second_line {
        LONG_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    }
}

struct TextLayout {
    first: std::sync::Arc<egui::Galley>,
    second: Option<std::sync::Arc<egui::Galley>>,
    pill: Option<std::sync::Arc<egui::Galley>>,
    max_width: f32,
}

fn layout_text(ui: &Ui, row: &Row, max_width: f32, p: &Palette) -> TextLayout {
    let pill_text = if row.hidden_lines > 0 {
        Some(more_lines_text(row.hidden_lines, crate::i18n::current()))
    } else {
        None
    };
    if let Some(second) = &row.second_line {
        let pill = pill_text.map(|text| single_line(ui, &text, 12.0, p.accent_text, max_width));
        let title_width = pill
            .as_ref()
            .map_or(max_width, |g| (max_width - g.size().x - 22.0).max(16.0));
        return TextLayout {
            first: single_line(ui, &row.title, 14.0, p.text, title_width),
            second: Some(single_line(ui, second, 13.0, p.text_muted, max_width)),
            pill,
            max_width,
        };
    }

    if row.sensitive || row.item_kind != ItemKind::Text {
        return TextLayout {
            first: single_line(ui, &row.title, 14.0, p.text, max_width),
            second: None,
            pill: None,
            max_width,
        };
    }

    // Une ligne unique ne devient haute que si elle ne tient réellement pas.
    let full = line_prefix(ui, &row.title, 14.0, p.text, max_width);
    if full.consumed == row.title.len() && !row.title_has_more {
        return TextLayout {
            first: full.galley,
            second: None,
            pill: None,
            max_width,
        };
    }

    let first_without_pill = full;
    let rest_without_pill = &row.title[first_without_pill.consumed..];
    let second_without_pill = line_prefix(ui, rest_without_pill, 13.0, p.text_muted, max_width);
    let still_hidden = second_without_pill.consumed < rest_without_pill.len() || row.title_has_more;

    if still_hidden {
        let pill = single_line(ui, t!("row.long_text"), 12.0, p.accent_text, max_width);
        let first_width = (max_width - pill.size().x - 22.0).max(16.0);
        let first = line_prefix(ui, &row.title, 14.0, p.text, first_width);
        let rest = &row.title[first.consumed..];
        TextLayout {
            first: first.galley,
            second: Some(single_line(ui, rest, 13.0, p.text_muted, max_width)),
            pill: Some(pill),
            max_width,
        }
    } else {
        TextLayout {
            first: first_without_pill.galley,
            second: Some(second_without_pill.galley),
            pill: None,
            max_width,
        }
    }
}

fn more_lines_text(n: usize, lang: crate::i18n::Lang) -> String {
    match more_lines_form(n, lang) {
        MoreLinesForm::One => t!("row.more_line").to_string(),
        MoreLinesForm::Two => t!("row.more_two_lines").to_string(),
        MoreLinesForm::Few => t!("row.more_lines", n = n),
        MoreLinesForm::Many => t!("row.more_many_lines", n = n),
        MoreLinesForm::Other => t!("row.more_other_lines", n = n),
    }
}

#[derive(Debug, PartialEq)]
enum MoreLinesForm {
    One,
    Two,
    Few,
    Many,
    Other,
}

fn more_lines_form(n: usize, lang: crate::i18n::Lang) -> MoreLinesForm {
    if n == 1 {
        MoreLinesForm::One
    } else if lang != crate::i18n::Lang::Ar {
        MoreLinesForm::Few
    } else if n == 2 {
        MoreLinesForm::Two
    } else if (3..=10).contains(&(n % 100)) {
        MoreLinesForm::Few
    } else if (11..=99).contains(&(n % 100)) {
        MoreLinesForm::Many
    } else {
        MoreLinesForm::Other
    }
}

/// Ligne affichée pour un élément (aperçu, icône, statistiques, détails).
pub(super) fn build_row(i: usize, it: &history::Item) -> Row {
    let stats = it.stats();
    let text = it.text.trim();
    let mut physical_lines = text.lines().enumerate();
    let first_line = physical_lines
        .next()
        .map(|(_, line)| line.trim())
        .unwrap_or("");
    let second = physical_lines.find(|(_, line)| !line.trim().is_empty());
    let (second_line, hidden_lines) = second.map_or((None, 0), |(index, line)| {
        (
            Some(history::preview(line, PREVIEW_CHARS)),
            stats.lines.saturating_sub(index + 1),
        )
    });
    let (text_title, title_has_more) = if stats.lines == 1 {
        let title: String = first_line.chars().take(LONG_LINE_CHARS).collect();
        (title, first_line.chars().nth(LONG_LINE_CHARS).is_some())
    } else {
        (history::preview(&it.text, PREVIEW_CHARS), false)
    };
    let mut row = Row {
        index: i,
        title: if it.sensitive {
            "••••••••••••".to_string()
        } else {
            text_title
        },
        second_line: (!it.sensitive && it.kind == ItemKind::Text)
            .then_some(second_line)
            .flatten(),
        hidden_lines: if !it.sensitive && it.kind == ItemKind::Text {
            hidden_lines
        } else {
            0
        },
        title_has_more: !it.sensitive && it.kind == ItemKind::Text && title_has_more,
        kind: if it.sensitive {
            Kind::Secret
        } else {
            Kind::detect(&it.text, stats)
        },
        sensitive: it.sensitive,
        copied_at: it.copied_at,
        lines: stats.lines,
        chars: stats.chars,
        item_kind: it.kind,
        thumb: None,
        detail: String::new(),
    };
    match it.kind {
        ItemKind::Text => {}
        ItemKind::Image => {
            row.kind = Kind::Image;
            row.title = t!("row.image").into();
            row.second_line = None;
            row.hidden_lines = 0;
            row.title_has_more = false;
            row.thumb = Some(it.text.clone());
            row.detail = media::display_meta(&it.meta);
        }
        ItemKind::Files => {
            let paths = it.paths();
            // macOS fournit les noms de fichiers décomposés (NFD : « e » +
            // accent) ; on les recompose pour un affichage correct.
            let name = |p: &std::path::Path| {
                p.file_name()
                    .map(|n| n.to_string_lossy().nfc().collect::<String>())
                    .unwrap_or_else(|| p.display().to_string().nfc().collect())
            };
            row.title = match paths.len() {
                0 => t!("row.file").into(),
                1 => name(&paths[0]),
                n => t!("row.files_more", name = name(&paths[0]), n = n - 1),
            };
            row.kind = if paths.len() == 1 && paths[0].is_dir() {
                Kind::Folder
            } else {
                Kind::File
            };
            row.second_line = None;
            row.hidden_lines = 0;
            row.title_has_more = false;
            let parent: String = paths
                .first()
                .and_then(|p| p.parent())
                .map(shorten_home)
                .unwrap_or_default();
            // Chemin : toujours de gauche à droite, même dans l'interface en arabe.
            let parent = crate::i18n::ltr_isolate(&parent);
            let missing = !paths.iter().all(|p| p.exists());
            row.detail = if missing {
                format!("{parent}  ·  {}", t!("row.missing"))
            } else if paths.len() > 1 {
                format!("{}  ·  {parent}", t!("row.files_count", n = paths.len()))
            } else {
                parent
            };
        }
    }
    row
}

/// Empreintes des images encore présentes dans l'historique ou un onglet épinglé.
pub(super) fn image_hashes(history: &History) -> HashSet<&str> {
    history
        .items()
        .iter()
        .chain(
            history
                .tabs
                .iter()
                .flat_map(|t| t.items.iter().map(|p| &p.item)),
        )
        .filter(|i| i.kind == ItemKind::Image)
        .map(|i| i.text.as_str())
        .collect()
}

/// Charge (et déchiffre) la vignette d'une image en texture egui.
///
/// `None` : pas encore possible, réessayer plus tard — la clé n'est pas prête, et le
/// trousseau est alors interrogé dans un autre fil pour ne jamais bloquer l'interface.
/// `Some(None)` : vignette illisible.
pub(super) fn load_thumbnail(
    ctx: &egui::Context,
    hash: &str,
    pinned: bool,
) -> Option<Option<egui::TextureHandle>> {
    let Some(cipher) = keychain::cipher_if_ready() else {
        if keychain::key_error().is_some() {
            return Some(None);
        }
        static WARM_UP: Once = Once::new();
        WARM_UP.call_once(|| {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Err(e) = keychain::shared_cipher() {
                    log::error!("vignettes illisibles : {e}");
                }
                ctx.request_repaint();
            });
        });
        return None;
    };
    Some(
        match media::load_rgba(
            &media::item_images_dir(pinned),
            hash,
            Variant::Thumb,
            &cipher,
        ) {
            Ok((w, h, rgba)) => {
                let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                Some(ctx.load_texture(format!("thumb-{hash}"), img, egui::TextureOptions::LINEAR))
            }
            Err(e) => {
                log::warn!("vignette illisible : {e}");
                None
            }
        },
    )
}

/// Remplace le dossier personnel par « ~ ».
fn shorten_home(dir: &std::path::Path) -> String {
    let s: String = dir.display().to_string().nfc().collect();
    match directories::BaseDirs::new() {
        Some(b) => {
            let home = b.home_dir().display().to_string();
            match s.strip_prefix(&home) {
                Some(rest) => format!("~{rest}"),
                None => s,
            }
        }
        None => s,
    }
}

fn meta_text(row: &Row, now: u64) -> String {
    if row.item_kind != ItemKind::Text {
        let when = history::relative_time(row.copied_at, now);
        return if row.detail.is_empty() {
            when
        } else {
            format!("{when}  ·  {}", row.detail)
        };
    }
    if row.sensitive {
        return format!(
            "{}  ·  {}",
            t!("row.password"),
            history::relative_time(row.copied_at, now)
        );
    }
    let mut parts = vec![history::relative_time(row.copied_at, now)];
    if row.lines > 1 && row.hidden_lines == 0 {
        parts.push(t!("row.lines", n = row.lines));
    }
    parts.push(if row.chars < 1000 {
        t!("row.chars", n = row.chars)
    } else {
        // Séparateur décimal de la langue sur le nombre seul (pas sur « car. »).
        t!(
            "row.kchars",
            n = crate::i18n::decimal(row.chars as f64 / 1000.0)
        )
    });
    parts.join("  ·  ")
}

/// Texte complet (tronqué) affiché au survol d'un élément.
fn tooltip(history: &Mutex<History>, tab: Option<i64>, index: usize) -> String {
    let h = history.lock_safe();
    h.tab_item(tab, index)
        .map(|it| {
            let mut s: String = it.text.chars().take(TOOLTIP_CHARS).collect();
            if it.text.chars().nth(TOOLTIP_CHARS).is_some() {
                s.push_str("\n…");
            }
            s
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Item;

    fn text_row(text: &str) -> Row {
        build_row(0, &Item::text(text, 0, false))
    }

    fn layout_summary(row: &Row, max_width: f32) -> (String, Option<String>, Option<String>) {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, crate::i18n::current());
        let mut summary = None;
        for _ in 0..3 {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let p = crate::theme::palette_ctx(ui.ctx());
                let layout = layout_text(ui, row, max_width, &p);
                summary = Some((
                    layout.first.text().to_string(),
                    layout.second.map(|g| g.text().to_string()),
                    layout.pill.map(|g| g.text().to_string()),
                ));
            });
            output.textures_delta.clear();
        }
        summary.unwrap()
    }

    #[test]
    fn long_multiline_rows_show_the_next_non_empty_line_and_remaining_count() {
        let first = text_row("Bonjour,\n\nPremier message\nsuite");
        let second = text_row("Bonjour,\nDeuxième message\nsuite");
        assert_eq!(first.title, second.title);
        assert_eq!(first.second_line.as_deref(), Some("Premier message"));
        assert_eq!(second.second_line.as_deref(), Some("Deuxième message"));
        assert_eq!(first.hidden_lines, 1);
        assert_eq!(second.hidden_lines, 1);
        assert_eq!(layout_summary(&first, 280.0).2.as_deref(), Some("+1 ligne"));
        assert!(!meta_text(&first, 0).contains("lignes"));
    }

    #[test]
    fn exactly_two_lines_have_no_counter_but_keep_line_metadata() {
        let row = text_row("première\nseconde");
        assert_eq!(row.second_line.as_deref(), Some("seconde"));
        assert_eq!(row.hidden_lines, 0);
        assert!(layout_summary(&row, 280.0).2.is_none());
        assert!(meta_text(&row, 0).contains("2 lignes"));
    }

    #[test]
    fn one_long_line_continues_but_short_text_stays_compact() {
        let long = text_row(
            "La nouvelle version permet de ranger ses copies et de retrouver rapidement chaque élément dans son historique.",
        );
        let (_, second, pill) = layout_summary(&long, 90.0);
        assert!(second.is_some());
        assert_eq!(pill.as_deref(), Some("texte long"));

        let short = text_row("texte court");
        let (_, second, pill) = layout_summary(&short, 280.0);
        assert!(second.is_none());
        assert!(pill.is_none());
    }

    #[test]
    fn multi_megabyte_text_keeps_only_bounded_row_previews() {
        let text = "mot ".repeat(750_000);
        let row = text_row(&text);
        assert!(row.title_has_more);
        assert_eq!(row.title.chars().count(), LONG_LINE_CHARS);
        assert!(row.second_line.is_none());
    }

    #[test]
    fn masked_password_never_gets_a_second_line_or_length_hint() {
        let row = build_row(
            0,
            &Item::text("première ligne secrète\ndeuxième\nfin", 0, true),
        );
        assert_eq!(row.title, "••••••••••••");
        assert!(row.second_line.is_none());
        assert_eq!(row.hidden_lines, 0);
        assert!(!row.title_has_more);
        let (_, second, pill) = layout_summary(&row, 40.0);
        assert!(second.is_none());
        assert!(pill.is_none());
    }

    #[test]
    fn counters_have_singular_plural_and_arabic_forms() {
        use crate::i18n::Lang;
        assert_eq!(more_lines_form(1, Lang::Fr), MoreLinesForm::One);
        assert_eq!(more_lines_form(10, Lang::Fr), MoreLinesForm::Few);
        assert_eq!(more_lines_form(1, Lang::Ar), MoreLinesForm::One);
        assert_eq!(more_lines_form(2, Lang::Ar), MoreLinesForm::Two);
        assert_eq!(more_lines_form(10, Lang::Ar), MoreLinesForm::Few);
        assert_eq!(more_lines_form(11, Lang::Ar), MoreLinesForm::Many);
        assert_eq!(more_lines_form(100, Lang::Ar), MoreLinesForm::Other);

        let ar: serde_json::Value =
            serde_json::from_str(include_str!("../../locales/ar.json")).unwrap();
        assert_eq!(ar["row.more_line"], "+1 سطر");
        assert_eq!(ar["row.more_two_lines"], "+سطران");
        assert_eq!(ar["row.more_lines"], "+{n} أسطر");
        assert_eq!(ar["row.more_many_lines"], "+{n} سطرًا");
        assert_eq!(ar["row.more_other_lines"], "+{n} سطر");
    }

    #[test]
    fn very_narrow_long_text_layout_remains_bounded() {
        let row = text_row(
            &"un paragraphe vraiment très long qui doit tenir dans une fenêtre étroite ".repeat(3),
        );
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, crate::i18n::Lang::Fr);
        for _ in 0..3 {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let p = crate::theme::palette_ctx(ui.ctx());
                // Fenêtre minimale (380) : 168 points sont réservés à l'icône,
                // aux marges et aux actions.
                let layout = layout_text(ui, &row, 212.0, &p);
                assert!(layout.first.size().x <= 212.1);
                assert!(layout.second.as_ref().is_some_and(|g| g.size().x <= 212.1));
                assert!(layout.pill.is_some());
                assert_eq!(row_height(&row, layout.second.is_some()), LONG_ROW_HEIGHT);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn rows_are_mirrored_for_right_to_left_languages() {
        let bounds = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(500.0, 54.0));
        let tile = Rect::from_min_max(egui::pos2(12.0, 12.0), egui::pos2(42.0, 42.0));
        let ltr = Mirror::new(bounds, false);
        assert_eq!(ltr.rect(tile), tile);
        assert_eq!(ltr.text_start(54.0, 100.0), 54.0);
        let rtl = Mirror::new(bounds, true);
        let shown = rtl.rect(tile);
        assert_eq!(
            (shown.left(), shown.right()),
            (458.0, 488.0),
            "icône à droite"
        );
        assert_eq!(shown.height(), tile.height());
        // Le texte finit là où il commencerait de gauche à droite, vu dans le miroir.
        assert_eq!(rtl.text_start(54.0, 100.0), 346.0);
    }

    #[test]
    fn hovered_row_paints_only_characters_the_loaded_fonts_have() {
        use crate::i18n::Lang;
        for lang in [Lang::En, Lang::Ar] {
            for tab in [None, Some(1)] {
                let ctx = egui::Context::default();
                crate::theme::install(&ctx, lang);
                let hist = Mutex::new(History::default());
                let row = text_row("template");
                let mut painted = String::new();
                for _ in 0..3 {
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(500.0, 200.0),
                            )),
                            events: vec![egui::Event::PointerMoved(egui::pos2(200.0, 30.0))],
                            ..Default::default()
                        },
                        |ui| {
                            let p = crate::theme::palette_ctx(ui.ctx());
                            row_ui(ui, &row, None, false, false, 0, &hist, tab, &p);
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
                assert_eq!(painted.contains('+'), tab.is_none(), "row is hovered");
                let font = FontId::proportional(17.0);
                assert!(
                    ctx.fonts_mut(|f| f.has_glyphs(&font, &painted)),
                    "{painted:?} (tab {tab:?}) has no glyph"
                );
            }
        }
    }

    #[test]
    fn kind_is_detected_from_the_text() {
        assert_eq!(text_row("https://exemple.fr/a").kind, Kind::Link);
        assert_eq!(text_row("  ~/Projets/copyq ").kind, Kind::Path);
        assert_eq!(text_row("amine@exemple.fr").kind, Kind::Email);
        assert_eq!(text_row("fn main() {\n}").kind, Kind::Multiline);
        assert_eq!(text_row("un texte").kind, Kind::Text);
        assert_eq!(text_row("voir https://exemple.fr").kind, Kind::Text);
        let secret = build_row(0, &Item::text("Xk9#mL2$pQ8!", 0, true));
        assert_eq!(secret.kind, Kind::Secret);
        assert!(!secret.title.contains("Xk9"), "jamais affiché en clair");
    }

    #[test]
    fn meta_line_summarises_the_item() {
        let now = 10_000;
        let mut row = text_row("une\ndeux\ntrois");
        row.copied_at = now - 120;
        assert_eq!(meta_text(&row, now), "il y a 2 min  ·  14 car.");
        let long = text_row(&"x".repeat(2_500));
        assert_eq!(meta_text(&long, 0), "à l'instant  ·  2,5 k car.");
        let mut secret = build_row(0, &Item::text("secret", now, true));
        secret.copied_at = now;
        assert_eq!(meta_text(&secret, now), "mot de passe  ·  à l'instant");
    }

    #[test]
    fn files_row_shows_name_count_and_missing_state() {
        let item = Item {
            text: "/nulle-part/Présentation.mov\n/nulle-part/son.m4a".into(),
            kind: ItemKind::Files,
            ..Default::default()
        };
        let row = build_row(3, &item);
        assert_eq!(row.index, 3);
        assert_eq!(row.title, "Présentation.mov + 1 autre(s)");
        assert_eq!(row.kind, Kind::File);
        assert!(row.detail.ends_with("introuvable"), "{}", row.detail);
    }

    #[test]
    fn image_hashes_lists_only_images_still_in_history() {
        let mut h = History::default();
        let img = |x: &str| Item {
            text: x.into(),
            kind: ItemKind::Image,
            ..Default::default()
        };
        h.push_item(img("aaa"));
        h.push_item(img("bbb"));
        h.push_item(Item {
            text: "ccc".into(),
            ..Default::default()
        });
        let live = image_hashes(&h);
        assert_eq!(live, HashSet::from(["aaa", "bbb"]));
        let pos = h.items().iter().position(|i| i.text == "aaa").unwrap();
        h.remove(pos);
        assert_eq!(image_hashes(&h), HashSet::from(["bbb"]));
        h.tabs.push(crate::storage::Tab {
            id: 1,
            name: "Pins".into(),
            items: vec![crate::storage::PinnedItem {
                id: 1,
                item: img("aaa"),
            }],
            locked: 0,
        });
        assert_eq!(image_hashes(&h), HashSet::from(["aaa", "bbb"]));
        h.clear();
        assert_eq!(image_hashes(&h), HashSet::from(["aaa"]));
    }
}
