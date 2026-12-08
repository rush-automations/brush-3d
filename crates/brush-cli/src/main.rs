//! `brush`: the engine on the command line. Every command prints JSON to stdout so scripts, desktop tools and AI
//! agents can drive it.

use brush_engine::io::{self, Format};
use brush_engine::render::{
    render, render_with, Ambience, AmbiencePreset, Camera, GroundKind, MaterialPreset, PostFx,
    RenderMode, RenderSettings, ToneMapper, Weathering,
};
use brush_engine::{Actor, ActorKind, Document, Journal, Mesh, Op, Scene};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "brush",
    version,
    about = "Inspect, convert, edit, render and replay PLY meshes with typed operations."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print counts, bounds, attributes and the content hash of a mesh.
    Info {
        file: PathBuf,
        #[arg(long)]
        scene: Option<PathBuf>,
        #[arg(long)]
        objects: Option<PathBuf>,
    },
    /// Convert between PLY, OBJ and GLB (by extension).
    Convert { input: PathBuf, output: PathBuf },
    /// Apply ops to a mesh. Ops are a JSON array, one JSON op, or JSON Lines; `-` reads stdin.
    Apply {
        input: PathBuf,
        #[arg(long)]
        ops: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Also write the journal (JSON Lines) here.
        #[arg(long)]
        journal: Option<PathBuf>,
        /// Who is making the change, recorded in the journal.
        #[arg(long, default_value = "")]
        actor: String,
        /// The actor is an AI model.
        #[arg(long)]
        model: bool,
        /// Scene JSON; instances stay separate from the surface mesh.
        #[arg(long)]
        scene: Option<PathBuf>,
        /// JSON map from object keys to PLY/OBJ files.
        #[arg(long)]
        objects: Option<PathBuf>,
    },
    /// Find the nearest surface or instance along a ray.
    Pick {
        input: PathBuf,
        #[arg(long, value_parser = vec3)]
        origin: [f64; 3],
        #[arg(long, value_parser = vec3)]
        direction: [f64; 3],
        #[arg(long)]
        scene: Option<PathBuf>,
        #[arg(long)]
        objects: Option<PathBuf>,
    },
    /// Replay a journal onto a mesh, checking every step's hash.
    Replay {
        input: PathBuf,
        journal: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Render a view to PNG with the engine's software renderer.
    Render {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Camera position, `x,y,z`. Default: in front of the mesh, framing it.
        #[arg(long, value_parser = vec3)]
        eye: Option<[f64; 3]>,
        /// Point looked at, `x,y,z`. Default: the centre of the mesh.
        #[arg(long, value_parser = vec3)]
        target: Option<[f64; 3]>,
        #[arg(long, default_value_t = 60.0)]
        fov: f64,
        #[arg(long, default_value_t = 800)]
        width: u32,
        #[arg(long, default_value_t = 600)]
        height: u32,
        #[arg(long)]
        scene: Option<PathBuf>,
        #[arg(long)]
        objects: Option<PathBuf>,
        /// Rendering backend: classic, pbr, or pathtrace.
        #[arg(long, default_value = "classic")]
        mode: String,
        /// Lighting and sky preset: studio, daylight, golden, overcast, dusk, or night.
        #[arg(long, default_value = "studio")]
        ambience: String,
        /// Material preset: vertex, clay, plaster, concrete, ceramic, glossy, aluminum, chrome, gold, copper, glass, frosted, velvet, rubber, or glow.
        #[arg(long, default_value = "vertex")]
        material: String,
        /// Ground plane override: studio, tiles, concrete, shadow, or none.
        #[arg(long)]
        ground: Option<String>,
        /// Samples per pixel for pathtrace mode.
        #[arg(long, default_value_t = 32)]
        samples: u32,
        /// Maximum bounce depth for pathtrace mode.
        #[arg(long, default_value_t = 4)]
        bounces: u32,
        /// Disable the edge-preserving denoiser in pathtrace mode.
        #[arg(long)]
        no_denoise: bool,
        #[arg(long)]
        sun_elevation: Option<f32>,
        #[arg(long)]
        sun_azimuth: Option<f32>,
        #[arg(long)]
        fog: Option<f32>,
        #[arg(long, default_value_t = 0.0)]
        wetness: f32,
        /// Tone mapper: agx, neutral, aces, or standard.
        #[arg(long, default_value = "agx")]
        tone: String,
        #[arg(long, default_value_t = 0.0)]
        exposure: f32,
        #[arg(long, default_value_t = 0.0)]
        shadows: f32,
        #[arg(long, default_value_t = 0.0)]
        highlights: f32,
        #[arg(long, default_value_t = 0.12)]
        bloom: f32,
        #[arg(long, default_value_t = 6500.0)]
        temp: f32,
        #[arg(long, default_value_t = 0.0)]
        aperture: f32,
        #[arg(long, default_value_t = 0.0)]
        focus: f32,
    },
    /// Print a JSON Schema: `ops` (the operation contract) or `journal`.
    Schema {
        #[arg(default_value = "ops")]
        which: String,
    },
}

fn vec3(s: &str) -> Result<[f64; 3], String> {
    let v: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>().map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    v.try_into().map_err(|_| "expected x,y,z".to_string())
}

type Res<T> = Result<T, String>;

fn format_of(path: &Path) -> Res<Format> {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(Format::from_extension)
        .ok_or_else(|| {
            format!(
                "{}: unknown extension (use .ply, .obj or .glb)",
                path.display()
            )
        })
}

fn load(path: &Path) -> Res<Mesh> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let format = Format::sniff(&bytes).map_or_else(|| format_of(path), Ok)?;
    let (mesh, report) =
        io::read(&bytes, format).map_err(|e| format!("{}: {e}", path.display()))?;
    if report != io::ReadReport::default() {
        eprintln!("{}: {report:?}", path.display());
    }
    Ok(mesh)
}

fn save(mesh: &Mesh, path: &Path) -> Res<()> {
    std::fs::write(path, io::write(mesh, format_of(path)?))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn read_text(path: &Path) -> Res<String> {
    if path == Path::new("-") {
        std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())
    } else {
        std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// A JSON array of ops, a single op, or one op per line.
fn parse_ops(text: &str) -> Res<Vec<Op>> {
    let t = text.trim();
    if t.starts_with('[') {
        return serde_json::from_str(t).map_err(|e| format!("ops: {e}"));
    }
    if let Ok(one) = serde_json::from_str::<Op>(t) {
        return Ok(vec![one]);
    }
    t.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| serde_json::from_str(l).map_err(|e| format!("ops line {}: {e}", i + 1)))
        .collect()
}

fn info(mesh: &Mesh) -> Value {
    let bounds = mesh.bounds().map(|(lo, hi)| json!({"min": lo, "max": hi}));
    let m = mesh.measure();
    json!({
        "vertices": mesh.vertex_count(),
        "faces": mesh.face_count(),
        "bounds": bounds,
        "attributes": mesh.attributes.iter().map(|a| json!({"name": a.name, "kind": a.kind})).collect::<Vec<_>>(),
        "splats": mesh.splats.len(),
        "measure": {
            "volume": m.volume,
            "surfaceArea": m.surface_area,
            "centroid": m.centroid,
            "closed": m.closed,
        },
        "hash": mesh.content_hash(),
    })
}

fn open_document(input: &Path, scene: Option<&Path>, objects: Option<&Path>) -> Res<Document> {
    let bytes = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let mut doc = if io::is_project_container(&bytes) {
        Document::open_project(&bytes).map_err(|e| format!("{}: {e}", input.display()))?
    } else {
        let format = Format::sniff(&bytes).map_or_else(|| format_of(input), Ok)?;
        let (mesh, report) =
            io::read(&bytes, format).map_err(|e| format!("{}: {e}", input.display()))?;
        if report != io::ReadReport::default() {
            eprintln!("{}: {report:?}", input.display());
        }
        Document::new(mesh)
    };
    if let Some(path) = scene {
        let scene: Scene =
            serde_json::from_str(&read_text(path)?).map_err(|e| format!("scene: {e}"))?;
        doc.load_scene(scene);
    }
    if let Some(path) = objects {
        let files: BTreeMap<String, PathBuf> =
            serde_json::from_str(&read_text(path)?).map_err(|e| format!("objects: {e}"))?;
        for (key, object_path) in files {
            doc.set_object(key, load(&object_path)?);
        }
    }
    Ok(doc)
}

fn run(cli: Cli) -> Res<Value> {
    match cli.cmd {
        Cmd::Info {
            file,
            scene,
            objects,
        } => {
            let doc = open_document(&file, scene.as_deref(), objects.as_deref())?;
            let mut result = info(doc.mesh());
            result["scene"] = json!(doc.scene());
            result["missingObjects"] = json!(doc.missing_objects());
            result["documentHash"] = json!(doc.hash());
            Ok(result)
        }
        Cmd::Convert { input, output } => {
            let bytes = std::fs::read(&input).map_err(|e| format!("{}: {e}", input.display()))?;
            let m = if io::is_project_container(&bytes) {
                Document::open_project(&bytes)
                    .map_err(|e| format!("{}: {e}", input.display()))?
                    .flattened()
            } else {
                load(&input)?
            };
            if output
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("brush"))
            {
                let doc = Document::new(m.clone());
                std::fs::write(&output, doc.save_project())
                    .map_err(|e| format!("{}: {e}", output.display()))?;
            } else {
                save(&m, &output)?;
            }
            Ok(info(&m))
        }
        Cmd::Apply {
            input,
            ops,
            output,
            journal,
            actor,
            model,
            scene,
            objects,
        } => {
            let mut doc = open_document(&input, scene.as_deref(), objects.as_deref())?;
            let ops = parse_ops(&read_text(&ops)?)?;
            let actor = Actor {
                id: actor,
                kind: model.then_some(ActorKind::Model),
            };
            let applied = doc
                .apply_transaction(ops, None, actor)
                .map_err(|(i, e)| format!("op {}: {e}", i + 1))?;
            if output
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("brush"))
            {
                std::fs::write(&output, doc.save_project())
                    .map_err(|e| format!("{}: {e}", output.display()))?;
            } else {
                save(doc.mesh(), &output)?;
            }
            if let Some(j) = journal {
                std::fs::write(&j, doc.journal().to_jsonl())
                    .map_err(|e| format!("{}: {e}", j.display()))?;
            }
            Ok(
                json!({"applied": applied, "mesh": info(doc.mesh()), "scene": doc.scene(), "missingObjects": doc.missing_objects(), "hash": doc.hash()}),
            )
        }
        Cmd::Pick {
            input,
            origin,
            direction,
            scene,
            objects,
        } => {
            if origin
                .iter()
                .chain(direction.iter())
                .any(|v| !v.is_finite())
                || direction.iter().all(|v| *v == 0.0)
            {
                return Err("ray must have finite coordinates and a nonzero direction".into());
            }
            let mut doc = open_document(&input, scene.as_deref(), objects.as_deref())?;
            let hit = doc.pick(origin.map(|v| v as f32), direction.map(|v| v as f32));
            Ok(json!({"hit": hit, "missingObjects": doc.missing_objects()}))
        }
        Cmd::Replay {
            input,
            journal,
            output,
        } => {
            let j =
                Journal::from_jsonl(&read_text(&journal)?).map_err(|e| format!("journal: {e}"))?;
            let doc = Document::replay(load(&input)?, &j).map_err(|e| e.to_string())?;
            if let Some(o) = output {
                save(doc.mesh(), &o)?;
            }
            Ok(json!({"entries": j.entries.len(), "mesh": info(doc.mesh())}))
        }
        Cmd::Render {
            input,
            output,
            eye,
            target,
            fov,
            width,
            height,
            scene,
            objects,
            mode,
            ambience,
            material,
            ground,
            samples,
            bounces,
            no_denoise,
            sun_elevation,
            sun_azimuth,
            fog,
            wetness,
            tone,
            exposure,
            shadows,
            highlights,
            bloom,
            temp,
            aperture,
            focus,
        } => {
            let render_mode = RenderMode::from_name(&mode).ok_or_else(|| {
                format!("unknown render mode {mode:?}; use classic, pbr, or pathtrace")
            })?;
            let amb_preset = AmbiencePreset::from_name(&ambience).ok_or_else(|| {
                format!("unknown ambience {ambience:?}; use studio, daylight, golden, overcast, dusk, or night")
            })?;
            let mat_preset = MaterialPreset::from_name(&material)
                .ok_or_else(|| format!("unknown material preset {material:?}"))?;
            let tone_mapper = ToneMapper::from_name(&tone).ok_or_else(|| {
                format!("unknown tone mapper {tone:?}; use agx, neutral, aces, or standard")
            })?;
            let mut amb = Ambience::from_preset(amb_preset);
            if let Some(g) = ground {
                amb.ground = GroundKind::from_name(&g).ok_or_else(|| {
                    format!("unknown ground {g:?}; use studio, tiles, concrete, shadow, or none")
                })?;
            }
            if let Some(elev) = sun_elevation {
                amb.sun_elevation_deg = elev;
            }
            if let Some(az) = sun_azimuth {
                amb.sun_azimuth_deg = az;
            }
            if let Some(f) = fog {
                amb.fog.density = f.clamp(0.0, 1.0);
            }

            let doc = open_document(&input, scene.as_deref(), objects.as_deref())?;
            let missing = doc.missing_objects();
            if !missing.is_empty() {
                return Err(format!(
                    "cannot render: missing object meshes: {}",
                    missing.join(", ")
                ));
            }
            let m = doc.flattened();
            let (lo, hi) = m.bounds().unwrap_or(([0.0; 3], [0.0; 3]));
            let centre = [0, 1, 2].map(|i| (lo[i] as f64 + hi[i] as f64) / 2.0);
            let radius = (0..3)
                .map(|i| (hi[i] - lo[i]) as f64)
                .fold(0.0, f64::max)
                .max(0.1);
            let target = target.unwrap_or(centre);
            let eye = eye.unwrap_or([
                centre[0] + radius * 0.6,
                centre[1] + radius * 0.5,
                centre[2] + radius * 1.4,
            ]);
            let cam = Camera {
                eye,
                target,
                fov_deg: fov,
            };
            let px = if render_mode == RenderMode::Classic {
                render(&m, width, height, &cam)
            } else {
                let settings = RenderSettings {
                    mode: render_mode,
                    ambience: amb,
                    material: mat_preset.material(),
                    weathering: Weathering {
                        wetness: wetness.clamp(0.0, 1.0),
                        ..Weathering::default()
                    },
                    post: PostFx {
                        tone_mapper,
                        exposure_ev: exposure,
                        shadows: shadows.clamp(0.0, 1.0),
                        highlights: highlights.clamp(0.0, 1.0),
                        bloom: bloom.clamp(0.0, 1.0),
                        temperature_k: temp,
                        denoise: !no_denoise,
                        ..PostFx::default()
                    },
                    samples: samples.max(1),
                    max_bounces: bounces.clamp(1, 16),
                    aperture: aperture.max(0.0),
                    focus_distance: focus.max(0.0),
                    seed: 1,
                };
                render_with(&m, width, height, &cam, &settings)
            };
            let file =
                std::fs::File::create(&output).map_err(|e| format!("{}: {e}", output.display()))?;
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .and_then(|mut w| w.write_image_data(&px))
                .map_err(|e| e.to_string())?;
            if render_mode == RenderMode::Classic {
                Ok(json!({"camera": cam, "width": width, "height": height}))
            } else {
                Ok(json!({
                    "camera": cam,
                    "width": width,
                    "height": height,
                    "mode": render_mode.cli_name(),
                    "ambience": amb_preset.cli_name(),
                    "material": mat_preset.cli_name(),
                    "samples": samples.max(1),
                }))
            }
        }
        Cmd::Schema { which } => match which.as_str() {
            "ops" => Ok(brush_engine::mesh::ops_schema()),
            "journal" => Ok(brush_engine::journal_schema()),
            other => Err(format!("unknown schema {other}; use ops or journal")),
        },
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).expect("json"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("brush: {e}");
            ExitCode::FAILURE
        }
    }
}
