use brush_engine::{
    capabilities, Actor, BooleanKind, BoxRegion, ConstraintKind, ConstraintRecord, Document,
    FeatureKind, FeatureSpec, FeatureStatus, Mesh, Op, SolidPrimitive,
};

#[test]
fn capabilities_report_csg_and_boolean_feature() {
    let caps = capabilities();
    assert!(caps.features.csg);
    assert!(caps.feature_kinds.iter().any(|k| k == "boolean"));
    assert_eq!(caps.ops_version, "0.6.0");
}

#[test]
fn boolean_object_subtracts_placed_instance_with_undo_and_replay() {
    let mut doc = Document::new(Mesh::default());
    doc.apply(
        Op::AddBox {
            region: BoxRegion {
                center: [0.0, 0.5, 0.0],
                size: [2.0, 1.0, 2.0],
                yaw_deg: 0.0,
            },
            color: [190, 190, 190],
        },
        Actor::default(),
    )
    .unwrap();
    let before_hash = doc.hash();

    let mut tool_mesh = Mesh::default();
    tool_mesh.add_box([0.0, 0.0, 0.0], 1.0, 2.0, 1.0, 0.0, [220, 80, 60]);
    doc.set_object("cutter", tool_mesh.clone());

    doc.apply(
        Op::PlaceObject {
            id: "cut1".into(),
            object: "cutter".into(),
            position: [0.0, -0.5, 0.0],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            roll_deg: 0.0,
            scale: 1.0,
        },
        Actor::default(),
    )
    .unwrap();
    assert_eq!(doc.scene().instances.len(), 1);

    let applied = doc
        .apply(
            Op::BooleanObject {
                operation: BooleanKind::Subtract,
                id: "cut1".into(),
                remove: true,
            },
            Actor::default(),
        )
        .unwrap();
    assert!(applied.changed);
    assert!(doc.scene().instances.is_empty());

    let m = doc.mesh().measure();
    assert!(m.closed);
    // 2x1x2 (4.0) minus 1x1x1 (1.0) = 3.0.
    assert!((m.volume - 3.0).abs() < 1e-4, "volume = {}", m.volume);

    // Undo restores both the un-cut box and the placed instance.
    assert!(doc.undo());
    assert_eq!(doc.scene().instances.len(), 1);
    assert!((doc.mesh().measure().volume - 4.0).abs() < 1e-4);

    assert!(doc.undo());
    assert_eq!(doc.hash(), before_hash);

    // Redo replays the boolean cleanly.
    assert!(doc.redo());
    assert!(doc.redo());
    assert_eq!(doc.hash(), applied.hash);
}

#[test]
fn parametric_boolean_feature_recomputes_on_param_and_constraint_edits() {
    let mut doc = Document::new(Mesh::default());

    doc.add_feature(
        FeatureSpec {
            id: Some("plate".into()),
            name: "Mounting Plate".into(),
            kind: FeatureKind::Box {
                center: [0.0, 0.0, 0.0],
                width: 2.0,
                height: 0.5,
                depth: 2.0,
                yaw_deg: 0.0,
                color: [180, 185, 195],
            },
        },
        Actor::default(),
    )
    .unwrap();

    doc.add_feature(
        FeatureSpec {
            id: Some("bore".into()),
            name: "Center Bore".into(),
            kind: FeatureKind::Cylinder {
                center: [0.0, -0.1, 0.0],
                radius: 0.4,
                height: 0.7,
                segments: 32,
                color: [210, 90, 70],
            },
        },
        Actor::default(),
    )
    .unwrap();

    let drilled = doc
        .add_feature(
            FeatureSpec {
                id: Some("drilled_plate".into()),
                name: "Drilled Plate".into(),
                kind: FeatureKind::Boolean {
                    operation: BooleanKind::Subtract,
                    target_feature: "plate".into(),
                    tool_feature: "bore".into(),
                    hide_inputs: true,
                },
            },
            Actor::default(),
        )
        .unwrap();

    assert_eq!(drilled.status, FeatureStatus::Valid);
    // Standalone instances of `plate` and `bore` were hidden; only the boolean output is placed.
    assert_eq!(doc.scene().instances.len(), 1);
    assert_eq!(doc.scene().instances[0].object, drilled.object_key);

    let vol1 = doc.object(&drilled.object_key).unwrap().measure();
    assert!(vol1.closed);
    let expected1 = 2.0 * 0.5 * 2.0 - std::f64::consts::PI * 0.4_f64.powi(2) * 0.5;
    assert!(
        (vol1.volume - expected1).abs() < 0.03,
        "vol1 = {}, expected {expected1}",
        vol1.volume
    );

    // Validate reports all 3 features valid even though input instances are hidden.
    let validated = doc.validate_features();
    assert!(validated.iter().all(|f| f.status == FeatureStatus::Valid));

    // Lock the bore radius to 0.6 via a persistent constraint -> drilled_plate recomputes automatically!
    let report = doc
        .add_constraint(
            ConstraintRecord {
                id: "c:bore_r".into(),
                kind: ConstraintKind::FixedDimension {
                    feature: "bore".into(),
                    param: "radius".into(),
                    value: 0.6,
                },
                enabled: true,
            },
            Actor::default(),
        )
        .unwrap();
    assert!(report.conflicts.is_empty());

    let vol2 = doc.object(&drilled.object_key).unwrap().measure();
    assert!(vol2.closed);
    let expected2 = 2.0 * 0.5 * 2.0 - std::f64::consts::PI * 0.6_f64.powi(2) * 0.5;
    assert!(
        (vol2.volume - expected2).abs() < 0.04,
        "vol2 = {}, expected {expected2}",
        vol2.volume
    );

    // Save to `.brush` and reopen: full parametric boolean graph and evaluated geometry survive.
    let bytes = doc.save_project();
    let mut reopened = Document::open_project(&bytes).unwrap();
    assert_eq!(reopened.list_features().len(), 3);
    assert_eq!(reopened.scene().instances.len(), 1);
    assert!(reopened
        .validate_features()
        .iter()
        .all(|f| f.status == FeatureStatus::Valid));

    // Direct Op::Boolean on the main mesh works alongside parametric features.
    reopened
        .apply(
            Op::Boolean {
                operation: BooleanKind::Union,
                shape: SolidPrimitive::Box {
                    region: BoxRegion {
                        center: [0.0, 0.25, 0.0],
                        size: [1.0, 0.5, 1.0],
                        yaw_deg: 0.0,
                    },
                    color: [100, 180, 120],
                },
            },
            Actor::default(),
        )
        .unwrap();
    assert!(reopened.mesh().measure().closed);
}
