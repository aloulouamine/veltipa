//! Afficher / masquer la fenêtre.
//!
//! Sur macOS on passe par `NSApplication hide:/unhide:` : c'est l'équivalent de
//! Cmd+H, le focus revient automatiquement à l'application précédente (pratique
//! pour coller juste après avoir choisi un élément), et cela fonctionne même
//! quand egui ne redessine plus la fenêtre.

use eframe::egui;

#[cfg(target_os = "macos")]
mod imp {
    use objc2::rc::Retained;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSEvent, NSScreen, NSWindow,
        NSWindowCollectionBehavior,
    };
    use objc2_foundation::NSPoint;
    use std::ffi::c_void;

    // libdispatch, toujours liée via libSystem.
    extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    /// L'application AppKit ; `None` hors du thread principal (AppKit l'interdit).
    fn app() -> Option<Retained<NSApplication>> {
        let mtm = MainThreadMarker::new();
        if mtm.is_none() {
            log::warn!("fenêtre : appel hors du thread principal ignoré");
        }
        mtm.map(NSApplication::sharedApplication)
    }

    /// La fenêtre de l'historique (celle de l'icône de la barre des menus est écartée).
    fn main_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
        app.windows()
            .iter()
            .find(|window| window.canBecomeMainWindow())
    }

    /// Démasque l'app, sort la fenêtre du Dock si elle y est réduite, et passe devant.
    fn bring_to_front(app: &NSApplication) {
        app.unhide(None);
        if let Some(window) = main_window(app).filter(|window| window.isMiniaturized()) {
            window.deminiaturize(None);
        }
        // Seule façon de passer devant l'app active avant macOS 14.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    pub fn hide() {
        if let Some(app) = app() {
            app.hide(None);
        }
    }

    pub fn show() {
        if let Some(app) = app() {
            // AppKit coordinates are in points with a bottom-left origin, even on
            // displays positioned to the left or above the primary display.
            if let (Some(mtm), Some(window)) = (MainThreadMarker::new(), main_window(&app)) {
                let pointer = NSEvent::mouseLocation();
                let screens: Vec<_> = NSScreen::screens(mtm).iter().collect();
                let frames: Vec<_> = screens
                    .iter()
                    .map(|screen| {
                        let f = screen.frame();
                        (f.origin.x, f.origin.y, f.size.width, f.size.height)
                    })
                    .collect();
                if let Some(index) = super::screen_index((pointer.x, pointer.y), &frames) {
                    let visible = screens[index].visibleFrame();
                    let size = window.frame().size;
                    let (x, y) = super::position(
                        (pointer.x, pointer.y),
                        (size.width, size.height),
                        (
                            visible.origin.x,
                            visible.origin.y,
                            visible.size.width,
                            visible.size.height,
                        ),
                    );
                    window.setCollectionBehavior(
                        (window.collectionBehavior()
                            & !NSWindowCollectionBehavior::CanJoinAllSpaces)
                            | NSWindowCollectionBehavior::MoveToActiveSpace,
                    );
                    window.setFrameOrigin(NSPoint::new(x, y));
                }
            }
            bring_to_front(&app);
        }
    }

    /// Réaffiche l'app depuis n'importe quel thread (AppKit exige le thread principal).
    pub fn bring_to_front_from_any_thread() {
        extern "C" fn work(_: *mut c_void) {
            if let Some(app) = app() {
                bring_to_front(&app);
            }
        }
        // SAFETY : `work` n'utilise pas son contexte (nul) et la file principale,
        // qui vit autant que le processus, l'exécute sur le thread principal.
        unsafe {
            dispatch_async_f(
                std::ptr::addr_of!(_dispatch_main_q),
                std::ptr::null_mut(),
                work,
            );
        }
    }

    /// Icône du Dock et présence dans ⌘Tab. Vrai si la règle d'activation a changé.
    pub fn set_dock_icon_hidden(hidden: bool) -> bool {
        let Some(app) = app() else { return false };
        let policy = if hidden {
            NSApplicationActivationPolicy::Accessory
        } else {
            NSApplicationActivationPolicy::Regular
        };
        if app.activationPolicy() == policy {
            return false;
        }
        let changed = app.setActivationPolicy(policy);
        if !changed {
            log::warn!("icône du Dock : changement refusé par macOS");
        }
        changed
    }

    /// Vrai si l'application est au premier plan, ni masquée ni réduite dans le Dock.
    pub fn is_frontmost() -> bool {
        app().is_some_and(|app| {
            app.isActive()
                && !app.isHidden()
                && !main_window(&app).is_some_and(|window| window.isMiniaturized())
        })
    }
}

/// L'icône du Dock n'est masquée que si celle de la barre des menus existe :
/// l'app ne doit jamais se retrouver sans icône visible.
fn dock_icon_hidden(setting: bool, tray_available: bool) -> bool {
    setting && tray_available
}

/// Règle d'activation au lancement, avant que l'icône de la barre des menus existe :
/// winit l'applique avant de créer la fenêtre, ce qui évite d'afficher puis de
/// retirer l'icône du Dock. `apply_dock_icon` la corrige si l'icône de la barre échoue.
pub fn launch_hook(hide_dock_icon: bool) -> Option<eframe::EventLoopBuilderHook> {
    #[cfg(target_os = "macos")]
    if hide_dock_icon {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        return Some(Box::new(|builder| {
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }));
    }
    let _ = hide_dock_icon;
    None
}

/// Affiche ou retire l'icône du Dock, sans redémarrage. Changer la règle d'activation
/// peut faire perdre le premier plan à la fenêtre : on le lui rend aussitôt, puis une
/// seconde fois, car macOS peut désactiver l'app après coup.
pub fn apply_dock_icon(ctx: &egui::Context, setting: bool, tray_available: bool) {
    let hidden = dock_icon_hidden(setting, tray_available);
    #[cfg(target_os = "macos")]
    if imp::set_dock_icon_hidden(hidden) {
        log::info!("icône du Dock masquée : {hidden}");
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            imp::bring_to_front_from_any_thread();
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (ctx, hidden);
}

pub fn hide_window(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    {
        let _ = ctx;
        imp::hide();
    }
    #[cfg(not(target_os = "macos"))]
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
}

const WINDOW_OPENED: &str = "window_opened";

/// Vrai une seule fois après chaque demande d'affichage de la fenêtre.
pub fn take_window_opened(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique(WINDOW_OPENED)))
        .is_some()
}

fn mark_window_opened(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(WINDOW_OPENED), true));
}

pub fn show_window(ctx: &egui::Context) {
    mark_window_opened(ctx);
    // Retenir où l'on travaillait, pour y coller l'élément choisi.
    crate::paste::remember_frontmost();
    #[cfg(target_os = "macos")]
    imp::show();
    #[cfg(not(target_os = "macos"))]
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));

    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

/// Affiche la fenêtre, ou la masque si elle est déjà au premier plan (comme CopyQ).
pub fn toggle_window(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    if imp::is_frontmost() {
        hide_window(ctx);
        return;
    }
    show_window(ctx);
}

/// Comme `show_window`, mais utilisable hors du thread principal (ex. socket
/// d'instance unique), sans déplacer la fenêtre.
pub fn show_window_from_any_thread(ctx: &egui::Context) {
    mark_window_opened(ctx);
    crate::paste::remember_frontmost();
    #[cfg(target_os = "macos")]
    imp::bring_to_front_from_any_thread();
    #[cfg(not(target_os = "macos"))]
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));

    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

// Same edges as NSMouseInRect on an unflipped view: the top row reports y == maxY.
// When no screen contains the pointer, use the nearest one.
fn screen_index(pointer: (f64, f64), frames: &[(f64, f64, f64, f64)]) -> Option<usize> {
    let (px, py) = pointer;
    frames
        .iter()
        .position(|&(l, b, w, h)| px >= l && px < l + w && py > b && py <= b + h)
        .or_else(|| {
            let distance = |&(l, b, w, h): &(f64, f64, f64, f64)| {
                let dx = (l - px).max(px - (l + w)).max(0.0);
                let dy = (b - py).max(py - (b + h)).max(0.0);
                dx * dx + dy * dy
            };
            (0..frames.len()).min_by(|&i, &j| distance(&frames[i]).total_cmp(&distance(&frames[j])))
        })
}

// Prefer below the pointer, then above it. The pointer is only a proxy for the
// insertion point; without accessibility data it cannot identify the text field.
fn position(pointer: (f64, f64), size: (f64, f64), visible: (f64, f64, f64, f64)) -> (f64, f64) {
    let (left, bottom, width, height) = visible;
    let x = (pointer.0 + 16.0).clamp(left, (left + width - size.0).max(left));
    let below = pointer.1 - 16.0 - size.1;
    let y = if below >= bottom {
        below
    } else {
        pointer.1 + 16.0
    };
    (x, y.clamp(bottom, (bottom + height - size.1).max(bottom)))
}

#[cfg(test)]
mod dock_tests {
    use super::dock_icon_hidden;

    #[test]
    fn dock_icon_is_hidden_only_when_the_menu_bar_icon_exists() {
        assert!(dock_icon_hidden(true, true));
        assert!(!dock_icon_hidden(true, false), "jamais sans icône visible");
        assert!(!dock_icon_hidden(false, true));
        assert!(!dock_icon_hidden(false, false));
    }
}

#[cfg(test)]
mod placement_tests {
    use super::{position, screen_index};

    #[test]
    fn picks_screen_with_cocoa_mouse_edges_or_nearest() {
        let main = (0.0, 0.0, 1440.0, 900.0);
        let above = (0.0, 900.0, 1920.0, 1080.0);
        let frames = [main, above];
        assert_eq!(screen_index((100.0, 900.0), &[main]), Some(0));
        assert_eq!(screen_index((100.0, 900.0), &frames), Some(0));
        assert_eq!(screen_index((100.0, 900.5), &frames), Some(1));
        assert_eq!(screen_index((100.0, 1980.0), &frames), Some(1));
        assert_eq!(screen_index((1700.0, 500.0), &frames), Some(0));
        assert_eq!(screen_index((100.0, 100.0), &[]), None);
    }

    #[test]
    fn chooses_below_then_above_and_clamps_to_visible_frame() {
        assert_eq!(
            position((200.0, 500.0), (200.0, 150.0), (0.0, 0.0, 800.0, 600.0)),
            (216.0, 334.0)
        );
        assert_eq!(
            position((-10.0, 30.0), (200.0, 150.0), (-800.0, 0.0, 800.0, 600.0)),
            (-200.0, 46.0)
        );
        assert_eq!(
            position((10.0, 10.0), (1000.0, 900.0), (0.0, 0.0, 800.0, 600.0)),
            (0.0, 0.0)
        );
    }
}
