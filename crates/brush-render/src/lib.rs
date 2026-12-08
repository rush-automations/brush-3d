//! # brush-render
//!
//! Deterministic rendering for the Brush engine:
//! - [`render`]: fast flat-shaded software rasteriser + screen-space Gaussian splats.
//! - [`render_pbr_fast`]: deferred interactive PBR renderer with physical sky, ground plane, and 1-ray shadows.
//! - [`ProgressiveTracer`] / [`render_with`]: progressive deterministic BVH path tracer with À-Trous denoising
//!   and non-destructive AgX / PBR Neutral photographic finishing.

pub mod ambience;
pub mod material;
pub mod pathtrace;
pub mod post;

pub use ambience::{Ambience, AmbiencePreset, FogSettings, GroundKind};
pub use material::{Material, MaterialPreset, Weathering};
pub use pathtrace::{
    render_pbr_fast, render_with, ProgressiveTracer, RenderMode, RenderSettings, SceneAccel,
};
pub use post::{denoise_atrous, finish_frame, PostFx, ToneMapper};

use brush_mesh::math::{cross, dot, norm, sub, tan, Vec3};
use brush_mesh::Mesh;
use serde::{Deserialize, Serialize};

/// A pinhole camera looking from `eye` to `target` with +y up (no roll) and a vertical field of view.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Camera {
    pub eye: [f64; 3],
    pub target: [f64; 3],
    #[serde(default = "sixty")]
    pub fov_deg: f64,
}

fn sixty() -> f64 {
    60.0
}

pub const BACKGROUND: [u8; 3] = [240, 240, 242];
const NEAR: f32 = 0.05;

#[derive(Clone, Copy)]
struct CamV {
    p: Vec3,
    c: [f32; 3],
}

/// Renders `mesh` into a `width` x `height` RGBA buffer, row by row from the top.
pub fn render(mesh: &Mesh, width: u32, height: u32, cam: &Camera) -> Vec<u8> {
    let (wi, hi) = (width as usize, height as usize);
    let mut frame = Vec::with_capacity(wi * hi * 4);
    for _ in 0..wi * hi {
        frame.extend_from_slice(&[BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255]);
    }
    if wi == 0 || hi == 0 {
        return frame;
    }
    let mut depth = vec![f32::INFINITY; wi * hi];
    let eye = cam.eye.map(|v| v as f32);
    let target = cam.target.map(|v| v as f32);
    let fwd = norm(sub(target, eye));
    // A top or bottom view is parallel to world Y; use Z as the reference up axis there.
    let reference_up = if fwd[1].abs() > 0.9999 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let right = norm(cross(fwd, reference_up));
    let up = cross(right, fwd);
    let f = 1.0 / tan(cam.fov_deg as f32 * std::f32::consts::PI / 360.0);
    let aspect = width as f32 / height as f32;
    let key = norm([0.4, 1.0, 0.3]);
    for t in 0..mesh.face_count() {
        let ids = mesh.face(t);
        let cam_v = ids.map(|vi| {
            let d = sub(mesh.vert(vi), eye);
            let c = mesh.color(vi);
            CamV {
                p: [dot(d, right), dot(d, up), dot(d, fwd)],
                c: [c[0] as f32, c[1] as f32, c[2] as f32],
            }
        });
        let n = norm(cross(
            sub(mesh.vert(ids[1]), mesh.vert(ids[0])),
            sub(mesh.vert(ids[2]), mesh.vert(ids[0])),
        ));
        let face_n = if dot(n, fwd) > 0.0 {
            [-n[0], -n[1], -n[2]]
        } else {
            n
        };
        let light = 0.35 + 0.45 * (-dot(face_n, fwd)).max(0.0) + 0.2 * dot(face_n, key).max(0.0);
        // Clip against the near plane.
        let mut poly = [CamV {
            p: [0.0; 3],
            c: [0.0; 3],
        }; 4];
        let mut np = 0;
        for j in 0..3 {
            let (a, b) = (cam_v[j], cam_v[(j + 1) % 3]);
            let (ain, bin) = (a.p[2] >= NEAR, b.p[2] >= NEAR);
            if ain {
                poly[np] = a;
                np += 1;
            }
            if ain != bin {
                let u = (NEAR - a.p[2]) / (b.p[2] - a.p[2]);
                poly[np] = CamV {
                    p: [
                        a.p[0] + (b.p[0] - a.p[0]) * u,
                        a.p[1] + (b.p[1] - a.p[1]) * u,
                        NEAR,
                    ],
                    c: [
                        a.c[0] + (b.c[0] - a.c[0]) * u,
                        a.c[1] + (b.c[1] - a.c[1]) * u,
                        a.c[2] + (b.c[2] - a.c[2]) * u,
                    ],
                };
                np += 1;
            }
        }
        if np < 3 {
            continue;
        }
        for i in 1..np - 1 {
            raster_tri(
                wi,
                hi,
                &mut depth,
                &mut frame,
                [poly[0], poly[i], poly[i + 1]],
                light,
                f,
                aspect,
            );
        }
    }
    render_splats(
        mesh, wi, hi, &mut depth, &mut frame, right, up, fwd, eye, f, aspect, key,
    );
    frame
}

/// Fills one camera-space triangle, interpolating depth and colour perspective-correctly.
#[allow(clippy::too_many_arguments)]
fn raster_tri(
    wi: usize,
    hi: usize,
    depth: &mut [f32],
    frame: &mut [u8],
    v: [CamV; 3],
    light: f32,
    f: f32,
    aspect: f32,
) {
    let (wf, hf) = (wi as f32, hi as f32);
    let mut sx = [0f32; 3];
    let mut sy = [0f32; 3];
    let mut iz = [0f32; 3];
    for j in 0..3 {
        let z = v[j].p[2];
        sx[j] = (v[j].p[0] * f / (z * aspect) * 0.5 + 0.5) * wf;
        sy[j] = (0.5 - v[j].p[1] * f / z * 0.5) * hf;
        iz[j] = 1.0 / z;
    }
    let area = (sx[1] - sx[0]) * (sy[2] - sy[0]) - (sx[2] - sx[0]) * (sy[1] - sy[0]);
    if area.abs() < 1e-6 {
        return;
    }
    let fl = |x: f32| brush_mesh::math::floor(x) as i32;
    let ce = |x: f32| brush_mesh::math::ceil(x) as i32;
    let minx = fl(sx[0].min(sx[1].min(sx[2]))).max(0);
    let maxx = ce(sx[0].max(sx[1].max(sx[2]))).min(wi as i32 - 1);
    let miny = fl(sy[0].min(sy[1].min(sy[2]))).max(0);
    let maxy = ce(sy[0].max(sy[1].max(sy[2]))).min(hi as i32 - 1);
    for py in miny..=maxy {
        for px in minx..=maxx {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let w0 = ((sx[1] - fx) * (sy[2] - fy) - (sx[2] - fx) * (sy[1] - fy)) / area;
            let w1 = ((sx[2] - fx) * (sy[0] - fy) - (sx[0] - fx) * (sy[2] - fy)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let inv = w0 * iz[0] + w1 * iz[1] + w2 * iz[2];
            let z = 1.0 / inv;
            let o = py as usize * wi + px as usize;
            if z >= depth[o] {
                continue;
            }
            depth[o] = z;
            for j in 0..3 {
                let c = (w0 * iz[0] * v[0].c[j] + w1 * iz[1] * v[1].c[j] + w2 * iz[2] * v[2].c[j])
                    / inv;
                frame[o * 4 + j] = (c * light).clamp(0.0, 255.0) as u8;
            }
        }
    }
}

// ---- splats ----

/// A splat projected into the view, with its screen-space Gaussian.
struct SplatView {
    center: [f32; 2],
    depth: f32,
    /// Inverse of the 2x2 screen covariance, row-major.
    inv: [f32; 3],
    /// Radius of the rasterised box around the centre, pixels.
    reach: [f32; 2],
    color: [u8; 3],
    opacity: f32,
    light: f32,
}

/// The unit vector orthogonal to `n` chosen the same way as in the kernel, so both see the same splat shape.
fn tangent(n: Vec3) -> Vec3 {
    let axis = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    norm(cross(n, axis))
}

/// Projects each splat to a screen-space Gaussian and composites them back-to-front over the rasterised mesh.
/// The maths is the kernel's (libm, fixed order), so a render here matches a render anywhere.
#[allow(clippy::too_many_arguments)]
fn render_splats(
    mesh: &Mesh,
    wi: usize,
    hi: usize,
    depth: &mut [f32],
    frame: &mut [u8],
    right: Vec3,
    up: Vec3,
    fwd: Vec3,
    eye: Vec3,
    f: f32,
    aspect: f32,
    key: Vec3,
) {
    let n = mesh.splats.len();
    if n == 0 {
        return;
    }
    let (wf, hf) = (wi as f32, hi as f32);
    // Back to front by view depth; ties keep splat order, so compositing is deterministic.
    let mut order: Vec<u32> = (0..n as u32).collect();
    let view_z = |i: u32| {
        let c = mesh.splats.center(i as usize);
        let d = sub(c, eye);
        dot(d, fwd)
    };
    let zs: Vec<f32> = order.iter().map(|&i| view_z(i)).collect();
    let mut indexed: Vec<(u32, f32)> = order.drain(..).zip(zs).collect();
    indexed.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    for (i, z) in indexed {
        if z < NEAR {
            continue;
        }
        let i = i as usize;
        let c = mesh.splats.center(i);
        let d = sub(c, eye);
        let cv = [dot(d, right), dot(d, up), z];
        let sx = (cv[0] * f / (z * aspect) * 0.5 + 0.5) * wf;
        let sy = (0.5 - cv[1] * f / z * 0.5) * hf;
        let normal = mesh.splats.normal(i);
        let r = mesh.splats.radii[i];
        let t1 = tangent(normal);
        let t2 = norm(cross(normal, t1));
        // Drip elongation: gravity projected onto the splat's tangent plane.
        let g = [0.0f32, -1.0, 0.0];
        let along = dot(g, normal);
        let gd0 = [
            g[0] - normal[0] * along,
            g[1] - normal[1] * along,
            g[2] - normal[2] * along,
        ];
        let has_drip = mesh.splats.drips[i] > 0.0 && dot(gd0, gd0) > 1e-12;
        let gd = if has_drip { norm(gd0) } else { [0.0; 3] };
        let rd = r * mesh.splats.drips[i];
        // Screen covariance Σ = J C Jᵀ from the world basis, linearised at the splat's depth.
        let vx = |w: Vec3| dot(w, right);
        let vy = |w: Vec3| dot(w, up);
        let (t1x, t1y) = (vx(t1), vy(t1));
        let (t2x, t2y) = (vx(t2), vy(t2));
        let (gdx, gdy) = (vx(gd), vy(gd));
        let cxx = r * r * (t1x * t1x + t2x * t2x) + rd * rd * gdx * gdx;
        let cxy = r * r * (t1x * t1y + t2x * t2y) + rd * rd * gdx * gdy;
        let cyy = r * r * (t1y * t1y + t2y * t2y) + rd * rd * gdy * gdy;
        let k1 = f * 0.5 * wf / (z * aspect);
        let k2 = f * 0.5 * hf / z;
        let a = k1 * k1 * cxx;
        let b = -k1 * k2 * cxy;
        let cc = k2 * k2 * cyy;
        let det = a * cc - b * b;
        if det < 1e-12 {
            continue;
        }
        let inv = [cc / det, -b / det, a / det];
        let reach = [
            2.5 * brush_mesh::math::sqrt(a),
            2.5 * brush_mesh::math::sqrt(cc),
        ];
        let nrm = normal;
        let face_n = if dot(nrm, fwd) > 0.0 {
            [-nrm[0], -nrm[1], -nrm[2]]
        } else {
            nrm
        };
        let light = 0.35 + 0.45 * (-dot(face_n, fwd)).max(0.0) + 0.2 * dot(face_n, key).max(0.0);
        let sv = SplatView {
            center: [sx, sy],
            depth: z,
            inv,
            reach,
            color: mesh.splats.color(i),
            opacity: mesh.splats.opacities[i] as f32 / 255.0,
            light,
        };
        raster_splat(wi, hi, depth, frame, &sv);
    }
}

/// Composites one Gaussian over the frame. Depth is tested against the mesh but not written: paint does not hide
/// paint behind it.
fn raster_splat(wi: usize, hi: usize, depth: &mut [f32], frame: &mut [u8], s: &SplatView) {
    let fl = |x: f32| brush_mesh::math::floor(x) as i32;
    let ce = |x: f32| brush_mesh::math::ceil(x) as i32;
    let minx = fl(s.center[0] - s.reach[0]).max(0);
    let maxx = ce(s.center[0] + s.reach[0]).min(wi as i32 - 1);
    let miny = fl(s.center[1] - s.reach[1]).max(0);
    let maxy = ce(s.center[1] + s.reach[1]).min(hi as i32 - 1);
    for py in miny..=maxy {
        for px in minx..=maxx {
            let qx = px as f32 + 0.5 - s.center[0];
            let qy = py as f32 + 0.5 - s.center[1];
            let m = qx * (s.inv[0] * qx + s.inv[1] * qy) + qy * (s.inv[1] * qx + s.inv[2] * qy);
            if m > 6.25 {
                continue;
            }
            let o = py as usize * wi + px as usize;
            if s.depth >= depth[o] {
                continue;
            }
            let alpha = s.opacity * brush_mesh::math::exp(-0.5 * m);
            if alpha <= 0.0 {
                continue;
            }
            for j in 0..3 {
                let dst = frame[o * 4 + j] as f32;
                let src = (s.color[j] as f32 * s.light).clamp(0.0, 255.0);
                frame[o * 4 + j] =
                    brush_mesh::math::round(dst + (src - dst) * alpha).clamp(0.0, 255.0) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brush_mesh::op::Context;
    use brush_mesh::Op;

    #[test]
    fn draws_the_mesh_in_front_of_the_background() {
        let mut m = Mesh::default();
        let o: Op = serde_json::from_str(
            r#"{"op":"addBox","box":{"center":[0,1,0],"size":[2,2,2]},"color":[255,0,0]}"#,
        )
        .unwrap();
        o.apply(&mut m, Context::default()).unwrap();
        let px = render(
            &m,
            64,
            64,
            &Camera {
                eye: [0.0, 1.0, 6.0],
                target: [0.0, 1.0, 0.0],
                fov_deg: 60.0,
            },
        );
        let mid = (32 * 64 + 32) * 4;
        assert!(px[mid] > px[mid + 1]);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn renders_exactly_vertical_top_and_bottom_views() {
        let mut mesh = Mesh::default();
        let op: Op = serde_json::from_str(
            r#"{"op":"addBox","box":{"center":[0,0,0],"size":[2,2,2]},"color":[255,0,0]}"#,
        )
        .unwrap();
        op.apply(&mut mesh, Context::default()).unwrap();
        for y in [6.0, -6.0] {
            let pixels = render(
                &mesh,
                64,
                64,
                &Camera {
                    eye: [0.0, y, 0.0],
                    target: [0.0, 0.0, 0.0],
                    fov_deg: 60.0,
                },
            );
            let centre = (32 * 64 + 32) * 4;
            assert!(
                pixels[centre] > pixels[centre + 1],
                "vertical camera must see the red box"
            );
        }
    }

    #[test]
    fn keeps_a_huge_floor_visible_with_corners_behind_the_camera() {
        let m = Mesh::new(
            vec![
                -100., 0., -100., 100., 0., -100., 100., 0., 100., -100., 0., 100.,
            ],
            vec![120; 12],
            vec![0, 1, 2, 0, 2, 3],
        )
        .unwrap();
        let px = render(
            &m,
            64,
            64,
            &Camera {
                eye: [0.0, 1.6, 0.0],
                target: [0.0, 1.0, 5.0],
                fov_deg: 60.0,
            },
        );
        assert!(px[(60 * 64 + 32) * 4] < 200);
        assert_eq!(px[(2 * 64 + 32) * 4], 240);
        let down = render(
            &m,
            64,
            64,
            &Camera {
                eye: [0.0, 3.0, 0.0],
                target: [0.0, 0.0, 0.01],
                fov_deg: 60.0,
            },
        );
        assert!(down[(32 * 64 + 32) * 4] < 200);
    }

    fn sample_box() -> Mesh {
        let mut m = Mesh::default();
        let o: Op = serde_json::from_str(
            r#"{"op":"addBox","box":{"center":[0,1,0],"size":[1.6,2.0,1.6]},"color":[210,120,85]}"#,
        )
        .unwrap();
        o.apply(&mut m, Context::default()).unwrap();
        m
    }

    #[test]
    fn pbr_fast_and_pathtrace_render_sky_ground_and_lit_mesh() {
        let m = sample_box();
        let cam = Camera {
            eye: [3.2, 2.4, 4.2],
            target: [0.0, 0.9, 0.0],
            fov_deg: 55.0,
        };
        let mut settings = RenderSettings {
            ambience: Ambience::from_preset(AmbiencePreset::Daylight),
            samples: 4,
            ..RenderSettings::default()
        };
        settings.mode = RenderMode::PbrFast;
        let pbr = render_with(&m, 64, 48, &cam, &settings);
        assert_eq!(pbr.len(), 64 * 48 * 4);
        // Top sky pixel vs bottom ground pixel vs center box pixel should not all match.
        let top = &pbr[32 * 4..32 * 4 + 3];
        let bot = &pbr[(46 * 64 + 32) * 4..(46 * 64 + 32) * 4 + 3];
        let mid = &pbr[(24 * 64 + 32) * 4..(24 * 64 + 32) * 4 + 3];
        assert_ne!(top, bot);
        assert_ne!(top, mid);

        settings.mode = RenderMode::PathTrace;
        let pt_a = render_with(&m, 64, 48, &cam, &settings);
        let pt_b = render_with(&m, 64, 48, &cam, &settings);
        assert_eq!(pt_a, pt_b, "path tracer must be bit-deterministic");
    }

    #[test]
    fn progressive_tracer_updates_post_without_resetting_samples() {
        let m = sample_box();
        let accel = SceneAccel::build(&m);
        let cam = Camera {
            eye: [2.5, 2.0, 3.5],
            target: [0.0, 1.0, 0.0],
            fov_deg: 55.0,
        };
        let settings = RenderSettings::default();
        let mut tracer = ProgressiveTracer::new(32, 32, cam, settings);
        tracer.step(&m, &accel, 3);
        assert_eq!(tracer.samples(), 3);
        let img1 = tracer.resolve(&settings.post);

        let mut warm_post = settings.post;
        warm_post.exposure_ev = 1.4;
        warm_post.tone_mapper = ToneMapper::PbrNeutral;
        let mut updated = settings;
        updated.post = warm_post;
        tracer.update_settings(updated);
        assert_eq!(tracer.samples(), 3, "post-only update must keep samples");
        let img2 = tracer.resolve(&warm_post);
        assert_ne!(img1, img2);
    }

    #[test]
    fn presets_glass_and_denoiser_stay_finite() {
        let mut m = Mesh::default();
        let o: Op = serde_json::from_str(
            r#"{"op":"addSphere","center":[0,1,0],"radii":[0.8,0.8,0.8],"segments":16,"rings":10}"#,
        )
        .unwrap();
        o.apply(&mut m, Context::default()).unwrap();
        let cam = Camera {
            eye: [0.0, 1.3, 3.4],
            target: [0.0, 1.0, 0.0],
            fov_deg: 50.0,
        };
        for &amb in AmbiencePreset::ALL {
            let settings = RenderSettings {
                mode: RenderMode::PathTrace,
                ambience: Ambience::from_preset(amb),
                material: if amb == AmbiencePreset::Night {
                    MaterialPreset::ClearGlass.material()
                } else {
                    MaterialPreset::Ceramic.material()
                },
                weathering: Weathering {
                    micro_roughness: 0.2,
                    wetness: 0.4,
                    crevice_ao: 0.0,
                },
                samples: 2,
                max_bounces: 3,
                ..RenderSettings::default()
            };
            let px = render_with(&m, 24, 24, &cam, &settings);
            assert_eq!(px.len(), 24 * 24 * 4);
            assert!(px.chunks_exact(4).all(|c| c[3] == 255));
        }

        let rad = vec![[0.5, 0.4, 0.3]; 16];
        let alb = vec![[0.5, 0.5, 0.5]; 16];
        let nrm = vec![[0.0, 1.0, 0.0]; 16];
        let dep = vec![2.0; 16];
        let den = denoise_atrous(&rad, &alb, &nrm, &dep, 4, 4, 2);
        assert_eq!(den.len(), 16);
        assert!(den.iter().all(|c| c.iter().all(|v| v.is_finite())));
    }
}
