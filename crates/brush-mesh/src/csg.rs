//! Guaranteed-manifold CSG and solid modeling backed by `manifold-rust`.
//!
//! Converts between Brush's indexed [`Mesh`] (+y up, per-vertex RGB, optional attributes and splats)
//! and `manifold_rust::Manifold` solids. Closed orientable triangle soups (such as stacked primitives
//! or inside-out shells) are handled automatically via `from_mesh_gl_robust`, `repair_orientation`,
//! and `BooleanEngine::Auto`.

use manifold_rust::cross_section::CrossSection;
use manifold_rust::linalg::{Vec2, Vec3};
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{BooleanEngine, Error as ManifoldError, MeshGL, OpType, WindingRule};
use rustc_hash::FxHashMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::math::{q8, round};
use crate::mesh::{Attribute, Mesh};
use crate::op::{OpError, Rgb};
use crate::region::{Area, BoxRegion};

/// Which 3D solid boolean operation to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BooleanKind {
    /// Combine both solids into a single watertight volume.
    Union,
    /// Remove the tool solid's volume from the target solid, capping the cut interior.
    Subtract,
    /// Keep only the volume shared by both solids.
    Intersect,
}

impl BooleanKind {
    fn to_manifold_op(self) -> OpType {
        match self {
            BooleanKind::Union => OpType::Add,
            BooleanKind::Subtract => OpType::Subtract,
            BooleanKind::Intersect => OpType::Intersect,
        }
    }
}

/// A watertight 3D primitive used as the tool operand of [`crate::Op::Boolean`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SolidPrimitive {
    /// Oriented solid box filling `box`.
    Box {
        #[serde(rename = "box")]
        region: BoxRegion,
        #[serde(default = "light_grey")]
        color: Rgb,
    },
    /// Upright cylinder, cone, or tapered frustum standing on `base`.
    Cylinder {
        base: [f64; 3],
        radius_bottom: f64,
        radius_top: f64,
        height: f64,
        #[serde(default = "twenty_four")]
        segments: u32,
        #[serde(default = "light_grey")]
        color: Rgb,
    },
    /// Ellipsoid centred at `center` with semi-axes `radii`.
    Sphere {
        center: [f64; 3],
        radii: [f64; 3],
        #[serde(default = "twenty_four")]
        segments: u32,
        #[serde(default = "light_grey")]
        color: Rgb,
    },
    /// Extrusion of one or more 2D `[x, z]` contours (outer boundaries and holes) straight up from
    /// `y0` by `height`, with optional 2D polygon `offset` (meters; positive expands, negative insets).
    Extrude {
        contours: Vec<Vec<[f64; 2]>>,
        y0: f64,
        height: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default = "light_grey")]
        color: Rgb,
    },
}

fn light_grey() -> Rgb {
    [180; 3]
}

fn twenty_four() -> u32 {
    24
}

fn check_finite(name: &str, v: f64) -> Result<(), OpError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(OpError::Invalid(format!("{name} must be a finite number")))
    }
}

impl SolidPrimitive {
    /// Validates parameters without allocating geometry.
    pub fn validate(&self) -> Result<(), OpError> {
        match self {
            SolidPrimitive::Box { region, .. } => {
                if region
                    .center
                    .iter()
                    .chain(&region.size)
                    .chain([&region.yaw_deg])
                    .any(|v| !v.is_finite())
                {
                    return Err(OpError::Invalid("box values must be finite numbers".into()));
                }
                if region.size.iter().any(|&s| s <= 0.0) {
                    return Err(OpError::Invalid(
                        "solid box dimensions must be positive".into(),
                    ));
                }
                Ok(())
            }
            SolidPrimitive::Cylinder {
                base,
                radius_bottom,
                radius_top,
                height,
                segments,
                ..
            } => {
                for &v in base {
                    check_finite("base", v)?;
                }
                check_finite("radiusBottom", *radius_bottom)?;
                check_finite("radiusTop", *radius_top)?;
                check_finite("height", *height)?;
                if *height <= 0.0 {
                    return Err(OpError::Invalid("cylinder height must be positive".into()));
                }
                if *radius_bottom < 0.0 || *radius_top < 0.0 {
                    return Err(OpError::Invalid(
                        "cylinder radii must not be negative".into(),
                    ));
                }
                if *radius_bottom == 0.0 && *radius_top == 0.0 {
                    return Err(OpError::Invalid(
                        "at least one cylinder radius must be positive".into(),
                    ));
                }
                if *segments < 3 {
                    return Err(OpError::Invalid(
                        "cylinder needs at least 3 segments".into(),
                    ));
                }
                Ok(())
            }
            SolidPrimitive::Sphere {
                center,
                radii,
                segments,
                ..
            } => {
                for &v in center.iter().chain(radii) {
                    check_finite("sphere", v)?;
                }
                if radii.iter().any(|&r| r <= 0.0) {
                    return Err(OpError::Invalid("sphere radii must be positive".into()));
                }
                if *segments < 4 {
                    return Err(OpError::Invalid("sphere needs at least 4 segments".into()));
                }
                Ok(())
            }
            SolidPrimitive::Extrude {
                contours,
                y0,
                height,
                offset,
                ..
            } => validate_contours(contours, *y0, *height, *offset),
        }
    }

    pub fn color(&self) -> Rgb {
        match self {
            SolidPrimitive::Box { color, .. }
            | SolidPrimitive::Cylinder { color, .. }
            | SolidPrimitive::Sphere { color, .. }
            | SolidPrimitive::Extrude { color, .. } => *color,
        }
    }

    /// Builds a guaranteed-manifold solid in Brush's +y up coordinate system, tagged with RGB vertex
    /// properties.
    pub(crate) fn to_manifold(&self) -> Result<Manifold, OpError> {
        self.validate()?;
        let (solid, color) = match self {
            SolidPrimitive::Box { region, color } => {
                let s = Vec3::new(region.size[0], region.size[1], region.size[2]);
                let m = Manifold::cube(s, true)
                    .rotate(0.0, region.yaw_deg, 0.0)
                    .translate(Vec3::new(
                        region.center[0],
                        region.center[1],
                        region.center[2],
                    ));
                (m, *color)
            }
            SolidPrimitive::Cylinder {
                base,
                radius_bottom,
                radius_top,
                height,
                segments,
                color,
            } => {
                let segs = (*segments).clamp(3, 128) as i32;
                // Manifold builds cylinders along +Z; Rx(-90°) maps (x, y, z) -> (x, z, -y) (+Y up, det = +1).
                let m =
                    Manifold::cylinder_centered(*height, *radius_bottom, *radius_top, segs, false)
                        .rotate(-90.0, 0.0, 0.0)
                        .translate(Vec3::new(base[0], base[1], base[2]));
                (m, *color)
            }
            SolidPrimitive::Sphere {
                center,
                radii,
                segments,
                color,
            } => {
                let segs = (*segments).clamp(4, 128) as i32;
                let m = Manifold::sphere(1.0, segs)
                    .scale(Vec3::new(radii[0], radii[1], radii[2]))
                    .translate(Vec3::new(center[0], center[1], center[2]));
                (m, *color)
            }
            SolidPrimitive::Extrude {
                contours,
                y0,
                height,
                offset,
                color,
            } => {
                let m = extrude_contours_manifold(contours, *y0, *height, *offset)?;
                (m, *color)
            }
        };
        if solid.status() != ManifoldError::NoError {
            return Err(OpError::Invalid(format!(
                "could not construct solid primitive: {}",
                solid.status()
            )));
        }
        Ok(paint_manifold(&solid, color))
    }
}

pub(crate) fn validate_contours(
    contours: &[Vec<[f64; 2]>],
    y0: f64,
    height: f64,
    offset: f64,
) -> Result<(), OpError> {
    if contours.is_empty() || contours.len() > 64 {
        return Err(OpError::Invalid("extrusion needs 1 to 64 contours".into()));
    }
    check_finite("y0", y0)?;
    check_finite("height", height)?;
    check_finite("offset", offset)?;
    if height <= 0.0 {
        return Err(OpError::Invalid("extrusion height must be positive".into()));
    }
    for (idx, contour) in contours.iter().enumerate() {
        if contour.len() < 3 || contour.len() > 1024 {
            return Err(OpError::Invalid(format!(
                "contour {idx} needs 3 to 1024 points"
            )));
        }
        for p in contour {
            check_finite("contour x", p[0])?;
            check_finite("contour z", p[1])?;
        }
    }
    Ok(())
}

fn signed_area_2d(pts: &[Vec2]) -> f64 {
    let mut a = 0.0;
    for i in 0..pts.len() {
        let p = pts[i];
        let q = pts[(i + 1) % pts.len()];
        a += p.x * q.y - q.x * p.y;
    }
    0.5 * a
}

fn extrude_contours_manifold(
    contours: &[Vec<[f64; 2]>],
    y0: f64,
    height: f64,
    offset: f64,
) -> Result<Manifold, OpError> {
    validate_contours(contours, y0, height, offset)?;
    // Map floorplan (x, z) -> Manifold 2D (x, -z) so Rx(-90°) restores (x, y0 + h, z) with det = +1.
    let mut polys: Vec<Vec<Vec2>> = contours
        .iter()
        .map(|c| c.iter().map(|p| Vec2::new(p[0], -p[1])).collect())
        .collect();

    // Normalize orientation so the largest-area contour is CCW (positive) in (x, -z); holes keep
    // opposite winding relative to the outer boundary.
    if let Some((_, area)) = polys
        .iter()
        .enumerate()
        .map(|(i, p)| (i, signed_area_2d(p)))
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
    {
        if area < 0.0 {
            for poly in &mut polys {
                poly.reverse();
            }
        }
    }

    let mut cs = CrossSection::new(polys);
    if offset != 0.0 {
        cs = cs.offset(offset);
    }
    if cs.is_empty() || cs.area().abs() <= 1e-12 {
        return Err(OpError::Invalid(
            "extruded contours have zero area after cleaning/offsetting".into(),
        ));
    }

    let extruded = Manifold::extrude(&cs.to_polygons(), height, 0, 0.0, Vec2::new(1.0, 1.0))
        .rotate(-90.0, 0.0, 0.0)
        .translate(Vec3::new(0.0, y0, 0.0));
    if extruded.status() != ManifoldError::NoError {
        return Err(OpError::Invalid(format!(
            "extrusion failed: {}",
            extruded.status()
        )));
    }
    Ok(extruded)
}

fn paint_manifold(m: &Manifold, rgb: Rgb) -> Manifold {
    let r = rgb[0] as f64;
    let g = rgb[1] as f64;
    let b = rgb[2] as f64;
    m.set_properties(3, |out, _pos, _old| {
        out[0] = r;
        out[1] = g;
        out[2] = b;
    })
}

/// Converts a closed, orientable [`Mesh`] into a [`Manifold`] carrying RGB vertex colors in
/// properties `[3..6]`. Accepts clean 2-manifolds as well as closed self-intersecting or
/// inside-out triangle soups (via `from_mesh_gl_robust` + `repair_orientation`).
pub fn mesh_to_manifold(mesh: &Mesh) -> Result<Manifold, OpError> {
    if mesh.face_count() == 0 {
        return Ok(Manifold::empty());
    }
    let v = mesh.vertex_count();
    let mut vert_properties = Vec::with_capacity(v * 6);
    for i in 0..v {
        let p = mesh.vert(i as u32);
        let c = mesh.color(i as u32);
        vert_properties.push(p[0]);
        vert_properties.push(p[1]);
        vert_properties.push(p[2]);
        vert_properties.push(c[0] as f32);
        vert_properties.push(c[1] as f32);
        vert_properties.push(c[2] as f32);
    }
    let mut gl = MeshGL {
        num_prop: 6,
        vert_properties,
        tri_verts: mesh.indices.clone(),
        ..Default::default()
    };
    gl.merge();
    let imported = Manifold::from_mesh_gl_robust(&gl);
    if imported.status() != ManifoldError::NoError {
        return Err(OpError::Invalid(format!(
            "mesh is not a closed orientable solid ({}): run fillHoles first if it has open boundaries",
            imported.status()
        )));
    }
    let oriented = imported.repair_orientation();
    if oriented.status() != ManifoldError::NoError {
        return Err(OpError::Invalid(format!(
            "could not orient solid mesh: {}",
            oriented.status()
        )));
    }
    Ok(oriented)
}

/// Converts a [`Manifold`] back into a Brush [`Mesh`], reading RGB colors from vertex properties
/// `[3..6]` when present or falling back to `default_color`.
pub fn manifold_to_mesh(m: &Manifold, default_color: Rgb) -> Result<Mesh, OpError> {
    if m.status() != ManifoldError::NoError {
        return Err(OpError::Invalid(format!(
            "manifold operation failed: {}",
            m.status()
        )));
    }
    if m.is_empty() {
        return Ok(Mesh::default());
    }
    let gl = m.get_mesh_gl(-1);
    let num_prop = gl.num_prop as usize;
    if num_prop < 3 {
        return Err(OpError::Invalid(
            "manifold export is missing vertex positions".into(),
        ));
    }
    let num_vert = gl.num_vert();
    // Manifold splits vertex indices along sharp property (color) seams and records the exact
    // geometric welding map in `merge_from_vert` -> `merge_to_vert`. Brush's PLY/Mesh representation
    // has one index per vertex, so applying that map restores topologically paired watertight edges
    // (required by `measure()`, `smooth()`, `simplify()`, and `sculpt()`).
    let mut remap: Vec<u32> = (0..num_vert as u32).collect();
    for (&from, &to) in gl.merge_from_vert.iter().zip(&gl.merge_to_vert) {
        if (from as usize) < num_vert && (to as usize) < num_vert {
            remap[from as usize] = to;
        }
    }
    let mut positions = Vec::with_capacity(num_vert * 3);
    let mut colors = Vec::with_capacity(num_vert * 3);
    for i in 0..num_vert {
        let o = i * num_prop;
        positions.push(gl.vert_properties[o]);
        positions.push(gl.vert_properties[o + 1]);
        positions.push(gl.vert_properties[o + 2]);
        if num_prop >= 6 {
            colors.push(q8(gl.vert_properties[o + 3]));
            colors.push(q8(gl.vert_properties[o + 4]));
            colors.push(q8(gl.vert_properties[o + 5]));
        } else {
            colors.extend_from_slice(&default_color);
        }
    }
    let indices: Vec<u32> = gl
        .tri_verts
        .iter()
        .map(|&idx| remap[idx as usize])
        .collect();
    let mut mesh = Mesh::new(positions, colors, indices)
        .map_err(|e| OpError::Invalid(format!("invalid mesh from manifold: {e}")))?;
    if !gl.merge_from_vert.is_empty() {
        mesh.compact();
    }
    Ok(mesh)
}

fn pos_key(p: [f32; 3]) -> [i32; 3] {
    [
        round(p[0] * 10_000.0) as i32,
        round(p[1] * 10_000.0) as i32,
        round(p[2] * 10_000.0) as i32,
    ]
}

/// Transfers named vertex attributes from `src` onto `dst` by exact quantized vertex position,
/// zero-filling newly created intersection vertices so attribute schemas survive CSG edits.
fn carry_attributes(src: &Mesh, dst: &mut Mesh) {
    if src.attributes.is_empty() {
        return;
    }
    let mut lookup: FxHashMap<[i32; 3], usize> = FxHashMap::default();
    for i in 0..src.vertex_count() {
        lookup.entry(pos_key(src.vert(i as u32))).or_insert(i);
    }
    let dst_v = dst.vertex_count();
    dst.attributes = src
        .attributes
        .iter()
        .map(|attr| {
            let mut values = vec![0.0; dst_v];
            for i in 0..dst_v {
                if let Some(&src_i) = lookup.get(&pos_key(dst.vert(i as u32))) {
                    values[i] = attr.values[src_i];
                }
            }
            Attribute {
                name: attr.name.clone(),
                kind: attr.kind,
                values,
            }
        })
        .collect();
}

/// Keeps splats from `src` that still lie within the resulting mesh's expanded bounding box.
fn carry_splats(src: &Mesh, dst: &mut Mesh, keep_all: bool) {
    if src.splats.is_empty() {
        return;
    }
    if keep_all {
        dst.splats = src.splats.clone();
        return;
    }
    let Some((lo, hi)) = dst.bounds() else {
        return;
    };
    let mut splats = src.splats.clone();
    splats.retain(|i, p| {
        let pad = src.splats.radii[i].max(0.02);
        p[0] >= lo[0] - pad
            && p[0] <= hi[0] + pad
            && p[1] >= lo[1] - pad
            && p[1] <= hi[1] + pad
            && p[2] >= lo[2] - pad
            && p[2] <= hi[2] + pad
    });
    dst.splats = splats;
}

impl Mesh {
    /// Performs a guaranteed-manifold CSG boolean (`Union`, `Subtract`, `Intersect`) between `self`
    /// and `other`, returning the new watertight [`Mesh`].
    pub fn boolean_mesh(&self, other: &Mesh, kind: BooleanKind) -> Result<Mesh, OpError> {
        let a = mesh_to_manifold(self)?;
        let b = mesh_to_manifold(other)?;
        let result = a.boolean_with_engine(&b, kind.to_manifold_op(), BooleanEngine::Auto);
        let default_color = if self.vertex_count() > 0 {
            self.color(0)
        } else if other.vertex_count() > 0 {
            other.color(0)
        } else {
            light_grey()
        };
        let mut out = manifold_to_mesh(&result, default_color)?;
        carry_attributes(self, &mut out);
        carry_splats(self, &mut out, matches!(kind, BooleanKind::Union));
        if matches!(kind, BooleanKind::Union) && !other.splats.is_empty() {
            for i in 0..other.splats.len() {
                out.splats.push(
                    other.splats.center(i),
                    other.splats.normal(i),
                    other.splats.color(i),
                    other.splats.opacities[i],
                    other.splats.radii[i],
                    other.splats.drips[i],
                );
            }
        }
        Ok(out)
    }

    /// Applies a watertight CSG boolean between `self` and a [`SolidPrimitive`] in place.
    /// Returns the face count of the resulting mesh.
    pub fn boolean_solid(
        &mut self,
        kind: BooleanKind,
        shape: &SolidPrimitive,
    ) -> Result<usize, OpError> {
        let tool = shape.to_manifold()?;
        let result = if self.face_count() == 0 {
            match kind {
                BooleanKind::Union => tool,
                BooleanKind::Subtract | BooleanKind::Intersect => Manifold::empty(),
            }
        } else {
            let target = mesh_to_manifold(self)?;
            target.boolean_with_engine(&tool, kind.to_manifold_op(), BooleanEngine::Auto)
        };
        let mut out = manifold_to_mesh(&result, shape.color())?;
        carry_attributes(self, &mut out);
        carry_splats(self, &mut out, matches!(kind, BooleanKind::Union));
        *self = out;
        Ok(self.face_count())
    }

    /// Appends a watertight extrusion of 2D `[x, z]` contours (outer boundaries + holes) with an
    /// optional 2D polygon `offset` using Manifold's `CrossSection`. Returns faces added.
    pub fn add_extrude_contours(
        &mut self,
        contours: &[Vec<[f64; 2]>],
        y0: f64,
        height: f64,
        offset: f64,
        color: Rgb,
    ) -> Result<usize, OpError> {
        let m = paint_manifold(
            &extrude_contours_manifold(contours, y0, height, offset)?,
            color,
        );
        let piece = manifold_to_mesh(&m, color)?;
        let f0 = self.face_count();
        let v0 = self.vertex_count() as u32;
        for i in 0..piece.vertex_count() {
            self.push_vertex(
                piece.vert(i as u32),
                piece.color(i as u32),
                crate::mesh::Src::Zero,
            );
        }
        self.indices
            .extend(piece.indices.iter().map(|&idx| v0 + idx));
        Ok(self.face_count() - f0)
    }

    /// Replaces the mesh (or vertices inside `region`) with its watertight 3D convex hull. Works on
    /// open meshes and point clouds as well as solids. Returns the hull's face count.
    pub fn convex_hull(&mut self, region: Area, color: Option<Rgb>) -> Result<usize, OpError> {
        let mut pts = Vec::new();
        let mut r_sum: u64 = 0;
        let mut g_sum: u64 = 0;
        let mut b_sum: u64 = 0;
        for i in 0..self.vertex_count() {
            let p = self.vert(i as u32);
            if region.contains(p) {
                pts.push(Vec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
                let c = self.color(i as u32);
                r_sum += c[0] as u64;
                g_sum += c[1] as u64;
                b_sum += c[2] as u64;
            }
        }
        if pts.len() < 4 {
            return Err(OpError::Invalid(
                "convexHull needs at least 4 vertices".into(),
            ));
        }
        let default_color = color.unwrap_or_else(|| {
            let n = pts.len() as u64;
            [(r_sum / n) as u8, (g_sum / n) as u8, (b_sum / n) as u8]
        });
        let hull = paint_manifold(&Manifold::hull(&pts), default_color);
        let mut out = manifold_to_mesh(&hull, default_color)?;
        if out.face_count() == 0 {
            return Err(OpError::Invalid(
                "vertices are coplanar or collinear; convexHull has zero volume".into(),
            ));
        }
        carry_attributes(self, &mut out);
        carry_splats(self, &mut out, false);
        *self = out;
        Ok(self.face_count())
    }

    /// Rebuilds a closed, possibly self-intersecting or inconsistently wound triangle soup into a
    /// clean, properly paired watertight 2-manifold using Manifold's exact-rational robust engine.
    /// Returns the face count of the rebuilt solid.
    pub fn rebuild_solid(&mut self) -> Result<usize, OpError> {
        if self.face_count() == 0 {
            return Ok(0);
        }
        let m = mesh_to_manifold(self)?;
        let rebuilt = m.rebuild_solid(WindingRule::Nonzero);
        let default_color = if self.vertex_count() > 0 {
            self.color(0)
        } else {
            light_grey()
        };
        let mut out = manifold_to_mesh(&rebuilt, default_color)?;
        carry_attributes(self, &mut out);
        carry_splats(self, &mut out, true);
        *self = out;
        Ok(self.face_count())
    }
}
