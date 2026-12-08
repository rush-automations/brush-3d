//! Brush Studio: a pure-Rust desktop and web editor for the Brush engine.
//!
//! Features:
//! - Interactive PBR preview + progressive deterministic BVH path tracer (`brush-render`) with À-Trous denoising
//!   and instant AgX / PBR Neutral photographic finishing.
//! - Ambience presets (Studio, Daylight, Golden Hour, Overcast, Dusk, Night) with physical sky, procedural ground,
//!   and height-graded fog.
//! - Curated physical material presets and procedural surface weathering.
//! - Full deterministic editing: primitives, splat spray/erase/bake, undo/redo, journal, measure, and `.brush`/PLY/OBJ/GLB/PNG export.

pub mod files;
pub mod gpu;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use brush_engine::{Actor, Applied, Document};
use brush_mesh::math::{norm, Vec3};
use brush_mesh::{Measure, Mesh, Op};
#[cfg(target_arch = "wasm32")]
use brush_render::{render_pbr_fast, ProgressiveTracer};
use brush_render::{
    Ambience, AmbiencePreset, GroundKind, MaterialPreset, RenderMode, RenderSettings, SceneAccel,
    ToneMapper,
};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, TextureHandle, TextureOptions, Ui};
use files::ExportFormat;

const MAX_VIEW: (u32, u32) = (1400, 900);
#[cfg(not(target_arch = "wasm32"))]
const CPU_PREVIEW_MAX_W: u32 = 480;
#[cfg(target_arch = "wasm32")]
const CPU_PREVIEW_MAX_W: u32 = 640;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ComputeBackend {
    Gpu,
    Cpu,
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Spray,
    Erase,
}

/// A file picked in the browser, waiting for the next frame to open it: `(name, bytes)`.
type Pending = Rc<RefCell<Option<(String, Vec<u8>)>>>;

struct Orbit {
    yaw: f32,
    pitch: f32,
    dist: f32,
    target: Vec3,
    fov_deg: f64,
}

impl Orbit {
    fn eye(&self) -> Vec3 {
        let (sy, cy) = (libm::sinf(self.yaw), libm::cosf(self.yaw));
        let (sp, cp) = (libm::sinf(self.pitch), libm::cosf(self.pitch));
        [
            self.target[0] + self.dist * sy * cp,
            self.target[1] + self.dist * sp,
            self.target[2] + self.dist * cy * cp,
        ]
    }

    fn camera(&self) -> brush_render::Camera {
        brush_render::Camera {
            eye: self.eye().map(|v| v as f64),
            target: self.target.map(|v| v as f64),
            fov_deg: self.fov_deg,
        }
    }

    fn home() -> Orbit {
        Orbit {
            yaw: 0.65,
            pitch: 0.34,
            dist: 4.2,
            target: [0.0, 0.72, 0.0],
            fov_deg: 50.0,
        }
    }

    /// Frames `mesh` from the current direction, so any model, millimetre part or building, fills the view.
    fn framing(&self, mesh: &Mesh) -> Orbit {
        let Some((lo, hi)) = mesh.bounds() else {
            return Orbit::home();
        };
        let center = [0, 1, 2].map(|i| (lo[i] + hi[i]) * 0.5);
        let d = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let radius = 0.5 * libm::sqrtf(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
        if !radius.is_finite() || !center.iter().all(|c| c.is_finite()) {
            return Orbit::home();
        }
        let half_fov = (self.fov_deg as f32 * 0.5).to_radians();
        Orbit {
            yaw: self.yaw,
            pitch: self.pitch,
            dist: radius.max(1.0e-3) / libm::sinf(half_fov).max(0.1) * 1.18,
            target: center,
            fov_deg: self.fov_deg,
        }
    }
}

pub struct StudioApp {
    doc: Document,
    orbit: Orbit,
    tool: Tool,
    spray_color: [u8; 3],
    spray_radius: f64,
    spray_size: f64,
    spray_flow: f64,
    spray_opacity: f64,
    spray_drip: f64,
    erase_radius: f64,
    stroke_seed: u32,
    stroke_dabs: u32,
    tex: Option<TextureHandle>,
    tex_size: (u32, u32),
    requested_size: (u32, u32),
    view_dirty: bool,
    post_dirty: bool,
    interacting: bool,
    settings: RenderSettings,
    material_preset: MaterialPreset,
    backend: ComputeBackend,
    gpu: Option<gpu::GpuRenderer>,
    gpu_scene_dirty: bool,
    gpu_unavailable_reason: Option<String>,
    scene_arc: Option<(Arc<Mesh>, Arc<SceneAccel>)>,
    #[cfg(not(target_arch = "wasm32"))]
    cpu_worker: cpu_worker::CpuWorker,
    #[cfg(not(target_arch = "wasm32"))]
    cpu_job_seq: u64,
    #[cfg(target_arch = "wasm32")]
    tracer: Option<ProgressiveTracer>,
    last_frame_rgba: Vec<u8>,
    last_frame_size: (u32, u32),
    last_render_ms: f32,
    hud_label: String,
    log: Vec<String>,
    status: String,
    measure: Option<Measure>,
    /// Base name for saving and exporting, taken from the last file opened or saved.
    file_name: String,
    /// Surface plus placed objects, when the document has a scene (opened from a `.brush`); rebuilt on change.
    flat: Option<Mesh>,
    /// Window title to set on the next frame.
    title: Option<String>,
    pending: Pending,
}

impl StudioApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut settings = RenderSettings {
            mode: RenderMode::PathTrace,
            ambience: Ambience::from_preset(AmbiencePreset::Studio),
            material: MaterialPreset::VertexMatte.material(),
            samples: 64,
            max_bounces: 4,
            ..RenderSettings::default()
        };
        settings.material.roughness = 0.42;
        settings.material.clearcoat = 0.35;

        let (gpu, gpu_unavailable_reason) = match cc.wgpu_render_state.as_ref() {
            Some(rs) => match gpu::GpuRenderer::new(rs, 800, 600) {
                Ok(g) => (Some(g), None),
                Err(e) => (None, Some(e)),
            },
            None => (
                None,
                Some("No wgpu GPU render state available; running on multi-threaded CPU".into()),
            ),
        };
        let backend = if gpu.is_some() {
            ComputeBackend::Gpu
        } else {
            ComputeBackend::Cpu
        };

        let mut app = Self {
            doc: Document::new(Mesh::default()),
            orbit: Orbit::home(),
            tool: Tool::Spray,
            spray_color: [185, 42, 34],
            spray_radius: 0.38,
            spray_size: 0.055,
            spray_flow: 0.55,
            spray_opacity: 1.0,
            spray_drip: 0.15,
            erase_radius: 0.45,
            stroke_seed: 1,
            stroke_dabs: 0,
            tex: None,
            tex_size: (0, 0),
            requested_size: (0, 0),
            view_dirty: true,
            post_dirty: false,
            interacting: false,
            settings,
            material_preset: MaterialPreset::VertexMatte,
            backend,
            gpu,
            gpu_scene_dirty: true,
            gpu_unavailable_reason,
            scene_arc: None,
            #[cfg(not(target_arch = "wasm32"))]
            cpu_worker: cpu_worker::CpuWorker::spawn(cc.egui_ctx.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            cpu_job_seq: 0,
            #[cfg(target_arch = "wasm32")]
            tracer: None,
            last_frame_rgba: Vec::new(),
            last_frame_size: (0, 0),
            last_render_ms: 0.0,
            hud_label: "Preparing…".into(),
            log: Vec::new(),
            status: "Spray with left mouse; orbit with right mouse (or Shift-drag). \
                     Open or drop a .brush, PLY, OBJ or GLB file."
                .into(),
            measure: None,
            file_name: "studio".into(),
            flat: None,
            title: None,
            pending: Pending::default(),
        };
        app.build_showcase_scene();
        app
    }

    fn build_showcase_scene(&mut self) {
        self.doc = Document::new(Mesh::default());
        self.log.clear();
        let ops = [
            serde_json::json!({
                "op": "addBox",
                "box": { "center": [0.0, 0.12, 0.0], "size": [2.8, 0.24, 2.2], "yawDeg": 12.0 },
                "color": [214, 208, 198],
            }),
            serde_json::json!({
                "op": "addLathe",
                "base": [-0.35, 0.24, 0.1],
                "profile": [
                    [0.02, 0.0],
                    [0.36, 0.03],
                    [0.48, 0.34],
                    [0.42, 0.72],
                    [0.22, 1.04],
                    [0.27, 1.24],
                    [0.21, 1.26]
                ],
                "segments": 40,
                "color": [210, 108, 72],
                "capped": true,
            }),
            serde_json::json!({
                "op": "addSphere",
                "center": [0.68, 0.62, 0.36],
                "radii": [0.38, 0.38, 0.38],
                "segments": 40,
                "rings": 20,
                "color": [86, 128, 146],
            }),
            serde_json::json!({
                "op": "addFrustum",
                "base": [0.55, 0.24, -0.58],
                "radiusBottom": 0.26,
                "radiusTop": 0.18,
                "height": 0.92,
                "segments": 32,
                "color": [224, 186, 118],
            }),
        ];
        for op in ops {
            self.apply_json(op);
        }
        self.orbit = Orbit::home();
        self.doc_changed();
    }

    /// Something changed the document: redraw, rebuild acceleration structure, and re-measure when needed.
    fn doc_changed(&mut self) {
        self.view_dirty = true;
        self.measure = None;
        self.flat = None;
        self.scene_arc = None;
        self.gpu_scene_dirty = true;
        #[cfg(target_arch = "wasm32")]
        {
            self.tracer = None;
        }
    }

    fn actor() -> Actor {
        Actor {
            id: "studio".into(),
            kind: None,
        }
    }

    /// Builds an op from JSON (the same wire format every other target uses) and applies it.
    fn apply_json(&mut self, value: serde_json::Value) -> Option<Applied> {
        let op: Op = match serde_json::from_value(value) {
            Ok(op) => op,
            Err(e) => {
                self.status = format!("bad op: {e}");
                return None;
            }
        };
        let name = op.name();
        match self.doc.apply(op, Self::actor()) {
            Ok(applied) => {
                self.log
                    .push(format!("{name} (+{})", applied.outcome.count));
                self.doc_changed();
                Some(applied)
            }
            Err(e) => {
                self.status = format!("op rejected: {e}");
                None
            }
        }
    }

    fn spray_op(&self, center: Vec3, view: Vec3) -> serde_json::Value {
        serde_json::json!({
            "op": "splatPaint",
            "dabs": [{ "center": center, "pressure": 1.0 }],
            "radius": self.spray_radius,
            "size": self.spray_size,
            "color": self.spray_color,
            "opacity": self.spray_opacity,
            "flow": self.spray_flow,
            "variation": 0.25,
            "colorNoise": 0.15,
            "drip": self.spray_drip,
            "seed": self.stroke_seed.wrapping_add(self.stroke_dabs),
            "view": view,
            "align": true,
        })
    }

    /// A ray through the pointer, in the same projection the rasteriser uses.
    fn pointer_ray(&self, rect: Rect, pos: Pos2) -> Option<(Vec3, Vec3)> {
        let w = rect.width().max(1.0);
        let h = rect.height().max(1.0);
        let nx = (pos.x - rect.min.x) / w * 2.0 - 1.0;
        let ny = -((pos.y - rect.min.y) / h * 2.0 - 1.0);
        let eye = self.orbit.eye();
        let fwd = norm([
            self.orbit.target[0] - eye[0],
            self.orbit.target[1] - eye[1],
            self.orbit.target[2] - eye[2],
        ]);
        let reference_up = if fwd[1].abs() > 0.9999 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let right = norm([
            fwd[1] * reference_up[2] - fwd[2] * reference_up[1],
            fwd[2] * reference_up[0] - fwd[0] * reference_up[2],
            fwd[0] * reference_up[1] - fwd[1] * reference_up[0],
        ]);
        let up = [
            right[1] * fwd[2] - right[2] * fwd[1],
            right[2] * fwd[0] - right[0] * fwd[2],
            right[0] * fwd[1] - right[1] * fwd[0],
        ];
        let f = 1.0 / libm::tanf((self.orbit.fov_deg as f32).to_radians() * 0.5);
        let aspect = w / h;
        let dir = norm([
            right[0] * nx * aspect / f + up[0] * ny / f + fwd[0],
            right[1] * nx * aspect / f + up[1] * ny / f + fwd[1],
            right[2] * nx * aspect / f + up[2] * ny / f + fwd[2],
        ]);
        Some((eye, dir))
    }

    fn paint_at(&mut self, rect: Rect, pos: Pos2) {
        let Some((eye, dir)) = self.pointer_ray(rect, pos) else {
            return;
        };
        let Some(hit) = self.doc.raycast(eye, dir) else {
            return;
        };
        match self.tool {
            Tool::Spray => {
                if self
                    .apply_json(self.spray_op(hit.point, hit.normal))
                    .is_some()
                {
                    self.stroke_dabs += 1;
                }
            }
            Tool::Erase => {
                self.apply_json(serde_json::json!({
                    "op": "splatErase",
                    "dabs": [{ "center": hit.point, "pressure": 1.0 }],
                    "radius": self.erase_radius,
                }));
                self.stroke_dabs += 1;
            }
        }
    }

    fn tool_panel(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Create");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Box").clicked() {
                    self.apply_json(serde_json::json!({
                        "op": "addBox",
                        "box": { "center": [0.0, 0.5, 0.0], "size": [1.0, 1.0, 1.0] },
                    }));
                }
                if ui.button("Sphere").clicked() {
                    self.apply_json(serde_json::json!({
                        "op": "addSphere",
                        "center": [0.0, 0.75, 0.0],
                        "radii": [0.75, 0.75, 0.75],
                        "segments": 48,
                        "rings": 24,
                    }));
                }
                if ui.button("Lathe").clicked() {
                    self.apply_json(serde_json::json!({
                        "op": "addLathe",
                        "base": [0.0, 0.0, 0.0],
                        "profile": [[0.05, 0.0], [0.5, 0.05], [0.42, 0.5], [0.55, 1.0], [0.3, 1.5], [0.02, 1.6]],
                    }));
                }
                if ui.button("Showcase").clicked() {
                    self.build_showcase_scene();
                    self.status = "Loaded showcase scene".into();
                }
                if ui.button("Clear").clicked() {
                    self.doc = Document::new(Mesh::default());
                    self.log.push("clear".into());
                    self.doc_changed();
                }
            });
            ui.separator();
            ui.heading("Splat paint");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tool, Tool::Spray, "Spray");
                ui.selectable_value(&mut self.tool, Tool::Erase, "Erase");
            });
            ui.add(egui::Slider::new(&mut self.spray_radius, 0.05..=2.0).text("radius"));
            ui.add(egui::Slider::new(&mut self.spray_size, 0.01..=0.3).text("splat size"));
            ui.add(egui::Slider::new(&mut self.spray_flow, 0.05..=1.0).text("flow"));
            ui.add(egui::Slider::new(&mut self.spray_opacity, 0.05..=1.0).text("opacity"));
            ui.add(egui::Slider::new(&mut self.spray_drip, 0.0..=1.0).text("drip"));
            ui.add(egui::Slider::new(&mut self.erase_radius, 0.05..=2.0).text("erase radius"));
            ui.horizontal(|ui| {
                ui.label("colour");
                let mut c = Color32::from_rgb(
                    self.spray_color[0],
                    self.spray_color[1],
                    self.spray_color[2],
                );
                if ui.color_edit_button_srgba(&mut c).changed() {
                    self.spray_color = [c.r(), c.g(), c.b()];
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Bake splats").clicked() {
                    self.apply_json(
                        serde_json::json!({ "op": "splatBake", "strength": 1.0, "clear": true }),
                    );
                }
                if ui.button("Clear splats").clicked() {
                    self.apply_json(serde_json::json!({
                        "op": "splatErase",
                        "dabs": [{ "center": [0.0, 0.0, 0.0], "pressure": 1.0 }],
                        "radius": 1.0e9,
                    }));
                }
            });
            ui.separator();
            ui.heading("History");
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.doc.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                    && self.doc.undo()
                {
                    self.log.push("undo".into());
                    self.doc_changed();
                }
                if ui
                    .add_enabled(self.doc.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                    && self.doc.redo()
                {
                    self.log.push("redo".into());
                    self.doc_changed();
                }
            });
            ui.separator();
            ui.heading("File");
            ui.horizontal(|ui| {
                ui.label("name");
                ui.add(egui::TextEdit::singleline(&mut self.file_name).desired_width(120.0));
            });
            ui.horizontal(|ui| {
                if ui
                    .button("Open…")
                    .on_hover_text(
                        "A .brush project, PLY, OBJ or GLB (Ctrl+O, or drop a file on the window)",
                    )
                    .clicked()
                {
                    self.open_dialog(ui.ctx());
                }
                if ui
                    .button("Save .brush")
                    .on_hover_text("Everything, journal included, as .brush (Ctrl+S)")
                    .clicked()
                {
                    self.export(ExportFormat::Brush);
                }
            });
            ui.horizontal(|ui| {
                ui.label("export");
                for format in ExportFormat::INTERCHANGE {
                    if ui
                        .button(format.extension().to_ascii_uppercase())
                        .on_hover_text(format.label())
                        .clicked()
                    {
                        self.export(format);
                    }
                }
                if ui
                    .button("PNG")
                    .on_hover_text("Save current rendered image as PNG")
                    .clicked()
                {
                    self.export_render_png();
                }
            });
            if ui.button("Frame model").clicked() {
                self.frame_model();
            }
        });
    }

    fn side_panel(&mut self, ui: &mut Ui) {
        let mut transport_changed = false;
        let mut post_changed = false;
        let mut camera_changed = false;

        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::CollapsingHeader::new("Ambience")
                .default_open(true)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for &preset in AmbiencePreset::ALL {
                            if ui
                                .selectable_label(
                                    self.settings.ambience.preset == preset,
                                    preset.label(),
                                )
                                .clicked()
                            {
                                self.settings.ambience = Ambience::from_preset(preset);
                                transport_changed = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    let a = &mut self.settings.ambience;
                    transport_changed |= ui
                        .add(
                            egui::Slider::new(&mut a.sun_elevation_deg, -30.0..=85.0)
                                .text("sun elev"),
                        )
                        .changed();
                    transport_changed |= ui
                        .add(
                            egui::Slider::new(&mut a.sun_azimuth_deg, 0.0..=360.0).text("sun azim"),
                        )
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut a.sun_intensity, 0.0..=3.0).text("sun power"))
                        .changed();
                    transport_changed |= ui
                        .add(
                            egui::Slider::new(&mut a.sun_softness_deg, 0.35..=18.0)
                                .text("softness"),
                        )
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut a.sky_haze, 0.2..=4.0).text("sky haze"))
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut a.fog.density, 0.0..=0.5).text("fog"))
                        .changed();
                    if a.fog.density > 0.001 {
                        transport_changed |= ui
                            .add(
                                egui::Slider::new(&mut a.fog.height, 0.2..=15.0).text("fog height"),
                            )
                            .changed();
                    }
                    ui.horizontal(|ui| {
                        ui.label("ground");
                        egui::ComboBox::from_id_salt("ground_kind")
                            .selected_text(a.ground.label())
                            .show_ui(ui, |ui| {
                                for &gk in GroundKind::ALL {
                                    if ui.selectable_value(&mut a.ground, gk, gk.label()).changed()
                                    {
                                        transport_changed = true;
                                    }
                                }
                            });
                    });
                    post_changed |= ui.checkbox(&mut a.auto_exposure, "Auto exposure").changed();
                });

            egui::CollapsingHeader::new("Material & Surface")
                .default_open(true)
                .show(ui, |ui| {
                    egui::ComboBox::from_id_salt("material_preset")
                        .selected_text(self.material_preset.label())
                        .show_ui(ui, |ui| {
                            for &mp in MaterialPreset::ALL {
                                if ui
                                    .selectable_value(&mut self.material_preset, mp, mp.label())
                                    .changed()
                                {
                                    self.settings.material = mp.material();
                                    transport_changed = true;
                                }
                            }
                        });
                    let m = &mut self.settings.material;
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut m.roughness, 0.02..=1.0).text("roughness"))
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut m.metalness, 0.0..=1.0).text("metalness"))
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut m.clearcoat, 0.0..=1.0).text("clearcoat"))
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut m.transmission, 0.0..=1.0).text("glass"))
                        .changed();
                    if m.transmission > 0.01 {
                        transport_changed |= ui
                            .add(egui::Slider::new(&mut m.ior, 1.05..=2.4).text("IOR"))
                            .changed();
                    }
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut m.sheen, 0.0..=1.0).text("sheen"))
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut m.emission_strength, 0.0..=10.0).text("glow"))
                        .changed();
                    let w = &mut self.settings.weathering;
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut w.wetness, 0.0..=1.0).text("wetness"))
                        .changed();
                    transport_changed |= ui
                        .add(
                            egui::Slider::new(&mut w.micro_roughness, 0.0..=1.0)
                                .text("micro texture"),
                        )
                        .changed();
                });

            egui::CollapsingHeader::new("Camera & Finish")
                .default_open(true)
                .show(ui, |ui| {
                    let p = &mut self.settings.post;
                    ui.horizontal(|ui| {
                        ui.label("tone");
                        egui::ComboBox::from_id_salt("tone_mapper")
                            .selected_text(p.tone_mapper.label())
                            .show_ui(ui, |ui| {
                                for &tm in ToneMapper::ALL {
                                    if ui
                                        .selectable_value(&mut p.tone_mapper, tm, tm.label())
                                        .changed()
                                    {
                                        post_changed = true;
                                    }
                                }
                            });
                    });
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.exposure_ev, -3.5..=3.5).text("exposure"))
                        .changed();
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.shadows, 0.0..=1.0).text("shadows"))
                        .changed();
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.highlights, 0.0..=1.0).text("highlights"))
                        .changed();
                    post_changed |= ui
                        .add(
                            egui::Slider::new(&mut p.temperature_k, 3000.0..=9500.0)
                                .text("warmth K"),
                        )
                        .changed();
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.contrast, -0.6..=0.8).text("contrast"))
                        .changed();
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.saturation, 0.0..=1.8).text("saturation"))
                        .changed();
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.bloom, 0.0..=0.8).text("bloom"))
                        .changed();
                    post_changed |= ui
                        .add(egui::Slider::new(&mut p.vignette, 0.0..=0.8).text("vignette"))
                        .changed();
                    post_changed |= ui.checkbox(&mut p.denoise, "Denoise").changed();
                    ui.separator();
                    camera_changed |= ui
                        .add(egui::Slider::new(&mut self.orbit.fov_deg, 25.0..=85.0).text("FOV"))
                        .changed();
                    transport_changed |= ui
                        .add(egui::Slider::new(&mut self.settings.samples, 8..=128).text("samples"))
                        .changed();
                    transport_changed |= ui
                        .add(
                            egui::Slider::new(&mut self.settings.max_bounces, 1..=8)
                                .text("bounces"),
                        )
                        .changed();
                    transport_changed |= ui
                        .add(
                            egui::Slider::new(&mut self.settings.aperture, 0.0..=0.18)
                                .text("DoF blur"),
                        )
                        .changed();
                    if self.settings.aperture > 0.001 {
                        transport_changed |= ui
                            .add(
                                egui::Slider::new(&mut self.settings.focus_distance, 0.0..=20.0)
                                    .text("focus m"),
                            )
                            .changed();
                    }
                });

            egui::CollapsingHeader::new("Model & Journal")
                .default_open(false)
                .show(ui, |ui| {
                    let mesh = self.doc.mesh();
                    ui.label(format!("vertices  {}", mesh.vertex_count()));
                    ui.label(format!("faces     {}", mesh.face_count()));
                    ui.label(format!("splats    {}", mesh.splats.len()));
                    ui.label(format!("hash      {}", self.doc.hash()));
                    if ui.button("Measure").clicked() {
                        self.measure = Some(mesh.measure());
                    }
                    if let Some(m) = &self.measure {
                        ui.label(format!("volume    {:.4}", m.volume));
                        ui.label(format!("area      {:.4}", m.surface_area));
                        ui.label(format!(
                            "centroid  {:.3} {:.3} {:.3}",
                            m.centroid[0], m.centroid[1], m.centroid[2]
                        ));
                        ui.label(format!("closed    {}", m.closed));
                    }
                    ui.separator();
                    for (i, line) in self.log.iter().enumerate().rev().take(40) {
                        ui.label(format!("{:>3}  {line}", i + 1));
                    }
                });
        });

        if camera_changed || transport_changed {
            self.view_dirty = true;
            #[cfg(target_arch = "wasm32")]
            if let Some(tracer) = &mut self.tracer {
                tracer.update_settings(self.settings);
                if camera_changed {
                    let (tw, th) = tracer.size();
                    tracer.reset_camera(self.orbit.camera(), tw, th);
                }
            }
        } else if post_changed {
            self.post_dirty = true;
            #[cfg(target_arch = "wasm32")]
            if let Some(tracer) = &mut self.tracer {
                tracer.update_settings(self.settings);
            }
        }
    }

    fn ensure_scene_arcs(&mut self) -> (Arc<Mesh>, Arc<SceneAccel>) {
        if let Some((mesh, accel)) = &self.scene_arc {
            return (Arc::clone(mesh), Arc::clone(accel));
        }
        let mesh_ref = self.current_mesh().clone();
        let accel = Arc::new(SceneAccel::build(&mesh_ref));
        let mesh = Arc::new(mesh_ref);
        self.scene_arc = Some((Arc::clone(&mesh), Arc::clone(&accel)));
        (mesh, accel)
    }

    fn current_mesh(&mut self) -> &Mesh {
        if self.doc.scene().is_empty() {
            self.doc.mesh()
        } else {
            let doc = &self.doc;
            self.flat.get_or_insert_with(|| doc.flattened())
        }
    }

    fn upload_rgba(&mut self, ctx: &egui::Context, w: u32, h: u32, rgba: Vec<u8>) {
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        match &mut self.tex {
            Some(tex) => tex.set(img, TextureOptions::LINEAR),
            None => {
                self.tex = Some(ctx.load_texture("viewport", img, TextureOptions::LINEAR));
            }
        }
        self.tex_size = (w, h);
        self.last_frame_rgba = rgba;
        self.last_frame_size = (w, h);
    }

    fn viewport(&mut self, ui: &mut Ui) {
        let avail = ui.available_size();
        let w = (avail.x as u32).clamp(16, MAX_VIEW.0);
        let h = (avail.y as u32).clamp(16, MAX_VIEW.1);
        let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
        let view_rect = rect;

        // Input: left button sprays/erases, right button or shift-left orbits, scroll zooms, middle drag pans.
        if resp.drag_started_by(egui::PointerButton::Primary) {
            self.stroke_seed = self.stroke_seed.wrapping_mul(2_269_547_733).wrapping_add(1);
            self.stroke_dabs = 0;
        }
        let shift = ui.ctx().input(|i| i.modifiers.shift);
        let mut active_drag = false;
        if resp.dragged_by(egui::PointerButton::Secondary)
            || (resp.dragged_by(egui::PointerButton::Primary) && shift)
        {
            let d = resp.drag_delta();
            if d.x != 0.0 || d.y != 0.0 {
                self.orbit.yaw -= d.x * 0.008;
                self.orbit.pitch = (self.orbit.pitch + d.y * 0.008).clamp(-1.5, 1.5);
                self.view_dirty = true;
            }
            active_drag = true;
        } else if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(pos) = resp.interact_pointer_pos() {
                self.paint_at(view_rect, pos);
            }
            active_drag = true;
        }
        if resp.clicked_by(egui::PointerButton::Primary) {
            if let Some(pos) = resp.interact_pointer_pos() {
                self.paint_at(view_rect, pos);
            }
        }
        if resp.dragged_by(egui::PointerButton::Middle) {
            let d = resp.drag_delta();
            if d.x != 0.0 || d.y != 0.0 {
                let eye = self.orbit.eye();
                let fwd = norm([
                    self.orbit.target[0] - eye[0],
                    self.orbit.target[1] - eye[1],
                    self.orbit.target[2] - eye[2],
                ]);
                let right = norm([-fwd[2], 0.0, fwd[0]]);
                let up = [
                    right[1] * fwd[2] - right[2] * fwd[1],
                    right[2] * fwd[0] - right[0] * fwd[2],
                    right[0] * fwd[1] - right[1] * fwd[0],
                ];
                let k = self.orbit.dist * 0.0016;
                for i in 0..3 {
                    self.orbit.target[i] += (-d.x * right[i] + d.y * up[i]) * k;
                }
                self.view_dirty = true;
            }
            active_drag = true;
        }
        let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 && resp.hovered() {
            self.orbit.dist = (self.orbit.dist * libm::expf(-scroll * 0.001)).clamp(1.0e-3, 1.0e6);
            self.view_dirty = true;
            active_drag = true;
        }

        // Transition from interactive drag -> progressive path-trace refinement on release.
        if self.interacting && !active_drag && self.settings.mode == RenderMode::PathTrace {
            self.view_dirty = true;
        }
        self.interacting = active_drag;

        let ctx = ui.ctx().clone();
        let size_changed = self.requested_size != (w, h);
        let mode = self.settings.mode;
        let cam = self.orbit.camera();

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(frame) = self.cpu_worker.drain_latest() {
            if self.backend == ComputeBackend::Cpu && mode != RenderMode::Classic {
                self.last_render_ms = frame.elapsed_ms;
                self.hud_label = match frame.mode {
                    RenderMode::PbrFast => format!("CPU · PBR · {:.0} ms", frame.elapsed_ms),
                    RenderMode::PathTrace if frame.interactive => {
                        format!("CPU · PBR Preview · {:.0} ms", frame.elapsed_ms)
                    }
                    RenderMode::PathTrace if frame.samples < frame.target => format!(
                        "CPU · Path Trace · {}/{} spp · {:.0} ms",
                        frame.samples, frame.target, frame.elapsed_ms
                    ),
                    RenderMode::PathTrace => {
                        format!("CPU · Path Trace · {} spp · ready", frame.samples)
                    }
                    RenderMode::Classic => self.hud_label.clone(),
                };
                self.upload_rgba(&ctx, frame.width, frame.height, frame.rgba);
            }
        }

        let render_start = web_time_now();
        let display_tex = if mode == RenderMode::Classic {
            if self.view_dirty || size_changed || self.post_dirty {
                let rgba = {
                    let mesh = self.current_mesh();
                    brush_render::render(mesh, w, h, &cam)
                };
                self.last_render_ms = web_time_elapsed_ms(render_start);
                self.hud_label = format!("Classic · {:.0} ms", self.last_render_ms);
                self.upload_rgba(&ctx, w, h, rgba);
                self.requested_size = (w, h);
                self.view_dirty = false;
                self.post_dirty = false;
            }
            self.tex.as_ref().map(|t| t.id())
        } else if self.backend == ComputeBackend::Gpu && self.gpu.is_some() {
            let (mesh_arc, accel_arc) = self.ensure_scene_arcs();
            let scene_dirty = self.gpu_scene_dirty;
            self.gpu_scene_dirty = false;

            let mut gpu_settings = self.settings;
            if self.interacting && mode == RenderMode::PathTrace {
                gpu_settings.mode = RenderMode::PbrFast;
            }
            let target = self.settings.samples.max(1);
            let mut want_repaint = false;

            let gpu = self.gpu.as_mut().unwrap();
            if scene_dirty {
                gpu.upload_scene(&mesh_arc, &accel_arc);
            }
            gpu.resize(w, h);

            if self.view_dirty || size_changed {
                gpu.render_step(&cam, &gpu_settings, &accel_arc, 4, true);
                self.requested_size = (w, h);
                self.view_dirty = false;
                self.post_dirty = false;
                want_repaint = gpu_settings.mode == RenderMode::PathTrace && gpu.samples() < target;
            } else if gpu_settings.mode == RenderMode::PathTrace
                && !self.interacting
                && gpu.samples() < target
            {
                gpu.render_step(&cam, &gpu_settings, &accel_arc, 4, false);
                self.post_dirty = false;
                want_repaint = gpu.samples() < target;
            } else if self.post_dirty {
                gpu.reapply_post(&cam, &gpu_settings, &accel_arc);
                self.post_dirty = false;
            }

            let spp = gpu.samples();
            let tex_id = gpu.texture_id();
            self.last_render_ms = web_time_elapsed_ms(render_start);
            self.hud_label = if gpu_settings.mode == RenderMode::PbrFast {
                if self.interacting && mode == RenderMode::PathTrace {
                    format!("GPU · PBR Preview · {:.1} ms", self.last_render_ms)
                } else {
                    format!("GPU · PBR · {:.1} ms", self.last_render_ms)
                }
            } else if spp < target {
                format!(
                    "GPU · Path Trace · {spp}/{target} spp · {:.1} ms",
                    self.last_render_ms
                )
            } else {
                format!("GPU · Path Trace · {spp} spp · ready")
            };

            if want_repaint {
                ctx.request_repaint();
            }
            Some(tex_id)
        } else {
            self.step_cpu_fallback(&ctx, w, h, size_changed, &cam, render_start);
            self.tex.as_ref().map(|t| t.id())
        };

        if let Some(tex_id) = display_tex {
            ui.painter().image(
                tex_id,
                view_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // Bottom-left render status readout (never top-right).
        let hud_pos = Pos2::new(view_rect.min.x + 12.0, view_rect.max.y - 28.0);
        let text_galley = ui.painter().layout_no_wrap(
            self.hud_label.clone(),
            egui::FontId::monospace(11.5),
            Color32::from_rgb(240, 242, 245),
        );
        let bg_rect = Rect::from_min_size(
            Pos2::new(hud_pos.x - 8.0, hud_pos.y - 4.0),
            egui::vec2(text_galley.size().x + 16.0, text_galley.size().y + 8.0),
        );
        ui.painter().rect_filled(
            bg_rect,
            6.0,
            Color32::from_rgba_unmultiplied(15, 17, 22, 185),
        );
        ui.painter().galley(hud_pos, text_galley, Color32::WHITE);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn step_cpu_fallback(
        &mut self,
        _ctx: &egui::Context,
        w: u32,
        h: u32,
        size_changed: bool,
        cam: &brush_render::Camera,
        _render_start: std::time::Instant,
    ) {
        let mode = self.settings.mode;
        let (pw, ph) = if (self.interacting || mode == RenderMode::PbrFast) && w > CPU_PREVIEW_MAX_W
        {
            let scale = CPU_PREVIEW_MAX_W as f32 / w as f32;
            (CPU_PREVIEW_MAX_W, ((h as f32 * scale) as u32).max(16))
        } else {
            (w, h)
        };

        if self.view_dirty || size_changed {
            let (mesh, accel) = self.ensure_scene_arcs();
            self.cpu_job_seq = self.cpu_job_seq.wrapping_add(1);
            self.cpu_worker.submit(cpu_worker::CpuJob {
                seq: self.cpu_job_seq,
                mesh,
                accel,
                width: pw,
                height: ph,
                cam: *cam,
                settings: self.settings,
                interactive: self.interacting,
                post_only: false,
            });
            self.requested_size = (w, h);
            self.view_dirty = false;
            self.post_dirty = false;
            if self.hud_label.is_empty() {
                self.hud_label = "CPU · rendering…".into();
            }
        } else if self.post_dirty {
            let (mesh, accel) = self.ensure_scene_arcs();
            self.cpu_job_seq = self.cpu_job_seq.wrapping_add(1);
            self.cpu_worker.submit(cpu_worker::CpuJob {
                seq: self.cpu_job_seq,
                mesh,
                accel,
                width: pw,
                height: ph,
                cam: *cam,
                settings: self.settings,
                interactive: self.interacting,
                post_only: mode == RenderMode::PathTrace && !self.interacting,
            });
            self.post_dirty = false;
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn step_cpu_fallback(
        &mut self,
        ctx: &egui::Context,
        w: u32,
        h: u32,
        size_changed: bool,
        cam: &brush_render::Camera,
        render_start: f64,
    ) {
        let mode = self.settings.mode;
        if mode == RenderMode::PbrFast || self.interacting {
            if self.view_dirty || size_changed || self.post_dirty {
                let (pw, ph) = if self.interacting && w > CPU_PREVIEW_MAX_W {
                    let scale = CPU_PREVIEW_MAX_W as f32 / w as f32;
                    (CPU_PREVIEW_MAX_W, ((h as f32 * scale) as u32).max(16))
                } else {
                    (w, h)
                };
                let settings = self.settings;
                let (mesh, accel) = self.ensure_scene_arcs();
                let rgba = render_pbr_fast(&mesh, &accel, pw, ph, cam, &settings);
                self.last_render_ms = web_time_elapsed_ms(render_start);
                self.hud_label = format!("CPU · PBR · {:.0} ms", self.last_render_ms);
                self.upload_rgba(ctx, pw, ph, rgba);
                self.requested_size = (w, h);
                self.view_dirty = false;
                self.post_dirty = false;
            }
        } else {
            let target = self.settings.samples.max(1);
            if self.view_dirty || size_changed || self.tracer.is_none() {
                let settings = self.settings;
                let mut t = self
                    .tracer
                    .take()
                    .unwrap_or_else(|| ProgressiveTracer::new(w, h, *cam, settings));
                t.reset_camera(*cam, w, h);
                t.update_settings(settings);
                self.tracer = Some(t);
                self.requested_size = (w, h);
                self.view_dirty = false;
                self.post_dirty = true;
            }
            let cur_samples = self.tracer.as_ref().map_or(0, |t| t.samples());
            if cur_samples < target {
                let step = 2.min(target - cur_samples);
                let (mesh, accel) = self.ensure_scene_arcs();
                if let Some(tracer) = &mut self.tracer {
                    tracer.step(&mesh, &accel, step);
                    self.post_dirty = true;
                }
            }
            if self.post_dirty {
                let post = self.settings.post;
                if let Some(tracer) = &self.tracer {
                    let rgba = tracer.resolve(&post);
                    let (tw, th) = tracer.size();
                    let spp = tracer.samples();
                    self.last_render_ms = web_time_elapsed_ms(render_start);
                    self.hud_label = format!("CPU · Path Trace · {spp}/{target} spp");
                    self.upload_rgba(ctx, tw, th, rgba);
                }
                self.post_dirty = false;
            }
            if self.tracer.as_ref().is_some_and(|t| t.samples() < target) {
                ctx.request_repaint();
            }
        }
    }

    /// Points the camera at the whole model.
    fn frame_model(&mut self) {
        let orbit = match &self.flat {
            Some(flat) => self.orbit.framing(flat),
            None if self.doc.scene().is_empty() => self.orbit.framing(self.doc.mesh()),
            None => self.orbit.framing(&self.doc.flattened()),
        };
        self.orbit = orbit;
        self.view_dirty = true;
    }

    /// Replaces the document with a file's contents: a `.brush` project, PLY, OBJ or GLB. On failure the current
    /// document is kept and the status bar says why.
    pub fn open_bytes(&mut self, name: &str, bytes: &[u8]) {
        let short = short_name(name);
        match files::open_bytes(short, bytes) {
            Ok(opened) => {
                self.doc = opened.doc;
                // A project brings its journal along; show it the way live edits are shown.
                self.log = self
                    .doc
                    .journal()
                    .entries
                    .iter()
                    .map(|e| {
                        let v = serde_json::to_value(e).unwrap_or_default();
                        match (v["op"]["op"].as_str(), v["event"].as_str()) {
                            (Some(op), _) => op.to_string(),
                            (None, Some(event)) => event.to_string(),
                            _ => "entry".into(),
                        }
                    })
                    .collect();
                self.log.push(format!("open {short}"));
                self.doc_changed();
                self.file_name = files::file_stem(short).to_string();
                self.title = Some(format!("{short} — Brush Studio"));
                self.frame_model();
                self.status = opened.summary;
            }
            Err(e) => self.status = format!("open failed: {e}"),
        }
    }

    /// Opens a file from disk: a command-line argument, a dialog pick or a dropped file.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_path(&mut self, path: &std::path::Path) {
        match std::fs::read(path) {
            Ok(bytes) => self.open_bytes(&path.display().to_string(), &bytes),
            Err(e) => self.status = format!("open failed: {}: {e}", path.display()),
        }
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = ctx;
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("All supported", files::OPEN_EXTENSIONS)
                .add_filter("Brush project", &["brush"])
                .add_filter("PLY", &["ply"])
                .add_filter("glTF binary", &["glb"])
                .add_filter("Wavefront OBJ", &["obj"])
                .pick_file()
            {
                self.open_path(&path);
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            // The browser picker is asynchronous: the pick lands in `pending` and the next frame opens it.
            let pending = self.pending.clone();
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let Some(file) = rfd::AsyncFileDialog::new()
                    .add_filter("Brush, PLY, OBJ, GLB", files::OPEN_EXTENSIONS)
                    .pick_file()
                    .await
                else {
                    return;
                };
                let bytes = file.read().await;
                *pending.borrow_mut() = Some((file.file_name(), bytes));
                ctx.request_repaint();
            });
        }
    }

    /// Writes the document as `format`: a native save dialog on desktop, a download on the web.
    fn export(&mut self, format: ExportFormat) {
        let bytes = files::export_bytes(&self.doc, format);
        let name = files::file_name_for(&self.file_name, format);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(&name)
            .add_filter(format.label(), &[format.extension()])
            .save_file()
        {
            match std::fs::write(&path, &bytes) {
                Ok(()) => {
                    if format == ExportFormat::Brush {
                        self.doc.mark_saved();
                    }
                    let saved = path.display().to_string();
                    self.file_name = files::file_stem(short_name(&saved)).to_string();
                    self.status = format!("saved {saved} ({} bytes)", bytes.len());
                }
                Err(e) => self.status = format!("save failed: {e}"),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            download(&name, &bytes);
            if format == ExportFormat::Brush {
                self.doc.mark_saved();
            }
            self.status = format!("downloaded {name} ({} bytes)", bytes.len());
        }
    }

    /// Encodes the current rendered viewport buffer as a PNG image and saves/downloads it.
    fn export_render_png(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        let gpu_img =
            if self.backend == ComputeBackend::Gpu && self.settings.mode != RenderMode::Classic {
                self.gpu.as_ref().and_then(|g| g.readback_rgba())
            } else {
                None
            };
        #[cfg(target_arch = "wasm32")]
        let gpu_img: Option<(u32, u32, Vec<u8>)> = None;

        let (w, h, pixels): (u32, u32, &[u8]) = if let Some((gw, gh, ref g_rgba)) = gpu_img {
            (gw, gh, g_rgba.as_slice())
        } else {
            (
                self.last_frame_size.0,
                self.last_frame_size.1,
                self.last_frame_rgba.as_slice(),
            )
        };
        if w == 0 || h == 0 || pixels.is_empty() {
            self.status = "No rendered image available yet".into();
            return;
        }
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            if let Err(e) = enc
                .write_header()
                .and_then(|mut wr| wr.write_image_data(pixels))
            {
                self.status = format!("PNG encode failed: {e}");
                return;
            }
        }
        let stem = if self.file_name.is_empty() {
            "render"
        } else {
            &self.file_name
        };
        let default_name = format!("{stem}-render.png");
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter("PNG image", &["png"])
            .save_file()
        {
            match std::fs::write(&path, &png_bytes) {
                Ok(()) => self.status = format!("saved render {}", path.display()),
                Err(e) => self.status = format!("PNG save failed: {e}"),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            download(&default_name, &png_bytes);
            self.status = format!("downloaded {default_name}");
        }
    }

    /// Opens whatever was dropped on the window, or picked in the browser, since the last frame.
    fn take_incoming(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(file) = dropped
            .iter()
            .find(|f| files::is_supported_name(&dropped_name(f)))
            .or(dropped.first())
        {
            let name = dropped_name(file);
            if let Some(bytes) = &file.bytes {
                self.open_bytes(&name, bytes);
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(path) = &file.path {
                    self.open_path(path);
                }
            }
        }
        let picked = self.pending.borrow_mut().take();
        if let Some((name, bytes)) = picked {
            self.open_bytes(&name, &bytes);
        }
    }

    fn file_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("File", |ui| {
            if ui.button("Open…    Ctrl+O").clicked() {
                ui.close_menu();
                self.open_dialog(ui.ctx());
            }
            if ui.button("Save project…    Ctrl+S").clicked() {
                ui.close_menu();
                self.export(ExportFormat::Brush);
            }
            if ui.button("Export Render PNG…").clicked() {
                ui.close_menu();
                self.export_render_png();
            }
            ui.menu_button("Export Mesh", |ui| {
                for format in ExportFormat::INTERCHANGE {
                    if ui.button(format.label()).clicked() {
                        ui.close_menu();
                        self.export(format);
                    }
                }
            });
            ui.separator();
            if ui.button("Frame model").clicked() {
                ui.close_menu();
                self.frame_model();
            }
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn web_time_now() -> std::time::Instant {
    std::time::Instant::now()
}

#[cfg(not(target_arch = "wasm32"))]
fn web_time_elapsed_ms(start: std::time::Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.0
}

#[cfg(target_arch = "wasm32")]
fn web_time_now() -> f64 {
    eframe::web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.now())
}

#[cfg(target_arch = "wasm32")]
fn web_time_elapsed_ms(start: f64) -> f32 {
    (web_time_now() - start).max(0.0) as f32
}

fn short_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn dropped_name(file: &egui::DroppedFile) -> String {
    if !file.name.is_empty() {
        return file.name.clone();
    }
    file.path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_incoming(ctx);
        let (open, save) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::O),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::S),
            )
        });
        if open {
            self.open_dialog(ctx);
        }
        if save {
            self.export(ExportFormat::Brush);
        }
        if let Some(title) = self.title.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        egui::TopBottomPanel::top("bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                self.file_menu(ui);
                ui.separator();
                ui.strong("Brush Studio");
                ui.separator();
                for mode in [
                    RenderMode::Classic,
                    RenderMode::PbrFast,
                    RenderMode::PathTrace,
                ] {
                    if ui
                        .selectable_label(self.settings.mode == mode, mode.label())
                        .clicked()
                    {
                        self.settings.mode = mode;
                        self.view_dirty = true;
                    }
                }
                ui.separator();
                if let Some(ref gpu) = self.gpu {
                    let gpu_resp = ui
                        .selectable_label(self.backend == ComputeBackend::Gpu, "GPU")
                        .on_hover_text(gpu.adapter_label());
                    if gpu_resp.clicked() && self.backend != ComputeBackend::Gpu {
                        self.backend = ComputeBackend::Gpu;
                        self.view_dirty = true;
                    }
                    if ui
                        .selectable_label(self.backend == ComputeBackend::Cpu, "CPU")
                        .clicked()
                        && self.backend != ComputeBackend::Cpu
                    {
                        self.backend = ComputeBackend::Cpu;
                        self.view_dirty = true;
                    }
                } else {
                    let tip = self
                        .gpu_unavailable_reason
                        .as_deref()
                        .unwrap_or("GPU compute unavailable");
                    ui.add_enabled(false, egui::SelectableLabel::new(false, "GPU"))
                        .on_disabled_hover_text(tip);
                    let _ = ui.selectable_label(true, "CPU");
                }
                ui.separator();
                ui.label(&self.status);
            });
        });
        egui::SidePanel::left("tools")
            .default_width(215.0)
            .show(ctx, |ui| self.tool_panel(ui));
        egui::SidePanel::right("side")
            .default_width(255.0)
            .show(ctx, |ui| self.side_panel(ui));
        egui::CentralPanel::default().show(ctx, |ui| self.viewport(ui));

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop-overlay"),
            ));
            let screen = ctx.screen_rect();
            painter.rect_filled(screen, 0.0, Color32::from_black_alpha(170));
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "Drop to open  (.brush, PLY, OBJ, GLB)",
                egui::FontId::proportional(22.0),
                Color32::WHITE,
            );
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod cpu_worker {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Condvar, Mutex};

    use brush_mesh::Mesh;
    use brush_render::{
        render_pbr_fast, Camera, ProgressiveTracer, RenderMode, RenderSettings, SceneAccel,
    };
    use eframe::egui;

    pub struct CpuJob {
        pub seq: u64,
        pub mesh: Arc<Mesh>,
        pub accel: Arc<SceneAccel>,
        pub width: u32,
        pub height: u32,
        pub cam: Camera,
        pub settings: RenderSettings,
        pub interactive: bool,
        pub post_only: bool,
    }

    pub struct CpuFrame {
        pub width: u32,
        pub height: u32,
        pub rgba: Vec<u8>,
        pub samples: u32,
        pub target: u32,
        pub mode: RenderMode,
        pub interactive: bool,
        pub elapsed_ms: f32,
    }

    pub struct CpuWorker {
        shared: Arc<(Mutex<Option<CpuJob>>, Condvar)>,
        latest_seq: Arc<AtomicU64>,
        shutdown: Arc<AtomicBool>,
        rx: mpsc::Receiver<CpuFrame>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl CpuWorker {
        pub fn spawn(ctx: egui::Context) -> Self {
            let shared: Arc<(Mutex<Option<CpuJob>>, Condvar)> =
                Arc::new((Mutex::new(None), Condvar::new()));
            let latest_seq = Arc::new(AtomicU64::new(0));
            let shutdown = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel::<CpuFrame>();

            let shared_w = Arc::clone(&shared);
            let seq_w = Arc::clone(&latest_seq);
            let stop_w = Arc::clone(&shutdown);

            let handle = std::thread::Builder::new()
                .name("brush-cpu-render".into())
                .spawn(move || {
                    let mut tracer: Option<ProgressiveTracer> = None;
                    loop {
                        let job = {
                            let (lock, cv) = &*shared_w;
                            let mut guard = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => break,
                            };
                            while guard.is_none() && !stop_w.load(Ordering::Relaxed) {
                                guard = match cv.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            if stop_w.load(Ordering::Relaxed) {
                                break;
                            }
                            guard.take()
                        };
                        let Some(job) = job else {
                            continue;
                        };
                        if seq_w.load(Ordering::Relaxed) != job.seq {
                            continue;
                        }

                        let start = std::time::Instant::now();
                        if job.settings.mode == RenderMode::PbrFast || job.interactive {
                            let rgba = render_pbr_fast(
                                &job.mesh,
                                &job.accel,
                                job.width,
                                job.height,
                                &job.cam,
                                &job.settings,
                            );
                            if seq_w.load(Ordering::Relaxed) != job.seq {
                                continue;
                            }
                            let _ = tx.send(CpuFrame {
                                width: job.width,
                                height: job.height,
                                rgba,
                                samples: 1,
                                target: 1,
                                mode: job.settings.mode,
                                interactive: job.interactive,
                                elapsed_ms: start.elapsed().as_secs_f32() * 1000.0,
                            });
                            ctx.request_repaint();
                            continue;
                        }

                        let target = job.settings.samples.max(1);
                        let mut reused_post = false;
                        if job.post_only {
                            if let Some(t) = &mut tracer {
                                if t.size() == (job.width, job.height) {
                                    t.update_settings(job.settings);
                                    let rgba = t.resolve(&job.settings.post);
                                    let (tw, th) = t.size();
                                    let _ = tx.send(CpuFrame {
                                        width: tw,
                                        height: th,
                                        rgba,
                                        samples: t.samples(),
                                        target,
                                        mode: RenderMode::PathTrace,
                                        interactive: false,
                                        elapsed_ms: start.elapsed().as_secs_f32() * 1000.0,
                                    });
                                    ctx.request_repaint();
                                    reused_post = true;
                                }
                            }
                        }
                        if reused_post {
                            continue;
                        }

                        let mut t = tracer.take().unwrap_or_else(|| {
                            ProgressiveTracer::new(job.width, job.height, job.cam, job.settings)
                        });
                        t.reset_camera(job.cam, job.width, job.height);
                        t.update_settings(job.settings);

                        while t.samples() < target {
                            if stop_w.load(Ordering::Relaxed)
                                || seq_w.load(Ordering::Relaxed) != job.seq
                            {
                                break;
                            }
                            let chunk = if (job.width * job.height) > 640 * 480 {
                                2
                            } else {
                                4
                            }
                            .min(target - t.samples());
                            t.step(&job.mesh, &job.accel, chunk);
                            if seq_w.load(Ordering::Relaxed) != job.seq {
                                break;
                            }
                            let rgba = t.resolve(&job.settings.post);
                            let (tw, th) = t.size();
                            let _ = tx.send(CpuFrame {
                                width: tw,
                                height: th,
                                rgba,
                                samples: t.samples(),
                                target,
                                mode: RenderMode::PathTrace,
                                interactive: false,
                                elapsed_ms: start.elapsed().as_secs_f32() * 1000.0,
                            });
                            ctx.request_repaint();
                        }
                        tracer = Some(t);
                    }
                })
                .ok();

            Self {
                shared,
                latest_seq,
                shutdown,
                rx,
                handle,
            }
        }

        pub fn submit(&self, job: CpuJob) {
            self.latest_seq.store(job.seq, Ordering::Relaxed);
            if let Ok(mut guard) = self.shared.0.lock() {
                *guard = Some(job);
                self.shared.1.notify_one();
            }
        }

        pub fn drain_latest(&self) -> Option<CpuFrame> {
            let mut latest = None;
            while let Ok(frame) = self.rx.try_recv() {
                latest = Some(frame);
            }
            latest
        }
    }

    impl Drop for CpuWorker {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Relaxed);
            self.shared.1.notify_all();
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Triggers a browser download for `bytes` (web build only).
#[cfg(target_arch = "wasm32")]
fn download(name: &str, bytes: &[u8]) {
    use eframe::wasm_bindgen::JsCast;
    let Some(window) = eframe::web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&array);
    let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence(&parts) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Ok(a) = document.create_element("a") {
        let a: web_sys::HtmlAnchorElement = a.unchecked_into();
        a.set_href(&url);
        a.set_download(name);
        a.click();
        let _ = web_sys::Url::revoke_object_url(&url);
    }
}
