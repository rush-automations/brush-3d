import type { CameraView, Vec3 } from './viewport';

/**
 * Camera interaction style for the 3D viewport:
 * - `'first-person'`: swipe/drag looks around from the camera's own eye position (ideal inside rooms and scans);
 *   double-tap in inspect mode flies smoothly to the tapped floor, wall, or object.
 * - `'pedestal'`: classic OrbitControls rotation around a focal target point (ideal for tabletop objects).
 */
export type NavigationMode = 'first-person' | 'pedestal';

/** Surface hit returned by a raycast into the scene mesh, instances, point clouds, or floor plane. */
export interface SurfaceHit {
  point: Vec3;
  normal?: Vec3;
  distance?: number;
}

export interface FlyDestinationOptions {
  cameraPos: Vec3;
  cameraForward: Vec3;
  hit: SurfaceHit;
  navigationMode: NavigationMode;
  /** Target offset along the look direction in first-person mode (default: 1.5 m). */
  lookDistance?: number;
  /** Eye height above a double-tapped floor when arriving from outside normal standing range (default: 1.6 m). */
  defaultEyeHeight?: number;
  /** Minimum standoff distance in front of a double-tapped wall/object (default: 0.75 m). */
  minStandoff?: number;
  /** Maximum standoff distance in front of a double-tapped wall/object (default: 1.8 m). */
  maxStandoff?: number;
}

export interface DoubleTapOptions {
  /** Max pointer movement during a tap before it counts as a drag (default: 12 px). */
  maxTapMovePx?: number;
  /** Max duration of a single tap press (default: 280 ms). */
  maxTapDurationMs?: number;
  /** Max elapsed time between the first and second tap ups (default: 340 ms). */
  maxDoubleTapIntervalMs?: number;
  /** Max distance between the first and second tap positions (default: 36 px). */
  maxDoubleTapDistancePx?: number;
}

const DEFAULT_MAX_PITCH_RAD = (85 * Math.PI) / 180;
const DEFAULT_LOOK_SENSITIVITY = 0.0042;

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v));
}

function sub3(a: Vec3, b: Vec3): Vec3 {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}

function addScaled3(a: Vec3, b: Vec3, s: number): Vec3 {
  return [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s];
}

function dot3(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function len3(v: Vec3): number {
  return Math.hypot(v[0], v[1], v[2]);
}

function norm3(v: Vec3, fallback: Vec3 = [0, 0, -1]): Vec3 {
  const l = len3(v);
  return l > 1e-6 ? [v[0] / l, v[1] / l, v[2] / l] : fallback;
}

/**
 * Rotates a camera's unit forward direction in first-person ("grab the room") style:
 * dragging right (`deltaX > 0`) slides the scene right (yaw left), dragging down (`deltaY > 0`)
 * slides the ceiling down (pitch up), with pitch clamped to `[-maxPitchRad, +maxPitchRad]`.
 */
export function applyFirstPersonLook(
  forward: Vec3,
  deltaX: number,
  deltaY: number,
  sensitivity = DEFAULT_LOOK_SENSITIVITY,
  maxPitchRad = DEFAULT_MAX_PITCH_RAD,
): Vec3 {
  const dir = norm3(forward);
  const horiz = Math.hypot(dir[0], dir[2]);
  const pitch0 = Math.atan2(dir[1], horiz);
  const yaw0 = horiz > 1e-6 ? Math.atan2(dir[0], dir[2]) : Math.PI;

  const yaw = yaw0 + deltaX * sensitivity;
  const pitch = clamp(pitch0 + deltaY * sensitivity, -maxPitchRad, maxPitchRad);
  const cp = Math.cos(pitch);
  return [cp * Math.sin(yaw), Math.sin(pitch), cp * Math.cos(yaw)];
}

/**
 * Computes a smooth, collision-aware camera flight destination for a double-tapped 3D surface point.
 *
 * - In `'first-person'` mode:
 *   - Floor hits (`normal.y > 0.6`) land at comfortable eye height above the tapped spot, facing along travel.
 *   - Wall/object hits stop at a comfortable standoff in front of the tapped point, looking at it.
 *   - Ceiling hits stop at a comfortable standoff below the ceiling, looking toward it.
 * - In `'pedestal'` mode: focuses the orbit target on the tapped point and moves closer to inspect it.
 */
export function computeFlyDestination(opts: FlyDestinationOptions): CameraView {
  const {
    cameraPos,
    cameraForward,
    hit,
    navigationMode,
    lookDistance = 1.5,
    defaultEyeHeight = 1.6,
    minStandoff = 0.75,
    maxStandoff = 1.8,
  } = opts;

  const toHit = sub3(hit.point, cameraPos);
  const dist = len3(toHit);
  const rayDir = norm3(toHit, norm3(cameraForward));

  if (navigationMode === 'pedestal') {
    const away = norm3(sub3(cameraPos, hit.point), [-rayDir[0], -rayDir[1], -rayDir[2]]);
    const targetDist = clamp(dist * 0.55, Math.max(0.5, minStandoff), Math.max(maxStandoff * 2.5, dist * 0.55));
    return {
      position: addScaled3(hit.point, away, targetDist),
      target: [...hit.point] as Vec3,
    };
  }

  // Orient normal toward the camera side of the surface (handles double-sided / inside-out scanned faces).
  let normal = hit.normal ? norm3(hit.normal, [-rayDir[0], -rayDir[1], -rayDir[2]]) : ([-rayDir[0], -rayDir[1], -rayDir[2]] as Vec3);
  if (dot3(normal, rayDir) > 0) {
    normal = [-normal[0], -normal[1], -normal[2]];
  }

  // Case 1: Floor surface -> stand above the tapped point at natural room eye height.
  if (normal[1] > 0.6) {
    const currentEyeOffset = cameraPos[1] - hit.point[1];
    const eyeHeight =
      currentEyeOffset >= 0.9 && currentEyeOffset <= 2.3
        ? currentEyeOffset
        : defaultEyeHeight;
    const endPos: Vec3 = [hit.point[0], hit.point[1] + eyeHeight, hit.point[2]];
    const travelHoriz: Vec3 = [endPos[0] - cameraPos[0], 0, endPos[2] - cameraPos[2]];
    const currentHoriz: Vec3 = [cameraForward[0], 0, cameraForward[2]];
    const lookDir =
      len3(travelHoriz) > 0.25
        ? norm3(travelHoriz)
        : norm3(currentHoriz, [0, 0, -1]);
    return {
      position: endPos,
      target: addScaled3(endPos, lookDir, lookDistance),
    };
  }

  // Case 2: Ceiling surface -> position comfortably underneath, looking slightly toward the tapped point.
  if (normal[1] < -0.6) {
    const desired = clamp(dist * 0.3, minStandoff, maxStandoff);
    const standoff = dist > 0.2 ? Math.min(desired, Math.max(0.35, dist * 0.65)) : minStandoff;
    const endPos: Vec3 = [hit.point[0], hit.point[1] - standoff, hit.point[2]];
    const lookDir = norm3(sub3(hit.point, endPos), norm3(cameraForward));
    return {
      position: endPos,
      target: addScaled3(endPos, lookDir, lookDistance),
    };
  }

  // Case 3: Wall or object -> stand in front along a blend of outward normal & camera approach ray.
  const backAlongRay: Vec3 = [-rayDir[0], -rayDir[1], -rayDir[2]];
  const approach = norm3(
    [
      normal[0] * 0.7 + backAlongRay[0] * 0.3,
      normal[1] * 0.35 + backAlongRay[1] * 0.15,
      normal[2] * 0.7 + backAlongRay[2] * 0.3,
    ],
    backAlongRay,
  );
  const desired = clamp(dist * 0.28, minStandoff, maxStandoff);
  const standoff = dist > 0.2 ? Math.min(desired, Math.max(0.35, dist * 0.65)) : minStandoff;
  const endPos = addScaled3(hit.point, approach, standoff);
  const lookDir = norm3(sub3(hit.point, endPos), rayDir);
  return {
    position: endPos,
    target: addScaled3(endPos, lookDir, lookDistance),
  };
}

/**
 * Reliable cross-platform (touch + mouse) double-tap recognizer for `touch-action: none` WebGL canvases.
 * Rejects drags, long presses, secondary buttons, and multi-touch gestures.
 */
export class DoubleTapDetector {
  private readonly maxTapMovePx: number;
  private readonly maxTapDurationMs: number;
  private readonly maxDoubleTapIntervalMs: number;
  private readonly maxDoubleTapDistancePx: number;

  private active: { pointerId: number; startX: number; startY: number; startAt: number; moved: boolean } | null = null;
  private lastTap: { x: number; y: number; at: number } | null = null;

  constructor(options: DoubleTapOptions = {}) {
    this.maxTapMovePx = options.maxTapMovePx ?? 12;
    this.maxTapDurationMs = options.maxTapDurationMs ?? 280;
    this.maxDoubleTapIntervalMs = options.maxDoubleTapIntervalMs ?? 340;
    this.maxDoubleTapDistancePx = options.maxDoubleTapDistancePx ?? 36;
  }

  reset() {
    this.active = null;
    this.lastTap = null;
  }

  onPointerDown(pointerId: number, x: number, y: number, nowMs: number, button = 0, isMultiTouch = false) {
    if (isMultiTouch || button !== 0) {
      this.active = null;
      if (isMultiTouch) this.lastTap = null;
      return;
    }
    this.active = { pointerId, startX: x, startY: y, startAt: nowMs, moved: false };
  }

  onPointerMove(pointerId: number, x: number, y: number) {
    if (!this.active || this.active.pointerId !== pointerId) return;
    if (Math.hypot(x - this.active.startX, y - this.active.startY) > this.maxTapMovePx) {
      this.active.moved = true;
    }
  }

  onPointerCancel(pointerId: number) {
    if (this.active?.pointerId === pointerId) {
      this.active = null;
    }
  }

  /**
   * Finishes a pointer press. Returns `{ x, y }` when a valid double-tap completes, otherwise `null`.
   */
  onPointerUp(pointerId: number, x: number, y: number, nowMs: number): { x: number; y: number } | null {
    const active = this.active;
    if (!active || active.pointerId !== pointerId) return null;
    this.active = null;

    if (
      active.moved ||
      nowMs - active.startAt > this.maxTapDurationMs ||
      Math.hypot(x - active.startX, y - active.startY) > this.maxTapMovePx
    ) {
      this.lastTap = null;
      return null;
    }

    if (
      this.lastTap &&
      nowMs - this.lastTap.at <= this.maxDoubleTapIntervalMs &&
      Math.hypot(x - this.lastTap.x, y - this.lastTap.y) <= this.maxDoubleTapDistancePx
    ) {
      this.lastTap = null;
      return { x, y };
    }

    this.lastTap = { x, y, at: nowMs };
    return null;
  }
}
