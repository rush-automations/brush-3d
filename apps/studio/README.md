# Brush Studio

The desktop (and web) editor for the Brush engine. One window, four areas:

- **Viewport** — orbit camera over the deterministic software rasteriser, so what you see is bit-identical to what
  the CLI, the wasm demo and CI render. Left-drag sprays or erases splats, right-drag (or Shift-drag) orbits,
  middle-drag pans, scroll zooms.
- **Tools (left)** — create primitives (box, sphere, lathe), tune the splat brush (radius, splat size, flow,
  opacity, gravity drip, colour), bake splats down to vertex colours, undo/redo, and open/save/export (below).
- **Model + journal (right)** — vertex/face/splat counts, content hash, the measure panel (volume, surface area,
  centroid, closedness) and the running op journal. Every edit is an engine op, so the journal replays on any
  other target and the hash matches.

## Run on desktop

```sh
cargo run --release
```

## Build for web

The web build uses [trunk](https://trunkrs.dev):

```sh
cargo install trunk
trunk build --release   # serves dist/ — the full editor, no backend
```

## Files

| Action | Formats |
|---|---|
| **Open**: File ▸ Open… (Ctrl+O), drop a file on the window, or `brush-studio FILE` | `.brush` project, PLY, OBJ, GLB (binary glTF 2.0) |
| **Save project** (Ctrl+S) | `.brush`: surface, placed objects and the full edit journal |
| **Export**: File ▸ Export, or the PLY / OBJ / GLB buttons | PLY (splats and attributes kept), OBJ, GLB |

The format is read from the file's contents, so a mislabelled file still opens. Whatever you open becomes an ordinary
document: spray, erase, bake, add primitives, undo, then export it to any other format. Projects with placed objects
render, and export to PLY/OBJ/GLB, with those objects copied in. The camera frames each file as it opens.

Desktop uses native file dialogs; the web build uses the browser's file picker and downloads.

### Opening files from the desktop

- **Windows**: drag a file onto `brush-studio.exe`, or use *Open with ▸ Choose another app*. To list Brush Studio
  under *Open with* for .glb/.ply/.obj (and open .brush on double-click), run
  `powershell -ExecutionPolicy Bypass -File register-file-types.ps1` from the release folder; add `-Unregister` to
  undo it. It only changes your own user's settings.
- **Linux**: the bundled `brush-studio.desktop` passes the file through (`Exec=brush-studio %f`); copy it to
  `~/.local/share/applications/` to get *Open with*.
- **macOS**: drop a file on the window or use File ▸ Open. Finder double-click is not wired up yet; from a terminal,
  `open -a "Brush Studio" --args /path/to/model.glb` works.

Splat painting is resolution-independent: the spray lands in object space, not on vertices, so it survives
`simplify` and `subdivide` untouched until you bake it.
