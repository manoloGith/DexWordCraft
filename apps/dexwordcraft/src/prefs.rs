//! Where WordCraft keeps its settings and the files beside them, as its desktop binary does
//! (`upstream/apps/wordcraft/src/prefs.rs`): the settings store (with the one-time import of the
//! old `ui.json`), the custom dictionary and the user's fonts. On Android, craft-android points
//! `XDG_CONFIG_HOME` (WordCraft's settings folder) at the app's private storage.
//!
//! Every path comes from [`wordcraft_control_key::settings_dir`], the one settings-folder rule,
//! so `config.toml`, `window.json`, logs, recovery, fonts and templates share a folder. Runs
//! without preferences (`WORDCRAFT_NO_PREFS`, agents' test runs) neither read nor write any of it.

use std::io::Read;
use std::path::{Path, PathBuf};

use craft::settings::{LegacyFile, LoadReport, Location, OpenOptions, SettingsStore, SharedSettings, Source};
use craft::window::restore::Store;
use wordcraft_ui_egui::prefs::{Prefs, import_legacy_window, legacy_ui_json};

/// The most of an old `ui.json` read for its window entry; the file is a few kilobytes.
const LEGACY_LIMIT: u64 = 8 << 20;

/// Whether this run reads and writes preferences. `WORDCRAFT_NO_PREFS` turns them off.
pub fn enabled() -> bool {
    std::env::var_os("WORDCRAFT_NO_PREFS").is_none()
}

/// The settings folder, unless preferences are off.
pub fn settings_dir() -> Option<PathBuf> {
    wordcraft_control_key::settings_dir().filter(|_| enabled())
}

/// `custom-dictionary.txt` in the settings folder: the words Add to Dictionary kept (#40).
pub fn user_dict_path() -> Option<PathBuf> {
    wordcraft_control_key::settings_dir().map(|b| b.join(wordcraft_engine::Session::USER_DICT_FILE))
}

/// Opens the settings store in the settings folder, or in memory when `enabled` is false or there
/// is no folder. On a first run after the move from `ui.json` the old file's settings are
/// imported, and its window entry goes into `placement`, which `LegacyFile::parse` cannot reach.
pub fn open(enabled: bool, placement: &mut Store) -> (SharedSettings<Prefs>, LoadReport) {
    open_in(wordcraft_control_key::settings_dir().filter(|_| enabled), placement)
}

/// [`open`] over an explicit settings folder (`None` keeps everything in memory).
fn open_in(dir: Option<PathBuf>, placement: &mut Store) -> (SharedSettings<Prefs>, LoadReport) {
    let mut options = match &dir {
        Some(dir) => OpenOptions::new(Location::Dir(dir.clone())),
        None => OpenOptions::new(Location::Memory),
    };
    if let Some(dir) = &dir {
        options = options.legacy(vec![LegacyFile { path: dir.join("ui.json"), parse: legacy_ui_json }]);
    }
    let (store, report) = SettingsStore::<Prefs>::open_with(options);
    if let Source::Legacy(path) = &report.source {
        import_window(path, placement);
    }
    (SharedSettings::new(store), report)
}

/// Moves the window place of the legacy file at `path` into `placement` and saves it.
fn import_window(path: &Path, placement: &mut Store) {
    let mut bytes = Vec::new();
    if let Err(e) = std::fs::File::open(path).and_then(|f| f.take(LEGACY_LIMIT).read_to_end(&mut bytes)) {
        log::debug!("preferences: cannot read {} for its window place: {e}", path.display());
        return;
    }
    import_legacy_window(&bytes, placement);
    if let Err(e) = placement.save() {
        log::warn!("window place: {e}");
    }
}

/// Loads the custom dictionary into the spell checker and counts its words as loaded settings:
/// the words only the file has are in `Prefs::dictionary`, so the app's preferences list is the
/// whole dictionary (#3773). `default_path` is `custom-dictionary.txt` in the settings folder.
///
/// A bound custom dictionary file (`editing.custom_dictionary`, #5840) that reads is the source of
/// truth and the write target. If it is missing or unreadable, the default file is read for
/// spelling only and `user_dict_path` stays unset, so later writes never go to the default file
/// while the setting still names the custom one. With no custom file, the default is read and written.
pub fn load_user_dictionary(session: &mut wordcraft_engine::Session, settings: &SharedSettings<Prefs>, default_path: PathBuf) {
    session.default_user_dict_path = Some(default_path.clone());
    let custom = settings.lock().get().editing.custom_dictionary.as_ref().map(PathBuf::from);
    let mut words = Vec::new();
    let mut loaded = false;
    if let Some(p) = &custom {
        if p.is_file() {
            match wordcraft_engine::custom_dict::load_custom_dictionary_replacing(p) {
                Ok(w) => {
                    words = w;
                    session.user_dict_path = Some(p.clone());
                    loaded = true;
                }
                Err(e) => log::warn!("custom dictionary: failed to load '{}': {e}", p.display()),
            }
        } else {
            log::warn!("custom dictionary: '{}' is not a regular file", p.display());
        }
    }
    if !loaded {
        if default_path.is_file() {
            if custom.is_some() {
                match wordcraft_engine::custom_dict::load_custom_dictionary_replacing(&default_path) {
                    Ok(w) => words = w,
                    Err(e) => log::warn!("default dictionary: failed to load '{}': {e}", default_path.display()),
                }
            } else {
                words = wordcraft_proof::load_user_dictionary(&default_path);
                session.user_dict_path = Some(default_path);
            }
        } else if custom.is_none() {
            // A missing default file is not a replacement: keep any words restored from preferences.
            session.user_dict_path = Some(default_path);
        }
    }
    settings.lock().update(|prefs| {
        for word in words {
            if !prefs.dictionary.contains(&word) {
                prefs.dictionary.push(word);
            }
        }
    });
}

/// Fonts the user added (#582) live in `fonts` in the settings folder: load them, and store fonts
/// added later there. Runs without preferences neither read nor keep them.
pub fn load_user_fonts() {
    if !enabled() {
        return;
    }
    let Some(dir) = wordcraft_control_key::settings_dir().map(|d| d.join("fonts")) else { return };
    let (loaded, skipped) = wordcraft_fonts::FontDb::global().load_user_fonts(&dir);
    if !loaded.is_empty() || !skipped.is_empty() {
        log::info!("user fonts: {} loaded, {} skipped from {}", loaded.len(), skipped.len(), dir.display());
    }
}
