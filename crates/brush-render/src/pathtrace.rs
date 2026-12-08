//! Interactive deferred PBR renderer and progressive deterministic BVH path tracer.

use std::f32::consts::PI;

use brush_mesh::detail::fbm;
use brush_mesh::math::{ceil, cos, cross, dot, floor, norm, sin, sqrt, sub, tan, Vec3};
use brush_mesh::{Bvh, Mesh};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::ambience::{Ambience, GroundKind};
use crate::material::{srgb_to_linear, Material, Weathering};
use crate::post::{denoise_atrous, finish_frame, PostFx};
use crate::Camera;

const NEAR: f32 = 0.05;
const CREASE_COS: f32 = 0.5; // ~60 deg crease threshold between smooth welded normals and flat face normals

/// Rendering backend selected for `render_with` and Brush Studio.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum RenderMode {
    Classic,
    PbrFast,
    #[default]
    PathTrace,
}

impl RenderMode {
    pub fn label(self) -> &'static str {
        match self {
            RenderMode::Classic => "Classic",
            RenderMode::PbrFast => "PBR",
            RenderMode::PathTrace => "Realistic",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            RenderMode::Classic => "classic",
            RenderMode::PbrFast => "pbr",
            RenderMode::PathTrace => "pathtrace",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "classic" | "flat" => Some(RenderMode::Classic),
            "pbr" | "pbrfast" | "fast" => Some(RenderMode::PbrFast),
            "pathtrace" | "path" | "realistic" | "cycles" => Some(RenderMode::PathTrace),
            _ => None,
        }
    }
}

/// Complete configuration for PBR and path-traced rendering.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenderSettings {
    pub mode: RenderMode,
    pub ambience: Ambience,
    pub material: Material,
    pub weathering: Weathering,
    pub post: PostFx,
    /// Target samples per pixel for `PathTrace` (`1..=4096`).
    pub samples: u32,
    /// Maximum ray bounce depth (`1..=16`).
    pub max_bounces: u32,
    /// Thin-lens aperture radius in meters (`0.0` = sharp pinhole).
    pub aperture: f32,
    /// Thin-lens focus distance in meters (`<= 0.0` auto-focuses at `|target - eye|`).
    pub focus_distance: f32,
    /// Deterministic RNG seed.
    pub seed: u32,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            mode: RenderMode::PathTrace,
            ambience: Ambience::default(),
            material: Material::default(),
            weathering: Weathering::default(),
            post: PostFx::default(),
            samples: 32,
            max_bounces: 4,
            aperture: 0.0,
            focus_distance: 0.0,
            seed: 1,
        }
    }
}

impl RenderSettings {
    /// Returns true if two settings share the same light-transport configuration (differing at most in `post` or `mode`).
    pub fn transport_matches(&self, other: &Self) -> bool {
        self.ambience == other.ambience
            && self.material == other.material
            && self.weathering == other.weathering
            && self.max_bounces == other.max_bounces
            && self.aperture == other.aperture
            && self.focus_distance == other.focus_distance
            && self.seed == other.seed
    }
}

/// Spatial hash grid over `mesh.splats` for fast, deterministic surface paint lookup at any hit point.
#[derive(Clone, Debug, Default)]
pub struct SplatGrid {
    cell_size: f32,
    cells: FxHashMap<[i32; 3], Vec<u32>>,
}

impl SplatGrid {
    pub fn build(mesh: &Mesh) -> Self {
        let n = mesh.splats.len();
        if n == 0 {
            return Self {
                cell_size: 0.1,
                cells: FxHashMap::default(),
            };
        }
        let mut max_r = 0.01f32;
        for &r in &mesh.splats.radii {
            if r.is_finite() && r > max_r {
                max_r = r;
            }
        }
        let cell_size = (max_r * 2.6).clamp(0.02, 1.5);
        let mut cells: FxHashMap<[i32; 3], Vec<u32>> = FxHashMap::default();
        for i in 0..n {
            let c = mesh.splats.center(i);
            let key = [
                floor(c[0] / cell_size) as i32,
                floor(c[1] / cell_size) as i32,
                floor(c[2] / cell_size) as i32,
            ];
            cells.entry(key).or_default().push(i as u32);
        }
        Self { cell_size, cells }
    }

    /// Evaluates paint splats covering `pos` on a surface with `normal`, returning `(blended_linear_rgb, paint_alpha, gloss_boost)`.
    fn eval(
        &self,
        mesh: &Mesh,
        pos: Vec3,
        normal: Vec3,
        base_linear: [f32; 3],
    ) -> ([f32; 3], f32, f32) {
        if mesh.splats.is_empty() || self.cells.is_empty() {
            return (base_linear, 0.0, 0.0);
        }
        let ix = floor(pos[0] / self.cell_size) as i32;
        let iy = floor(pos[1] / self.cell_size) as i32;
        let iz = floor(pos[2] / self.cell_size) as i32;
        let mut candidates: Vec<u32> = Vec::new();
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(list) = self.cells.get(&[ix + dx, iy + dy, iz + dz]) {
                        candidates.extend_from_slice(list);
                    }
                }
            }
        }
        if candidates.is_empty() {
            return (base_linear, 0.0, 0.0);
        }
        candidates.sort_unstable();
        candidates.dedup();

        let mut col = base_linear;
        let mut total_cov = 0.0f32;
        let mut gloss = 0.0f32;
        for idx in candidates {
            let i = idx as usize;
            let sn = mesh.splats.normal(i);
            if dot(sn, normal) < 0.15 {
                continue;
            }
            let r = mesh.splats.radii[i];
            if r <= 1e-6 {
                continue;
            }
            let d = sub(pos, mesh.splats.center(i));
            let dist_n = dot(d, sn);
            if dist_n.abs() > r * 2.5 {
                continue;
            }
            // Project onto tangent plane of splat, allowing gravity drip elongation.
            let t_vec = [
                d[0] - sn[0] * dist_n,
                d[1] - sn[1] * dist_n,
                d[2] - sn[2] * dist_n,
            ];
            let mut m = dot(t_vec, t_vec) / (r * r);
            let drip = mesh.splats.drips[i];
            if drip > 1e-3 {
                let g = [0.0f32, -1.0, 0.0];
                let along = dot(g, sn);
                let gd0 = [
                    g[0] - sn[0] * along,
                    g[1] - sn[1] * along,
                    g[2] - sn[2] * along,
                ];
                let gd2 = dot(gd0, gd0);
                if gd2 > 1e-6 {
                    let gd = norm(gd0);
                    let proj = dot(t_vec, gd);
                    if proj > 0.0 {
                        let stretch = 1.0 + drip * 2.2;
                        let perp2 = (dot(t_vec, t_vec) - proj * proj).max(0.0);
                        m = (perp2 + (proj / stretch) * (proj / stretch)) / (r * r);
                    }
                }
            }
            if m > 6.25 {
                continue;
            }
            let op = mesh.splats.opacities[i] as f32 / 255.0;
            let alpha = (op * libm::expf(-0.5 * m)).clamp(0.0, 1.0);
            if alpha <= 0.002 {
                continue;
            }
            let sc = srgb_to_linear(mesh.splats.color(i));
            col = [
                col[0] + (sc[0] - col[0]) * alpha,
                col[1] + (sc[1] - col[1]) * alpha,
                col[2] + (sc[2] - col[2]) * alpha,
            ];
            total_cov = (total_cov + alpha * (1.0 - total_cov)).clamp(0.0, 1.0);
            gloss = gloss.max(alpha * (0.25 + 0.55 * drip.clamp(0.0, 1.0)));
        }
        (col, total_cov, gloss)
    }
}

/// Precomputed BVH, welded vertex normals, and splat grid reused across frames while the mesh is unchanged.
#[derive(Clone, Debug)]
pub struct SceneAccel {
    pub bvh: Bvh,
    pub vertex_normals: Vec<Vec3>,
    pub splat_grid: SplatGrid,
    pub default_ground_y: f32,
}

impl SceneAccel {
    pub fn build(mesh: &Mesh) -> Self {
        let default_ground_y = mesh.bounds().map_or(0.0, |(lo, _)| lo[1]);
        Self {
            bvh: Bvh::build(mesh),
            vertex_normals: mesh.welded_normals(),
            splat_grid: SplatGrid::build(mesh),
            default_ground_y,
        }
    }

    pub fn ground_y(&self, ambience: &Ambience) -> f32 {
        ambience.ground_y.unwrap_or(self.default_ground_y)
    }
}

#[derive(Clone, Copy)]
struct CameraFrame {
    eye: Vec3,
    fwd: Vec3,
    right: Vec3,
    up: Vec3,
    f: f32,
    aspect: f32,
    focus_dist: f32,
}

impl CameraFrame {
    fn from_camera(cam: &Camera, width: usize, height: usize, focus_distance: f32) -> Self {
        let eye = cam.eye.map(|v| v as f32);
        let target = cam.target.map(|v| v as f32);
        let to_target = sub(target, eye);
        let target_dist = sqrt(dot(to_target, to_target)).max(0.05);
        let fwd = norm(to_target);
        let reference_up = if fwd[1].abs() > 0.9999 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let right = norm(cross(fwd, reference_up));
        let up = cross(right, fwd);
        let f = 1.0 / tan((cam.fov_deg as f32).clamp(5.0, 150.0) * PI / 360.0);
        let aspect = (width as f32) / (height.max(1) as f32);
        let focus_dist = if focus_distance > 1e-3 {
            focus_distance
        } else {
            target_dist
        };
        Self {
            eye,
            fwd,
            right,
            up,
            f,
            aspect,
            focus_dist,
        }
    }

    #[inline]
    fn ray_at(&self, fx: f32, fy: f32, width: usize, height: usize) -> Vec3 {
        let nx = (fx / width as f32) * 2.0 - 1.0;
        let ny = -((fy / height as f32) * 2.0 - 1.0);
        norm([
            self.right[0] * (nx * self.aspect / self.f) + self.up[0] * (ny / self.f) + self.fwd[0],
            self.right[1] * (nx * self.aspect / self.f) + self.up[1] * (ny / self.f) + self.fwd[1],
            self.right[2] * (nx * self.aspect / self.f) + self.up[2] * (ny / self.f) + self.fwd[2],
        ])
    }
}

#[derive(Clone, Copy)]
struct SurfacePoint {
    pos: Vec3,
    normal: Vec3,
    albedo: [f32; 3],
    roughness: f32,
    metalness: f32,
    clearcoat: f32,
    clearcoat_roughness: f32,
    transmission: f32,
    ior: f32,
    sheen: f32,
    emission: [f32; 3],
    is_shadow_catcher: bool,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_mesh_surface(
    mesh: &Mesh,
    accel: &SceneAccel,
    face: u32,
    bary: Vec3,
    pos: Vec3,
    ray_dir: Vec3,
    mat: &Material,
    weather: &Weathering,
) -> SurfacePoint {
    let ids = mesh.face(face as usize);
    let (p0, p1, p2) = (mesh.vert(ids[0]), mesh.vert(ids[1]), mesh.vert(ids[2]));
    let mut face_n = norm(cross(sub(p1, p0), sub(p2, p0)));
    if dot(face_n, ray_dir) > 0.0 {
        face_n = [-face_n[0], -face_n[1], -face_n[2]];
    }

    // Interpolate smooth welded normals unless a sharp architectural crease exceeds ~60 degrees.
    let mut n_acc = [0.0f32; 3];
    for (k, &vi) in ids.iter().enumerate() {
        let mut vn = accel
            .vertex_normals
            .get(vi as usize)
            .copied()
            .unwrap_or(face_n);
        if dot(vn, face_n) < 0.0 {
            vn = [-vn[0], -vn[1], -vn[2]];
        }
        let chosen = if dot(vn, face_n) >= CREASE_COS {
            vn
        } else {
            face_n
        };
        n_acc[0] += chosen[0] * bary[k];
        n_acc[1] += chosen[1] * bary[k];
        n_acc[2] += chosen[2] * bary[k];
    }
    let normal = norm(n_acc);

    let base_linear = match mat.albedo_override {
        Some(c) => c,
        None => {
            let c0 = srgb_to_linear(mesh.color(ids[0]));
            let c1 = srgb_to_linear(mesh.color(ids[1]));
            let c2 = srgb_to_linear(mesh.color(ids[2]));
            [
                c0[0] * bary[0] + c1[0] * bary[1] + c2[0] * bary[2],
                c0[1] * bary[0] + c1[1] * bary[1] + c2[1] * bary[2],
                c0[2] * bary[0] + c1[2] * bary[1] + c2[2] * bary[2],
            ]
        }
    };

    let (mut albedo, _paint_cov, splat_gloss) =
        accel.splat_grid.eval(mesh, pos, normal, base_linear);
    let mut roughness = mat.roughness.clamp(0.02, 1.0);
    let mut clearcoat = mat.clearcoat.clamp(0.0, 1.0);

    if splat_gloss > 0.01 {
        roughness = (roughness * (1.0 - splat_gloss * 0.65)).clamp(0.04, 1.0);
        clearcoat = clearcoat.max(splat_gloss * 0.7);
    }

    // Procedural surface micro-roughness breakup and upward wetness.
    if weather.micro_roughness > 1e-3 {
        let n = fbm([pos[0] * 6.5, pos[1] * 6.5, pos[2] * 6.5], 3, 17);
        roughness = (roughness + (n - 0.5) * 0.35 * weather.micro_roughness).clamp(0.02, 1.0);
    }
    if weather.wetness > 1e-3 {
        let up_mask = ((normal[1] - 0.15) / 0.75).clamp(0.0, 1.0);
        let puddle = fbm([pos[0] * 1.9, pos[1] * 0.5, pos[2] * 1.9], 3, 91);
        let wet =
            (weather.wetness * (0.45 + 0.55 * up_mask) * (0.55 + 0.45 * puddle)).clamp(0.0, 1.0);
        let darken = 1.0 - wet * 0.42 * (1.0 - mat.metalness);
        albedo[0] *= darken;
        albedo[1] *= darken;
        albedo[2] *= darken;
        roughness = roughness * (1.0 - wet) + (0.04 + 0.08 * (1.0 - up_mask)) * wet;
        clearcoat = clearcoat.max(wet * 0.85);
    }

    let emission = if mat.emission_strength > 1e-4 {
        [
            albedo[0] * mat.emission_strength,
            albedo[1] * mat.emission_strength,
            albedo[2] * mat.emission_strength,
        ]
    } else {
        [0.0; 3]
    };

    SurfacePoint {
        pos,
        normal,
        albedo,
        roughness,
        metalness: mat.metalness.clamp(0.0, 1.0),
        clearcoat,
        clearcoat_roughness: mat.clearcoat_roughness.clamp(0.02, 1.0),
        transmission: mat.transmission.clamp(0.0, 1.0),
        ior: mat.ior.clamp(1.0, 2.5),
        sheen: mat.sheen.clamp(0.0, 1.0),
        emission,
        is_shadow_catcher: false,
    }
}

#[inline]
fn intersect_ground(origin: Vec3, dir: Vec3, ground_y: f32) -> Option<f32> {
    if dir[1].abs() < 1e-6 {
        return None;
    }
    let t = (ground_y - origin[1]) / dir[1];
    if t > 1e-4 && t < 5000.0 {
        Some(t)
    } else {
        None
    }
}

#[inline]
fn schlick_fresnel(cos_theta: f32, f0: [f32; 3]) -> [f32; 3] {
    let m = (1.0 - cos_theta.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let m2 = m * m;
    let m5 = m2 * m2 * m;
    [
        f0[0] + (1.0 - f0[0]) * m5,
        f0[1] + (1.0 - f0[1]) * m5,
        f0[2] + (1.0 - f0[2]) * m5,
    ]
}

fn eval_brdf(surf: &SurfacePoint, wi: Vec3, wo: Vec3) -> [f32; 3] {
    let n = surf.normal;
    let ndl = dot(n, wi).max(0.0);
    let ndv = dot(n, wo).max(1e-4);
    if ndl <= 0.0 {
        return [0.0; 3];
    }
    let h = norm([wi[0] + wo[0], wi[1] + wo[1], wi[2] + wo[2]]);
    let ndh = dot(n, h).max(0.0);
    let vdh = dot(wo, h).max(0.0);

    let a = (surf.roughness * surf.roughness).max(0.0004);
    let a2 = a * a;
    let denom_d = ndh * ndh * (a2 - 1.0) + 1.0;
    let d_ggx = a2 / (PI * denom_d * denom_d).max(1e-6);

    let r = surf.roughness + 1.0;
    let k = (r * r) / 8.0;
    let g1v = ndv / (ndv * (1.0 - k) + k).max(1e-5);
    let g1l = ndl / (ndl * (1.0 - k) + k).max(1e-5);
    let g = g1v * g1l;

    let dielec = 0.04f32;
    let f0 = [
        dielec * (1.0 - surf.metalness) + surf.albedo[0] * surf.metalness,
        dielec * (1.0 - surf.metalness) + surf.albedo[1] * surf.metalness,
        dielec * (1.0 - surf.metalness) + surf.albedo[2] * surf.metalness,
    ];
    let f = schlick_fresnel(vdh, f0);
    let spec_denom = (4.0 * ndv * ndl).max(1e-4);

    let diff_weight = (1.0 - surf.metalness) * (1.0 - surf.transmission);
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let kd = (1.0 - f[c]) * diff_weight;
        let diffuse = kd * surf.albedo[c] / PI;
        let spec = (d_ggx * g * f[c]) / spec_denom;
        out[c] = diffuse + spec;
    }

    // Clearcoat lobe (dielectric IOR 1.5 over base).
    if surf.clearcoat > 1e-3 {
        let ac = (surf.clearcoat_roughness * surf.clearcoat_roughness).max(0.0004);
        let ac2 = ac * ac;
        let dc_den = ndh * ndh * (ac2 - 1.0) + 1.0;
        let dc = ac2 / (PI * dc_den * dc_den).max(1e-6);
        let fc = schlick_fresnel(vdh, [0.04; 3])[0] * surf.clearcoat;
        let coat = (dc * g * fc) / spec_denom;
        out[0] += coat;
        out[1] += coat;
        out[2] += coat;
    }

    // Velvet / fabric grazing sheen.
    if surf.sheen > 1e-3 {
        let m = (1.0 - ndv).clamp(0.0, 1.0);
        let s = surf.sheen * m * m * m * 0.35;
        out[0] += s * (0.4 + 0.6 * surf.albedo[0]);
        out[1] += s * (0.4 + 0.6 * surf.albedo[1]);
        out[2] += s * (0.4 + 0.6 * surf.albedo[2]);
    }

    out
}

/// Evaluates shadow transmittance along a ray toward the sun (partial transmission through glass materials).
fn shadow_transmittance(
    mesh: &Mesh,
    accel: &SceneAccel,
    origin: Vec3,
    dir: Vec3,
    mat: &Material,
) -> [f32; 3] {
    let mut trans = [1.0f32; 3];
    let mut ro = origin;
    for _ in 0..2 {
        let Some(hit) = accel.bvh.raycast(mesh, ro, dir) else {
            return trans;
        };
        if mat.transmission <= 0.15 {
            return [0.0, 0.0, 0.0];
        }
        let tint = mat.albedo_override.unwrap_or([0.92, 0.96, 0.98]);
        let pass = mat.transmission * 0.85;
        trans[0] *= tint[0] * pass;
        trans[1] *= tint[1] * pass;
        trans[2] *= tint[2] * pass;
        ro = [
            hit.point[0] + dir[0] * 1e-3,
            hit.point[1] + dir[1] * 1e-3,
            hit.point[2] + dir[2] * 1e-3,
        ];
    }
    trans
}

/// Fast interactive deferred PBR renderer: rasterizes geometry into a G-buffer, then shades visible pixels
/// with smooth/creased normals, Cook-Torrance specular, sky IBL, 1-ray sun shadows, ground, and fog.
pub fn render_pbr_fast(
    mesh: &Mesh,
    accel: &SceneAccel,
    width: u32,
    height: u32,
    cam: &Camera,
    settings: &RenderSettings,
) -> Vec<u8> {
    let (wi, hi) = (width as usize, height as usize);
    if wi == 0 || hi == 0 {
        return Vec::new();
    }
    let cf = CameraFrame::from_camera(cam, wi, hi, settings.focus_distance);
    let mut depth = vec![f32::INFINITY; wi * hi];
    let mut g_face = vec![u32::MAX; wi * hi];
    let mut g_bary = vec![[0.0f32; 2]; wi * hi];

    let (wf, hf) = (wi as f32, hi as f32);
    for t in 0..mesh.face_count() {
        let ids = mesh.face(t);
        let cam_p = ids.map(|vi| {
            let d = sub(mesh.vert(vi), cf.eye);
            [dot(d, cf.right), dot(d, cf.up), dot(d, cf.fwd)]
        });
        if cam_p[0][2] < NEAR && cam_p[1][2] < NEAR && cam_p[2][2] < NEAR {
            continue;
        }
        // Clip against near plane.
        let mut poly = [[0.0f32; 3]; 4];
        let mut pbary = [[0.0f32; 3]; 4];
        let mut np = 0usize;
        let unit_bary = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for j in 0..3 {
            let (a, b) = (cam_p[j], cam_p[(j + 1) % 3]);
            let (ba, bb) = (unit_bary[j], unit_bary[(j + 1) % 3]);
            let (ain, bin) = (a[2] >= NEAR, b[2] >= NEAR);
            if ain {
                poly[np] = a;
                pbary[np] = ba;
                np += 1;
            }
            if ain != bin {
                let u = (NEAR - a[2]) / (b[2] - a[2]);
                poly[np] = [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, NEAR];
                pbary[np] = [
                    ba[0] + (bb[0] - ba[0]) * u,
                    ba[1] + (bb[1] - ba[1]) * u,
                    ba[2] + (bb[2] - ba[2]) * u,
                ];
                np += 1;
            }
        }
        if np < 3 {
            continue;
        }
        for i in 1..np - 1 {
            let tri_p = [poly[0], poly[i], poly[i + 1]];
            let tri_b = [pbary[0], pbary[i], pbary[i + 1]];
            let mut sx = [0.0f32; 3];
            let mut sy = [0.0f32; 3];
            let mut iz = [0.0f32; 3];
            for j in 0..3 {
                let z = tri_p[j][2];
                sx[j] = (tri_p[j][0] * cf.f / (z * cf.aspect) * 0.5 + 0.5) * wf;
                sy[j] = (0.5 - tri_p[j][1] * cf.f / z * 0.5) * hf;
                iz[j] = 1.0 / z;
            }
            let area = (sx[1] - sx[0]) * (sy[2] - sy[0]) - (sx[2] - sx[0]) * (sy[1] - sy[0]);
            if area.abs() < 1e-6 {
                continue;
            }
            let minx = (floor(sx[0].min(sx[1].min(sx[2]))) as i32).max(0);
            let maxx = (ceil(sx[0].max(sx[1].max(sx[2]))) as i32).min(wi as i32 - 1);
            let miny = (floor(sy[0].min(sy[1].min(sy[2]))) as i32).max(0);
            let maxy = (ceil(sy[0].max(sy[1].max(sy[2]))) as i32).min(hi as i32 - 1);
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
                    g_face[o] = t as u32;
                    let b0 = (w0 * iz[0] * tri_b[0][0]
                        + w1 * iz[1] * tri_b[1][0]
                        + w2 * iz[2] * tri_b[2][0])
                        / inv;
                    let b1 = (w0 * iz[0] * tri_b[0][1]
                        + w1 * iz[1] * tri_b[1][1]
                        + w2 * iz[2] * tri_b[2][1])
                        / inv;
                    g_bary[o] = [b0, b1];
                }
            }
        }
    }

    let ground_y = accel.ground_y(&settings.ambience);
    let sun_dir = settings.ambience.sun_direction();
    let sun_rad = settings.ambience.sun_radiance();
    let has_sun = sun_rad[0] + sun_rad[1] + sun_rad[2] > 1e-5;
    let sky_zenith = settings.ambience.eval_sky([0.0, 1.0, 0.0], false);
    let sky_horizon = settings.ambience.eval_sky([0.7, 0.15, 0.7], false);
    let mut hdr = vec![[0.0f32; 3]; wi * hi];

    let shade_row = |py: usize, row: &mut [[f32; 3]]| {
        for (px, out_px) in row.iter_mut().enumerate() {
            let idx = py * wi + px;
            let ray_dir = cf.ray_at(px as f32 + 0.5, py as f32 + 0.5, wi, hi);
            let face = g_face[idx];
            if face == u32::MAX {
                if settings.ambience.ground != GroundKind::None {
                    if let Some(gt) = intersect_ground(cf.eye, ray_dir, ground_y) {
                        let gpos = [
                            cf.eye[0] + ray_dir[0] * gt,
                            cf.eye[1] + ray_dir[1] * gt,
                            cf.eye[2] + ray_dir[2] * gt,
                        ];
                        let gs = settings.ambience.eval_ground(gpos, ground_y, gt);
                        let shadow_o = [gpos[0], ground_y + 1e-3, gpos[2]];
                        let vis = if has_sun {
                            shadow_transmittance(mesh, accel, shadow_o, sun_dir, &settings.material)
                        } else {
                            [1.0; 3]
                        };
                        let ndl = sun_dir[1].max(0.0);
                        let g_surf = SurfacePoint {
                            pos: gpos,
                            normal: gs.normal,
                            albedo: gs.albedo,
                            roughness: gs.roughness,
                            metalness: gs.metalness,
                            clearcoat: gs.clearcoat,
                            clearcoat_roughness: 0.08,
                            transmission: 0.0,
                            ior: 1.5,
                            sheen: 0.0,
                            emission: [0.0; 3],
                            is_shadow_catcher: gs.is_shadow_catcher,
                        };
                        let wo = [-ray_dir[0], -ray_dir[1], -ray_dir[2]];
                        let mut rad = if gs.is_shadow_catcher {
                            let sky_col = settings.ambience.eval_sky(ray_dir, false);
                            let sh = 0.4 + 0.6 * ((vis[0] + vis[1] + vis[2]) / 3.0);
                            [sky_col[0] * sh, sky_col[1] * sh, sky_col[2] * sh]
                        } else {
                            let brdf = eval_brdf(&g_surf, sun_dir, wo);
                            let amb_k = 0.55;
                            let mut r = [0.0f32; 3];
                            for c in 0..3 {
                                let direct = brdf[c] * sun_rad[c] * ndl * vis[c];
                                let indirect = gs.albedo[c]
                                    * (sky_zenith[c] * 0.65 + sky_horizon[c] * 0.35)
                                    * amb_k;
                                r[c] = direct + indirect;
                            }
                            r
                        };
                        rad = settings
                            .ambience
                            .apply_fog(rad, cf.eye, ray_dir, gt, ground_y);
                        *out_px = rad;
                        continue;
                    }
                }
                *out_px = settings.ambience.eval_sky(ray_dir, true);
                continue;
            }

            let [b0, b1] = g_bary[idx];
            let bary = [b0, b1, (1.0 - b0 - b1).max(0.0)];
            let ids = mesh.face(face as usize);
            let (p0, p1, p2) = (mesh.vert(ids[0]), mesh.vert(ids[1]), mesh.vert(ids[2]));
            let pos = [
                p0[0] * bary[0] + p1[0] * bary[1] + p2[0] * bary[2],
                p0[1] * bary[0] + p1[1] * bary[1] + p2[1] * bary[2],
                p0[2] * bary[0] + p1[2] * bary[1] + p2[2] * bary[2],
            ];
            let surf = evaluate_mesh_surface(
                mesh,
                accel,
                face,
                bary,
                pos,
                ray_dir,
                &settings.material,
                &settings.weathering,
            );
            let wo = [-ray_dir[0], -ray_dir[1], -ray_dir[2]];
            let ndv = dot(surf.normal, wo).max(0.02);
            let refl = norm([
                2.0 * dot(surf.normal, wo) * surf.normal[0] - wo[0],
                2.0 * dot(surf.normal, wo) * surf.normal[1] - wo[1],
                2.0 * dot(surf.normal, wo) * surf.normal[2] - wo[2],
            ]);
            let env_refl = settings.ambience.eval_sky(refl, false);
            let f0 = [
                0.04 * (1.0 - surf.metalness) + surf.albedo[0] * surf.metalness,
                0.04 * (1.0 - surf.metalness) + surf.albedo[1] * surf.metalness,
                0.04 * (1.0 - surf.metalness) + surf.albedo[2] * surf.metalness,
            ];
            let fres = schlick_fresnel(ndv, f0);

            let shadow_o = [
                pos[0] + surf.normal[0] * 1e-3,
                pos[1] + surf.normal[1] * 1e-3,
                pos[2] + surf.normal[2] * 1e-3,
            ];
            let vis = if has_sun {
                shadow_transmittance(mesh, accel, shadow_o, sun_dir, &settings.material)
            } else {
                [1.0; 3]
            };
            let ndl = dot(surf.normal, sun_dir).max(0.0);
            let brdf = eval_brdf(&surf, sun_dir, wo);
            let up_mix = (surf.normal[1] * 0.5 + 0.5).clamp(0.0, 1.0);
            let mut rad = [0.0f32; 3];
            for c in 0..3 {
                let hemi = sky_horizon[c] * 0.35 + sky_zenith[c] * (0.15 + 0.5 * up_mix);
                let diff_ibl = surf.albedo[c]
                    * (1.0 - surf.metalness)
                    * (1.0 - surf.transmission)
                    * hemi
                    * 0.65;
                let spec_ibl = env_refl[c] * fres[c] * (1.0 - surf.roughness * 0.72)
                    + env_refl[c] * surf.clearcoat * 0.12 * (1.0 - surf.clearcoat_roughness);
                let direct = brdf[c] * sun_rad[c] * ndl * vis[c];
                rad[c] = surf.emission[c] + direct + diff_ibl + spec_ibl;
            }
            if surf.transmission > 0.05 {
                let refr_env = settings.ambience.eval_sky(ray_dir, true);
                for c in 0..3 {
                    rad[c] = rad[c] * (1.0 - surf.transmission * 0.65)
                        + refr_env[c] * surf.albedo[c] * surf.transmission * 0.65;
                }
            }
            let hit_dist = sqrt(dot(sub(pos, cf.eye), sub(pos, cf.eye)));
            *out_px = settings
                .ambience
                .apply_fog(rad, cf.eye, ray_dir, hit_dist, ground_y);
        }
    };

    render_rows(&mut hdr, wi, shade_row);
    finish_frame(
        &hdr,
        wi,
        hi,
        settings.ambience.auto_exposure_ev(),
        &settings.post,
    )
}

/// Progressive deterministic Monte Carlo BVH path tracer.
pub struct ProgressiveTracer {
    width: usize,
    height: usize,
    camera: Camera,
    settings: RenderSettings,
    accum: Vec<[f32; 3]>,
    albedo: Vec<[f32; 3]>,
    normal: Vec<Vec3>,
    depth: Vec<f32>,
    samples: u32,
}

impl ProgressiveTracer {
    pub fn new(width: u32, height: u32, camera: Camera, settings: RenderSettings) -> Self {
        let wi = width as usize;
        let hi = height as usize;
        let n = wi * hi;
        Self {
            width: wi,
            height: hi,
            camera,
            settings,
            accum: vec![[0.0; 3]; n],
            albedo: vec![[0.0; 3]; n],
            normal: vec![[0.0, 1.0, 0.0]; n],
            depth: vec![f32::INFINITY; n],
            samples: 0,
        }
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    pub fn settings(&self) -> &RenderSettings {
        &self.settings
    }

    pub fn reset_camera(&mut self, camera: Camera, width: u32, height: u32) {
        let wi = width as usize;
        let hi = height as usize;
        let n = wi * hi;
        self.camera = camera;
        if self.width != wi || self.height != hi {
            self.width = wi;
            self.height = hi;
            self.accum.resize(n, [0.0; 3]);
            self.albedo.resize(n, [0.0; 3]);
            self.normal.resize(n, [0.0, 1.0, 0.0]);
            self.depth.resize(n, f32::INFINITY);
        }
        self.clear_accum();
    }

    pub fn clear_accum(&mut self) {
        self.accum.fill([0.0; 3]);
        self.albedo.fill([0.0; 3]);
        self.normal.fill([0.0, 1.0, 0.0]);
        self.depth.fill(f32::INFINITY);
        self.samples = 0;
    }

    /// Updates render settings. Keeps accumulated light intact if only `post` or `mode` changed.
    pub fn update_settings(&mut self, settings: RenderSettings) {
        let reset = !self.settings.transport_matches(&settings);
        self.settings = settings;
        if reset {
            self.clear_accum();
        }
    }

    /// Traces `count` additional deterministic samples per pixel and accumulates them into the HDR buffer.
    pub fn step(&mut self, mesh: &Mesh, accel: &SceneAccel, count: u32) {
        if self.width == 0 || self.height == 0 || count == 0 {
            return;
        }
        let wi = self.width;
        let hi = self.height;
        let start_sample = self.samples;
        let cf = CameraFrame::from_camera(&self.camera, wi, hi, self.settings.focus_distance);
        let settings = self.settings;
        let ground_y = accel.ground_y(&settings.ambience);

        let mut step_accum = vec![[0.0f32; 3]; wi * hi];
        let mut step_albedo = vec![[0.0f32; 3]; wi * hi];
        let mut step_normal = vec![[0.0f32, 1.0, 0.0]; wi * hi];
        let mut step_depth = vec![f32::INFINITY; wi * hi];

        let record_gbuffer = start_sample == 0;
        let trace_row = |py: usize, row: GBufferRow<'_>| {
            let (acc_row, alb_row, nrm_row, dep_row) = row;
            for px in 0..wi {
                let mut sum = [0.0f32; 3];
                let mut g_alb = [0.0f32; 3];
                let mut g_nrm = [0.0f32, 1.0, 0.0];
                let mut g_dep = f32::INFINITY;

                for s in 0..count {
                    let s_idx = start_sample + s;
                    let mut rng = Pcg32::seed(px as u32, py as u32, s_idx, settings.seed);
                    let jx = rng.next_f32() - 0.5;
                    let jy = rng.next_f32() - 0.5;
                    let mut ray_dir = cf.ray_at(px as f32 + 0.5 + jx, py as f32 + 0.5 + jy, wi, hi);
                    let mut ray_origin = cf.eye;

                    if settings.aperture > 1e-4 {
                        let [lx, ly] = sample_disk(rng.next_f32(), rng.next_f32());
                        let lens_off = [
                            (cf.right[0] * lx + cf.up[0] * ly) * settings.aperture,
                            (cf.right[1] * lx + cf.up[1] * ly) * settings.aperture,
                            (cf.right[2] * lx + cf.up[2] * ly) * settings.aperture,
                        ];
                        let cos_p = dot(ray_dir, cf.fwd).max(0.1);
                        let t_focus = cf.focus_dist / cos_p;
                        let focus_pt = [
                            ray_origin[0] + ray_dir[0] * t_focus,
                            ray_origin[1] + ray_dir[1] * t_focus,
                            ray_origin[2] + ray_dir[2] * t_focus,
                        ];
                        ray_origin = [
                            ray_origin[0] + lens_off[0],
                            ray_origin[1] + lens_off[1],
                            ray_origin[2] + lens_off[2],
                        ];
                        ray_dir = norm(sub(focus_pt, ray_origin));
                    }

                    let (rad, hit_alb, hit_nrm, hit_dep) = trace_path(
                        mesh, accel, ray_origin, ray_dir, ground_y, &settings, &mut rng,
                    );
                    sum[0] += rad[0];
                    sum[1] += rad[1];
                    sum[2] += rad[2];
                    if record_gbuffer && s == 0 {
                        g_alb = hit_alb;
                        g_nrm = hit_nrm;
                        g_dep = hit_dep;
                    }
                }
                acc_row[px] = sum;
                if record_gbuffer {
                    alb_row[px] = g_alb;
                    nrm_row[px] = g_nrm;
                    dep_row[px] = g_dep;
                }
            }
        };

        render_gbuffer_rows(
            &mut step_accum,
            &mut step_albedo,
            &mut step_normal,
            &mut step_depth,
            wi,
            trace_row,
        );

        for i in 0..wi * hi {
            self.accum[i][0] += step_accum[i][0];
            self.accum[i][1] += step_accum[i][1];
            self.accum[i][2] += step_accum[i][2];
            if record_gbuffer {
                self.albedo[i] = step_albedo[i];
                self.normal[i] = step_normal[i];
                self.depth[i] = step_depth[i];
            }
        }
        self.samples += count;
    }

    /// Resolves the accumulated HDR buffer through optional À-Trous denoising and `PostFx` into RGBA8.
    pub fn resolve(&self, post: &PostFx) -> Vec<u8> {
        let n = self.width * self.height;
        if n == 0 {
            return Vec::new();
        }
        let inv = 1.0 / (self.samples.max(1) as f32);
        let hdr: Vec<[f32; 3]> = self
            .accum
            .iter()
            .map(|c| [c[0] * inv, c[1] * inv, c[2] * inv])
            .collect();
        let denoised = if post.denoise && self.samples >= 2 {
            denoise_atrous(
                &hdr,
                &self.albedo,
                &self.normal,
                &self.depth,
                self.width,
                self.height,
                3,
            )
        } else {
            hdr
        };
        finish_frame(
            &denoised,
            self.width,
            self.height,
            self.settings.ambience.auto_exposure_ev(),
            post,
        )
    }
}

/// One-shot convenience entry point supporting `Classic`, `PbrFast`, and `PathTrace` modes.
pub fn render_with(
    mesh: &Mesh,
    width: u32,
    height: u32,
    cam: &Camera,
    settings: &RenderSettings,
) -> Vec<u8> {
    match settings.mode {
        RenderMode::Classic => crate::render(mesh, width, height, cam),
        RenderMode::PbrFast => {
            let accel = SceneAccel::build(mesh);
            render_pbr_fast(mesh, &accel, width, height, cam, settings)
        }
        RenderMode::PathTrace => {
            let accel = SceneAccel::build(mesh);
            let mut tracer = ProgressiveTracer::new(width, height, *cam, *settings);
            tracer.step(mesh, &accel, settings.samples.max(1));
            tracer.resolve(&settings.post)
        }
    }
}

fn trace_path(
    mesh: &Mesh,
    accel: &SceneAccel,
    mut ro: Vec3,
    mut rd: Vec3,
    ground_y: f32,
    settings: &RenderSettings,
    rng: &mut Pcg32,
) -> ([f32; 3], [f32; 3], Vec3, f32) {
    let mut radiance = [0.0f32; 3];
    let mut throughput = [1.0f32; 3];
    let mut primary_albedo = [0.0f32; 3];
    let mut primary_normal = [0.0f32, 1.0, 0.0];
    let mut primary_depth = f32::INFINITY;
    let mut specular_chain = true;

    let sun_dir = settings.ambience.sun_direction();
    let sun_rad = settings.ambience.sun_radiance();
    let has_sun = sun_rad[0] + sun_rad[1] + sun_rad[2] > 1e-5;
    let sun_cone_cos = cos(settings
        .ambience
        .sun_softness_deg
        .clamp(0.35, 18.0)
        .to_radians());

    let max_bounces = settings.max_bounces.clamp(1, 16);
    for bounce in 0..max_bounces {
        let mesh_hit = accel.bvh.raycast(mesh, ro, rd);
        let ground_t = if settings.ambience.ground != GroundKind::None {
            intersect_ground(ro, rd, ground_y)
        } else {
            None
        };

        let hit_ground = match (mesh_hit, ground_t) {
            (Some(mh), Some(gt)) => gt < mh.t,
            (None, Some(_)) => true,
            _ => false,
        };

        if !hit_ground && mesh_hit.is_none() {
            let sky = settings
                .ambience
                .eval_sky(rd, bounce == 0 || specular_chain);
            let contrib = [
                throughput[0] * sky[0],
                throughput[1] * sky[1],
                throughput[2] * sky[2],
            ];
            let clamped = clamp_indirect(contrib, bounce);
            radiance[0] += clamped[0];
            radiance[1] += clamped[1];
            radiance[2] += clamped[2];
            break;
        }

        let (surf, hit_dist, entering) = if hit_ground {
            let gt = ground_t.unwrap();
            let gpos = [ro[0] + rd[0] * gt, ground_y, ro[2] + rd[2] * gt];
            let gs = settings.ambience.eval_ground(gpos, ground_y, gt);
            let sp = SurfacePoint {
                pos: gpos,
                normal: gs.normal,
                albedo: gs.albedo,
                roughness: gs.roughness,
                metalness: gs.metalness,
                clearcoat: gs.clearcoat,
                clearcoat_roughness: 0.08,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission: [0.0; 3],
                is_shadow_catcher: gs.is_shadow_catcher,
            };
            (sp, gt, true)
        } else {
            let mh = mesh_hit.unwrap();
            let ids = mesh.face(mh.face as usize);
            let (p0, p1, p2) = (mesh.vert(ids[0]), mesh.vert(ids[1]), mesh.vert(ids[2]));
            let geom_n = norm(cross(sub(p1, p0), sub(p2, p0)));
            let entering = dot(geom_n, rd) < 0.0;
            let sp = evaluate_mesh_surface(
                mesh,
                accel,
                mh.face,
                mh.barycentric,
                mh.point,
                rd,
                &settings.material,
                &settings.weathering,
            );
            (sp, mh.t, entering)
        };

        if bounce == 0 {
            primary_albedo = surf.albedo;
            primary_normal = surf.normal;
            primary_depth = hit_dist;
        }

        if surf.is_shadow_catcher {
            let shadow_o = [surf.pos[0], ground_y + 1e-3, surf.pos[2]];
            let jitter_sun = sample_cone(sun_dir, sun_cone_cos, rng.next_f32(), rng.next_f32());
            let vis = if has_sun {
                shadow_transmittance(mesh, accel, shadow_o, jitter_sun, &settings.material)
            } else {
                [1.0; 3]
            };
            let sky_bg = settings.ambience.eval_sky(rd, false);
            let sh = 0.35 + 0.65 * ((vis[0] + vis[1] + vis[2]) / 3.0);
            let fogged = settings.ambience.apply_fog(
                [sky_bg[0] * sh, sky_bg[1] * sh, sky_bg[2] * sh],
                ro,
                rd,
                hit_dist,
                ground_y,
            );
            radiance[0] += throughput[0] * fogged[0];
            radiance[1] += throughput[1] * fogged[1];
            radiance[2] += throughput[2] * fogged[2];
            break;
        }

        // Self-emission.
        radiance[0] += throughput[0] * surf.emission[0];
        radiance[1] += throughput[1] * surf.emission[1];
        radiance[2] += throughput[2] * surf.emission[2];

        let wo = [-rd[0], -rd[1], -rd[2]];
        // Direct sun Next-Event Estimation (NEE).
        if has_sun && surf.transmission < 0.9 {
            let wi = sample_cone(sun_dir, sun_cone_cos, rng.next_f32(), rng.next_f32());
            let ndl = dot(surf.normal, wi);
            if ndl > 0.0 {
                let shadow_o = [
                    surf.pos[0] + surf.normal[0] * 1e-3,
                    surf.pos[1] + surf.normal[1] * 1e-3,
                    surf.pos[2] + surf.normal[2] * 1e-3,
                ];
                let vis = shadow_transmittance(mesh, accel, shadow_o, wi, &settings.material);
                if vis[0] + vis[1] + vis[2] > 1e-5 {
                    let brdf = eval_brdf(&surf, wi, wo);
                    let mut direct = [
                        throughput[0] * brdf[0] * sun_rad[0] * ndl * vis[0],
                        throughput[1] * brdf[1] * sun_rad[1] * ndl * vis[1],
                        throughput[2] * brdf[2] * sun_rad[2] * ndl * vis[2],
                    ];
                    if bounce == 0 {
                        direct = settings
                            .ambience
                            .apply_fog(direct, ro, rd, hit_dist, ground_y);
                    }
                    let clamped = clamp_indirect(direct, bounce);
                    radiance[0] += clamped[0];
                    radiance[1] += clamped[1];
                    radiance[2] += clamped[2];
                }
            }
        }

        // Choose next scatter lobe: clearcoat, glass transmission, GGX specular, or cosine diffuse.
        let ndv = dot(surf.normal, wo).max(1e-4);
        let f_coat = schlick_fresnel(ndv, [0.04; 3])[0] * surf.clearcoat;
        let f0 = [
            0.04 * (1.0 - surf.metalness) + surf.albedo[0] * surf.metalness,
            0.04 * (1.0 - surf.metalness) + surf.albedo[1] * surf.metalness,
            0.04 * (1.0 - surf.metalness) + surf.albedo[2] * surf.metalness,
        ];
        let fres = schlick_fresnel(ndv, f0);
        let spec_prob = ((fres[0] + fres[1] + fres[2]) / 3.0)
            .max(surf.metalness * 0.85)
            .clamp(0.08, 0.95);

        let r_lobe = rng.next_f32();
        if f_coat > 0.02 && r_lobe < f_coat {
            let h = sample_ggx(
                surf.normal,
                surf.clearcoat_roughness,
                rng.next_f32(),
                rng.next_f32(),
            );
            let next_d = reflect(rd, h);
            if dot(next_d, surf.normal) <= 0.0 {
                break;
            }
            ro = offset_ray(surf.pos, surf.normal, 1e-3);
            rd = next_d;
            specular_chain = specular_chain && surf.clearcoat_roughness < 0.2;
        } else if surf.transmission > 0.05 && rng.next_f32() < surf.transmission {
            let eta = if entering { 1.0 / surf.ior } else { surf.ior };
            let f_diel = fresnel_dielectric(ndv, eta);
            if rng.next_f32() < f_diel {
                let h = sample_ggx(surf.normal, surf.roughness, rng.next_f32(), rng.next_f32());
                rd = reflect(rd, h);
                ro = offset_ray(surf.pos, surf.normal, 1e-3);
            } else {
                let h = sample_ggx(surf.normal, surf.roughness, rng.next_f32(), rng.next_f32());
                if let Some(refr) = refract(rd, h, eta) {
                    rd = refr;
                    ro = offset_ray(surf.pos, surf.normal, -1e-3);
                    throughput[0] *= surf.albedo[0];
                    throughput[1] *= surf.albedo[1];
                    throughput[2] *= surf.albedo[2];
                } else {
                    rd = reflect(rd, h);
                    ro = offset_ray(surf.pos, surf.normal, 1e-3);
                }
            }
            specular_chain = specular_chain && surf.roughness < 0.2;
        } else if rng.next_f32() < spec_prob {
            let h = sample_ggx(surf.normal, surf.roughness, rng.next_f32(), rng.next_f32());
            let next_d = reflect(rd, h);
            let ndl = dot(surf.normal, next_d);
            if ndl <= 0.0 {
                break;
            }
            let vdh = dot(wo, h).max(1e-4);
            let ndh = dot(surf.normal, h).max(1e-4);
            let r = surf.roughness + 1.0;
            let k = (r * r) / 8.0;
            let g1v = ndv / (ndv * (1.0 - k) + k).max(1e-5);
            let g1l = ndl / (ndl * (1.0 - k) + k).max(1e-5);
            let g = g1v * g1l;
            let f_h = schlick_fresnel(vdh, f0);
            let weight = (g * vdh) / (ndh * ndv * spec_prob).max(1e-4);
            throughput[0] *= (f_h[0] * weight).min(4.0);
            throughput[1] *= (f_h[1] * weight).min(4.0);
            throughput[2] *= (f_h[2] * weight).min(4.0);
            ro = offset_ray(surf.pos, surf.normal, 1e-3);
            rd = next_d;
            specular_chain = specular_chain && surf.roughness < 0.25;
        } else {
            let diff_prob = (1.0 - spec_prob).max(0.05);
            let next_d = sample_cosine_hemisphere(surf.normal, rng.next_f32(), rng.next_f32());
            let ndv_f = schlick_fresnel(ndv, f0);
            let diff_k = (1.0 - surf.metalness) * (1.0 - surf.transmission) / diff_prob;
            throughput[0] *= (surf.albedo[0] * (1.0 - ndv_f[0]) * diff_k).min(3.0);
            throughput[1] *= (surf.albedo[1] * (1.0 - ndv_f[1]) * diff_k).min(3.0);
            throughput[2] *= (surf.albedo[2] * (1.0 - ndv_f[2]) * diff_k).min(3.0);
            ro = offset_ray(surf.pos, surf.normal, 1e-3);
            rd = next_d;
            specular_chain = false;
        }

        // Russian roulette after bounce 2 to avoid bias while keeping tails fast.
        if bounce >= 2 {
            let p_survive = throughput[0]
                .max(throughput[1].max(throughput[2]))
                .clamp(0.05, 0.95);
            if rng.next_f32() > p_survive {
                break;
            }
            let inv_p = 1.0 / p_survive;
            throughput[0] *= inv_p;
            throughput[1] *= inv_p;
            throughput[2] *= inv_p;
        }
    }

    (radiance, primary_albedo, primary_normal, primary_depth)
}

#[inline]
fn clamp_indirect(c: [f32; 3], bounce: u32) -> [f32; 3] {
    if bounce == 0 {
        c
    } else {
        const CAP: f32 = 8.0;
        let peak = c[0].max(c[1].max(c[2]));
        if peak > CAP {
            let s = CAP / peak;
            [c[0] * s, c[1] * s, c[2] * s]
        } else {
            c
        }
    }
}

#[inline]
fn offset_ray(pos: Vec3, normal: Vec3, scale: f32) -> Vec3 {
    [
        pos[0] + normal[0] * scale,
        pos[1] + normal[1] * scale,
        pos[2] + normal[2] * scale,
    ]
}

#[inline]
fn reflect(v: Vec3, n: Vec3) -> Vec3 {
    let k = 2.0 * dot(v, n);
    norm([v[0] - k * n[0], v[1] - k * n[1], v[2] - k * n[2]])
}

#[inline]
fn refract(v: Vec3, n: Vec3, eta: f32) -> Option<Vec3> {
    let cos_i = (-dot(v, n)).clamp(-1.0, 1.0);
    let sin2_t = eta * eta * (1.0 - cos_i * cos_i);
    if sin2_t > 1.0 {
        return None;
    }
    let cos_t = sqrt((1.0 - sin2_t).max(0.0));
    let k = eta * cos_i - cos_t;
    Some(norm([
        eta * v[0] + k * n[0],
        eta * v[1] + k * n[1],
        eta * v[2] + k * n[2],
    ]))
}

#[inline]
fn fresnel_dielectric(cos_i: f32, eta: f32) -> f32 {
    let r0 = (1.0 - eta) / (1.0 + eta);
    let r0 = r0 * r0;
    let m = (1.0 - cos_i.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let m2 = m * m;
    r0 + (1.0 - r0) * m2 * m2 * m
}

#[inline]
fn ortho_basis(n: Vec3) -> (Vec3, Vec3) {
    let axis = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let t1 = norm(cross(n, axis));
    let t2 = cross(n, t1);
    (t1, t2)
}

#[inline]
fn sample_disk(u1: f32, u2: f32) -> [f32; 2] {
    let r = sqrt(u1.clamp(0.0, 1.0));
    let phi = 2.0 * PI * u2;
    [r * cos(phi), r * sin(phi)]
}

#[inline]
fn sample_cosine_hemisphere(n: Vec3, u1: f32, u2: f32) -> Vec3 {
    let [dx, dy] = sample_disk(u1, u2);
    let dz = sqrt((1.0 - dx * dx - dy * dy).max(0.0));
    let (t1, t2) = ortho_basis(n);
    norm([
        t1[0] * dx + t2[0] * dy + n[0] * dz,
        t1[1] * dx + t2[1] * dy + n[1] * dz,
        t1[2] * dx + t2[2] * dy + n[2] * dz,
    ])
}

#[inline]
fn sample_cone(axis: Vec3, cos_max: f32, u1: f32, u2: f32) -> Vec3 {
    let cos_theta = 1.0 - u1 * (1.0 - cos_max);
    let sin_theta = sqrt((1.0 - cos_theta * cos_theta).max(0.0));
    let phi = 2.0 * PI * u2;
    let (t1, t2) = ortho_basis(axis);
    norm([
        t1[0] * sin_theta * cos(phi) + t2[0] * sin_theta * sin(phi) + axis[0] * cos_theta,
        t1[1] * sin_theta * cos(phi) + t2[1] * sin_theta * sin(phi) + axis[1] * cos_theta,
        t1[2] * sin_theta * cos(phi) + t2[2] * sin_theta * sin(phi) + axis[2] * cos_theta,
    ])
}

#[inline]
fn sample_ggx(n: Vec3, roughness: f32, u1: f32, u2: f32) -> Vec3 {
    let a = (roughness * roughness).max(0.001);
    let a2 = a * a;
    let phi = 2.0 * PI * u1;
    let cos_theta = sqrt(((1.0 - u2) / (1.0 + (a2 - 1.0) * u2)).max(0.0));
    let sin_theta = sqrt((1.0 - cos_theta * cos_theta).max(0.0));
    let (t1, t2) = ortho_basis(n);
    norm([
        t1[0] * sin_theta * cos(phi) + t2[0] * sin_theta * sin(phi) + n[0] * cos_theta,
        t1[1] * sin_theta * cos(phi) + t2[1] * sin_theta * sin(phi) + n[1] * cos_theta,
        t1[2] * sin_theta * cos(phi) + t2[2] * sin_theta * sin(phi) + n[2] * cos_theta,
    ])
}

/// Deterministic per-pixel PRNG (PCG32).
struct Pcg32 {
    state: u64,
    inc: u64,
}

impl Pcg32 {
    fn seed(x: u32, y: u32, sample: u32, global_seed: u32) -> Self {
        let s0 = (x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (y as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let s1 = (sample as u64).wrapping_mul(0x94d0_49bb_1331_11eb)
            ^ (global_seed as u64).wrapping_mul(0xd6e8_feb8_6659_fd93);
        let mut rng = Self {
            state: 0,
            inc: ((s1 << 1) | 1),
        };
        let _ = rng.next_u32();
        rng.state = rng.state.wrapping_add(s0);
        let _ = rng.next_u32();
        rng
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(self.inc);
        let xorshifted = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    #[inline]
    fn next_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / 16_777_216.0
    }
}

fn render_rows<F>(buf: &mut [[f32; 3]], width: usize, f: F)
where
    F: Fn(usize, &mut [[f32; 3]]) + Sync,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 16))
            .unwrap_or(1);
        let rows = buf.len() / width;
        if threads > 1 && rows >= threads * 2 {
            let rows_per_chunk = rows.div_ceil(threads);
            let f_ref = &f;
            std::thread::scope(|scope| {
                for (chunk_idx, chunk) in buf.chunks_mut(rows_per_chunk * width).enumerate() {
                    let y_start = chunk_idx * rows_per_chunk;
                    scope.spawn(move || {
                        for (dy, row) in chunk.chunks_mut(width).enumerate() {
                            f_ref(y_start + dy, row);
                        }
                    });
                }
            });
            return;
        }
    }
    for (y, row) in buf.chunks_mut(width).enumerate() {
        f(y, row);
    }
}

type GBufferRow<'a> = (
    &'a mut [[f32; 3]],
    &'a mut [[f32; 3]],
    &'a mut [Vec3],
    &'a mut [f32],
);

fn render_gbuffer_rows<F>(
    acc: &mut [[f32; 3]],
    alb: &mut [[f32; 3]],
    nrm: &mut [Vec3],
    dep: &mut [f32],
    width: usize,
    f: F,
) where
    F: Fn(usize, GBufferRow<'_>) + Sync,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 16))
            .unwrap_or(1);
        let rows = acc.len() / width;
        if threads > 1 && rows >= threads * 2 {
            let rows_per_chunk = rows.div_ceil(threads);
            let chunk_elems = rows_per_chunk * width;
            let f_ref = &f;
            std::thread::scope(|scope| {
                for (chunk_idx, (((ca, cl), cn), cd)) in acc
                    .chunks_mut(chunk_elems)
                    .zip(alb.chunks_mut(chunk_elems))
                    .zip(nrm.chunks_mut(chunk_elems))
                    .zip(dep.chunks_mut(chunk_elems))
                    .enumerate()
                {
                    let y_start = chunk_idx * rows_per_chunk;
                    scope.spawn(move || {
                        for (dy, (((ra, rl), rn), rd)) in ca
                            .chunks_mut(width)
                            .zip(cl.chunks_mut(width))
                            .zip(cn.chunks_mut(width))
                            .zip(cd.chunks_mut(width))
                            .enumerate()
                        {
                            f_ref(y_start + dy, (ra, rl, rn, rd));
                        }
                    });
                }
            });
            return;
        }
    }
    for (y, (((ra, rl), rn), rd)) in acc
        .chunks_mut(width)
        .zip(alb.chunks_mut(width))
        .zip(nrm.chunks_mut(width))
        .zip(dep.chunks_mut(width))
        .enumerate()
    {
        f(y, (ra, rl, rn, rd));
    }
}
