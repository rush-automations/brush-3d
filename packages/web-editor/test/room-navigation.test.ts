import { describe, expect, test } from 'bun:test';
import {
  DoubleTapDetector,
  TwoFingerGestureTracker,
  applyFirstPersonLook,
  applyThirdPersonOrbit,
  computeFlyDestination,
  resolvePedestalView,
  resolveThirdPersonPivot,
  shortestAngleDelta,
} from '../src/room-navigation';

describe('Room navigation: applyFirstPersonLook', () => {
  test('swiping right turns left (grab-the-room) and swiping down pitches up', () => {
    const start: [number, number, number] = [0, 0, -1];

    // Dragging right slides the scene right -> camera looks left (-X).
    const lookedLeft = applyFirstPersonLook(start, 100, 0, 0.005);
    expect(lookedLeft[0]).toBeLessThan(-0.3);
    expect(Math.hypot(...lookedLeft)).toBeCloseTo(1, 6);

    // Dragging left turns right (+X).
    const lookedRight = applyFirstPersonLook(start, -100, 0, 0.005);
    expect(lookedRight[0]).toBeGreaterThan(0.3);

    // Dragging down slides ceiling down -> camera pitches up (+Y).
    const lookedUp = applyFirstPersonLook(start, 0, 80, 0.005);
    expect(lookedUp[1]).toBeGreaterThan(0.3);
    expect(Math.hypot(...lookedUp)).toBeCloseTo(1, 6);
  });

  test('clamps extreme pitch to avoid gimbal flip', () => {
    const start: [number, number, number] = [0, 0, -1];
    const up = applyFirstPersonLook(start, 0, 10_000, 0.01);
    const down = applyFirstPersonLook(start, 0, -10_000, 0.01);
    const maxSin = Math.sin((85 * Math.PI) / 180);

    expect(up[1]).toBeCloseTo(maxSin, 5);
    expect(down[1]).toBeCloseTo(-maxSin, 5);
    expect(Math.hypot(...up)).toBeCloseTo(1, 6);
    expect(Math.hypot(...down)).toBeCloseTo(1, 6);
  });
});

describe('Room navigation: computeFlyDestination', () => {
  test('double-tapping a floor from bird-eye view lands at eye height facing travel direction', () => {
    const dest = computeFlyDestination({
      cameraPos: [0, 6, 8],
      cameraForward: [0, -0.6, -0.8],
      hit: { point: [2, 0, -2], normal: [0, 1, 0], distance: 11.8 },
      navigationMode: 'first-person',
      defaultEyeHeight: 1.6,
      lookDistance: 1.5,
    });

    expect(dest.position[0]).toBeCloseTo(2, 5);
    expect(dest.position[1]).toBeCloseTo(1.6, 5);
    expect(dest.position[2]).toBeCloseTo(-2, 5);
    // Level horizontal gaze along travel vector (+2, 0, -10).
    expect(dest.target[1]).toBeCloseTo(1.6, 5);
    expect(dest.target[2]).toBeLessThan(dest.position[2]);
  });

  test('double-tapping a floor while standing indoors preserves current standing eye height', () => {
    const dest = computeFlyDestination({
      cameraPos: [0, 1.45, 3],
      cameraForward: [0, -0.2, -0.98],
      hit: { point: [0, 0, -1], normal: [0, 1, 0], distance: 4.25 },
      navigationMode: 'first-person',
    });

    expect(dest.position[1]).toBeCloseTo(1.45, 5);
    expect(dest.position[2]).toBeCloseTo(-1, 5);
  });

  test('double-tapping a wall stops at a standoff in front of the wall and faces it (even if normal is inverted)', () => {
    const hitPoint: [number, number, number] = [0, 1.5, -5];
    const dest = computeFlyDestination({
      cameraPos: [0, 1.5, 2],
      cameraForward: [0, 0, -1],
      // Inverted normal pointing away from camera — should be auto-flipped toward camera.
      hit: { point: hitPoint, normal: [0, 0, -1], distance: 7 },
      navigationMode: 'first-person',
      minStandoff: 0.75,
      maxStandoff: 1.8,
    });

    // Must stop on the camera side (+Z) of the wall at z = -5, within [0.75, 1.8] m.
    const distFromWall = dest.position[2] - hitPoint[2];
    expect(distFromWall).toBeGreaterThanOrEqual(0.74);
    expect(distFromWall).toBeLessThanOrEqual(1.81);
    // Gaze points toward the wall (-Z).
    expect(dest.target[2]).toBeLessThan(dest.position[2]);
  });

  test('double-tapping a ceiling stops cleanly beneath it', () => {
    const dest = computeFlyDestination({
      cameraPos: [0, 1.5, 2],
      cameraForward: [0, 0.5, -0.86],
      hit: { point: [0, 3.2, -1], normal: [0, -1, 0], distance: 3.45 },
      navigationMode: 'first-person',
    });

    expect(dest.position[1]).toBeLessThan(3.2 - 0.5);
    expect(dest.target[1]).toBeGreaterThan(dest.position[1]);
  });

  test('pedestal mode focuses orbit target on the tapped point', () => {
    const dest = computeFlyDestination({
      cameraPos: [0, 4, 10],
      cameraForward: [0, -0.35, -0.93],
      hit: { point: [1, 1, 0], normal: [0, 0, 1], distance: 10.5 },
      navigationMode: 'pedestal',
    });

    expect(dest.target).toEqual([1, 1, 0]);
    const oldDist = Math.hypot(0 - 1, 4 - 1, 10 - 0);
    const newDist = Math.hypot(dest.position[0] - 1, dest.position[1] - 1, dest.position[2] - 0);
    expect(newDist).toBeLessThan(oldDist);
  });
});

describe('Room navigation: DoubleTapDetector', () => {
  test('triggers on two crisp taps and ignores drags, slow gaps, distant taps, and multi-touch', () => {
    const dt = new DoubleTapDetector();

    // Valid double-tap.
    dt.onPointerDown(1, 200, 300, 100);
    expect(dt.onPointerUp(1, 202, 301, 160)).toBeNull();
    dt.onPointerDown(2, 205, 298, 260);
    expect(dt.onPointerUp(2, 206, 299, 320)).toEqual({ x: 206, y: 299 });

    // Immediate 3rd tap starts a fresh sequence instead of re-firing.
    dt.onPointerDown(3, 206, 299, 400);
    expect(dt.onPointerUp(3, 206, 299, 450)).toBeNull();

    // Swipe/drag cancels tap recognition.
    dt.reset();
    dt.onPointerDown(4, 100, 100, 1000);
    dt.onPointerMove(4, 140, 100);
    expect(dt.onPointerUp(4, 140, 100, 1080)).toBeNull();
    dt.onPointerDown(5, 140, 100, 1150);
    expect(dt.onPointerUp(5, 140, 100, 1200)).toBeNull();

    // Multi-touch cancels pending tap.
    dt.reset();
    dt.onPointerDown(6, 100, 100, 2000);
    expect(dt.onPointerUp(6, 100, 100, 2050)).toBeNull();
    dt.onPointerDown(7, 100, 100, 2120, 0, true);
    expect(dt.onPointerUp(7, 100, 100, 2160)).toBeNull();

    // Taps too far apart (> 36 px) do not trigger.
    dt.reset();
    dt.onPointerDown(8, 100, 100, 3000);
    expect(dt.onPointerUp(8, 100, 100, 3040)).toBeNull();
    dt.onPointerDown(9, 200, 100, 3150);
    expect(dt.onPointerUp(9, 200, 100, 3190)).toBeNull();

    // Right click (button 2) never triggers.
    dt.reset();
    dt.onPointerDown(10, 100, 100, 4000, 2, false);
    expect(dt.onPointerUp(10, 100, 100, 4040)).toBeNull();
  });
});

describe('Hybrid 1st/3rd-person navigation: shortestAngleDelta & pivot resolution', () => {
  test('shortestAngleDelta wraps cleanly across the +/-pi branch cut', () => {
    expect(shortestAngleDelta(Math.PI - 0.1, -Math.PI + 0.1)).toBeCloseTo(0.2, 6);
    expect(shortestAngleDelta(-Math.PI + 0.1, Math.PI - 0.1)).toBeCloseTo(-0.2, 6);
    expect(shortestAngleDelta(0.5, 0.75)).toBeCloseTo(0.25, 6);
  });

  test('resolveThirdPersonPivot picks selection > outside model center > interior surface hit > fallback', () => {
    // 1. Selected object in front of camera wins.
    const selPivot = resolveThirdPersonPivot({
      cameraPos: [0, 1.6, 5],
      cameraForward: [0, 0, -1],
      selectionCenter: [1, 1, 0],
      sceneCenter: [0, 0, 0],
      sceneRadius: 2,
      surfaceHit: { point: [0, 1, 2], distance: 3 },
    });
    expect(selPivot).toEqual([1, 1, 0]);

    // 2. Outside the model looking at it -> spins around model center (clean turntable).
    const outsidePivot = resolveThirdPersonPivot({
      cameraPos: [0, 2, 6],
      cameraForward: [0, -0.3, -0.95],
      sceneCenter: [0, 0.5, 0],
      sceneRadius: 1.5,
      surfaceHit: { point: [0, 0.5, 1.4], distance: 4.8 },
    });
    expect(outsidePivot).toEqual([0, 0.5, 0]);

    // 3. Standing inside a room (distToScene <= 1.25 * radius) -> orbits the surface under fingers.
    const insidePivot = resolveThirdPersonPivot({
      cameraPos: [0, 1.6, 1],
      cameraForward: [0, -0.1, -0.99],
      sceneCenter: [0, 1.5, 0],
      sceneRadius: 6,
      surfaceHit: { point: [0.5, 1.0, -2.0], distance: 3.1 },
    });
    expect(insidePivot).toEqual([0.5, 1.0, -2.0]);

    // 4. Empty space -> falls back along camera forward.
    const fallbackPivot = resolveThirdPersonPivot({
      cameraPos: [0, 1.6, 0],
      cameraForward: [0, 0, -1],
      fallbackDistance: 3.5,
    });
    expect(fallbackPivot[0]).toBeCloseTo(0, 6);
    expect(fallbackPivot[1]).toBeCloseTo(1.6, 6);
    expect(fallbackPivot[2]).toBeCloseTo(-3.5, 6);
  });
});

describe('Hybrid 1st/3rd-person navigation: applyThirdPersonOrbit', () => {
  test('zero delta preserves off-center first-person gaze with zero snap', () => {
    const startPos: [number, number, number] = [0, 2, 5];
    const offCenterFwd: [number, number, number] = [0.35, -0.2, -0.915];
    const res = applyThirdPersonOrbit({
      cameraPos: startPos,
      cameraForward: offCenterFwd,
      pivot: [0, 0, 0],
      yawDeltaRad: 0,
      pitchDeltaRad: 0,
    });
    expect(res.position[0]).toBeCloseTo(startPos[0], 6);
    expect(res.position[1]).toBeCloseTo(startPos[1], 6);
    expect(res.position[2]).toBeCloseTo(startPos[2], 6);
    const normStart = Math.hypot(...offCenterFwd);
    expect(res.forward[0]).toBeCloseTo(offCenterFwd[0] / normStart, 6);
    expect(res.forward[1]).toBeCloseTo(offCenterFwd[1] / normStart, 6);
    expect(res.forward[2]).toBeCloseTo(offCenterFwd[2] / normStart, 6);
  });

  test('clockwise two-finger twist (+yawDeltaRad) orbits camera right around pivot while keeping distance and height', () => {
    const res = applyThirdPersonOrbit({
      cameraPos: [0, 3, 5],
      cameraForward: [0, -3 / Math.hypot(3, 5), -5 / Math.hypot(3, 5)],
      pivot: [0, 0, 0],
      yawDeltaRad: Math.PI / 2,
    });
    // 90 deg clockwise twist moves camera from +Z (0, 3, 5) to +X (5, 3, 0), looking along -X.
    expect(res.position[0]).toBeCloseTo(5, 5);
    expect(res.position[1]).toBeCloseTo(3, 5);
    expect(res.position[2]).toBeCloseTo(0, 5);
    expect(res.forward[0]).toBeLessThan(-0.8);
    expect(Math.abs(res.forward[2])).toBeLessThan(1e-5);
  });

  test('pitch orbit elevates camera over the model and clamps cleanly before the vertical pole', () => {
    const start = {
      cameraPos: [0, 0, 5] as [number, number, number],
      cameraForward: [0, 0, -1] as [number, number, number],
      pivot: [0, 0, 0] as [number, number, number],
    };
    const elevated = applyThirdPersonOrbit({ ...start, yawDeltaRad: 0, pitchDeltaRad: 0.4 });
    expect(elevated.position[1]).toBeGreaterThan(1.5);
    expect(elevated.forward[1]).toBeLessThan(-0.3);
    expect(Math.hypot(...elevated.position)).toBeCloseTo(5, 5);

    // Extreme pitch clamps at 85 deg without flipping across zenith.
    const clamped = applyThirdPersonOrbit({ ...start, yawDeltaRad: 0, pitchDeltaRad: 10 });
    expect(clamped.position[1]).toBeLessThan(5);
    expect(clamped.position[2]).toBeGreaterThan(0);
    expect(clamped.forward[1]).toBeGreaterThan(-1);
  });
});

describe('Hybrid 1st/3rd-person navigation: TwoFingerGestureTracker', () => {
  test('ignores minor twist jitter during pure pinch zoom and pan', () => {
    const tracker = new TwoFingerGestureTracker();
    tracker.start({ x: 100, y: 200 }, { x: 300, y: 200 });

    // Pure spread (pinch zoom in) + pan right with tiny 1.5 deg accidental wobble.
    const d = tracker.update({ x: 80, y: 198 }, { x: 360, y: 203 });
    expect(d.twistRad).toBe(0);
    expect(d.pinchDeltaPx).toBeGreaterThan(70);
    expect(d.pinchScale).toBeGreaterThan(1.3);
    expect(d.panDx).toBeCloseTo(20, 5);
  });

  test('engages smoothly on intentional two-finger twist and crosses +/-pi without jumping', () => {
    const tracker = new TwoFingerGestureTracker({ twistThresholdRad: 0.05 });
    // Start near angle = +pi (p2 to the left of p1).
    tracker.start({ x: 200, y: 200 }, { x: 100, y: 202 });

    // Twist clockwise past -pi boundary (p2 moves up so dy becomes negative).
    const step1 = tracker.update({ x: 200, y: 200 }, { x: 102, y: 185 });
    expect(step1.twistRad).toBeGreaterThan(0);
    expect(step1.twistRad).toBeLessThan(0.25);

    // Next clockwise step tracks 1:1 with no further deadzone.
    const step2 = tracker.update({ x: 200, y: 200 }, { x: 106, y: 168 });
    expect(step2.twistRad).toBeGreaterThan(0.1);
    expect(step2.twistRad).toBeLessThan(0.25);
  });

  test('skips noisy twist angle when fingers are closer than minTwistSpanPx', () => {
    const tracker = new TwoFingerGestureTracker({ minTwistSpanPx: 24 });
    tracker.start({ x: 100, y: 100 }, { x: 110, y: 100 });
    const d = tracker.update({ x: 100, y: 100 }, { x: 100, y: 110 });
    expect(d.twistRad).toBe(0);
  });
});

describe('Navigation mode switch: resolvePedestalView', () => {
  test('retargets orbit center to the scene mesh center while preserving camera position', () => {
    const view = resolvePedestalView({
      cameraPos: [0, 2, 6],
      cameraForward: [0.25, -0.1, -0.96],
      sceneCenter: [1, 0.5, -2],
      sceneRadius: 2.5,
      homeTarget: [0, 0, 0],
    });
    expect(view.position).toEqual([0, 2, 6]);
    expect(view.target).toEqual([1, 0.5, -2]);
  });

  test('falls back to homeTarget or origin when scene has no geometry', () => {
    const withHome = resolvePedestalView({
      cameraPos: [3, 2, 4],
      cameraForward: [0, 0, -1],
      homeTarget: [0, 0.75, 0],
    });
    expect(withHome.position).toEqual([3, 2, 4]);
    expect(withHome.target).toEqual([0, 0.75, 0]);

    const empty = resolvePedestalView({
      cameraPos: [3, 2, 4],
      cameraForward: [0, 0, -1],
    });
    expect(empty.target).toEqual([0, 0, 0]);
  });

  test('backs camera off slightly along -forward when standing right on the mesh center', () => {
    const view = resolvePedestalView({
      cameraPos: [0, 1.5, 0],
      cameraForward: [0, 0, -1],
      sceneCenter: [0, 1.5, 0],
      sceneRadius: 4,
      minDistance: 0.25,
    });
    expect(view.target).toEqual([0, 1.5, 0]);
    expect(view.position[2]).toBeGreaterThan(1.0);
  });
});
