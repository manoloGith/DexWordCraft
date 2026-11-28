//! The Android side: the entry point, and the system services WordCraft reaches through
//! craft-libs, on craft-android: rfd's pickers (the Storage Access Framework) and arboard's
//! clipboard, patched with Android backends (craft-android/vendor), and Android's print dialog
//! as the print spool's backend. Everything else (the JNI bridge, the environment, the activity's
//! input, the lifecycle) is craft-android's.

use std::path::PathBuf;
use std::sync::Arc;

use craft::print::spool::{Pending, SpoolBackend};
use craft_android::android::{self as platform, AndroidApp, clipboard::Clip, pickers::PickKind};

use crate::{DexWord, Launch};

/// Entry point, called by android-activity on the activity's own thread.
#[allow(unsafe_code)] // `no_mangle` is how android-activity's glue finds the entry point
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    let config = platform::Config { log_tag: "dexwordcraft", asset_dirs: Vec::new() };
    let Some(started) = platform::start(&app, &config) else { return };
    set_language();
    platform::diag(&format!("DexWordCraft {} (WordCraft {})", env!("CARGO_PKG_VERSION"), crate::wordcraft_version()));
    // The system pickers and clipboard behind craft-libs' file service and clipboard.
    rfd::set_backend(Box::new(SafPickers));
    arboard::set_backend(Box::new(SystemClipboard));
    let print: Arc<dyn SpoolBackend> = Arc::new(AndroidPrint { dir: started.data_dir.join("cache/print") });
    let launch = Launch::default();
    crate::run(
        |renderer| platform::native_options(&app, crate::native_options(renderer)),
        |cc| {
            platform::events::set_context(cc.egui_ctx.clone());
            platform::diag(&crate::renderer_line(cc));
            let word = DexWord::new(cc, &launch, Some(print.clone()))?;
            // "Open with", DexFiles, "Share" and drops arrive as the desktop's OS requests do.
            let intake = word.intake();
            platform::events::on_open(move |paths| intake.open(paths.into_iter().map(PathBuf::from).collect()));
            // craft-android's shell: the activity's mouse, keyboard and insets, Back as the close
            // button (WordCraft asks about unsaved documents), the title for DeX's taskbar.
            Ok(Box::new(
                craft_android::Shell::new(word).on_focus_lost(|w| w.focus_lost()).title(DexWord::title).on_theme_change(DexWord::on_theme_change),
            ))
        },
    );
    // The window closed (WordCraft allowed it, after asking about unsaved changes).
    platform::finish();
}

/// WordCraft's interface language follows `WORDCRAFT_LANGUAGE`, then the system's. craft-android
/// has put the system's in `LANG` (`es_ES.UTF-8`); hand it over in the form WordCraft reads.
/// Before the interface starts its threads.
#[allow(unsafe_code)] // `set_var` before any other thread reads the environment
fn set_language() {
    if std::env::var_os("WORDCRAFT_LANGUAGE").is_some() {
        return;
    }
    let Some(tag) = std::env::var("LANG").ok().and_then(|l| crate::language_tag(&l)) else { return };
    platform::diag(&format!("language {tag}"));
    // SAFETY: called on `android_main`'s thread right after craft-android's `start` (which sets
    // `HOME`, the XDG folders and `LANG` the same way), before eframe or WordCraft start threads.
    unsafe { std::env::set_var("WORDCRAFT_LANGUAGE", tag) };
}

/// rfd's backend: the Storage Access Framework. craft-libs' file service asks from its own
/// threads, never the interface's, so the picker (another activity) can pause this one.
struct SafPickers;

impl rfd::Backend for SafPickers {
    fn pick(&self, kind: rfd::Kind, request: rfd::Request) -> rfd::Answer<Vec<PathBuf>> {
        let kind = match kind {
            rfd::Kind::OpenFile => PickKind::OpenFile,
            rfd::Kind::OpenFiles => PickKind::OpenFiles,
            rfd::Kind::Folder => PickKind::Folder,
            rfd::Kind::Folders => PickKind::Folders,
            rfd::Kind::Save => PickKind::Save,
        };
        platform::pickers::pick(kind, request.title.as_deref(), &request.filters, request.file_name.as_deref())
    }
}

/// arboard's backend: Android's clipboard.
struct SystemClipboard;

impl arboard::Backend for SystemClipboard {
    fn get(&self) -> Option<arboard::Content> {
        Some(match platform::clipboard::get()? {
            Clip::Text(text) => arboard::Content::Text(text),
            Clip::Html { html, text } => arboard::Content::Html { html, alt: Some(text) },
            Clip::Image { width, height, rgba } => arboard::Content::Image { width, height, bytes: rgba },
            Clip::Files(paths) => arboard::Content::Files(paths),
        })
    }

    fn set(&self, content: arboard::Content) -> Result<(), String> {
        platform::clipboard::set(match content {
            arboard::Content::Text(text) => Clip::Text(text),
            arboard::Content::Html { html, alt } => Clip::Html { html, text: alt.unwrap_or_default() },
            arboard::Content::Image { width, height, bytes } => Clip::Image { width, height, rgba: bytes },
            arboard::Content::Files(paths) => Clip::Files(paths),
        })
    }
}

/// File › Print: WordCraft composes the PDF; Android's print dialog takes it from there (printer,
/// copies, two-sided), as the browser's does for the web version.
struct AndroidPrint {
    dir: PathBuf,
}

impl SpoolBackend for AndroidPrint {
    fn printers(&self) -> Option<Vec<craft::print::Printer>> {
        None
    }

    fn chooses_printer(&self) -> bool {
        false
    }

    fn prepare(&self, pdf: Vec<u8>, _job: craft::print::Job) -> Pending {
        let dir = self.dir.clone();
        Pending {
            // The system dialog takes the job at once; there is nothing left to cancel.
            cancel: Box::new(|| false),
            run: Box::new(move || platform::print::print_pdf(&pdf, "WordCraft", &dir).map(|_| String::new()).map_err(craft::print::Error::Spool)),
            waits_after_cancel: false,
        }
    }
}
