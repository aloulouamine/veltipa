//! Veltipa : gestionnaire d'historique du presse-papiers.

#[macro_use]
mod i18n;

mod app;
mod clipboard;
mod crypto;
mod history;
mod hotkey;
mod icons;
mod keyboard;
mod keychain;
mod logging;
mod login_item;
mod media;
mod paste;
mod pasteboard;
mod platform;
mod settings;
mod single_instance;
mod storage;
mod theme;
mod tray;

use eframe::egui;
use logging::LockExt;
use std::sync::{Arc, Mutex};

fn main() -> eframe::Result<()> {
    if std::env::args().any(|a| a == "--login-item-selftest") {
        std::process::exit(login_item::selftest());
    }
    if std::env::args().any(|a| a == "--keychain-selftest") {
        std::process::exit(keychain::selftest());
    }
    if let Some(pos) = std::env::args().position(|a| a == "--paste-selftest") {
        let text = std::env::args()
            .nth(pos + 1)
            .unwrap_or_else(|| "veltipa".into());
        std::process::exit(paste::selftest(&text));
    }
    if std::env::args().any(|a| a == "--media-selftest") {
        std::process::exit(clipboard::media_selftest());
    }
    logging::init();
    log::info!("lancement au démarrage : {:?}", login_item::status());

    let instance = match single_instance::acquire(&history::data_dir()) {
        single_instance::Instance::Primary(p) => p,
        // Une autre instance tourne : elle vient d'afficher sa fenêtre.
        single_instance::Instance::Secondary => return Ok(()),
    };
    let settings = settings::Settings::load(&settings::default_path());
    let shared = clipboard::Shared::new(
        settings.save_passwords,
        settings.detect_passwords,
        settings.save_images,
    );
    shared.apply_limits(&settings);
    let mut history = history::History::default();
    history.set_limits(settings.limits(), history::now_secs());
    let history = Arc::new(Mutex::new(history));
    // Avant l'ouverture de la base, qui peut attendre une autorisation du trousseau :
    // les copies faites pendant ce temps sont gardées en mémoire.
    let ui_ready = clipboard::spawn_watcher(history.clone(), shared.clone());
    match storage::Store::open(
        storage::default_db_path(),
        Some(history::legacy_json_path()),
        Some(media::images_dir()),
        // La clé n'est demandée au trousseau qu'au premier besoin (mot de passe ou
        // image à chiffrer), et une seule fois pour la base et les images.
        Box::new(keychain::shared_key),
    ) {
        Ok((store, items)) => history.lock_safe().attach_store(store, items),
        // L'app reste utilisable (historique en mémoire seulement) plutôt que de planter.
        Err(e) => log::error!("base indisponible, historique non sauvegardé : {e}"),
    }

    let options = eframe::NativeOptions {
        event_loop_builder: platform::launch_hook(settings.hide_dock_icon),
        viewport: egui::ViewportBuilder::default()
            .with_title("Veltipa")
            .with_inner_size([540.0, 640.0])
            .with_min_inner_size([380.0, 360.0])
            // Barre de titre transparente : le contenu va jusqu'en haut,
            // seuls les trois boutons de fenêtre macOS restent visibles.
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        ..Default::default()
    };

    eframe::run_native(
        "Veltipa",
        options,
        Box::new(move |cc| {
            instance.serve(cc.egui_ctx.clone());
            Ok(Box::new(app::CopyApp::new(
                cc, history, settings, shared, ui_ready,
            )))
        }),
    )
}
