//! Native entry point: one window, software-rendered viewport.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// `brush-studio [FILE]`: opens FILE (.brush, .ply, .obj or .glb) at start. This is what "Open with", a file
/// association, or dropping a file on the executable passes.
#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result<()> {
    // macOS used to pass a `-psn_…` process serial number; skip flags.
    let file = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .find(|p| !p.to_string_lossy().starts_with('-'));
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(
                eframe::egui_wgpu::WgpuSetupCreateNew {
                    power_preference: eframe::wgpu::PowerPreference::HighPerformance,
                    ..Default::default()
                },
            ),
            ..Default::default()
        },
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Brush Studio")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "Brush Studio",
        options,
        Box::new(move |cc| {
            let mut app = brush_studio::StudioApp::new(cc);
            if let Some(path) = file {
                app.open_path(&path);
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;
    let web_options = eframe::WebOptions::default();
    wasm_bindgen_futures::spawn_local(async {
        let document = eframe::web_sys::window()
            .and_then(|w| w.document())
            .expect("no document");
        let canvas = document
            .get_element_by_id("brush-studio-canvas")
            .expect("no #brush-studio-canvas")
            .dyn_into::<eframe::web_sys::HtmlCanvasElement>()
            .expect("canvas element is not a canvas");
        if let Some(loading) = document.get_element_by_id("loading") {
            loading.remove();
        }
        eframe::WebRunner::new()
            .start(
                canvas,
                web_options,
                Box::new(|cc| Ok(Box::new(brush_studio::StudioApp::new(cc)))),
            )
            .await
            .expect("failed to start Brush Studio");
    });
}
