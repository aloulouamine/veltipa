//! Persistance de l'historique et des onglets épinglés dans une base Turso
//! (réécriture de SQLite en Rust, fichier compatible SQLite).
//!
//! Toute la base vit dans un thread dédié : l'interface et la surveillance du
//! presse-papiers lui envoient des commandes par canal. Les copies et suppressions
//! ne bloquent jamais l'appelant ; les onglets et le marquage attendent une réponse
//! sans garder le verrou de l'historique. Tout accès SQL est confiné à ce module, ce
//! qui permet de changer de moteur (rusqlite…) sans toucher au reste.
//!
//! Les mots de passe (`Item::sensitive`) sont chiffrés avant d'être écrits
//! (voir `crypto`) avec une clé obtenue *à la demande* auprès d'un fournisseur
//! (le trousseau macOS en production). Sans clé, un mot de passe n'est jamais
//! écrit en clair : celui de l'historique reste en mémoire seulement, l'épinglage
//! échoue avec une erreur.

use crate::crypto::{self, Cipher, Key};
use crate::history::{Item, ItemKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

/// Plafond de lecture au démarrage ; les limites choisies sont appliquées ensuite.
const LOAD_LIMIT: usize = 100_000;
/// Délai généreux : le trousseau peut demander une autorisation à l'utilisateur.
const OPEN_TIMEOUT: Duration = Duration::from_secs(120);

/// Fournit la clé de chiffrement (appelé au plus une fois, au premier besoin).
pub type KeyProvider = Box<dyn FnMut() -> Result<Key, String> + Send>;

/// Un résultat par remplacement, dans l'ordre demandé.
type Replaced = Vec<Result<(), String>>;

enum Cmd {
    Upsert(Item),
    Replace(Vec<(Item, Item)>, Sender<Replaced>),
    Delete(Item),
    Clear,
    Tabs(Option<TabEdit>, Sender<Result<(u64, Vec<Tab>), String>>),
    CleanupImage(String),
    Shutdown(Sender<()>),
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: i64,
    pub name: String,
    pub items: Vec<PinnedItem>,
    /// Rows kept on disk that the current key cannot decrypt.
    pub locked: usize,
}

#[derive(Clone, Debug)]
pub struct PinnedItem {
    pub id: i64,
    pub item: Item,
}

pub enum TabEdit {
    Add(String),
    Rename(i64, String),
    Delete(i64),
    Pin(i64, Item),
    UpdateItem(i64, Item),
    DeleteItem(i64),
}

/// Poignée vers le thread de la base. Les commandes acquittées attendent hors verrou.
#[derive(Clone)]
pub struct Store {
    tx: Sender<Cmd>,
    clear_text_may_remain: Arc<AtomicBool>,
}

static GLOBAL: OnceLock<Store> = OnceLock::new();
static ENCRYPTION_ERROR: OnceLock<String> = OnceLock::new();
static ENCRYPTED_ROWS: OnceLock<bool> = OnceLock::new();

/// La base ouverte contient-elle des lignes chiffrées ? `None` tant qu'elle n'a pas été lue.
pub fn encrypted_rows() -> Option<bool> {
    ENCRYPTED_ROWS.get().copied()
}

/// Raison pour laquelle le chiffrement est indisponible (trousseau refusé…), le cas échéant.
pub fn encryption_error() -> Option<String> {
    ENCRYPTION_ERROR
        .get()
        .cloned()
        .or_else(crate::keychain::key_error)
}

impl Store {
    /// Acknowledged writes: a failed pin must never look successfully saved.
    #[cfg(test)]
    pub fn tabs(&self, edit: Option<TabEdit>) -> Result<Vec<Tab>, String> {
        self.tabs_versioned(edit).map(|(_, tabs)| tabs)
    }

    pub fn tabs_versioned(&self, edit: Option<TabEdit>) -> Result<(u64, Vec<Tab>), String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Tabs(edit, tx))
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    pub fn cleanup_image(&self, hash: &str) {
        self.send(Cmd::CleanupImage(hash.into()));
    }

    /// Ouvre (ou crée) la base, importe l'ancien `history.json` s'il existe et
    /// renvoie les éléments (déchiffrés), du plus récent au plus ancien.
    pub fn open(
        db_path: PathBuf,
        legacy_json: Option<PathBuf>,
        images_dir: Option<PathBuf>,
        keys: KeyProvider,
    ) -> Result<(Store, Vec<Item>), String> {
        Self::open_within(OPEN_TIMEOUT, db_path, legacy_json, images_dir, keys)
    }

    fn open_within(
        timeout: Duration,
        db_path: PathBuf,
        legacy_json: Option<PathBuf>,
        images_dir: Option<PathBuf>,
        keys: KeyProvider,
    ) -> Result<(Store, Vec<Item>), String> {
        if let Some(dir) = db_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let (tx, rx) = mpsc::channel::<Cmd>();
        // Sans tampon : l'envoi échoue si l'ouverture a été abandonnée entre-temps.
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<Vec<Item>, String>>(0);
        let clear_text_may_remain = Arc::new(AtomicBool::new(false));
        let flag = clear_text_may_remain.clone();
        thread::Builder::new()
            .name("storage".into())
            .spawn(move || worker(db_path, legacy_json, images_dir, keys, flag, rx, ready_tx))
            .map_err(|e| e.to_string())?;
        let items = ready_rx
            .recv_timeout(timeout)
            .map_err(|_| "la base ne répond pas".to_string())??;
        // Le canal se ferme une fois le dossier des images nettoyé.
        let _ = ready_rx.recv();
        let store = Store {
            tx,
            clear_text_may_remain,
        };
        let _ = GLOBAL.set(store.clone());
        Ok((store, items))
    }

    pub fn upsert(&self, item: &Item) {
        self.send(Cmd::Upsert(item.clone()));
    }

    /// Vrai si un texte masqué peut subsister en clair dans les fichiers de la base :
    /// nettoyage échoué, ou ligne en clair gardée faute de pouvoir la chiffrer.
    pub fn clear_text_may_remain(&self) -> bool {
        self.clear_text_may_remain.load(Ordering::Relaxed)
    }

    /// Same content, stored differently (marked or unmarked): its image files are kept.
    /// Enqueue while holding the history lock, then wait after releasing it.
    pub fn replace_pending(&self, pairs: Vec<(Item, Item)>) -> Result<Receiver<Replaced>, String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Cmd::Replace(pairs, tx))
            .map_err(|e| e.to_string())?;
        Ok(rx)
    }

    pub fn delete(&self, item: &Item) {
        self.send(Cmd::Delete(item.clone()));
    }

    pub fn clear(&self) {
        self.send(Cmd::Clear);
    }

    /// Le fil de la base ne s'arrête qu'à la fermeture ou sur une panique (journalisée) :
    /// une écriture perdue ensuite est signalée plutôt que passée sous silence.
    fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_err() {
            log::error!("base arrêtée : modification non enregistrée");
        }
    }

    /// Termine les écritures, ferme la base et arrête le thread.
    pub fn close(&self, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(Cmd::Shutdown(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

/// À appeler avant de quitter l'application : écrit tout et ferme la base.
pub fn close_global() {
    if let Some(store) = GLOBAL.get() {
        if !store.close(Duration::from_secs(2)) {
            log::warn!("écritures en attente non confirmées à la fermeture");
        }
    }
}

pub fn default_db_path() -> PathBuf {
    crate::history::data_dir().join("history.db")
}

/// Vrai si des images peuvent n'être citées que par un ancien historique non importé.
fn legacy_import_incomplete(json: &Path) -> bool {
    json.with_extension("json.incomplete").exists()
        || (json.exists() && crate::history::read_legacy_json(json).is_none())
}

fn worker(
    db_path: PathBuf,
    legacy_json: Option<PathBuf>,
    images_dir: Option<PathBuf>,
    keys: KeyProvider,
    clear_text_may_remain: Arc<AtomicBool>,
    rx: Receiver<Cmd>,
    ready: SyncSender<Result<Vec<Item>, String>>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
            return;
        }
    };
    let mut db = match rt.block_on(Db::open(&db_path, keys)) {
        Ok(db) => db,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    db.clear_text_may_remain = clear_text_may_remain;
    match rt.block_on(db.has_encrypted_rows()) {
        Ok(found) => {
            let _ = ENCRYPTED_ROWS.set(found);
        }
        Err(e) => log::warn!("détection des données chiffrées impossible : {e}"),
    }
    match rt.block_on(db.load_initial(&db_path, legacy_json.as_deref())) {
        Ok(items) => {
            if ready.send(Ok(items)).is_err() {
                log::warn!("ouverture de la base abandonnée : images de la session conservées");
                return;
            }
            // Before the watcher starts writing files, recover deferred cleanup
            // and interrupted pin copies. Each folder has independent ownership.
            if legacy_json.as_deref().is_some_and(legacy_import_incomplete) {
                log::warn!(
                    "images conservées : l'ancien historique n'a pas été entièrement importé"
                );
            } else if let Some(dir) = &images_dir {
                rt.block_on(db.sweep_images(dir, &["items"]));
            }
            drop(ready);
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    }
    rt.block_on(db.scrub_if_pending());
    // Pinned secrets may prompt for the key. History is already available so
    // the UI and watcher can start; only this worker writes pinned files.
    if let Some(dir) = &images_dir {
        rt.block_on(db.sweep_images(&crate::media::pinned_dir(dir), &["pinned_items"]));
    }
    let mut shutdown_ack = None;
    let mut tabs_revision = 0;
    for cmd in rx.iter() {
        let result = match cmd {
            Cmd::Upsert(item) => rt.block_on(db.upsert(&item)),
            Cmd::Replace(pairs, ack) => {
                let mut results = Vec::with_capacity(pairs.len());
                for (old, new) in &pairs {
                    results.push(rt.block_on(db.upsert_replacing(new, Some(old))));
                }
                let _ = ack.send(results);
                Ok(())
            }
            Cmd::Delete(item) => {
                let r = rt.block_on(db.delete(&item)).map(|_| ());
                if r.is_ok() && item.kind == ItemKind::Image {
                    if let Some(dir) = &images_dir {
                        rt.block_on(db.release_images(dir, [item.text]));
                    }
                }
                r
            }
            Cmd::Clear => {
                let r = rt.block_on(db.exec("DELETE FROM items"));
                if r.is_ok() {
                    if let Some(dir) = &images_dir {
                        rt.block_on(db.sweep_images(dir, &["items"]));
                    }
                }
                r
            }
            Cmd::Tabs(edit, ack) => {
                let result = rt.block_on(async {
                    if let Some(edit) = edit {
                        // The chooser may outlive the history entry (expiry/eviction).
                        // Do not save an image whose last owner already released it.
                        if let TabEdit::Pin(_, item) = &edit {
                            if item.kind == ItemKind::Image {
                                let (hashes, _) = db.image_refs(&["items"]).await?;
                                let incomplete = images_dir.as_ref().is_some_and(|dir| {
                                    !crate::media::full_path(dir, &item.text).is_file()
                                        || !crate::media::thumb_path(dir, &item.text).is_file()
                                });
                                if !hashes.contains(&item.text) || incomplete {
                                    return Err(t!("row.missing").into());
                                }
                                if let Some(dir) = &images_dir {
                                    if let Err(e) = crate::media::copy_to_pinned(dir, &item.text) {
                                        db.sweep_images(&crate::media::pinned_dir(dir), &["pinned_items"]).await;
                                        return Err(e);
                                    }
                                }
                            }
                        }
                        let result = db.edit_tab(edit).await;
                        if let Some(dir) = &images_dir {
                            db.sweep_images(&crate::media::pinned_dir(dir), &["pinned_items"]).await;
                        }
                        result?;
                    }
                    let tabs = db.tabs().await?;
                    let locked: usize = tabs.iter().map(|t| t.locked).sum();
                    if locked > 0 {
                        log::warn!("{locked} élément(s) épinglé(s) non déchiffrable(s) (clé absente ou différente) : conservés");
                    }
                    tabs_revision += 1;
                    Ok((tabs_revision, tabs))
                });
                let _ = ack.send(result);
                Ok(())
            }
            Cmd::CleanupImage(hash) => {
                if let Some(dir) = &images_dir {
                    rt.block_on(db.release_images(dir, [hash]));
                }
                Ok(())
            }
            Cmd::Shutdown(ack) => {
                shutdown_ack = Some(ack);
                break;
            }
        };
        if let Err(e) = result {
            log::error!("écriture en base échouée : {e}");
        }
        rt.block_on(db.scrub_if_pending());
    }
    drop(db);
    drop(rt);
    if let Some(ack) = shutdown_ack {
        let _ = ack.send(());
    }
}

struct Db {
    conn: turso::Connection,
    keys: KeyProvider,
    /// Résultat mis en cache : on ne redemande pas la clé (ni l'autorisation) à chaque fois.
    cipher: Option<Result<Cipher, String>>,
    /// Copie en mémoire de la table `pending_scrub` : du texte en clair a été
    /// remplacé et la base n'a pas encore été reconstruite.
    scrub_pending: bool,
    /// La ligne en clair d'un élément masqué a été gardée faute de pouvoir la chiffrer.
    clear_row_kept: bool,
    clear_text_may_remain: Arc<AtomicBool>,
}

/// Ligne brute lue en base.
struct Row {
    id: i64,
    text: String,
    copied_at: u64,
    sensitive: bool,
    kind: ItemKind,
    meta: String,
}

impl Db {
    async fn open(path: &Path, keys: KeyProvider) -> Result<Db, String> {
        let path_str = path.to_str().ok_or("chemin de base non UTF-8")?;
        let database = turso::Builder::new_local(path_str)
            // Rebuild free/overflow pages when formerly plain text becomes secret.
            .experimental_vacuum(true)
            .build()
            .await
            .map_err(|e| format!("ouverture de {path_str} : {e}"))?;
        let conn = database.connect().map_err(|e| e.to_string())?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS items (
                id INTEGER PRIMARY KEY,
                text TEXT NOT NULL,
                copied_at INTEGER NOT NULL,
                sensitive INTEGER NOT NULL DEFAULT 0,
                fingerprint TEXT,
                kind TEXT NOT NULL DEFAULT 'text',
                meta TEXT NOT NULL DEFAULT ''
            )",
            (),
        )
        .await
        .map_err(|e| format!("création du schéma : {e}"))?;
        let mut db = Db {
            conn,
            keys,
            cipher: None,
            scrub_pending: false,
            clear_row_kept: false,
            clear_text_may_remain: Arc::default(),
        };
        db.add_column_if_missing("sensitive", "INTEGER NOT NULL DEFAULT 0")
            .await?;
        db.add_column_if_missing("fingerprint", "TEXT").await?;
        db.add_column_if_missing("kind", "TEXT NOT NULL DEFAULT 'text'")
            .await?;
        db.add_column_if_missing("meta", "TEXT NOT NULL DEFAULT ''")
            .await?;
        db.exec("CREATE TABLE IF NOT EXISTS tabs (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL)").await?;
        db.exec(
            "CREATE TABLE IF NOT EXISTS pinned_items (
            id INTEGER PRIMARY KEY AUTOINCREMENT, tab_id INTEGER NOT NULL,
            text TEXT NOT NULL, copied_at INTEGER NOT NULL,
            sensitive INTEGER NOT NULL, kind TEXT NOT NULL, meta TEXT NOT NULL
        )",
        )
        .await?;
        db.exec("CREATE INDEX IF NOT EXISTS pinned_items_tab ON pinned_items (tab_id, id)")
            .await?;
        db.exec("CREATE TABLE IF NOT EXISTS pending_scrub (id INTEGER PRIMARY KEY)")
            .await?;
        db.scrub_pending = db.has_pending_scrub().await?;
        Ok(db)
    }

    async fn has_pending_scrub(&self) -> Result<bool, String> {
        let mut rows = self
            .conn
            .query("SELECT id FROM pending_scrub LIMIT 1", ())
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.next().await.map_err(|e| e.to_string())?.is_some())
    }

    /// À écrire dans la même transaction que le remplacement du texte en clair.
    async fn record_pending_scrub(&self) -> Result<(), String> {
        self.exec("INSERT OR IGNORE INTO pending_scrub (id) VALUES (1)")
            .await
    }

    /// Reconstruit la base si du texte en clair a été remplacé. Un échec ne remet pas
    /// en cause les écritures validées : il est signalé, puis retenté.
    async fn scrub_if_pending(&mut self) {
        if !self.scrub_pending {
            return;
        }
        let result = match self.scrub_plaintext().await {
            Ok(()) => self.exec("DELETE FROM pending_scrub").await,
            Err(e) => Err(e),
        };
        if let Err(e) = &result {
            log::warn!(
                "ancien texte en clair peut-être encore présent, nettoyage à retenter : {e}"
            );
        }
        self.scrub_pending = result.is_err();
        self.clear_text_may_remain
            .store(result.is_err() || self.clear_row_kept, Ordering::Relaxed);
    }

    fn report_clear_row_kept(&mut self) {
        self.clear_row_kept = true;
        self.clear_text_may_remain.store(true, Ordering::Relaxed);
    }

    async fn has_clear_row(&self, item: &Item) -> Result<bool, String> {
        let mut rows = self
            .conn
            .query(
                "SELECT id FROM items WHERE text = ?1 AND kind = ?2 LIMIT 1",
                [item.text.as_str(), item.kind.as_str()],
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.next().await.map_err(|e| e.to_string())?.is_some())
    }

    async fn exec(&self, sql: &str) -> Result<(), String> {
        self.conn
            .execute(sql, ())
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    async fn has_encrypted_rows(&self) -> Result<bool, String> {
        let sql = format!(
            "SELECT 1 FROM (SELECT text FROM items UNION ALL SELECT text FROM pinned_items)
             WHERE substr(text, 1, {}) = ?1 LIMIT 1",
            crypto::PREFIX.len(),
        );
        let mut rows = self
            .conn
            .query(&sql, [crypto::PREFIX])
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.next().await.map_err(|e| e.to_string())?.is_some())
    }

    /// Plain hashes of the images referenced by `tables`, and how many references
    /// could not be read (missing or different key).
    async fn image_refs(&mut self, tables: &[&str]) -> Result<(HashSet<String>, usize), String> {
        let mut stored = Vec::new();
        let mut unreadable = 0;
        for table in tables {
            let mut rows = self
                .conn
                .query(
                    &format!("SELECT text FROM {table} WHERE kind = 'image'"),
                    (),
                )
                .await
                .map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().await.map_err(|e| e.to_string())? {
                match row.get_value(0) {
                    Ok(turso::Value::Text(text)) => stored.push(text),
                    _ => unreadable += 1,
                }
            }
        }
        let mut hashes = HashSet::new();
        for text in stored {
            if !crypto::is_encrypted(&text) {
                hashes.insert(text);
                continue;
            }
            match self.cipher().and_then(|c| c.decrypt(&text)) {
                Ok(hash) => {
                    hashes.insert(hash);
                }
                Err(_) => unreadable += 1,
            }
        }
        Ok((hashes, unreadable))
    }

    /// History files are owned only by history; pins have their own directory.
    async fn release_images(&mut self, dir: &Path, hashes: impl IntoIterator<Item = String>) {
        match self.image_refs(&["items"]).await {
            Ok((owned, unreadable)) => {
                for hash in hashes.into_iter().filter(|h| !owned.contains(h)) {
                    if unreadable == 0 {
                        crate::media::remove(dir, &hash);
                    } else {
                        log::warn!(
                            "image {hash} conservée : {unreadable} référence(s) illisible(s)"
                        );
                    }
                }
            }
            Err(e) => log::warn!("images conservées, références illisibles : {e}"),
        }
    }

    /// Sweep only when every reference belonging to this directory is readable.
    async fn sweep_images(&mut self, dir: &Path, tables: &[&str]) {
        match self.image_refs(tables).await {
            Ok((pinned, 0)) => crate::media::remove_except(dir, &pinned),
            Ok((_, unreadable)) => {
                log::warn!("images conservées : {unreadable} image(s) épinglée(s) illisible(s)")
            }
            Err(e) => log::warn!("images conservées, références illisibles : {e}"),
        }
    }

    async fn tabs(&mut self) -> Result<Vec<Tab>, String> {
        let mut rows = self
            .conn
            .query("SELECT id, name FROM tabs ORDER BY id", ())
            .await
            .map_err(|e| e.to_string())?;
        let mut tabs = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| e.to_string())? {
            if let (Ok(turso::Value::Integer(id)), Ok(turso::Value::Text(name))) =
                (row.get_value(0), row.get_value(1))
            {
                tabs.push(Tab {
                    id,
                    name,
                    items: Vec::new(),
                    locked: 0,
                });
            }
        }
        drop(rows);
        for tab in &mut tabs {
            let mut rows = self.conn.query(
                &format!("SELECT id, text, copied_at, sensitive, kind, meta FROM pinned_items WHERE tab_id = {} ORDER BY id", tab.id), ()
            ).await.map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().await.map_err(|e| e.to_string())? {
                let int = |i| match row.get_value(i) {
                    Ok(turso::Value::Integer(v)) => v,
                    _ => 0,
                };
                let text = |i| match row.get_value(i) {
                    Ok(turso::Value::Text(v)) => v,
                    _ => String::new(),
                };
                let stored = text(1);
                let plain = if crypto::is_encrypted(&stored) {
                    match self.cipher().and_then(|c| c.decrypt(&stored)) {
                        Ok(plain) => plain,
                        Err(_) => {
                            tab.locked += 1; // Keep inaccessible rows on disk.
                            continue;
                        }
                    }
                } else {
                    stored
                };
                tab.items.push(PinnedItem {
                    id: int(0),
                    item: Item {
                        text: plain,
                        copied_at: int(2).max(0) as u64,
                        sensitive: int(3) != 0,
                        kind: ItemKind::parse(&text(4)),
                        meta: text(5),
                        ..Default::default()
                    },
                });
            }
        }
        Ok(tabs)
    }

    async fn write_pin(
        &mut self,
        tab: i64,
        old: Option<&PinnedItem>,
        item: &Item,
    ) -> Result<(), String> {
        let stored = if item.sensitive {
            self.cipher()?.encrypt(&item.text)?
        } else {
            item.text.clone()
        };
        let sql = match old {
            Some(PinnedItem { id, .. }) => format!("UPDATE pinned_items SET text = ?1, copied_at = {}, sensitive = {}, kind = ?2, meta = ?3 WHERE id = {id}", item.copied_at, i32::from(item.sensitive)),
            None => format!("INSERT INTO pinned_items (tab_id, text, copied_at, sensitive, kind, meta) VALUES ({tab}, ?1, {}, {}, ?2, ?3)", item.copied_at, i32::from(item.sensitive)),
        };
        let hides_clear_text = item.sensitive && old.is_some_and(|p| !p.item.sensitive);
        self.exec("BEGIN").await?;
        let result = async {
            self.conn
                .execute(
                    &sql,
                    [stored.as_str(), item.kind.as_str(), item.meta.as_str()],
                )
                .await
                .map_err(|e| e.to_string())?;
            if hides_clear_text {
                self.record_pending_scrub().await?;
            }
            Ok(())
        }
        .await;
        self.exec(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
            .await?;
        self.scrub_pending |= result.is_ok() && hides_clear_text;
        result
    }

    async fn scrub_plaintext(&self) -> Result<(), String> {
        self.exec("VACUUM").await?;
        self.checkpoint().await
    }

    async fn checkpoint(&self) -> Result<(), String> {
        let mut rows = self
            .conn
            .query("PRAGMA wal_checkpoint(TRUNCATE)", ())
            .await
            .map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().await.map_err(|e| e.to_string())? {
            if !matches!(row.get_value(0), Ok(turso::Value::Integer(0))) {
                return Err("database checkpoint busy".into());
            }
        }
        Ok(())
    }

    async fn edit_tab(&mut self, edit: TabEdit) -> Result<(), String> {
        match edit {
            TabEdit::Add(name) | TabEdit::Rename(_, name) if name.trim().is_empty() => {
                Err(t!("tabs.empty_name").into())
            }
            TabEdit::Add(name) => {
                self.conn
                    .execute("INSERT INTO tabs (name) VALUES (?1)", [name])
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(())
            }
            TabEdit::Rename(id, name) => {
                self.conn
                    .execute(
                        &format!("UPDATE tabs SET name = ?1 WHERE id = {id}"),
                        [name],
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(())
            }
            TabEdit::Delete(id) => {
                self.exec("BEGIN").await?;
                let result = async {
                    self.exec(&format!("DELETE FROM pinned_items WHERE tab_id = {id}"))
                        .await?;
                    self.exec(&format!("DELETE FROM tabs WHERE id = {id}"))
                        .await
                }
                .await;
                self.exec(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
                    .await?;
                result
            }
            TabEdit::Pin(tab_id, mut item) => {
                let tabs = self.tabs().await?;
                let tab = tabs.iter().find(|t| t.id == tab_id).ok_or("missing tab")?;
                if let Some(old) = tab
                    .items
                    .iter()
                    .find(|p| p.item.kind == item.kind && p.item.text == item.text)
                {
                    if item.sensitive && !old.item.sensitive {
                        item.copied_at = old.item.copied_at;
                        self.write_pin(tab_id, Some(old), &item).await?;
                    }
                    return Ok(());
                }
                self.write_pin(tab_id, None, &item).await
            }
            TabEdit::UpdateItem(id, item) => {
                let tabs = self.tabs().await?;
                let (tab, old) = tabs
                    .iter()
                    .find_map(|t| Some((t, t.items.iter().find(|p| p.id == id)?)))
                    .ok_or("missing item")?;
                if tab
                    .items
                    .iter()
                    .any(|p| p.id != id && p.item.kind == item.kind && p.item.text == item.text)
                {
                    return Err(t!("tabs.duplicate").into());
                }
                self.write_pin(tab.id, Some(old), &item).await
            }
            TabEdit::DeleteItem(id) => {
                self.exec(&format!("DELETE FROM pinned_items WHERE id = {id}"))
                    .await
            }
        }
    }

    /// Bases créées par une version antérieure : ajoute la colonne manquante.
    async fn add_column_if_missing(&self, column: &str, decl: &str) -> Result<(), String> {
        let probe = format!("SELECT {column} FROM items LIMIT 1");
        if self.conn.query(&probe, ()).await.is_ok() {
            return Ok(());
        }
        self.exec(&format!("ALTER TABLE items ADD COLUMN {column} {decl}"))
            .await
            .map_err(|e| format!("mise à jour du schéma ({column}) : {e}"))?;
        log::info!("schéma mis à jour : colonne « {column} » ajoutée");
        Ok(())
    }

    /// Chiffreur, créé au premier besoin (accès au trousseau).
    fn cipher(&mut self) -> Result<&Cipher, String> {
        if self.cipher.is_none() {
            let result = (self.keys)().map(|k| Cipher::new(&k));
            if let Err(e) = &result {
                log::error!("chiffrement indisponible : {e}");
                let _ = ENCRYPTION_ERROR.set(e.clone());
            }
            self.cipher = Some(result);
        }
        match self.cipher.as_ref() {
            Some(Ok(c)) => Ok(c),
            Some(Err(e)) => Err(e.clone()),
            None => unreachable!(),
        }
    }

    async fn load_initial(
        &mut self,
        path: &Path,
        legacy_json: Option<&Path>,
    ) -> Result<Vec<Item>, String> {
        let mut items = self.load().await?;
        if items.is_empty() {
            if let Some(json) = legacy_json {
                if self.migrate_json(json).await? > 0 {
                    items = self.load().await?;
                }
            }
        }
        log::info!(
            "base ouverte : {} éléments ({})",
            items.len(),
            path.display()
        );
        Ok(items)
    }

    async fn rows(&self) -> Result<Vec<Row>, String> {
        let sql = format!(
            "SELECT id, text, copied_at, sensitive, kind, meta FROM items ORDER BY copied_at DESC, id DESC LIMIT {LOAD_LIMIT}"
        );
        let mut rows = self.conn.query(&sql, ()).await.map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| e.to_string())? {
            let int = |i: usize| match row.get_value(i) {
                Ok(turso::Value::Integer(v)) => Some(v),
                _ => None,
            };
            let text_at = |i: usize| match row.get_value(i) {
                Ok(turso::Value::Text(t)) => Some(t),
                _ => None,
            };
            let Some(text) = text_at(1) else { continue };
            out.push(Row {
                id: int(0).unwrap_or(0),
                text,
                copied_at: int(2).unwrap_or(0).max(0) as u64,
                sensitive: int(3).unwrap_or(0) != 0,
                kind: ItemKind::parse(text_at(4).as_deref().unwrap_or("text")),
                meta: text_at(5).unwrap_or_default(),
            });
        }
        Ok(out)
    }

    /// Charge les éléments, déchiffre les mots de passe et chiffre ceux qu'une
    /// version précédente avait stockés en clair.
    async fn load(&mut self) -> Result<Vec<Item>, String> {
        let mut items = Vec::new();
        let mut undecryptable = 0;
        let mut upgraded = 0;
        for row in self.rows().await? {
            let text = if crypto::is_encrypted(&row.text) {
                match self.cipher().and_then(|c| c.decrypt(&row.text)) {
                    Ok(plain) => plain,
                    Err(_) => {
                        undecryptable += 1;
                        continue;
                    }
                }
            } else {
                if row.sensitive {
                    // Mot de passe en clair d'une version antérieure : on le chiffre.
                    let sealed = self
                        .cipher()
                        .and_then(|c| Ok((c.encrypt(&row.text)?, c.fingerprint(&row.text))));
                    if let Ok((enc, fp)) = sealed {
                        if !self.scrub_pending {
                            self.record_pending_scrub().await?;
                            self.scrub_pending = true;
                        }
                        let sql = format!(
                            "UPDATE items SET text = ?1, fingerprint = ?2 WHERE id = {}",
                            row.id
                        );
                        self.conn
                            .execute(&sql, [enc.as_str(), fp.as_str()])
                            .await
                            .map_err(|e| e.to_string())?;
                        upgraded += 1;
                    } else {
                        self.report_clear_row_kept();
                    }
                }
                row.text
            };
            items.push(Item {
                text,
                copied_at: row.copied_at,
                sensitive: row.sensitive,
                kind: row.kind,
                meta: row.meta,
                ..Default::default()
            });
        }
        if upgraded > 0 {
            log::info!("{upgraded} mot(s) de passe stocké(s) en clair désormais chiffré(s)");
        }
        if undecryptable > 0 {
            log::warn!("{undecryptable} mot(s) de passe non déchiffrable(s) (clé absente ou différente) : masqués");
        }
        Ok(items)
    }

    async fn upsert(&mut self, item: &Item) -> Result<(), String> {
        let result = self.upsert_replacing(item, None).await;
        if result.is_err() && item.sensitive && self.has_clear_row(item).await.unwrap_or(true) {
            self.report_clear_row_kept();
        }
        if item.sensitive {
            return result.map_err(|e| format!("mot de passe gardé en mémoire seulement : {e}"));
        }
        result
    }

    async fn upsert_replacing(&mut self, item: &Item, old: Option<&Item>) -> Result<(), String> {
        // Préparer la ligne : chiffrée pour un mot de passe, en clair sinon.
        let (stored, fingerprint) = if item.sensitive {
            let c = self.cipher()?;
            (c.encrypt(&item.text)?, Some(c.fingerprint(&item.text)))
        } else {
            (item.text.clone(), None)
        };

        // Supprimer puis réinsérer : l'élément prend un nouvel id, donc remonte en tête.
        self.exec("BEGIN").await?;
        let result = async {
            let mut clear_rows = 0;
            if let Some(old) = old {
                clear_rows += self.delete(old).await?;
            } else if !item.sensitive {
                // A newer copy can follow a pending mark before its UI result.
                self.delete(item).await?;
            }
            match &fingerprint {
                Some(fp) => {
                    self.conn
                        .execute("DELETE FROM items WHERE fingerprint = ?1", [fp.as_str()])
                        .await
                        .map_err(|e| e.to_string())?;
                    // Ancienne copie en clair du même texte (avant qu'il soit marqué).
                    clear_rows += self
                        .conn
                        .execute("DELETE FROM items WHERE text = ?1", [item.text.as_str()])
                        .await
                        .map_err(|e| e.to_string())?;
                    // copied_at est un entier que nous contrôlons : pas d'injection.
                    let sql = format!(
                        "INSERT INTO items (text, copied_at, sensitive, fingerprint, kind, meta) \
                         VALUES (?1, {}, 1, ?2, ?3, ?4)",
                        item.copied_at as i64
                    );
                    self.conn
                        .execute(&sql, [stored.as_str(), fp.as_str(), item.kind.as_str(), item.meta.as_str()])
                        .await
                        .map_err(|e| e.to_string())?;
                }
                None => {
                    self.conn
                        .execute(
                            "DELETE FROM items WHERE text = ?1 AND kind = ?2",
                            [stored.as_str(), item.kind.as_str()],
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    let sql = format!(
                        "INSERT INTO items (text, copied_at, sensitive, kind, meta) VALUES (?1, {}, 0, ?2, ?3)",
                        item.copied_at as i64
                    );
                    self.conn
                        .execute(&sql, [stored.as_str(), item.kind.as_str(), item.meta.as_str()])
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
            let hides_clear_text = item.sensitive && clear_rows > 0;
            if hides_clear_text {
                self.record_pending_scrub().await?;
            }
            Ok::<bool, String>(hides_clear_text)
        }
        .await;
        self.exec(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
            .await?;
        self.scrub_pending |= result?;
        Ok(())
    }

    /// Renvoie le nombre de lignes en clair supprimées.
    async fn delete(&mut self, item: &Item) -> Result<u64, String> {
        if item.sensitive || matches!(&self.cipher, Some(Ok(_))) {
            if let Ok(fp) = self.cipher().map(|c| c.fingerprint(&item.text)) {
                self.conn
                    .execute("DELETE FROM items WHERE fingerprint = ?1", [fp.as_str()])
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        // Éléments ordinaires, ou mot de passe resté en clair (version antérieure).
        self.conn
            .execute(
                "DELETE FROM items WHERE text = ?1 AND kind = ?2",
                [item.text.as_str(), item.kind.as_str()],
            )
            .await
            .map_err(|e| e.to_string())
    }

    /// Importe l'ancien fichier JSON (du plus ancien au plus récent), puis le renomme :
    /// `.migrated` si chaque élément a été enregistré, `.incomplete` sinon.
    async fn migrate_json(&mut self, json: &Path) -> Result<usize, String> {
        let Some(mut legacy) = crate::history::read_legacy_json(json) else {
            return Ok(0);
        };
        legacy.reverse();
        let mut imported = 0;
        for item in &legacy {
            match self.upsert(item).await {
                Ok(()) => imported += 1,
                Err(e) => log::warn!("élément non importé : {e}"),
            }
        }
        let extension = if imported == legacy.len() {
            "json.migrated"
        } else {
            "json.incomplete"
        };
        let mut done = json.with_extension(extension);
        let mut copy = 1;
        while done.exists() {
            done = json.with_extension(format!("{extension}.{copy}"));
            copy += 1;
        }
        if let Err(e) = std::fs::rename(json, &done) {
            log::warn!("migration faite mais {} non renommé : {e}", json.display());
        }
        log::info!(
            "{imported}/{} éléments importés depuis {}",
            legacy.len(),
            json.display()
        );
        Ok(imported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::logging::LockExt;
    use std::sync::Mutex;

    fn shared_history(store: &Store, items: Vec<Item>) -> Arc<Mutex<History>> {
        Arc::new(Mutex::new(History::with_store(store.clone(), items)))
    }

    fn mark_first(history: &Arc<Mutex<History>>, sensitive: bool) -> Result<bool, String> {
        let first = history.lock_safe().items()[0].clone();
        History::set_sensitive_shared(history, &first, sensitive)
    }

    #[test]
    fn abandoned_open_keeps_the_images_of_the_running_session() {
        let dir = temp_dir("abandoned-open");
        let path = dir.join("h.db");
        let images = dir.join("images");
        let k = [6; 32];
        let (store, _) = Store::open(path.clone(), None, None, keys(k)).unwrap();
        store.upsert(&secret("protected", 1));
        store.close(Duration::from_secs(5));

        let (answer_tx, answer_rx) = mpsc::channel::<()>();
        let (alive_tx, alive_rx) = mpsc::channel::<()>();
        let opened = Store::open_within(
            Duration::from_millis(50),
            path,
            None,
            Some(images.clone()),
            Box::new(move || {
                let _worker_alive = &alive_tx;
                answer_rx.recv().unwrap();
                Ok(k)
            }),
        );
        assert!(opened.is_err());
        let saved = crate::media::save_rgba(&images, 4, 4, vec![3; 64], &Cipher::new(&k)).unwrap();
        answer_tx.send(()).unwrap();
        assert_eq!(
            alive_rx.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Disconnected),
            "the abandoned worker must stop"
        );
        assert!(crate::media::full_path(&images, &saved.hash).is_file());
        assert!(crate::media::thumb_path(&images, &saved.hash).is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn startup_sweep_keeps_a_referenced_plain_image_until_encryption() {
        let dir = temp_dir("referenced-legacy-image");
        let path = dir.join("h.db");
        let images = dir.join("images");
        let legacy = images.join("legacy.png");
        let json = dir.join("history.json");
        std::fs::create_dir_all(&images).unwrap();
        image::RgbaImage::from_raw(4, 2, vec![17; 32])
            .unwrap()
            .save(&legacy)
            .unwrap();
        std::fs::write(
            &json,
            serde_json::json!({
                "version": 1,
                "items": [{
                    "text": "legacy",
                    "copied_at": 1,
                    "sensitive": false,
                    "kind": "image",
                    "meta": "4 × 2"
                }]
            })
            .to_string(),
        )
        .unwrap();

        let key = [6; 32];
        let (store, items) =
            Store::open(path, Some(json), Some(images.clone()), keys(key)).unwrap();
        store.tabs(None).unwrap(); // barrier: the startup sweep has completed
        assert_eq!(items.len(), 1);
        assert!(
            legacy.is_file(),
            "the sweep must keep a referenced clear image"
        );

        let cipher = Cipher::new(&key);
        assert_eq!(crate::media::migrate_plain(&images, &cipher), 1);
        assert!(
            !legacy.exists(),
            "the clear image is removed after encryption"
        );
        let (width, height, _) =
            crate::media::load_rgba(&images, "legacy", crate::media::Variant::Full, &cipher)
                .unwrap();
        assert_eq!(
            (width, height),
            (4, 2),
            "the encrypted image remains readable"
        );

        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn startup_recovers_deferred_image_cleanup_only_with_readable_references() {
        let dir = temp_dir("deferred-cleanup");
        let path = dir.join("h.db");
        let images = dir.join("images");
        let k = [6; 32];
        let (store, _) = Store::open(path.clone(), None, Some(images.clone()), keys(k)).unwrap();
        let save = |shade, sensitive| {
            let saved =
                crate::media::save_rgba(&images, 4, 4, vec![shade; 64], &Cipher::new(&k)).unwrap();
            Item {
                text: saved.hash,
                kind: ItemKind::Image,
                sensitive,
                ..Default::default()
            }
        };
        let protected = save(1, true);
        let deleted = save(2, false);
        store.upsert(&protected);
        store.upsert(&deleted);
        let tab = store.tabs(Some(TabEdit::Add("Protected".into()))).unwrap()[0].id;
        store
            .tabs(Some(TabEdit::Pin(tab, protected.clone())))
            .unwrap();
        store.close(Duration::from_secs(5));
        let pinned = crate::media::pinned_dir(&images);
        let orphan = crate::media::full_path(&pinned, "interrupted-copy");
        std::fs::write(&orphan, b"encrypted partial copy").unwrap();
        let (store, _) = Store::open(
            path.clone(),
            None,
            Some(images.clone()),
            Box::new(|| Err("refused".into())),
        )
        .unwrap();
        store.delete(&deleted);
        store.close(Duration::from_secs(5));
        let deleted_file = crate::media::full_path(&images, &deleted.text);
        assert!(deleted_file.exists());
        assert!(orphan.exists(), "unreadable pins prevent sweeping");
        let (store, _) =
            Store::open(path.clone(), None, Some(images.clone()), keys([5; 32])).unwrap();
        assert!(
            deleted_file.exists(),
            "wrong key also preserves every unknown reference"
        );
        assert!(orphan.exists());
        store.close(Duration::from_secs(5));
        let (store, _) = Store::open(path, None, Some(images.clone()), keys(k)).unwrap();
        store.tabs(None).unwrap(); // pinned startup cleanup runs after history becomes available
        assert!(
            !deleted_file.exists(),
            "startup catches up after key access returns"
        );
        assert!(!orphan.exists(), "interrupted pinned copies are swept too");
        assert!(crate::media::full_path(&images, &protected.text).exists());
        assert!(crate::media::full_path(&pinned, &protected.text).exists());
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_image_copy_never_commits_a_pin() {
        let dir = temp_dir("failed-pin-copy");
        let images = dir.join("images");
        let pinned = dir.join("pinned-images");
        let (store, _) =
            Store::open(dir.join("h.db"), None, Some(images.clone()), keys([9; 32])).unwrap();
        let saved =
            crate::media::save_rgba(&images, 4, 4, vec![7; 64], &Cipher::new(&[9; 32])).unwrap();
        let item = Item {
            text: saved.hash.clone(),
            kind: ItemKind::Image,
            ..Default::default()
        };
        store.upsert(&item);
        let tab = store.tabs(Some(TabEdit::Add("Pins".into()))).unwrap()[0].id;
        // Full copy succeeds, thumbnail rename fails (simulates interrupted/failed pair).
        let blocked = crate::media::thumb_path(&pinned, &saved.hash);
        std::fs::create_dir_all(&blocked).unwrap();
        assert!(store.tabs(Some(TabEdit::Pin(tab, item.clone()))).is_err());
        assert!(store.tabs(None).unwrap()[0].items.is_empty());
        assert!(!crate::media::full_path(&pinned, &saved.hash).exists());
        std::fs::remove_dir(blocked).unwrap();
        store.tabs(Some(TabEdit::Pin(tab, item))).unwrap();
        assert!(crate::media::full_path(&pinned, &saved.hash).is_file());
        assert!(crate::media::thumb_path(&pinned, &saved.hash).is_file());
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pinned_images_survive_legacy_history_folder_cleanup() {
        let dir = temp_dir("legacy-pin-images");
        let images = dir.join("images");
        let pinned = dir.join("pinned-images");
        let path = dir.join("h.db");
        let k = [9; 32];
        let cipher = Cipher::new(&k);
        let (store, _) = Store::open(path.clone(), None, Some(images.clone()), keys(k)).unwrap();
        let saved = crate::media::save_rgba(&images, 4, 4, vec![7; 64], &cipher).unwrap();
        let item = Item {
            text: saved.hash.clone(),
            kind: ItemKind::Image,
            ..Default::default()
        };
        store.upsert(&item);
        let tab = store.tabs(Some(TabEdit::Add("Pins".into()))).unwrap()[0].id;
        store.tabs(Some(TabEdit::Pin(tab, item))).unwrap();
        assert!(crate::media::full_path(&pinned, &saved.hash).is_file());
        store.close(Duration::from_secs(5));
        // 0.5.0 deletes this entire folder without knowing about tabs.
        crate::media::remove_except(&images, &HashSet::new());
        let (store, _) = Store::open(path, None, Some(images), keys(k)).unwrap();
        assert_eq!(store.tabs(None).unwrap()[0].items.len(), 1);
        for variant in [crate::media::Variant::Full, crate::media::Variant::Thumb] {
            assert!(crate::media::load_rgba(&pinned, &saved.hash, variant, &cipher).is_ok());
        }
        store.tabs(Some(TabEdit::Delete(tab))).unwrap();
        assert!(!crate::media::full_path(&pinned, &saved.hash).exists());
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn marking_scrubs_plaintext_from_database_and_wal_even_when_fragmented() {
        for pinned in [false, true] {
            let dir = temp_dir(if pinned { "scrub-pin" } else { "scrub-history" });
            let path = dir.join("history.db");
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let mut db = Db::open(&path, keys([8; 32])).await.unwrap();
                let marker = "unique-old-plaintext-needle-8e513b7c";
                let plain = Item::text(marker.repeat(600), 1, false);
                // Force overflow pages and free pages, including an older deleted copy.
                for n in 0..24 {
                    db.upsert(&Item::text(
                        format!("filler{n}{}", "x".repeat(9000)),
                        n,
                        false,
                    ))
                    .await
                    .unwrap();
                }
                db.upsert(&plain).await.unwrap();
                db.checkpoint().await.unwrap();
                db.delete(&plain).await.unwrap();
                db.exec("DELETE FROM items WHERE copied_at % 2 = 0")
                    .await
                    .unwrap();
                db.checkpoint().await.unwrap();
                let mut secret = plain.clone();
                secret.sensitive = true;
                if pinned {
                    db.edit_tab(TabEdit::Add("Secrets".into())).await.unwrap();
                    db.edit_tab(TabEdit::Pin(1, plain)).await.unwrap();
                    let id = db.tabs().await.unwrap()[0].items[0].id;
                    db.edit_tab(TabEdit::UpdateItem(id, secret)).await.unwrap();
                } else {
                    db.upsert(&plain).await.unwrap();
                    db.upsert_replacing(&secret, Some(&plain)).await.unwrap();
                }
                db.scrub_if_pending().await;
                assert!(!db.has_pending_scrub().await.unwrap());
                for file in [&path, &path.with_extension("db-wal")] {
                    let bytes = std::fs::read(file).unwrap_or_default();
                    assert!(
                        !bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
                        "plaintext remains in {}, pinned={pinned}",
                        file.display()
                    );
                }
            });
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Une autre connexion, avec une lecture ouverte, empêche la reconstruction.
    struct Raw {
        rt: tokio::runtime::Runtime,
        conn: turso::Connection,
    }

    impl Raw {
        fn open(path: &Path) -> Raw {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let conn = rt.block_on(async {
                turso::Builder::new_local(path.to_str().unwrap())
                    .experimental_vacuum(true)
                    .build()
                    .await
                    .unwrap()
                    .connect()
                    .unwrap()
            });
            Raw { rt, conn }
        }

        fn exec(&self, sql: &str) {
            self.rt.block_on(self.conn.execute(sql, ())).unwrap();
        }

        fn int(&self, sql: &str) -> i64 {
            self.rt.block_on(async {
                let mut rows = self.conn.query(sql, ()).await.unwrap();
                let mut value = None;
                while let Some(row) = rows.next().await.unwrap() {
                    if let Ok(turso::Value::Integer(v)) = row.get_value(0) {
                        value = Some(v);
                    }
                }
                value.unwrap()
            })
        }

        fn block_rebuild(&self) {
            self.exec("BEGIN");
            self.int("SELECT count(*) FROM items");
        }
    }

    /// Le numéro de schéma de SQLite augmente à chaque VACUUM.
    fn rebuilds(path: &Path) -> i64 {
        Raw::open(path).int("PRAGMA schema_version")
    }

    #[test]
    fn failed_scrub_keeps_committed_writes_and_is_retried() {
        for pinned in [false, true] {
            for restart in [false, true] {
                let dir = temp_dir(&format!("scrub-retry-{pinned}-{restart}"));
                let path = dir.join("h.db");
                let k = [8; 32];
                let marker = "unique-clear-text-needle-51c7";
                let plain = item(marker, 1);
                let hidden = secret(marker, 1);
                let (mut store, _) = Store::open(path.clone(), None, None, keys(k)).unwrap();
                let tab = store.tabs(Some(TabEdit::Add("Pins".into()))).unwrap()[0].id;
                if pinned {
                    store.tabs(Some(TabEdit::Pin(tab, plain))).unwrap();
                } else {
                    store.upsert(&plain);
                    store.tabs(None).unwrap();
                }
                let history = shared_history(&store, vec![item(marker, 1)]);
                let blocker = Raw::open(&path);
                blocker.block_rebuild();
                if pinned {
                    let tabs = store.tabs(Some(TabEdit::Pin(tab, hidden))).unwrap();
                    assert!(tabs[0].items[0].item.sensitive);
                } else {
                    assert_eq!(mark_first(&history, true), Ok(true));
                }
                store.tabs(None).unwrap();
                assert!(store.clear_text_may_remain(), "the user must be told");
                if restart {
                    assert!(store.close(Duration::from_secs(5)));
                    let (reopened, items) = Store::open(path.clone(), None, None, keys(k)).unwrap();
                    assert_eq!(items.len(), usize::from(!pinned));
                    assert!(items.iter().all(|i| i.sensitive && i.text == marker));
                    store = reopened;
                    store.tabs(None).unwrap();
                    assert!(
                        store.clear_text_may_remain(),
                        "still pending after a restart"
                    );
                }
                blocker.exec("COMMIT");
                drop(blocker);
                store.upsert(&item("later copy", 2));
                store.tabs(None).unwrap();
                store.tabs(None).unwrap();
                assert!(!store.clear_text_may_remain());
                assert!(store.close(Duration::from_secs(5)));
                assert!(!contains(&file_bytes(&path), marker));
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn older_clear_passwords_load_even_when_the_rebuild_fails() {
        let dir = temp_dir("upgrade-scrub-fails");
        let path = dir.join("h.db");
        let marker = "older-clear-password-needle-7b";
        let (store, _) = Store::open(path.clone(), None, None, keys([8; 32])).unwrap();
        store.close(Duration::from_secs(5));
        let blocker = Raw::open(&path);
        blocker.exec(&format!(
            "INSERT INTO items (text, copied_at, sensitive) VALUES ('{marker}', 5, 1)"
        ));
        blocker.block_rebuild();
        let (store, items) = Store::open(path.clone(), None, None, keys([8; 32])).unwrap();
        assert_eq!(items, vec![secret(marker, 5)]);
        store.tabs(None).unwrap();
        assert!(store.clear_text_may_remain());
        store.close(Duration::from_secs(5));
        blocker.exec("COMMIT");
        drop(blocker);
        let (store, items) = Store::open(path.clone(), None, None, keys([8; 32])).unwrap();
        assert_eq!(items.len(), 1);
        store.close(Duration::from_secs(5));
        assert!(!contains(&file_bytes(&path), marker));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn database_is_rebuilt_only_for_replaced_clear_text_and_once_per_batch() {
        let dir = temp_dir("rebuild-count");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, None, keys([8; 32])).unwrap();
        let probable = ["Xk9#mL2$pQ8!vR", "Yt7#nK3$qW9!zB", "Zu6#bJ4$rE2!xC"];
        for (at, text) in (1..).zip(probable) {
            store.upsert(&item(text, at));
        }
        let tab = store.tabs(Some(TabEdit::Add("Pins".into()))).unwrap()[0].id;
        store.close(Duration::from_secs(5));
        let before = rebuilds(&path);

        let (store, items) = Store::open(path.clone(), None, None, keys([8; 32])).unwrap();
        store.upsert(&secret("new secret", 10));
        store.upsert(&secret("new secret", 11));
        store
            .tabs(Some(TabEdit::Pin(tab, secret("new pinned secret", 1))))
            .unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(rebuilds(&path), before, "no clear text was replaced");

        let (store, _) = Store::open(path.clone(), None, None, keys([8; 32])).unwrap();
        let history = shared_history(&store, items);
        assert_eq!(History::reclassify_shared(&history, true), Ok(3));
        store.close(Duration::from_secs(5));
        assert_eq!(rebuilds(&path), before + 1);
        let bytes = file_bytes(&path);
        assert!(probable.iter().all(|text| !contains(&bytes, text)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn masked_items_whose_clear_row_stays_on_disk_are_reported() {
        let refuse = || -> KeyProvider { Box::new(|| Err("refused".into())) };
        let dir = temp_dir("kept-clear-row");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, None, refuse()).unwrap();
        let ordinary = item("copied before", 1);
        store.upsert(&ordinary);
        let history = shared_history(&store, vec![ordinary.clone()]);
        history.lock_safe().push_with("never stored".into(), true);
        store.tabs(None).unwrap();
        assert!(!store.clear_text_may_remain(), "nothing in clear on disk");
        history.lock_safe().push_with("copied before".into(), true);
        store.tabs(None).unwrap();
        assert!(history.lock_safe().items()[0].sensitive);
        assert!(store.clear_text_may_remain());
        store.close(Duration::from_secs(5));

        let (store, items) = Store::open(path.clone(), None, None, refuse()).unwrap();
        assert_eq!(items, vec![ordinary], "the stored row is never deleted");
        assert!(!store.clear_text_may_remain());
        store.close(Duration::from_secs(5));

        Raw::open(&path).exec("UPDATE items SET sensitive = 1");
        let (store, items) = Store::open(path, None, None, refuse()).unwrap();
        assert!(items[0].sensitive);
        assert!(
            store.clear_text_may_remain(),
            "older clear password that cannot be encrypted"
        );
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unmarking_without_key_saves_the_item_as_ordinary_text() {
        let dir = temp_dir("unmark-no-key");
        let path = dir.join("h.db");
        let refuse: KeyProvider = Box::new(|| Err("refused".into()));
        let (store, _) = Store::open(path.clone(), None, None, refuse).unwrap();
        let detected = secret("wrongly detected", 1);
        store.upsert(&detected);
        let history = shared_history(&store, vec![detected]);
        assert_eq!(mark_first(&history, false), Ok(true));
        store.close(Duration::from_secs(5));
        let (store, items) = Store::open(path, None, None, keys([7; 32])).unwrap();
        assert_eq!(items, vec![item("wrongly detected", 1)]);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refused_key_keeps_history_marking_unchanged_on_disk_and_in_memory() {
        let dir = temp_dir("refused-mark");
        let path = dir.join("h.db");
        let plain = Item::text("important ordinary text", 1, false);
        let (store, _) = Store::open(
            path.clone(),
            None,
            None,
            Box::new(|| Err("test refusal".into())),
        )
        .unwrap();
        store.upsert(&plain);
        let history = shared_history(&store, vec![plain.clone()]);
        assert!(
            mark_first(&history, true).is_err(),
            "failed encryption must not mark the item"
        );
        assert!(!history.lock_safe().items()[0].sensitive);
        store.close(Duration::from_secs(5));
        let (store, items) = Store::open(path, None, None, keys([7; 32])).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, plain.text);
        assert!(!items[0].sensitive);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pinned_tabs_persist_in_insertion_order_and_do_not_change_history() {
        let k = crypto::generate_key();
        let dir = temp_dir("tabs-roundtrip");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, None, keys(k)).unwrap();
        store.upsert(&item("history", 10));
        let a = store.tabs(Some(TabEdit::Add("Emails".into()))).unwrap()[0].id;
        let b = store.tabs(Some(TabEdit::Add("Templates".into()))).unwrap()[1].id;
        store
            .tabs(Some(TabEdit::Pin(a, item("a@example.test", 1))))
            .unwrap();
        store
            .tabs(Some(TabEdit::Pin(a, item("line one\nline two\n", 2))))
            .unwrap();
        store
            .tabs(Some(TabEdit::Pin(a, item("a@example.test", 3))))
            .unwrap();
        store
            .tabs(Some(TabEdit::Pin(b, item("a@example.test", 4))))
            .unwrap();
        let tabs = store.tabs(None).unwrap();
        assert_eq!(tabs[0].items.len(), 2);
        assert_eq!(
            tabs[0].items[0].item.copied_at, 1,
            "duplicate preserves order"
        );
        let id = tabs[0].items[1].id;
        store
            .tabs(Some(TabEdit::UpdateItem(id, item("edited\n\nlast\n", 2))))
            .unwrap();
        assert!(store
            .tabs(Some(TabEdit::UpdateItem(id, item("a@example.test", 2))))
            .is_err());
        store
            .tabs(Some(TabEdit::Rename(a, "Renamed".into())))
            .unwrap();
        assert!(store.close(Duration::from_secs(5)));
        let (store, history) = Store::open(path.clone(), None, None, keys(k)).unwrap();
        assert_eq!(history, vec![item("history", 10)]);
        let tabs = store.tabs(None).unwrap();
        assert_eq!(
            tabs.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["Renamed", "Templates"]
        );
        assert_eq!(tabs[0].items[1].id, id);
        assert_eq!(tabs[0].items[1].item.text, "edited\n\nlast\n");
        store.tabs(Some(TabEdit::Delete(a))).unwrap();
        store
            .tabs(Some(TabEdit::DeleteItem(tabs[1].items[0].id)))
            .unwrap();
        assert!(store.close(Duration::from_secs(5)));
        let (store, _) = Store::open(path, None, None, keys(k)).unwrap();
        let tabs = store.tabs(None).unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, b);
        assert!(tabs[0].items.is_empty());
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pinned_secrets_are_acknowledged_encrypted_and_survive_history_cleanup() {
        use crate::history::Limits;
        let k = crypto::generate_key();
        let dir = temp_dir("tabs-secrets");
        let path = dir.join("h.db");
        let pw = "Pinned-Unique-Secret-73";
        let (store, _) = Store::open(path.clone(), None, None, keys(k)).unwrap();
        let tab = store.tabs(Some(TabEdit::Add("Private".into()))).unwrap()[0].id;
        store.tabs(Some(TabEdit::Pin(tab, secret(pw, 1)))).unwrap();
        store.tabs(Some(TabEdit::Pin(tab, item(pw, 9)))).unwrap();
        store
            .tabs(Some(TabEdit::Pin(
                tab,
                item("very long\npublic template\n", 1),
            )))
            .unwrap();
        let history = shared_history(&store, vec![secret("other password", 1)]);
        let mut h = history.lock_safe();
        assert_eq!(h.search_tab(Some(tab), "Pinned").len(), 0);
        assert_eq!(h.search_tab(Some(tab), "PUBLIC"), vec![1]);
        assert_eq!(h.search("public"), Vec::<usize>::new());
        assert_eq!(h.search_tab(Some(tab), "").len(), 2);
        assert_eq!(h.remove_sensitive(), 1);
        h.push_item(item("Xk9#mL2$pQ8!vR", 1));
        drop(h);
        assert_eq!(History::reclassify_shared(&history, false), Ok(1));
        let mut h = history.lock_safe();
        h.set_limits(
            Limits {
                max_items: 1,
                max_images: 0,
                max_text_bytes: 1,
                max_total_bytes: 1,
                retention_days: 1,
            },
            1_000_000,
        );
        assert_eq!(h.would_remove(Limits::default(), 1_000_000), 0);
        h.expire(1_000_000);
        h.clear();
        assert_eq!(h.tabs[0].items.len(), 2);
        assert!(store.close(Duration::from_secs(5)));
        assert!(!contains(&file_bytes(&path), pw));
        assert!(
            encrypted_rows_in(&path),
            "encrypted pinned rows count without history"
        );
        let (store, items) = Store::open(path.clone(), None, None, keys(k)).unwrap();
        assert!(items.is_empty());
        assert_eq!(store.tabs(None).unwrap()[0].items[0].item.text, pw);
        store.close(Duration::from_secs(5));

        let (store, _) = Store::open(
            path.clone(),
            None,
            None,
            Box::new(|| Err("test: no key".into())),
        )
        .unwrap();
        assert!(store
            .tabs(Some(TabEdit::Pin(
                tab,
                secret("Never-Persist-Secret-91", 3)
            )))
            .is_err());
        // A missing key must not remove the inaccessible pinned secret.
        store.clear();
        store.close(Duration::from_secs(5));
        assert!(!contains(&file_bytes(&path), "Never-Persist-Secret-91"));
        let (store, _) = Store::open(path, None, None, keys(k)).unwrap();
        assert_eq!(store.tabs(None).unwrap()[0].items.len(), 2);
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn image_folders_have_independent_history_and_pin_ownership() {
        let k = crypto::generate_key();
        let dir = temp_dir("tabs-images");
        let images = dir.join("images");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, Some(images.clone()), keys(k)).unwrap();
        let saved =
            crate::media::save_rgba(&images, 4, 4, vec![255; 64], &Cipher::new(&k)).unwrap();
        let image = Item {
            text: saved.hash.clone(),
            kind: ItemKind::Image,
            ..Default::default()
        };
        let a = store.tabs(Some(TabEdit::Add("A".into()))).unwrap()[0].id;
        let b = store.tabs(Some(TabEdit::Add("B".into()))).unwrap()[1].id;
        let pending = Item {
            text: "pending-encoding".into(),
            kind: ItemKind::Image,
            ..Default::default()
        };
        store.upsert(&pending);
        assert!(
            store.tabs(Some(TabEdit::Pin(a, pending.clone()))).is_err(),
            "an image still being encoded must not become a permanently broken pin"
        );
        store.delete(&pending);
        store.upsert(&image);
        store.tabs(Some(TabEdit::Pin(a, image.clone()))).unwrap();
        store.tabs(Some(TabEdit::Pin(b, image.clone()))).unwrap();
        store.delete(&image);
        store.clear();
        store.cleanup_image(&saved.hash); // encoder's orphan cleanup uses the same ownership check
        store.tabs(None).unwrap(); // barrier
        assert!(!crate::media::full_path(&images, &saved.hash).exists());
        let pinned = crate::media::pinned_dir(&images);
        let full = crate::media::full_path(&pinned, &saved.hash);
        assert!(full.exists());
        assert!(crate::media::load_rgba(
            &pinned,
            &saved.hash,
            crate::media::Variant::Thumb,
            &Cipher::new(&k)
        )
        .is_ok());
        store.close(Duration::from_secs(5));
        let (store, history) = Store::open(path, None, Some(images.clone()), keys(k)).unwrap();
        assert!(history.is_empty());
        store.tabs(Some(TabEdit::Delete(a))).unwrap();
        assert!(full.exists(), "second tab owns the file");
        crate::media::save_rgba(&images, 4, 4, vec![255; 64], &Cipher::new(&k)).unwrap();
        store.upsert(&image);
        store.tabs(Some(TabEdit::Delete(b))).unwrap();
        assert!(!full.exists(), "last unpin releases only the pinned file");
        assert!(
            crate::media::full_path(&images, &saved.hash).exists(),
            "history has its own file"
        );
        store.delete(&image);
        store.tabs(None).unwrap();
        assert!(!full.exists(), "last reference releases the file");
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clearing_history_leaves_separate_pinned_image_files() {
        let k = crypto::generate_key();
        let dir = temp_dir("clear-images");
        let images = dir.join("images");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, Some(images.clone()), keys(k)).unwrap();
        let save = |shade: u8, sensitive: bool| {
            let saved =
                crate::media::save_rgba(&images, 4, 4, vec![shade; 64], &Cipher::new(&k)).unwrap();
            Item {
                text: saved.hash,
                kind: ItemKind::Image,
                sensitive,
                ..Default::default()
            }
        };
        let files = || {
            let mut names: Vec<_> = std::fs::read_dir(&images)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            names.sort();
            names
        };
        let expected = |folder: &Path, items: &[&Item]| {
            let mut names: Vec<_> = items
                .iter()
                .flat_map(|i| {
                    [
                        crate::media::full_path(folder, &i.text),
                        crate::media::thumb_path(folder, &i.text),
                    ]
                })
                .collect();
            names.sort();
            names
        };
        let (plain, secret_image) = (save(1, false), save(2, true));
        let (pinned, pinned_secret) = (save(3, false), save(4, true));
        save(5, false);
        std::fs::write(images.join("interrupted.png.tmp"), b"partial").unwrap();

        let tab = store.tabs(Some(TabEdit::Add("A".into()))).unwrap()[0].id;
        for image in [&plain, &secret_image, &pinned, &pinned_secret] {
            store.upsert(image);
        }
        for image in [&pinned, &pinned_secret] {
            store.tabs(Some(TabEdit::Pin(tab, image.clone()))).unwrap();
        }
        store.clear();
        assert_eq!(store.tabs(None).unwrap()[0].items.len(), 2);
        assert!(files().is_empty());
        let pin_dir = crate::media::pinned_dir(&images);
        for file in expected(&pin_dir, &[&pinned, &pinned_secret]) {
            assert!(file.is_file());
        }
        store.close(Duration::from_secs(5));

        let no_key: KeyProvider = Box::new(|| Err("test: no key".into()));
        let (store, _) = Store::open(path, None, Some(images.clone()), no_key).unwrap();
        let late = save(6, false);
        store.upsert(&late);
        store.clear();
        assert_eq!(store.tabs(None).unwrap()[0].locked, 1);
        assert_eq!(
            files(),
            expected(&images, &[]),
            "an unreadable pinned image does not prevent history cleanup"
        );
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn marking_and_unmarking_an_image_keeps_its_files_until_it_is_deleted() {
        let k = crypto::generate_key();
        let dir = temp_dir("mark-image");
        let images = dir.join("images");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, Some(images.clone()), keys(k)).unwrap();
        let saved = crate::media::save_rgba(&images, 4, 4, vec![9; 64], &Cipher::new(&k)).unwrap();
        let image = Item {
            text: saved.hash.clone(),
            kind: ItemKind::Image,
            ..Default::default()
        };
        let full = crate::media::full_path(&images, &saved.hash);
        store.upsert(&image);
        let history = shared_history(&store, vec![image]);
        for sensitive in [true, false, true] {
            assert_eq!(mark_first(&history, sensitive), Ok(true));
            store.tabs(None).unwrap();
            assert!(full.exists(), "sensitive={sensitive}");
        }
        store.close(Duration::from_secs(5));

        let (store, items) = Store::open(path, None, Some(images), keys(k)).unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].sensitive && items[0].text == saved.hash);
        let mut h = History::with_store(store.clone(), items);
        h.remove(0);
        store.tabs(None).unwrap();
        assert!(!full.exists());
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn undecryptable_pins_are_counted_per_tab() {
        let k = crypto::generate_key();
        let dir = temp_dir("locked-pins");
        let path = dir.join("h.db");
        let (store, _) = Store::open(path.clone(), None, None, keys(k)).unwrap();
        let a = store.tabs(Some(TabEdit::Add("A".into()))).unwrap()[0].id;
        store.tabs(Some(TabEdit::Add("B".into()))).unwrap();
        for pin in [secret("one", 1), secret("two", 2), item("plain", 3)] {
            store.tabs(Some(TabEdit::Pin(a, pin))).unwrap();
        }
        store.close(Duration::from_secs(5));
        let count = |provider: KeyProvider| {
            let (store, _) = Store::open(path.clone(), None, None, provider).unwrap();
            let tabs = store.tabs(None).unwrap();
            store.close(Duration::from_secs(5));
            tabs.iter()
                .map(|t| (t.items.len(), t.locked))
                .collect::<Vec<_>>()
        };
        assert_eq!(count(keys(crypto::generate_key())), [(1, 2), (0, 0)]);
        assert_eq!(count(keys(k)), [(3, 0), (0, 0)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn keys(k: Key) -> KeyProvider {
        Box::new(move || Ok(k))
    }

    fn file_bytes(db: &Path) -> Vec<u8> {
        let mut all = std::fs::read(db).unwrap_or_default();
        for suffix in ["-wal", "-shm"] {
            let mut p = db.as_os_str().to_owned();
            p.push(suffix);
            all.extend(std::fs::read(PathBuf::from(p)).unwrap_or_default());
        }
        all
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    }

    fn secret(text: &str, at: u64) -> Item {
        Item::text(text, at, true)
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("veltipa-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn item(text: &str, at: u64) -> Item {
        Item::text(text, at, false)
    }

    #[test]
    fn roundtrip_upsert_delete_clear() {
        let k = crypto::generate_key();
        let dir = temp_dir("roundtrip");
        let db = dir.join("h.db");
        {
            let (store, items) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            assert!(items.is_empty());
            store.upsert(&item("a", 1));
            store.upsert(&item("b", 2));
            store.upsert(&item("a", 3)); // doublon : remonte en tête
            store.upsert(&item("c", 4));
            store.delete(&item("c", 0));
            assert!(store.close(Duration::from_secs(5)));
        }
        let (store, items) = Store::open(db.clone(), None, None, keys(k)).unwrap();
        let texts: Vec<_> = items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "b"]);
        assert_eq!(items[0].copied_at, 3);

        store.clear();
        assert!(store.close(Duration::from_secs(5)));
        let (store, items) = Store::open(db, None, None, keys(k)).unwrap();
        assert!(items.is_empty());
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn special_characters_survive() {
        let k = crypto::generate_key();
        let dir = temp_dir("chars");
        let db = dir.join("h.db");
        let tricky = "l'apostrophe \"guillemets\" ; DROP TABLE items; -- 🎉\nligne 2\0fin";
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.upsert(&item(tricky, 1));
            assert!(store.close(Duration::from_secs(5)));
        }
        let (store, items) = Store::open(db, None, None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, tricky);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sensitive_flag_roundtrip() {
        let k = crypto::generate_key();
        let dir = temp_dir("sensitive");
        let db = dir.join("h.db");
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.upsert(&Item::text("secret", 2, true));
            store.upsert(&item("public", 3));
            assert!(store.close(Duration::from_secs(5)));
        }
        let (store, items) = Store::open(db, None, None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(items.len(), 2);
        assert!(!items[0].sensitive && items[0].text == "public");
        assert!(items[1].sensitive && items[1].text == "secret");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn upgrades_schema_of_older_database() {
        let k = crypto::generate_key();
        let dir = temp_dir("schema");
        let db = dir.join("h.db");
        // Base au format v0.1 (sans colonne `sensitive`).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let d = turso::Builder::new_local(db.to_str().unwrap()).build().await.unwrap();
            let c = d.connect().unwrap();
            c.execute(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, text TEXT NOT NULL, copied_at INTEGER NOT NULL)",
                (),
            )
            .await
            .unwrap();
            c.execute("INSERT INTO items (text, copied_at) VALUES ('ancien', 5)", ()).await.unwrap();
        });
        drop(rt);
        let (store, items) = Store::open(db.clone(), None, None, keys(k)).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "ancien");
        assert!(!items[0].sensitive);
        let tabs = store
            .tabs(Some(TabEdit::Add("Migrated database tab".into())))
            .unwrap();
        store
            .tabs(Some(TabEdit::Pin(tabs[0].id, item("persistent pin", 1))))
            .unwrap();
        store.upsert(&Item::text("nouveau", 6, true));
        assert!(store.close(Duration::from_secs(5)));
        let (store, items) = Store::open(db, None, None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        assert!(items[0].sensitive);
        // Tab tables were added without touching the old history schema or rows.
        let _ = std::fs::remove_dir_all(dir);
    }

    fn encrypted_rows_in(db: &Path) -> bool {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            Db::open(db, Box::new(|| Err("pas de clé".into())))
                .await
                .unwrap()
                .has_encrypted_rows()
                .await
                .unwrap()
        })
    }

    #[test]
    fn only_live_encrypted_rows_count_as_encrypted_data() {
        let k = crypto::generate_key();
        let dir = temp_dir("encrypted-rows");
        let db = dir.join("h.db");
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.upsert(&item("journal : préfixe enc:v1: dans le texte", 1));
            assert!(store.close(Duration::from_secs(5)));
        }
        assert!(!encrypted_rows_in(&db));
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.upsert(&secret("mot-de-passe", 2));
            assert!(store.close(Duration::from_secs(5)));
        }
        assert!(encrypted_rows_in(&db));
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.delete(&secret("mot-de-passe", 0));
            assert!(store.close(Duration::from_secs(5)));
        }
        assert!(!encrypted_rows_in(&db));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn passwords_are_encrypted_on_disk() {
        let k = crypto::generate_key();
        let dir = temp_dir("encrypted");
        let db = dir.join("h.db");
        let pw = "S3cr3t-Unique-7f3a9c";
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.upsert(&secret(pw, 1));
            store.upsert(&item("texte ordinaire visible", 2));
            assert!(store.close(Duration::from_secs(5)));
        }
        let bytes = file_bytes(&db);
        assert!(
            !contains(&bytes, pw),
            "le mot de passe ne doit jamais apparaître en clair"
        );
        assert!(contains(&bytes, "texte ordinaire visible"));

        // Même clé : déchiffré au chargement.
        let (store, items) = Store::open(db.clone(), None, None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].text, pw);
        assert!(items[1].sensitive);

        // Autre clé : le mot de passe est ignoré, le reste est lu.
        let (store, items) = Store::open(db, None, None, keys(crypto::generate_key())).unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "texte ordinaire visible");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn without_key_passwords_are_never_written() {
        let k = crypto::generate_key();
        let dir = temp_dir("nokey");
        let db = dir.join("h.db");
        let pw = "Jamais-Ecrit-9b21";
        {
            let refuse: KeyProvider = Box::new(|| Err("accès au trousseau refusé".into()));
            let (store, _) = Store::open(db.clone(), None, None, refuse).unwrap();
            store.upsert(&secret(pw, 1));
            store.upsert(&item("ordinaire", 2));
            assert!(store.close(Duration::from_secs(5)));
        }
        assert!(!contains(&file_bytes(&db), pw));
        let (store, items) = Store::open(db, None, None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(items.len(), 1, "seul l'élément ordinaire est en base");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn key_is_requested_only_when_needed_and_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let k = crypto::generate_key();
        let calls = Arc::new(AtomicUsize::new(0));
        let counting = |calls: Arc<AtomicUsize>| -> KeyProvider {
            Box::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(k)
            })
        };
        let dir = temp_dir("lazy");
        let db = dir.join("h.db");
        let (store, _) = Store::open(db.clone(), None, None, counting(calls.clone())).unwrap();
        store.upsert(&item("a", 1));
        store.upsert(&item("b", 2));
        assert!(store.close(Duration::from_secs(5)));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "pas de trousseau sans mot de passe"
        );

        let (store, _) = Store::open(db, None, None, counting(calls.clone())).unwrap();
        store.upsert(&secret("x1", 3));
        store.upsert(&secret("x2", 4));
        store.delete(&secret("x1", 0));
        assert!(store.close(Duration::from_secs(5)));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "clé demandée une seule fois"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_and_dedup_work_on_encrypted_items() {
        let k = crypto::generate_key();
        let dir = temp_dir("fp");
        let db = dir.join("h.db");
        {
            let (store, _) = Store::open(db.clone(), None, None, keys(k)).unwrap();
            store.upsert(&secret("pw-a", 1));
            store.upsert(&secret("pw-b", 2));
            store.upsert(&secret("pw-a", 3)); // doublon chiffré : remplacé, pas dupliqué
            store.delete(&secret("pw-b", 0));
            assert!(store.close(Duration::from_secs(5)));
        }
        let (store, items) = Store::open(db, None, None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        let texts: Vec<_> = items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, vec!["pw-a"]);
        assert_eq!(items[0].copied_at, 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plaintext_passwords_from_older_version_get_encrypted() {
        let k = crypto::generate_key();
        let dir = temp_dir("upgrade-pw");
        let db = dir.join("h.db");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let raw = |sql: &'static str| {
            let db = db.clone();
            rt.block_on(async move {
                let d = turso::Builder::new_local(db.to_str().unwrap())
                    .build()
                    .await
                    .unwrap();
                let c = d.connect().unwrap();
                let mut out = Vec::new();
                if sql.starts_with("SELECT") {
                    let mut rows = c.query(sql, ()).await.unwrap();
                    while let Some(r) = rows.next().await.unwrap() {
                        if let Ok(turso::Value::Text(t)) = r.get_value(0) {
                            out.push(t);
                        }
                    }
                } else {
                    c.execute(sql, ()).await.unwrap();
                }
                out
            })
        };
        // Base v0.2 : mot de passe stocké en clair, pas de colonne fingerprint.
        raw("CREATE TABLE items (id INTEGER PRIMARY KEY, text TEXT NOT NULL, copied_at INTEGER NOT NULL, sensitive INTEGER NOT NULL DEFAULT 0)");
        raw("INSERT INTO items (text, copied_at, sensitive) VALUES ('ancien-en-clair', 5, 1)");

        let (store, items) = Store::open(db.clone(), None, None, keys(k)).unwrap();
        assert!(store.close(Duration::from_secs(5)));
        assert_eq!(items[0].text, "ancien-en-clair");
        assert!(items[0].sensitive);
        let stored = raw("SELECT text FROM items");
        assert_eq!(stored.len(), 1);
        assert!(
            crypto::is_encrypted(&stored[0]),
            "réécrit chiffré : {}",
            stored[0]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn images_and_files_roundtrip_and_image_files_are_removed() {
        let k = crypto::generate_key();
        let dir = temp_dir("media");
        let db = dir.join("h.db");
        let images = dir.join("images");
        let px: Vec<u8> = vec![200; 4 * 4 * 4];
        let cipher = crypto::Cipher::new(&k);
        let saved = crate::media::save_rgba(&images, 4, 4, px, &cipher).unwrap();
        let image = Item {
            text: saved.hash.clone(),
            copied_at: 5,
            kind: ItemKind::Image,
            meta: saved.meta.clone(),
            ..Default::default()
        };
        let files = Item {
            text: "/tmp/vidéo.mov\n/tmp/son.m4a".into(),
            copied_at: 6,
            kind: ItemKind::Files,
            ..Default::default()
        };
        {
            let (store, _) = Store::open(db.clone(), None, Some(images.clone()), keys(k)).unwrap();
            store.upsert(&image);
            store.upsert(&files);
            assert!(store.close(Duration::from_secs(5)));
        }
        let (store, items) = Store::open(db.clone(), None, Some(images.clone()), keys(k)).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], files);
        assert_eq!(items[1], image);
        assert_eq!(items[0].paths().len(), 2);

        store.delete(&image);
        assert!(store.close(Duration::from_secs(5)));
        assert!(
            !crate::media::full_path(&images, &saved.hash).exists(),
            "fichier image supprimé"
        );
        let (store, items) = Store::open(db, None, Some(images), keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        assert_eq!(items, vec![files]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_legacy_json_keeps_history_images() {
        let dir = temp_dir("corrupt-legacy-json");
        let json = dir.join("history.json");
        let images = dir.join("images");
        let image = crate::media::full_path(&images, "legacy-only");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(&image, b"encrypted legacy image").unwrap();
        std::fs::write(&json, b"{not valid json").unwrap();

        let (store, items) = Store::open(
            dir.join("h.db"),
            Some(json.clone()),
            Some(images.clone()),
            keys([4; 32]),
        )
        .unwrap();
        store.tabs(None).unwrap(); // barrier: startup cleanup has been considered
        assert!(items.is_empty());
        assert!(json.exists(), "an unreadable file must stay in place");
        assert!(
            image.exists(),
            "unknown legacy references must prevent the startup sweep"
        );

        let saved =
            crate::media::save_rgba(&images, 4, 4, vec![3; 64], &Cipher::new(&[4; 32])).unwrap();
        let copied = Item {
            kind: ItemKind::Image,
            ..item(&saved.hash, 1)
        };
        store.upsert(&copied);
        store.delete(&copied);
        store.tabs(None).unwrap();
        assert!(!crate::media::full_path(&images, &saved.hash).exists());
        assert!(!crate::media::thumb_path(&images, &saved.hash).exists());
        assert!(image.exists(), "a deletion only releases its own files");

        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_legacy_import_keeps_images_and_is_not_repeated() {
        let dir = temp_dir("partial-legacy-json");
        let json = dir.join("history.json");
        let incomplete = dir.join("history.json.incomplete");
        let images = dir.join("images");
        let image = crate::media::full_path(&images, "protected-image");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(&image, b"encrypted legacy image").unwrap();
        let content = r#"{"version":1,"items":[
            {"text":"ordinary","copied_at":20},
            {"text":"protected-image","copied_at":10,"sensitive":true,"kind":"image"}
        ]}"#;
        std::fs::write(&json, content).unwrap();
        let open = || {
            let (store, items) = Store::open(
                dir.join("h.db"),
                Some(json.clone()),
                Some(images.clone()),
                Box::new(|| Err("key refused".into())),
            )
            .unwrap();
            store.tabs(None).unwrap(); // barrier: startup cleanup has been considered
            let texts: Vec<_> = items.into_iter().map(|item| item.text).collect();
            (store, texts)
        };

        for launch in 1..=2 {
            let (store, texts) = open();
            assert_eq!(texts, vec!["ordinary"], "launch {launch}");
            assert!(!json.exists(), "launch {launch}");
            assert_eq!(std::fs::read_to_string(&incomplete).unwrap(), content);
            assert!(
                image.exists(),
                "launch {launch}: the failed item's image must be kept"
            );
            if launch == 2 {
                store.clear();
            }
            store.close(Duration::from_secs(5));
        }

        let (store, texts) = open();
        assert!(texts.is_empty(), "cleared history must not come back");
        assert!(incomplete.exists(), "clearing leaves the old file alone");
        assert!(!image.exists(), "clearing releases every history image");
        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn full_legacy_import_sweeps_orphans_and_keeps_earlier_backups() {
        let dir = temp_dir("full-legacy-json");
        let json = dir.join("history.json");
        let backup = dir.join("history.json.migrated");
        let images = dir.join("images");
        let orphan = crate::media::full_path(&images, "orphan");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(&orphan, b"unreferenced image").unwrap();
        std::fs::write(&backup, b"earlier backup").unwrap();
        std::fs::write(
            &json,
            r#"{"version":1,"items":[{"text":"ordinary","copied_at":20}]}"#,
        )
        .unwrap();

        let (store, items) = Store::open(
            dir.join("h.db"),
            Some(json.clone()),
            Some(images),
            keys([4; 32]),
        )
        .unwrap();
        store.tabs(None).unwrap(); // barrier: startup cleanup has completed
        assert_eq!(items.len(), 1);
        assert!(!json.exists());
        assert_eq!(std::fs::read(&backup).unwrap(), b"earlier backup");
        assert!(!orphan.exists());

        store.close(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn migrates_legacy_json_once() {
        let k = crypto::generate_key();
        let dir = temp_dir("migrate");
        let json = dir.join("history.json");
        std::fs::write(
            &json,
            r#"{"version":1,"items":[{"text":"récent","copied_at":20},{"text":"ancien","copied_at":10}]}"#,
        )
        .unwrap();
        let db = dir.join("h.db");
        let (store, items) = Store::open(db.clone(), Some(json.clone()), None, keys(k)).unwrap();
        store.close(Duration::from_secs(5));
        let texts: Vec<_> = items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, vec!["récent", "ancien"]);
        assert!(!json.exists(), "le JSON doit être renommé");
        assert!(dir.join("history.json.migrated").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
