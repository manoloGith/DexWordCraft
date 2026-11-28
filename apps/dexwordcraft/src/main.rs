//! DexWordCraft in a desktop window, to iterate without a device:
//! `cargo run -p dexwordcraft --features desktop -- [--sample] [document.docx…]`, with the
//! desktop's own pickers, clipboard and printers.

fn main() {
    let mut launch = dexwordcraft::Launch::default();
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--sample" => launch.sample = true,
            _ => launch.files.push(a),
        }
    }
    dexwordcraft::run(dexwordcraft::native_options, |cc| {
        log::info!("dexwordcraft: {}", dexwordcraft::renderer_line(cc));
        let word = dexwordcraft::DexWord::new(cc, &launch, None)?;
        Ok(Box::new(craft_android::Shell::new(word).on_focus_lost(|w| w.focus_lost()).title(dexwordcraft::DexWord::title).on_theme_change(dexwordcraft::DexWord::on_theme_change)))
    });
}
