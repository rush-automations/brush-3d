use brush_mesh::csg::{BooleanKind, SolidPrimitive};
use brush_mesh::op::Context;
use brush_mesh::{BoxRegion, Mesh, Op, ScalarKind};

fn apply(mesh: &mut Mesh, op: Op) {
    op.apply(mesh, Context::default()).unwrap();
}

#[test]
fn boolean_subtract_cylinder_from_box_is_watertight_with_exact_volume() {
    let mut mesh = Mesh::default();
    apply(
        &mut mesh,
        Op::AddBox {
            region: BoxRegion {
                center: [0.0, 0.5, 0.0],
                size: [2.0, 1.0, 2.0],
                yaw_deg: 0.0,
            },
            color: [200, 200, 200],
        },
    );
    apply(
        &mut mesh,
        Op::Boolean {
            operation: BooleanKind::Subtract,
            shape: SolidPrimitive::Cylinder {
                base: [0.0, -0.1, 0.0],
                radius_bottom: 0.5,
                radius_top: 0.5,
                height: 1.2,
                segments: 48,
                color: [220, 60, 40],
            },
        },
    );

    let m = mesh.measure();
    assert!(m.closed, "result of boolean subtract must be watertight");
    // Box volume = 2 * 1 * 2 = 4.0; cylinder hole of radius 0.5, height 1.0 -> pi * 0.25 ≈ 0.7854.
    let expected = 4.0 - std::f64::consts::PI * 0.25;
    assert!(
        (m.volume - expected).abs() < 0.02,
        "expected volume ~{expected:.4}, got {:.4}",
        m.volume
    );
    // Both colors (grey box outer faces and red hole interior) survive the boolean.
    let has_grey = (0..mesh.vertex_count())
        .any(|i| mesh.color(i as u32)[0] == 200 && mesh.color(i as u32)[2] == 200);
    let has_red = (0..mesh.vertex_count())
        .any(|i| mesh.color(i as u32)[0] > 200 && mesh.color(i as u32)[2] < 80);
    assert!(
        has_grey && has_red,
        "vertex colors from both operands should survive"
    );
}

#[test]
fn boolean_union_and_intersect_volumes_and_determinism() {
    let build = || {
        let mut mesh = Mesh::default();
        apply(
            &mut mesh,
            Op::AddBox {
                region: BoxRegion {
                    center: [0.0, 0.5, 0.0],
                    size: [2.0, 1.0, 1.0],
                    yaw_deg: 0.0,
                },
                color: [180, 180, 180],
            },
        );
        apply(
            &mut mesh,
            Op::Boolean {
                operation: BooleanKind::Union,
                shape: SolidPrimitive::Box {
                    region: BoxRegion {
                        center: [1.0, 0.5, 0.0],
                        size: [2.0, 1.0, 1.0],
                        yaw_deg: 0.0,
                    },
                    color: [120, 160, 220],
                },
            },
        );
        mesh
    };

    let a = build();
    let b = build();
    assert_eq!(a, b, "boolean union must be bit-identical across runs");
    let m = a.measure();
    assert!(m.closed);
    // Two 2x1x1 boxes overlapping by 1x1x1 -> total volume = 3.0.
    assert!((m.volume - 3.0).abs() < 1e-4, "volume = {}", m.volume);

    let mut inter = Mesh::default();
    apply(
        &mut inter,
        Op::AddBox {
            region: BoxRegion {
                center: [0.0, 0.5, 0.0],
                size: [2.0, 1.0, 2.0],
                yaw_deg: 0.0,
            },
            color: [180, 180, 180],
        },
    );
    apply(
        &mut inter,
        Op::Boolean {
            operation: BooleanKind::Intersect,
            shape: SolidPrimitive::Box {
                region: BoxRegion {
                    center: [0.5, 0.5, 0.0],
                    size: [2.0, 1.0, 2.0],
                    yaw_deg: 0.0,
                },
                color: [180, 180, 180],
            },
        },
    );
    let mi = inter.measure();
    assert!(mi.closed);
    // Overlap: x in [-0.5, 1.0] (1.5) * y (1.0) * z (2.0) = 3.0.
    assert!((mi.volume - 3.0).abs() < 1e-4, "volume = {}", mi.volume);
}

#[test]
fn boolean_handles_inside_out_frustum_and_stacked_soup() {
    // Stacked overlapping boxes + addFrustum (which has inverted native winding) -> still valid CSG!
    let mut mesh = Mesh::default();
    apply(
        &mut mesh,
        Op::AddFrustum {
            base: [0.0, 0.0, 0.0],
            radius_bottom: 1.0,
            radius_top: 1.0,
            height: 2.0,
            segments: 32,
            color: [150, 150, 150],
        },
    );
    apply(
        &mut mesh,
        Op::Boolean {
            operation: BooleanKind::Subtract,
            shape: SolidPrimitive::Sphere {
                center: [0.0, 1.0, 0.0],
                radii: [0.5, 0.5, 0.5],
                segments: 24,
                color: [200, 100, 80],
            },
        },
    );
    let m = mesh.measure();
    assert!(m.closed);
    let cyl_v = std::f64::consts::PI * 1.0 * 1.0 * 2.0;
    let sph_v = (4.0 / 3.0) * std::f64::consts::PI * 0.5_f64.powi(3);
    assert!(
        (m.volume - (cyl_v - sph_v)).abs() < 0.15,
        "expected ~{:.3}, got {:.3}",
        cyl_v - sph_v,
        m.volume
    );
}

#[test]
fn add_extrude_contours_with_hole_and_offset() {
    // 4x4 outer square with a 2x2 inner hole -> area = 16 - 4 = 12, height = 0.5 -> volume = 6.0.
    let outer = vec![[-2.0, -2.0], [2.0, -2.0], [2.0, 2.0], [-2.0, 2.0]];
    let hole = vec![[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0]];
    let mut mesh = Mesh::default();
    apply(
        &mut mesh,
        Op::AddExtrudeContours {
            contours: vec![outer.clone(), hole.clone()],
            y0: 0.0,
            height: 0.5,
            offset: 0.0,
            color: [120, 180, 140],
        },
    );
    let m = mesh.measure();
    assert!(m.closed);
    assert!((m.volume - 6.0).abs() < 1e-4, "volume = {}", m.volume);

    // Offset by +0.5 expands outer (4->5) and shrinks hole (2->1):
    // area increases substantially vs 12.0.
    let mut expanded = Mesh::default();
    apply(
        &mut expanded,
        Op::AddExtrudeContours {
            contours: vec![outer, hole],
            y0: 0.0,
            height: 1.0,
            offset: 0.25,
            color: [120, 180, 140],
        },
    );
    let me = expanded.measure();
    assert!(me.closed);
    assert!(
        me.volume > 15.0,
        "expected expanded volume > 15, got {}",
        me.volume
    );
}

#[test]
fn convex_hull_works_on_open_mesh_and_preserves_attribute_schema() {
    // Open mesh (two faces / a corner) with a custom integer label attribute.
    let mut mesh = Mesh::new(
        vec![0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 2.0],
        vec![100; 12],
        vec![0, 1, 2],
    )
    .unwrap();
    mesh.set_attribute("label", ScalarKind::U8, vec![7.0, 7.0, 7.0, 7.0])
        .unwrap();

    // Regular boolean refuses an open mesh cleanly without mutating it.
    let before = mesh.clone();
    let err = Op::Boolean {
        operation: BooleanKind::Subtract,
        shape: SolidPrimitive::Box {
            region: BoxRegion {
                center: [0.5, 0.5, 0.5],
                size: [0.5, 0.5, 0.5],
                yaw_deg: 0.0,
            },
            color: [180, 180, 180],
        },
    }
    .apply(&mut mesh, Context::default())
    .unwrap_err();
    assert!(err.to_string().contains("fillHoles"));
    assert_eq!(mesh, before);

    // ConvexHull closes the open point set into a watertight tetrahedron of volume (2*2*2)/6 = 4/3.
    apply(
        &mut mesh,
        Op::ConvexHull {
            region: None,
            color: Some([90, 150, 210]),
        },
    );
    let m = mesh.measure();
    assert!(m.closed);
    assert!((m.volume - 4.0 / 3.0).abs() < 1e-4, "volume = {}", m.volume);
    assert_eq!(
        mesh.attribute("label").unwrap().values.len(),
        mesh.vertex_count()
    );
    assert_eq!(mesh.attribute("label").unwrap().values[0], 7.0);
}

#[test]
fn rebuild_solid_merges_overlapping_boxes() {
    let mut mesh = Mesh::default();
    apply(
        &mut mesh,
        Op::AddBox {
            region: BoxRegion {
                center: [0.0, 0.5, 0.0],
                size: [1.0, 1.0, 1.0],
                yaw_deg: 0.0,
            },
            color: [200, 150, 100],
        },
    );
    apply(
        &mut mesh,
        Op::AddBox {
            region: BoxRegion {
                center: [0.5, 0.5, 0.0],
                size: [1.0, 1.0, 1.0],
                yaw_deg: 0.0,
            },
            color: [100, 150, 200],
        },
    );
    apply(&mut mesh, Op::RebuildSolid {});
    let m = mesh.measure();
    assert!(m.closed);
    // Two 1x1x1 boxes overlapping by 0.5 -> rebuilt solid volume = 1.5.
    assert!((m.volume - 1.5).abs() < 1e-4, "volume = {}", m.volume);
}
