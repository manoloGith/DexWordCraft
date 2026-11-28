//! DexWordCraft: WordCraft's desktop interface on Android, for Samsung DeX and Android's desktop
//! windowing. The Android app (`android/`) is a `GameActivity` (craft-android's `CraftActivity`)
//! that loads this library and calls `android_main`; egui draws the whole window with wgpu
//! (Vulkan or GLES), or with OpenGL ES through glow when wgpu can't start.
//!
//! The window is WordCraft's own interface ([`WordApp`]), started as its desktop binary starts it
//! (`upstream/apps/wordcraft/src/main.rs`), in one window: the documents the desktop opens in
//! native windows of their own switch inside this one, as in WordCraft's web version, since an
//! Android activity has one window (the fork's `dexcraft/android` branch).

pub mod prefs;
pub mod tabs;

#[cfg(target_os = "android")]
pub(crate) mod android;

use std::sync::{Arc, Mutex};

use craft::dialogs::service::{FilePanels, FileService};
use craft::host::target::{Backend, ShellInfo};
use craft::host::{Host, Wake};
use craft::platform::appearance::SystemReader;
use craft::platform::clipboard::{Clipboard, ClipboardImage, SystemClipboard};
use craft::platform::open::{FileIntake, IntakeSender};
use craft::print::spool::{Spool, SpoolBackend};
use craft::settings::SharedSettings;
use craft::ui::InstallSpec;
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::shell::embed;
use craft::window::desktop::{Desktop, DesktopKind};
use craft::window::policy::{Decision, Frame};
use craft::window::restore::Store;
use craft::window::system::SystemWindows;
use wordcraft_engine::Session;
use wordcraft_ui_egui::{Services, WordApp, prefs::Prefs};

/// What to start with.
#[derive(Clone, Debug, Default)]
pub struct Launch {
    /// Documents to open (paths).
    pub files: Vec<String>,
    /// Open the sample document instead of the Start screen.
    pub sample: bool,
}

/// The app id the runtime knows the window by (the Android package).
const APP_ID: &str = "io.github.dexwordcraft";

/// WordCraft's interface as an eframe app: what the desktop binary's `App` does
/// (`upstream/apps/wordcraft/src/main.rs`), minus the native document windows and their
/// geometry, the macOS integration, the control channel, Nightly and the self-update.
pub struct DexWord {
    pub app: WordApp,
    /// The file dialogs behind the file service the app reaches through `Host::files`: rfd's,
    /// which craft-android's vendored rfd answers with the system's pickers on Android.
    panels: FilePanels,
    /// What the system asks the app to open ("Open with", DexFiles, drops), read once per frame.
    drops: IntakeSender,
    /// The settings store the app saves through.
    settings: SharedSettings<Prefs>,
    /// The print spool: Android's print dialog on Android.
    spool: Spool,
}

/// A PNG as the pixels the system clipboard takes, `None` for anything that doesn't decode within
/// the picture decoder's limits.
fn decode_png(bytes: &[u8]) -> Option<ClipboardImage> {
    let rgba = wordcraft_geom::picture::decode_memory(bytes).ok()?.to_rgba8();
    Some(ClipboardImage { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() })
}

impl DexWord {
    /// WordCraft as its desktop binary starts it, with `print` as the print spool's backend (the
    /// system's spooler when `None`) and the document tabs below the ribbon ([`tabs`]).
    pub fn new(cc: &eframe::CreationContext<'_>, launch: &Launch, print: Option<Arc<dyn SpoolBackend>>) -> Result<DexWord, String> {
        prefs::load_user_fonts();
        // The window's place is the system's on Android: kept in memory only.
        let mut placement = Store::in_memory();
        let (settings, report) = prefs::open(prefs::enabled(), &mut placement);
        if report.has_problems() {
            log::warn!("dexwordcraft: preferences: {report:?}");
        }
        let ctx = cc.egui_ctx.clone();
        let wake = move || ctx.request_repaint();
        let (intake, drops) = FileIntake::new(Wake::new(wake.clone()));
        let lang = wordcraft_ui_egui::i18n::Lang::from_pref(&settings.lock().get().language);
        let (file_service, panels) = FileService::new(Wake::new(wake.clone()));
        let host = Arc::new(
            Host::builder(wordcraft_ui_egui::APP)
                .i18n(wordcraft_ui_egui::i18n::catalogs())
                .files(Arc::new(file_service))
                .settings(Arc::new(settings.clone()))
                .lang(lang.craft_lang())
                .build(),
        );
        // The system draws the window's frame (DeX's caption bar, none on a phone): never the app's
        // own caption buttons.
        let frame = Decision { frame: Frame::Native, overridden: Some(false), desktop: Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None } };
        let spec = InstallSpec::new(ShellInfo::current().backend(Backend::from_env()), Arc::new(SystemWindows))
            .app_id(APP_ID)
            .system(SystemReader::start(wake))
            .clipboard(Clipboard::new(SystemClipboard::new().decoder(decode_png)))
            .placement(Arc::new(Mutex::new(placement)))
            .frame(frame);
        embed::install(&cc.egui_ctx, spec, &wordcraft_ui_egui::ui_fonts(lang)).map_err(|e| format!("the runtime could not be installed: {e}"))?;
        // The system region picks the new document's paper, the units and the decimal separator.
        let region = wordcraft_ui_egui::i18n::system_region();
        let doc = if launch.sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::blank_document(&region) };
        let mut session = Session::new(doc);
        session.system_region = region;
        if let Some(path) = prefs::user_dict_path().filter(|_| prefs::enabled()) {
            prefs::load_user_dictionary(&mut session, &settings, path);
        }
        let jobs = host.jobs_shared().clone();
        let spool = match print {
            Some(backend) => Spool::with_backend(jobs, backend),
            None => Spool::new(jobs),
        };
        let services = Services {
            print: Some(spool.clone()),
            // Personal templates live in `Templates` in the settings folder, made on first save.
            templates_dir: prefs::settings_dir().map(|d| d.join("Templates")),
            intake: Some(intake),
            below_ribbon: Some(Box::new(tabs::show)),
            ..Default::default()
        };
        let mut app = WordApp::new(session, services).with_host(host).with_settings(settings.clone());
        // On Android the store or installer updates the app (the fork's message).
        app.disable_self_update();
        // Language packs from the suite's font store; an Install click is the person's own.
        wordcraft_engine::packs::use_font_store(true);
        // A region chosen in File › Options replaces the system's for the first blank document too.
        if !launch.sample && app.session.prefs.region.is_some() {
            let doc = app.session.blank_document();
            app.replace_startup_document(doc);
        }
        app.tell_about_font_downloads();
        // Local recovery: a copy of each changed document every few seconds, offered at the next
        // start. On Android it is what keeps the work when the system closes the app (DeX's X
        // can't be intercepted, and a background app can be killed).
        if let Some(dir) = prefs::settings_dir() {
            let ctx = cc.egui_ctx.clone();
            if let Err(e) = app.session.enable_recovery(dir.join("recovery"), Arc::new(move || ctx.request_repaint())) {
                log::warn!("dexwordcraft: local recovery unavailable: {e}");
            }
        }
        if launch.files.is_empty() && !launch.sample {
            app.start_screen();
        }
        let mut word = DexWord { app, panels, drops, settings, spool };
        for f in &launch.files {
            word.open(f);
        }
        Ok(word)
    }

    /// Where documents opened with the app go: the app's intake, read on the next frame.
    pub fn intake(&self) -> IntakeSender {
        self.drops.clone()
    }

    /// The window title DeX shows in its taskbar: the active document's, as WordCraft's own.
    pub fn title(&self) -> String {
        let docs = self.app.session.documents();
        match docs.iter().find(|d| d.active) {
            Some(d) => format!("{}{} - DexWordCraft", wordcraft_ui_egui::documents::display_title(d), if d.dirty { " •" } else { "" }),
            None => "DexWordCraft".to_owned(),
        }
    }

    /// Open a document as File › Open does; a Word template starts a new document based on it.
    pub fn open(&mut self, path: &str) {
        open_document(&mut self.app, path);
    }

    /// The preferences, written now: Android may end the process without calling `on_exit`.
    pub fn save_prefs(&self) {
        if let Err(e) = self.settings.lock().flush() {
            log::warn!("dexwordcraft: preferences: {e}");
        }
    }

    /// The window lost focus: DeX's close button (which the app can't intercept), the home
    /// screen, another app. The preferences and a recovery copy of every document with unsaved
    /// changes are written now, so the next start offers to recover them.
    pub fn focus_lost(&mut self) {
        self.save_prefs();
        self.app.session.save_recovery_now();
    }

    /// The interface turned dark (or light): the pages follow, with WordCraft's own dark page
    /// (View › Switch Modes), by craft-android's dark paper rule
    /// ([`craft_android::paper::on_theme_change`]): on with the dark theme, off with the light
    /// one, and Switch Modes still flips it by hand until the theme changes again. WordCraft's
    /// dark page keeps its own paper grey (#333333), which its colours for highlights and text
    /// on them are measured against (4.5:1), rather than craft-android's #1E1E1E.
    pub fn on_theme_change(&mut self, dark: bool) {
        let current = self.app.session.view.dark_mode;
        if let Some(value) = craft_android::paper::on_theme_change(dark, &current, &false, &true)
            && let Err(e) = self.app.run("view.darkMode", serde_json::json!({ "value": value }))
        {
            log::warn!("dexwordcraft: dark page: {e}");
        }
    }

    /// Everything that must happen before the process ends, whichever way the window closes.
    fn finish(&mut self) {
        // Jobs being sent finish first.
        self.spool.shutdown();
        self.app.session.finish_recovery();
        self.save_prefs();
    }
}

impl eframe::App for DexWord {
    /// Hands the app what the runtime gathered since the last frame, before any pass runs.
    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw: &mut egui::RawInput) {
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx);
        self.panels.pump_with(self.app.dialog_host_mut(), Some(frame));
        // A quit that waits for nothing (the documents are answered for) closes the window.
        if self.app.quit_requested && !self.app.printing.busy() {
            WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
        }
        // The close (Back, through craft-android's shell) asks about unsaved changes first.
        embed::logic(ctx, || self.app.close_decision());
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
        self.panels.pump_with(self.app.dialog_host_mut(), Some(frame));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.finish();
    }
}

/// Open a document handed over by another app ("Open with", DexFiles, "Share", the start
/// command line) as File › Open does, and leave the Start screen (Backstage) for it, as WordCraft
/// does with documents Finder hands over on macOS: the app starts on the Start screen before the
/// document arrives. A document that can't be opened says why in the status bar, also out of
/// Backstage, where that shows.
pub fn open_document(app: &mut WordApp, path: &str) {
    if let Err(e) = app.open_from_platform(path, None) {
        app.report_open_failure(path, &e);
    }
    app.ui.backstage = false;
}

/// The window's options, shared by Android and the desktop binary.
pub fn native_options(renderer: eframe::Renderer) -> eframe::NativeOptions {
    eframe::NativeOptions {
        renderer,
        viewport: egui::ViewportBuilder::default()
            .with_title("DexWordCraft")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 420.0])
            .with_app_id("io.github.dexwordcraft")
            .with_drag_and_drop(true),
        ..Default::default()
    }
}

/// Run the window with wgpu, then with glow if wgpu can't start (old or unusual GPU drivers).
/// `create` builds the app once a renderer has started.
pub fn run(
    mut options: impl FnMut(eframe::Renderer) -> eframe::NativeOptions,
    mut create: impl FnMut(&eframe::CreationContext<'_>) -> Result<Box<dyn eframe::App>, String>,
) {
    let mut last_error = None;
    for renderer in [eframe::Renderer::Wgpu, eframe::Renderer::Glow] {
        let result = eframe::run_native("DexWordCraft", options(renderer), Box::new(|cc| create(cc).map_err(Into::into)));
        match result {
            Ok(()) => return,
            Err(e) => {
                log::error!("dexwordcraft: the {renderer} renderer could not start: {e}");
                #[cfg(target_os = "android")]
                craft_android::android::diag(&format!("the {renderer} renderer could not start: {e}"));
                last_error = Some(e);
            }
        }
    }
    if let Some(e) = last_error {
        log::error!("dexwordcraft: no renderer could start: {e}");
    }
}

/// The WordCraft release `upstream/` is at (its workspace version).
pub fn wordcraft_version() -> &'static str {
    const MANIFEST: &str = include_str!("../../../upstream/Cargo.toml");
    MANIFEST.lines().find_map(|l| l.strip_prefix("version = \"").and_then(|v| v.strip_suffix('"'))).unwrap_or("unknown")
}

/// A POSIX locale (`es_ES.UTF-8`, `sr_RS@latin`, as craft-android puts in `LANG`) as the BCP 47
/// tag WordCraft's `WORDCRAFT_LANGUAGE` takes (`es-ES`); `None` for `C`, `POSIX` or nothing.
pub fn language_tag(posix: &str) -> Option<String> {
    let base = posix.split(['.', '@']).next().unwrap_or_default().trim();
    if base.is_empty() || base.eq_ignore_ascii_case("C") || base.eq_ignore_ascii_case("POSIX") {
        return None;
    }
    Some(base.replace('_', "-"))
}

/// The renderer that started, for the diagnostics report.
pub fn renderer_line(cc: &eframe::CreationContext<'_>) -> String {
    match &cc.wgpu_render_state {
        Some(state) => {
            let adapter = state.adapter.get_info();
            format!("renderer wgpu, {} ({:?}, {:?})", adapter.name, adapter.device_type, adapter.backend)
        }
        None if cc.gl.is_some() => "renderer glow (OpenGL ES)".to_owned(),
        None => "renderer unknown".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_android_locale_becomes_a_language_tag() {
        assert_eq!(language_tag("es_ES.UTF-8").as_deref(), Some("es-ES"));
        assert_eq!(language_tag("pt_BR").as_deref(), Some("pt-BR"));
        assert_eq!(language_tag("sr_RS@latin").as_deref(), Some("sr-RS"));
        assert_eq!(language_tag("de").as_deref(), Some("de"));
        assert_eq!(language_tag("C.UTF-8"), None);
        assert_eq!(language_tag("POSIX"), None);
        assert_eq!(language_tag(""), None);
    }

    /// The app starts on the Start screen; a document another app hands over a moment later
    /// (DexFiles, "Open with") shows instead of it.
    #[test]
    fn a_document_handed_over_after_start_leaves_the_start_screen() {
        let dir = std::env::temp_dir().join(format!("dexwordcraft-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Letter.txt");
        std::fs::write(&path, "Dear editor").unwrap();
        let mut app = WordApp::new(Session::new(wordcraft_engine::doc::Document::new()), Services::default());
        app.start_screen();
        assert!(app.ui.backstage, "the app starts on the Start screen");
        open_document(&mut app, path.to_str().unwrap());
        assert!(!app.ui.backstage, "the opened document shows");
        assert_eq!(app.session.doc.plain_text(wordcraft_engine::doc::StoryRef::Body).trim(), "Dear editor");
        // One that can't be opened leaves it too, so the status bar can say why.
        app.start_screen();
        open_document(&mut app, dir.join("Missing.docx").to_str().unwrap());
        assert!(!app.ui.backstage);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upstream_has_a_version() {
        assert!(wordcraft_version().split('.').count() == 3, "{}", wordcraft_version());
    }
}
