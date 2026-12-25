#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

#[cfg(windows)]
fn main() {
    // The second start for the fast scan, with administrator rights. No window opens.
    if let Some(code) = dsm_windows::help() {
        std::process::exit(code);
    }
    dsm_windows::show_cloud_placeholders();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "DiskSpaceMonitor",
        options,
        Box::new(|cc| Ok(Box::new(dsm_gui::App::new(&cc.egui_ctx, dsm_gui::windows_system())))),
    );
    if let Err(e) = result {
        dsm_windows::show_error(&dsm_gui::could_not_start(&e.to_string()));
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("DiskSpaceMonitor works on Windows only.");
    std::process::exit(2);
}
