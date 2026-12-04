//! Opening and exporting files: every format the engine reads (a `.brush` project, PLY, OBJ, binary glTF) and
//! every format it writes. Kept free of UI so the desktop dialogs, drag-and-drop, the command line and the web
//! picker all go through the same code, and so it can be tested without a window.

use brush_engine::Document;
use brush_io::Format;
use brush_mesh::Mesh;

/// Extensions the Open dialog offers, `.brush` first (it keeps the journal and the scene).
pub const OPEN_EXTENSIONS: &[&str] = &["brush", "ply", "obj", "glb"];

/// What an export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// The `.brush` project: surface, scene, linked objects and the full journal.
    Brush,
    Ply,
    Obj,
    Glb,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 4] = [
        ExportFormat::Brush,
        ExportFormat::Ply,
        ExportFormat::Obj,
        ExportFormat::Glb,
    ];

    /// The formats other tools read.
    pub const INTERCHANGE: [ExportFormat; 3] =
        [ExportFormat::Ply, ExportFormat::Obj, ExportFormat::Glb];

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Brush => "brush",
            ExportFormat::Ply => "ply",
            ExportFormat::Obj => "obj",
            ExportFormat::Glb => "glb",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Brush => "Brush project (.brush)",
            ExportFormat::Ply => "PLY (.ply)",
            ExportFormat::Obj => "Wavefront OBJ (.obj)",
            ExportFormat::Glb => "glTF binary (.glb)",
        }
    }
}

/// A document opened from a file, with a line for the status bar.
pub struct Opened {
    pub doc: Document,
    pub summary: String,
}

/// Opens `bytes`, read as whatever they are: a `.brush` project by its signature, then PLY / GLB / OBJ by their
/// headers, then by the extension of `name` when the header is not conclusive.
pub fn open_bytes(name: &str, bytes: &[u8]) -> Result<Opened, String> {
    if bytes.is_empty() {
        return Err(format!("{name} is empty"));
    }
    if brush_io::is_project_container(bytes) {
        let doc = Document::open_project(bytes).map_err(|e| format!("{name}: {e}"))?;
        let summary = format!(
            "opened project {name}: {} journal entries, {} placed objects",
            doc.journal().entries.len(),
            doc.scene().instances.len()
        );
        return Ok(Opened { doc, summary });
    }
    let format = Format::sniff(bytes)
        .or_else(|| extension_of(name).and_then(Format::from_extension))
        .ok_or_else(|| {
            format!(
                "{name}: not a recognised file (supported: {})",
                OPEN_EXTENSIONS.join(", ")
            )
        })?;
    let (mesh, report) = brush_io::read(bytes, format).map_err(|e| format!("{name}: {e}"))?;
    let mut summary = format!(
        "opened {name}: {} vertices, {} faces",
        mesh.vertex_count(),
        mesh.face_count()
    );
    if report.polygons_triangulated > 0 {
        summary += &format!(", {} polygons triangulated", report.polygons_triangulated);
    }
    if report.faces_dropped > 0 {
        summary += &format!(", {} bad faces dropped", report.faces_dropped);
    }
    if !report.elements_dropped.is_empty() {
        summary += &format!(", ignored {}", report.elements_dropped.join("/"));
    }
    Ok(Opened {
        doc: Document::new(mesh),
        summary,
    })
}

/// The bytes of `doc` in `format`. Interchange formats get the flattened model (placed objects copied in), since
/// other tools have no notion of a Brush scene; `.brush` keeps everything as is.
pub fn export_bytes(doc: &Document, format: ExportFormat) -> Vec<u8> {
    let format = match format {
        ExportFormat::Brush => return doc.save_project(),
        ExportFormat::Ply => Format::Ply,
        ExportFormat::Obj => Format::Obj,
        ExportFormat::Glb => Format::Glb,
    };
    brush_io::write(&display_mesh(doc), format)
}

/// What the viewport and the exporters should show: the surface alone, or with the scene's objects copied in.
pub fn display_mesh(doc: &Document) -> Mesh {
    if doc.scene().is_empty() {
        doc.mesh().clone()
    } else {
        doc.flattened()
    }
}

/// `name` with its extension replaced by `format`'s.
pub fn file_name_for(name: &str, format: ExportFormat) -> String {
    let stem = file_stem(name);
    let stem = if stem.is_empty() { "untitled" } else { stem };
    format!("{stem}.{}", format.extension())
}

/// The file name without directories or a known extension.
pub fn file_stem(name: &str) -> &str {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && OPEN_EXTENSIONS
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(ext)) =>
        {
            stem
        }
        _ => base,
    }
}

fn extension_of(name: &str) -> Option<&str> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.').map(|(_, ext)| ext)
}

/// Whether a path looks like something [`open_bytes`] can read, for filtering dropped files and arguments.
pub fn is_supported_name(name: &str) -> bool {
    extension_of(name).is_some_and(|ext| {
        OPEN_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(ext))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use brush_engine::Actor;
    use brush_mesh::Op;

    fn sample() -> Document {
        let mut doc = Document::new(Mesh::default());
        let op: Op = serde_json::from_value(serde_json::json!({
            "op": "addBox",
            "box": { "center": [0.0, 0.0, 0.0], "size": [1.0, 1.0, 1.0] },
        }))
        .unwrap();
        doc.apply(op, Actor::default()).unwrap();
        doc
    }

    #[test]
    fn every_export_reopens() {
        let doc = sample();
        let faces = doc.mesh().face_count();
        for format in ExportFormat::ALL {
            let bytes = export_bytes(&doc, format);
            let name = file_name_for("model", format);
            let opened = open_bytes(&name, &bytes)
                .unwrap_or_else(|e| panic!("{format:?} did not reopen: {e}"));
            assert_eq!(opened.doc.mesh().face_count(), faces, "{format:?}");
        }
    }

    #[test]
    fn project_keeps_the_journal() {
        let doc = sample();
        let opened = open_bytes("x.brush", &export_bytes(&doc, ExportFormat::Brush)).unwrap();
        assert_eq!(opened.doc.journal(), doc.journal());
        assert_eq!(opened.doc.hash(), doc.hash());
    }

    #[test]
    fn content_wins_over_a_wrong_extension() {
        let glb = export_bytes(&sample(), ExportFormat::Glb);
        assert!(open_bytes("mislabelled.ply", &glb).is_ok());
    }

    #[test]
    fn rejects_unknown_and_empty_files() {
        assert!(open_bytes("a.glb", &[]).is_err());
        assert!(open_bytes("notes.txt", b"hello there").is_err());
    }

    #[test]
    fn names() {
        assert_eq!(file_name_for("scan.glb", ExportFormat::Ply), "scan.ply");
        assert_eq!(
            file_name_for("C:\\models\\a.b.obj", ExportFormat::Glb),
            "a.b.glb"
        );
        assert_eq!(file_name_for("", ExportFormat::Brush), "untitled.brush");
        assert_eq!(file_stem("v1.2"), "v1.2");
        assert!(is_supported_name("/tmp/Thing.GLB"));
        assert!(!is_supported_name("readme.md"));
    }
}
