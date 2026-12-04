// The wasm package against the shared conformance suite: the same fixtures and ops must give the same hashes here as
// in native Rust. Build first: `npm run build` (wasm-pack writes pkg/).
import { expect, test } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import {
  capabilities, Document, copyGroup, dragDelta, freeIds, groupPivot, initSync, isProjectContainer, measureDistance, opsSchema, pasteGroup,
  rotateGroupAbout, scaleGroup, snapTurn, translateGroup, version, type Op,
} from '../pkg/brush_wasm.js';

initSync({ module: readFileSync(join(import.meta.dir, '../pkg/brush_wasm_bg.wasm')) });

const root = join(import.meta.dir, '../../..');
const cases = readdirSync(join(root, 'conformance/cases')).filter((f) => f.endsWith('.json')).sort();

for (const name of cases) {
  test(`conformance: ${name}`, () => {
    const c = JSON.parse(readFileSync(join(root, 'conformance/cases', name), 'utf8'));
    const doc = Document.open(readFileSync(join(root, 'conformance/fixtures', c.fixture)));
    doc.applyAll(c.ops, undefined);
    const s = doc.state();
    expect({ vertices: s.vertices, faces: s.faces, hash: s.hash }).toEqual(c.expect);
    doc.free();
  });
}

test('buffers, picking, export and the journal', () => {
  const doc = new Document();
  doc.apply({ op: 'addSphere', center: [0, 1, 0], radii: [1, 1, 1], segments: 32, rings: 16 }, undefined);
  const positions = doc.positions();
  expect(positions.length).toBe(doc.state().vertices * 3);
  expect(doc.colors().length).toBe(positions.length);
  expect(doc.normals().length).toBe(positions.length);
  expect(Math.max(...doc.indices())).toBe(doc.state().vertices - 1);
  expect(doc.raycast(new Float32Array([0, 1, 5]), new Float32Array([0, 0, -1]))!.point[2]).toBeCloseTo(1, 1);
  expect(doc.raycast(new Float32Array([5, 5, 5]), new Float32Array([0, 1, 0]))).toBeNull();
  const again = Document.open(doc.export('ply'));
  expect(again.state().hash).toBe(doc.state().hash);
  expect(doc.journal().trim().split('\n')).toHaveLength(1);
});

test('every export format reopens through Document.open (what the editors\' Open and drop use)', () => {
  const doc = new Document();
  doc.apply({ op: 'addBox', box: { center: [0, 0.5, 0], size: [1, 1, 1] } }, undefined);
  const { vertices, faces } = doc.state();
  for (const format of ['ply', 'glb', 'obj', 'brush']) {
    const again = Document.open(doc.export(format));
    expect(again.state().faces).toBe(faces);
    if (format !== 'obj') expect(again.state().vertices).toBe(vertices); // OBJ may split vertices
    again.free();
  }
  doc.free();
});

test('a live stroke is one undo step and matches the whole stroke', () => {
  const make = () => {
    const d = new Document();
    d.applyAll([{ op: 'addBox', box: { center: [0, 0.5, 0], size: [2, 1, 2] } }, { op: 'subdivide', maxEdge: 0.1 }], undefined);
    return d;
  };
  const dabs = Array.from({ length: 12 }, (_, k) => ({ center: [-0.6 + k * 0.1, 1, 0] as [number, number, number] }));
  const live = make();
  const base = live.state().hash;
  live.apply({ op: 'sculpt', brush: 'draw', dabs: dabs.slice(0, 1), radius: 0.3, view: [0, -1, 0] }, undefined);
  for (const d of dabs.slice(1)) live.extendStroke([d]);
  live.endStroke();
  const whole = make();
  whole.apply({ op: 'sculpt', brush: 'draw', dabs, radius: 0.3, view: [0, -1, 0] }, undefined);
  expect(live.state().hash).toBe(whole.state().hash);
  expect(live.undo()).toBe(true);
  expect(live.state().hash).toBe(base);
});

test('errors are thrown and leave the mesh alone', () => {
  const doc = new Document();
  doc.apply({ op: 'addBox', box: { center: [0, 0, 0], size: [1, 1, 1] } }, undefined);
  const h = doc.state().hash;
  expect(() => doc.apply({ op: 'addLathe', base: [0, 0, 0], profile: [[1, 0]] }, undefined)).toThrow(/lathe/);
  expect(() => doc.apply({ op: 'nope' } as unknown as Op, undefined)).toThrow(/bad op/);
  expect(() => doc.applyAll([{ op: 'smooth' }, { op: 'decimate', cell: Number.NaN }], undefined)).toThrow(/op 1/);
  expect(doc.state().hash).toBe(h);
  expect(() => doc.extendStroke([{ center: [0, 0, 0] }])).toThrow(/no stroke/);
  expect(() => Document.open(new TextEncoder().encode('hello'))).toThrow(/not a PLY/);
});

test('the schema and versions are exposed', () => {
  expect(version().ops).toBe('0.6.0');
  expect((opsSchema() as { oneOf: unknown[] }).oneOf).toHaveLength(35);
  expect(capabilities().features.csg).toBe(true);
  expect(capabilities().featureKinds).toContain('boolean');
});

test('a read-only document views but never edits or journals', () => {
  const source = new Document();
  source.apply({ op: 'addBox', box: { center: [0, 0, 0], size: [1, 1, 1] } }, undefined);
  const doc = Document.openReadOnly(source.export('ply'));
  const before = doc.state();
  expect(doc.readOnly).toBe(true);
  expect(() => doc.apply({ op: 'smooth' }, undefined)).toThrow(/read-only/);
  expect(() => doc.applyAll([{ op: 'smooth' }], undefined)).toThrow(/read-only/);
  expect(() => doc.extendStroke([{ center: [0, 0, 0] }])).toThrow(/read-only/);
  expect(doc.undo() || doc.redo() || doc.revert()).toBe(false);
  expect(doc.state()).toEqual(before);
  expect(doc.journal()).toBe('');
  expect(doc.raycast(new Float32Array([0, 0, 5]), new Float32Array([0, 0, -1]))).not.toBeNull();
});

test('a PLY without faces opens as a point cloud', () => {
  const ply = 'ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\nend_header\n0 0 0\n1 2 3\n';
  const doc = Document.openReadOnly(new TextEncoder().encode(ply));
  expect(doc.state().vertices).toBe(2);
  expect(doc.indices()).toHaveLength(0);
  expect(Array.from(doc.positions())).toEqual([0, 0, 0, 1, 2, 3]);
});

// ---- scenes: linked instances of other objects ----

type V3 = [number, number, number];

/** A 10 m square slab whose top is y = 0, opened like a scanned floor (clean, empty journal). */
const floor = () => {
  const d = new Document();
  d.apply({ op: 'addBox', box: { center: [0, -0.05, 0], size: [10, 0.1, 10] } }, undefined);
  return Document.open(d.export('ply'));
};

/** PLY bytes of a cube with its bottom centre at the origin: an object other documents point at. */
const cubePly = (size: number) => {
  const d = new Document();
  d.apply({ op: 'addBox', box: { center: [0, size / 2, 0], size: [size, size, size] } }, undefined);
  return d.export('ply');
};

test('a placed object is a pointer: refreshing its mesh moves every instance, without an edit', () => {
  const doc = floor();
  doc.loadScene({ instances: [{ id: 'a', object: 'scan:chair', position: [1, 0, 0] }, { id: 'b', object: 'scan:chair', position: [-1, 0, 0], yawDeg: 90, scale: 2 }] });
  expect(doc.state().dirty).toBe(false);
  expect(doc.missingObjects()).toEqual(['scan:chair']);
  expect(doc.hasObject('scan:chair')).toBe(false);
  const baseFaces = doc.state().faces;

  doc.setObject('scan:chair', cubePly(0.5));
  expect(doc.missingObjects()).toEqual([]);
  expect(doc.objectIndices('scan:chair').length).toBe(36);
  expect(doc.objectPositions('scan:chair').length).toBe(doc.objectNormals('scan:chair').length);
  expect(doc.objectColors('scan:chair').length).toBe(doc.objectPositions('scan:chair').length);
  const flat = Document.open(doc.export('ply', true));
  expect(flat.state().faces).toBe(baseFaces + 24);
  expect(Document.open(doc.export('ply')).state().faces).toBe(baseFaces);

  const journal = doc.journal();
  doc.setObject('scan:chair', cubePly(1));
  expect(doc.journal()).toBe(journal);
  expect(doc.state().dirty).toBe(false);
  const t = doc.instanceTransform('b')!;
  expect(t).toHaveLength(16);
  expect([t[12], t[13], t[14]]).toEqual([-1, 0, 0]);
  expect(doc.instanceTransform('nope')).toBeUndefined();
});

test('scene edits are journaled ops that undo, and dirty the document', () => {
  const doc = floor();
  doc.setObject('scan:chair', cubePly(0.5));
  doc.markSaved();
  doc.apply({ op: 'placeObject', id: 'a', object: 'scan:chair', position: [1, 0, 0] }, undefined);
  expect(doc.state().dirty).toBe(true);
  doc.apply({ op: 'moveObject', id: 'a', position: [2, 0, 0], yawDeg: 90, scale: 1 }, undefined);
  expect(doc.scene().instances[0].position).toEqual([2, 0, 0]);
  expect(doc.undo()).toBe(true);
  expect(doc.scene().instances[0].position).toEqual([1, 0, 0]);
  expect(() => doc.apply({ op: 'removeObject', id: 'nope' }, undefined)).toThrow();
  const faces = doc.state().faces;
  doc.apply({ op: 'bakeObject', id: 'a' }, undefined);
  expect(doc.scene().instances).toEqual([]);
  expect(doc.state().faces).toBe(faces + 12);
  doc.undo();
  doc.apply({ op: 'removeObject', id: 'a' }, undefined);
  expect(doc.scene().instances).toEqual([]);
  expect(journalOps(doc)).toEqual(['placeObject', 'moveObject', 'bakeObject', 'removeObject']);
});

const journalOps = (doc: Document) =>
  doc.journal().trim().split('\n').map((l) => JSON.parse(l)).filter((e) => e.event === 'applied').map((e) => e.op.op);

test('pick sees instances as well as the mesh', () => {
  const doc = floor();
  doc.setObject('scan:chair', cubePly(1));
  doc.apply({ op: 'placeObject', id: 'a', object: 'scan:chair', position: [2, 0, 0] }, undefined);
  const down = new Float32Array([0, -1, 0]);
  const hit = doc.pick(new Float32Array([2, 5, 0]), down)!;
  expect(hit.instance).toBe('a');
  expect(hit.point[1]).toBeCloseTo(1, 4);
  expect(doc.pick(new Float32Array([-2, 5, 0]), down)!.instance).toBeUndefined();
  expect(doc.pick(new Float32Array([0, 5, 20]), down)).toBeNull();
});

test('place snaps built-in pieces to the grid and stacks objects on them', () => {
  const doc = floor();
  doc.setObject('scan:chair', cubePly(0.5));
  const base = { point: [0.1, 0, 0.1] as V3, normal: [0, 1, 0] as V3, view: [0, -0.5, 1] as V3, cell: 0.5, color: [7, 7, 7] as V3 };
  const cube = doc.place({ piece: 'cube', ...base });
  expect(cube).toMatchObject({ op: 'addBox', box: { center: [0.25, 0.25, 0.25], size: [0.5, 0.5, 0.5] } });
  for (const piece of ['wall', 'floor'] as const) expect(doc.place({ piece, ...base }).op).toBe('addBox');
  expect(doc.place({ piece: 'ramp', ...base }).op).toBe('addRamp');
  expect(doc.place({ piece: 'cone', ...base }).op).toBe('addFrustum');
  expect(doc.place({ piece: 'sphere', ...base }).op).toBe('addSphere');
  // Placing changes nothing until the op is applied.
  expect(doc.state().journalLength).toBe(0);
  doc.apply(cube, undefined);

  const top = doc.pick(new Float32Array([0.25, 5, 0.25]), new Float32Array([0, -1, 0]))!;
  const op = doc.place({ piece: 'object', object: 'scan:chair', ...base, point: top.point, normal: top.normal });
  expect(op).toMatchObject({ op: 'placeObject', id: 'o1', object: 'scan:chair', position: [0.25, 0.5, 0.25] });
  if (op.op !== 'placeObject') throw new Error(op.op);
  const ghost = doc.objectTransform('scan:chair', op.position, op.yawDeg ?? 0, op.scale ?? 1)!;
  doc.apply(op, undefined);
  expect(Array.from(doc.instanceTransform('o1')!)).toEqual(Array.from(ghost));
  // A given id re-places an existing instance (the frontend turns it into moveObject).
  expect(doc.place({ piece: 'object', object: 'scan:chair', id: 'o1', ...base }).op).toBe('placeObject');
  expect(doc.objectTransform('scan:unknown', [0, 0, 0], 0, 1)).toBeUndefined();
  expect(() => doc.place({ piece: 'object', object: 'scan:unknown', ...base })).toThrow();
  expect(() => doc.place({ piece: 'cube', ...base, cell: 0 })).toThrow(/cell/);
});

test('a read-only document still shows its scene', () => {
  const source = floor();
  const doc = Document.openReadOnly(source.export('ply'));
  doc.loadScene({ instances: [{ id: 'a', object: 'scan:chair', position: [0, 0, 0] }] });
  doc.setObject('scan:chair', cubePly(0.5));
  expect(doc.scene().instances).toHaveLength(1);
  expect(doc.instanceTransform('a')).toBeDefined();
  expect(() => doc.apply({ op: 'removeObject', id: 'a' }, undefined)).toThrow(/read-only/);
});

test('transactions, preview sessions, selection math, detach/join, and .brush project persistence work across WASM', () => {
  const doc = new Document();
  doc.applyTransaction([
    { op: 'addBox', box: { center: [0, 0.5, 0], size: [1, 1, 1] }, color: [200, 60, 60] },
    { op: 'addBox', box: { center: [0.25, 0.5, 0.25], size: [1, 1, 1] }, color: [60, 200, 60] },
    { op: 'addBox', box: { center: [4, 0.5, 0], size: [1, 1, 1] }, color: [60, 60, 200] },
  ], 'seedScene', { id: 'user:1', kind: 'person' });
  expect(doc.revision()).toBe(1);
  expect(doc.state().lastTransactionLabel).toBe('seedScene');

  // Interlocking island detaches cleanly in 1 undo step without losing history.
  const part1 = doc.detachIsland(0, false, 'local:p1', undefined, undefined);
  expect(part1.instanceId).toBe('o1');
  expect(doc.state().faces).toBe(24);
  expect(doc.exportObject('local:p1', 'ply').length).toBeGreaterThan(0);

  // Preview session moves o1 without touching revision or undo stack, then commits as 1 undo step.
  const baseRev = doc.beginPreview();
  const moved = translateGroup(doc.scene().instances, [2, 0, -1]);
  doc.updatePreview(
    moved.map((i) => ({ op: 'moveObject' as const, id: i.id, position: i.position, yawDeg: i.yawDeg ?? 0, scale: i.scale ?? 1 })),
    baseRev,
  );
  expect(doc.state().inPreview).toBe(true);
  expect(doc.revision()).toBe(baseRev);
  expect(doc.scene().instances[0].position[0]).toBeCloseTo(2, 5);
  doc.commitPreview('moveSelection', undefined);
  expect(doc.state().inPreview).toBe(false);
  expect(doc.revision()).toBe(baseRev + 1);

  // Detach second box and combine o1 + o2.
  const part2 = doc.detachBox({ center: [4, 0.5, 0], size: [2, 2, 2], yawDeg: 0 }, 'local:p2', undefined, undefined);
  const joined = doc.combineInstances([part1.instanceId, part2.instanceId], 'local:joined', undefined, undefined);
  expect(joined.faces).toBe(24);
  expect(doc.scene().instances).toHaveLength(1);

  // Selection helpers work deterministically over WASM.
  expect(groupPivot(doc.scene().instances)).toHaveLength(3);
  expect(snapTurn(86, 'y', doc.scene().instances, true)).toBe(90);
  expect(rotateGroupAbout(doc.scene().instances, 'x', 90, [0, 0, 0])[0].pitchDeg).toBe(90);
  expect(scaleGroup(doc.scene().instances, 2)[0].scale).toBe(2);
  expect(dragDelta([0, 0, 0], [0.49, 0, 0.51], 0.5, true)).toEqual([0.5, 0, 0.5]);
  const clip = copyGroup(doc.scene().instances, 2);
  expect(pasteGroup(clip, [5, 0, 0], freeIds(doc.scene().instances, 1))).toHaveLength(1);

  // Save and reopen as a .brush project container.
  doc.setMetadata({ title: 'WASM Project' });
  doc.setFeatures([{ kind: 'grid', cell: 0.5 }]);
  const bytes = doc.saveProject();
  expect(isProjectContainer(bytes)).toBe(true);
  const reopened = Document.open(bytes);
  expect(reopened.state().documentHash).toBe(doc.state().documentHash);
  expect(reopened.revision()).toBe(doc.revision());
  expect(reopened.loadedObjects()).toContain('local:joined');
  expect((reopened.metadata() as { title: string }).title).toBe('WASM Project');
  expect(reopened.features()).toHaveLength(1);
});

test('Phase E: workplanes, alignment, editable features, constraints, and .brush round-trip in WASM', () => {
  const m = measureDistance([0, 0, 0], [3, 4, 0]);
  expect(m.distance).toBeCloseTo(5, 5);

  const doc = new Document();
  doc.setWorkplane({ id: 'wp:1', name: 'Level 2', origin: [0, 3, 0], normal: [0, 1, 0], xAxis: [1, 0, 0], yAxis: [0, 0, 1] });
  expect(doc.workplane().origin).toEqual([0, 3, 0]);

  const f1 = doc.addFeature({ id: 'col', name: 'Column', kind: { kind: 'box', center: [0, 0, 0], width: 0.5, height: 2.5, depth: 0.5 } }, undefined);
  expect(f1.status.state).toBe('valid');
  const f2 = doc.addFeature({ id: 'row', name: 'Row', kind: { kind: 'linearPattern', sourceFeature: 'col', count: 2, step: [2, 0, 0] } }, undefined);
  expect(f2.instanceIds).toHaveLength(2);
  expect(doc.scene().instances).toHaveLength(3);

  const report = doc.addConstraint({ id: 'c:lock', kind: { kind: 'fixedDimension', feature: 'col', param: 'height', value: 3.0 } }, undefined);
  expect(report.conflicts).toHaveLength(0);
  expect(report.updatedFeatures).toContain('col');

  // Reopen via .brush and verify feature graph + constraints + workplane survive.
  const bytes = doc.saveProject();
  const reopened = Document.open(bytes);
  expect(reopened.workplane().origin).toEqual([0, 3, 0]);
  expect(reopened.listFeatures()).toHaveLength(2);
  expect(reopened.listConstraints()).toHaveLength(1);

  // Direct edit invalidates feature -> repair restores -> bake converts to ordinary mesh.
  reopened.apply({ op: 'removeObject', id: 'col:inst:0' }, undefined);
  const validated = reopened.validateFeatures();
  expect(validated[0].status.state).toBe('invalidated');
  expect(reopened.repairFeature('col', undefined).status.state).toBe('valid');
  expect(reopened.bakeFeature('col', undefined).status.state).toBe('baked');
  expect(reopened.state().faces).toBeGreaterThan(0);

  doc.free();
  reopened.free();
});

test('Manifold CSG: booleans, contour extrude, convex hull, rebuildSolid, and parametric boolean feature in WASM', () => {
  // 1. Direct Op::Boolean subtract cylinder from box -> watertight volume matches analytical answer.
  const doc = new Document();
  doc.apply({ op: 'addBox', box: { center: [0, 0.5, 0], size: [2, 1, 2] }, color: [190, 190, 190] }, undefined);
  const sub = doc.apply({
    op: 'boolean',
    operation: 'subtract',
    shape: {
      kind: 'cylinder',
      base: [0, -0.1, 0],
      radiusBottom: 0.5,
      radiusTop: 0.5,
      height: 1.2,
      segments: 36,
      color: [220, 70, 50],
    },
  }, undefined);
  expect(sub.changed).toBe(true);
  const m = doc.measure();
  expect(m.closed).toBe(true);
  expect(m.volume).toBeCloseTo(4.0 - Math.PI * 0.25, 1);

  // Undo & redo restore exact hashes.
  expect(doc.undo()).toBe(true);
  expect(doc.measure().volume).toBeCloseTo(4.0, 3);
  expect(doc.redo()).toBe(true);
  expect(doc.state().hash).toBe(sub.hash);

  // 2. BooleanObject subtracts a placed scene instance.
  const cutter = new Document();
  cutter.apply({ op: 'addBox', box: { center: [0, 0.5, 0], size: [0.5, 2, 0.5] } }, undefined);
  doc.setObject('cut', cutter.export('ply'));
  cutter.free();
  doc.apply({ op: 'placeObject', id: 'c1', object: 'cut', position: [0.6, -0.2, 0.6] }, undefined);
  doc.apply({ op: 'booleanObject', operation: 'subtract', id: 'c1', remove: true }, undefined);
  expect(doc.scene().instances).toHaveLength(0);
  expect(doc.measure().closed).toBe(true);
  expect(doc.measure().volume).toBeLessThan(m.volume - 0.15);

  // 3. AddExtrudeContours with hole + RebuildSolid + ConvexHull.
  const plate = new Document();
  plate.apply({
    op: 'addExtrudeContours',
    contours: [
      [[-2, -2], [2, -2], [2, 2], [-2, 2]],
      [[-1, -1], [-1, 1], [1, 1], [1, -1]],
    ],
    y0: 0,
    height: 0.5,
    color: [120, 180, 140],
  }, undefined);
  expect(plate.measure().closed).toBe(true);
  expect(plate.measure().volume).toBeCloseTo(6.0, 3);

  // Overlapping boxes fused by rebuildSolid.
  const soup = new Document();
  soup.applyAll([
    { op: 'addBox', box: { center: [0, 0.5, 0], size: [1, 1, 1] } },
    { op: 'addBox', box: { center: [0.5, 0.5, 0], size: [1, 1, 1] } },
    { op: 'rebuildSolid' },
  ], undefined);
  expect(soup.measure().closed).toBe(true);
  expect(soup.measure().volume).toBeCloseTo(1.5, 3);

  // ConvexHull closes the hollow plate into the outer 4x4x0.5 block (volume 8.0).
  plate.apply({ op: 'convexHull' }, undefined);
  expect(plate.measure().closed).toBe(true);
  expect(plate.measure().volume).toBeCloseTo(8.0, 3);

  // 4. Parametric Boolean feature in precision graph updates when upstream parameter changes.
  const cad = new Document();
  cad.addFeature({ id: 'body', name: 'Body', kind: { kind: 'box', center: [0, 0, 0], width: 2, height: 0.5, depth: 2 } }, undefined);
  cad.addFeature({ id: 'hole', name: 'Hole', kind: { kind: 'cylinder', center: [0, -0.1, 0], radius: 0.35, height: 0.7, segments: 32 } }, undefined);
  const res = cad.addFeature({
    id: 'part',
    name: 'Drilled Part',
    kind: { kind: 'boolean', operation: 'subtract', targetFeature: 'body', toolFeature: 'hole', hideInputs: true },
  }, undefined);
  expect(res.status.state).toBe('valid');
  expect(cad.scene().instances).toHaveLength(1);
  const vBefore = Document.open(cad.export('ply', true)).measure().volume;
  cad.updateFeature('hole', { kind: 'cylinder', center: [0, -0.1, 0], radius: 0.6, height: 0.7, segments: 32 }, undefined);
  const vAfter = Document.open(cad.export('ply', true)).measure().volume;
  expect(vAfter).toBeLessThan(vBefore - 0.3);

  doc.free();
  plate.free();
  soup.free();
  cad.free();
});



