import { describe, expect, test } from 'bun:test';
import {
  DoubleTapDetector,
  applyFirstPersonLook,
  computeFlyDestination,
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
