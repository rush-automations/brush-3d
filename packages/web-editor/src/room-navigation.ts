import type { CameraView, Vec3 } from './viewport';

/**
 * Camera interaction style for the 3D viewport:
 * - `'first-person'`: hybrid 1st/3rd-person navigation (default) — 1-finger swipe / left-drag looks around from the
 *   camera's eye position, double-tap flies smoothly to the tapped surface, and 2-finger twist (or Alt+drag on desktop)
 *   rotates/orbits the model in 3rd-person around a smart focal pivot while 2-finger pinch zooms and 2-finger drag pans.
 * - `'pedestal'`: classic OrbitControls rotation around a focal target point (ideal for tabletop objects & auto-rotate).
 */
export type NavigationMode = 'first-person' | 'pedestal';

/** Surface hit returned by a raycast into the scene mesh, instances, point clouds, or floor plane. */
export interface SurfaceHit {
  point: Vec3;
  normal?: Vec3;
  distance?: number;
}

export interface ThirdPersonPivotOptions {
  cameraPos: Vec3;
  cameraForward: Vec3;
  /** Optional center of the currently selected object/group (prioritized when in front of the camera). */
  selectionCenter?: Vec3 | null;
  /** Optional bounding sphere center of the visible scene/model. */
  sceneCenter?: Vec3 | null;
  /** Optional bounding sphere radius of the visible scene/model. */
  sceneRadius?: number;
  /** Optional surface hit under the two-finger midpoint (or screen center). */
  surfaceHit?: SurfaceHit | null;
  /** Fallback pivot distance along camera forward when nothing is hit (default: 3.0 m). */
  fallbackDistance?: number;
}

export interface PedestalViewOptions {
  cameraPos: Vec3;
  cameraForward: Vec3;
  /** Bounding sphere center of the visible scene/model. */
  sceneCenter?: Vec3 | null;
  /** Bounding sphere radius of the visible scene/model. */
  sceneRadius?: number;
  /** Fallback home target when the scene is empty. */
  homeTarget?: Vec3 | null;
  /** Minimum allowed distance from the orbit pivot (default: 0.25 m). */
  minDistance?: number;
}

export interface ThirdPersonOrbitOptions {
  cameraPos: Vec3;
  cameraForward: Vec3;
  pivot: Vec3;
  /** Horizontal yaw angle in radians around world +Y through `pivot` (positive = clockwise twist on screen). */
  yawDeltaRad: number;
  /** Optional vertical elevation angle in radians around camera horizontal right axis (positive = orbit higher). */
  pitchDeltaRad?: number;
  /** Maximum pitch clamp in radians from horizontal (default: 85 deg). */
  maxPitchRad?: number;
}

export interface TwoFingerGestureOptions {
  /** Cumulative twist angle in radians before twist locks in (prevents jitter during pure pinch/pan; default: 0.06 rad ≈ 3.4°). */
  twistThresholdRad?: number;
  /** Minimum pixel span between the two touches before twist angle is trusted (default: 24 px). */
  minTwistSpanPx?: number;
}

export interface TwoFingerDelta {
  /** Signed twist angle in radians (positive = clockwise on screen). Zero until twist passes threshold. */
  twistRad: number;
  /** Finger separation change in pixels (`nextDist - prevDist`, positive = spreading fingers / zoom in). */
  pinchDeltaPx: number;
  /** Ratio `nextDist / prevDist` (> 1 = spreading / zoom in, < 1 = pinching / zoom out). */
  pinchScale: number;
  /** Midpoint movement in screen pixels. */
  panDx: number;
  panDy: number;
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

function add3(a: Vec3, b: Vec3): Vec3 {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}

function cross3(a: Vec3, b: Vec3): Vec3 {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function rotateY(v: Vec3, theta: number): Vec3 {
  const c = Math.cos(theta);
  const s = Math.sin(theta);
  return [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c];
}

function rotateAroundAxis(v: Vec3, k: Vec3, alpha: number): Vec3 {
  const c = Math.cos(alpha);
  const s = Math.sin(alpha);
  const kv = cross3(k, v);
  const kDotV = dot3(k, v);
  const oneMinusC = 1 - c;
  return [
    v[0] * c + kv[0] * s + k[0] * kDotV * oneMinusC,
    v[1] * c + kv[1] * s + k[1] * kDotV * oneMinusC,
    v[2] * c + kv[2] * s + k[2] * kDotV * oneMinusC,
  ];
}

/**
 * Signed angular difference from `prevAngle` to `nextAngle` wrapped into `(-π, π]`.
 * Safely handles `Math.atan2` branch cuts across `±π`.
 */
export function shortestAngleDelta(prevAngle: number, nextAngle: number): number {
  let d = nextAngle - prevAngle;
  while (d > Math.PI) d -= 2 * Math.PI;
  while (d <= -Math.PI) d += 2 * Math.PI;
  return d;
}

/**
 * Resolves the orbit `{ position, target }` when switching from first-person look to pedestal orbit,
 * so dragging rotates the entire mesh around its center rather than orbiting around the short
 * first-person look-ahead target floating in front of the camera.
 */
export function resolvePedestalView(opts: PedestalViewOptions): CameraView {
  const {
    cameraPos,
    cameraForward,
    sceneCenter = null,
    sceneRadius = 0,
    homeTarget = null,
    minDistance = 0.25,
  } = opts;

  const target: Vec3 =
    sceneCenter && sceneRadius > 1e-4
      ? [...sceneCenter]
      : homeTarget
        ? [...homeTarget]
        : [0, 0, 0];

  const offset = sub3(cameraPos, target);
  const dist = len3(offset);
  const minOrbitDist = Math.max(minDistance, 0.25);

  if (dist < minOrbitDist) {
    const fwd = norm3(cameraForward, [0, 0, -1]);
    const backoff = Math.max(minOrbitDist, sceneRadius > 1e-4 ? Math.min(sceneRadius * 0.5, 1.5) : 1.0);
    return {
      position: addScaled3(target, fwd, -backoff),
      target,
    };
  }

  return {
    position: [...cameraPos],
    target,
  };
}

/**
 * Picks the most natural 3rd-person orbit pivot for a two-finger twist (or desktop Alt+drag):
 * 1. Currently selected object center if it lies in front of the camera.
 * 2. Scene bounding-sphere center when viewing the whole model/room from outside (clean turntable spin).
 * 3. Raycast surface point right under the two-finger midpoint when standing inside a room or zoomed in close.
 * 4. Point along camera forward at `fallbackDistance` if nothing is hit.
 */
export function resolveThirdPersonPivot(opts: ThirdPersonPivotOptions): Vec3 {
  const {
    cameraPos,
    cameraForward,
    selectionCenter = null,
    sceneCenter = null,
    sceneRadius = 0,
    surfaceHit = null,
    fallbackDistance = 3.0,
  } = opts;
  const fwd = norm3(cameraForward);

  if (selectionCenter) {
    const toSel = sub3(selectionCenter, cameraPos);
    const dist = len3(toSel);
    if (dist > 0.1 && dot3(norm3(toSel), fwd) > 0.25) {
      return [...selectionCenter] as Vec3;
    }
  }

  if (sceneCenter && sceneRadius > 1e-4) {
    const toScene = sub3(sceneCenter, cameraPos);
    const distToScene = len3(toScene);
    if (distToScene > sceneRadius * 1.25 && dot3(norm3(toScene), fwd) > 0.45) {
      return [...sceneCenter] as Vec3;
    }
  }

  if (surfaceHit) {
    const hitDist = surfaceHit.distance ?? len3(sub3(surfaceHit.point, cameraPos));
    const maxPivotDist = Math.max(20, (sceneRadius > 0 ? sceneRadius : 4) * 2.5);
    if (hitDist >= 0.2 && hitDist <= maxPivotDist) {
      return [...surfaceHit.point] as Vec3;
    }
  }

  return addScaled3(cameraPos, fwd, fallbackDistance);
}

/**
 * Orbits the camera in 3rd-person around `pivot` while rotating `cameraForward` by the exact same
 * rigid rotation, so transitioning between 1st-person look and 3rd-person twist/orbit has zero snap or jump.
 *
 * - `yawDeltaRad > 0` corresponds to a clockwise two-finger twist on screen: the camera orbits
 *   rightward (counter-clockwise from above) around world `+Y`, so the model visibly twists clockwise
 *   under the user's fingers.
 * - `pitchDeltaRad > 0` orbits the camera higher over the model while tilting the gaze downward.
 */
export function applyThirdPersonOrbit(opts: ThirdPersonOrbitOptions): { position: Vec3; forward: Vec3 } {
  const {
    cameraPos,
    cameraForward,
    pivot,
    yawDeltaRad,
    pitchDeltaRad = 0,
    maxPitchRad = DEFAULT_MAX_PITCH_RAD,
  } = opts;

  let offset = sub3(cameraPos, pivot);
  let fwd = norm3(cameraForward);

  if (Math.abs(yawDeltaRad) > 1e-8) {
    offset = rotateY(offset, yawDeltaRad);
    fwd = norm3(rotateY(fwd, yawDeltaRad), fwd);
  }

  if (Math.abs(pitchDeltaRad) > 1e-8) {
    const fwdPitch = Math.atan2(fwd[1], Math.hypot(fwd[0], fwd[2]));
    let minDelta = fwdPitch - maxPitchRad;
    let maxDelta = fwdPitch + maxPitchRad;

    const offLen = len3(offset);
    if (offLen > 1e-4 && dot3(fwd, offset) < 0) {
      const offElev = Math.atan2(offset[1], Math.hypot(offset[0], offset[2]));
      minDelta = Math.max(minDelta, -maxPitchRad - offElev);
      maxDelta = Math.min(maxDelta, maxPitchRad - offElev);
    }

    const clampedPitch = minDelta <= maxDelta ? clamp(pitchDeltaRad, minDelta, maxDelta) : 0;
    if (Math.abs(clampedPitch) > 1e-8) {
      const horizRight = norm3([-fwd[2], 0, fwd[0]], [1, 0, 0]);
      // Positive pitchDeltaRad orbits camera higher -> negative rotation around horizontal right axis.
      offset = rotateAroundAxis(offset, horizRight, -clampedPitch);
      fwd = norm3(rotateAroundAxis(fwd, horizRight, -clampedPitch), fwd);
    }
  }

  return {
    position: add3(pivot, offset),
    forward: fwd,
  };
}

/**
 * Tracks a two-finger touch gesture and separates twist rotation, pinch zoom, and midpoint pan.
 * Uses a small initial twist deadzone (`~3.4°`) so straight pinches/pans stay rock steady, then
 * tracks twist 1:1 with zero jump once engaged.
 */
export class TwoFingerGestureTracker {
  private readonly twistThresholdRad: number;
  private readonly minTwistSpanPx: number;

  private active = false;
  private prevDist = 0;
  private prevAngle = 0;
  private hasPrevAngle = false;
  private prevMidX = 0;
  private prevMidY = 0;
  private twistEngaged = false;
  private twistAccum = 0;

  constructor(options: TwoFingerGestureOptions = {}) {
    this.twistThresholdRad = options.twistThresholdRad ?? 0.06;
    this.minTwistSpanPx = options.minTwistSpanPx ?? 24;
  }

  reset() {
    this.active = false;
    this.prevDist = 0;
    this.prevAngle = 0;
    this.hasPrevAngle = false;
    this.prevMidX = 0;
    this.prevMidY = 0;
    this.twistEngaged = false;
    this.twistAccum = 0;
  }

  start(p1: { x: number; y: number }, p2: { x: number; y: number }) {
    const dx = p2.x - p1.x;
    const dy = p2.y - p1.y;
    const dist = Math.hypot(dx, dy);
    this.active = true;
    this.prevDist = dist;
    this.hasPrevAngle = dist >= this.minTwistSpanPx;
    this.prevAngle = this.hasPrevAngle ? Math.atan2(dy, dx) : 0;
    this.prevMidX = (p1.x + p2.x) * 0.5;
    this.prevMidY = (p1.y + p2.y) * 0.5;
    this.twistEngaged = false;
    this.twistAccum = 0;
  }

  update(p1: { x: number; y: number }, p2: { x: number; y: number }): TwoFingerDelta {
    if (!this.active) {
      this.start(p1, p2);
      return { twistRad: 0, pinchDeltaPx: 0, pinchScale: 1, panDx: 0, panDy: 0 };
    }
    const dx = p2.x - p1.x;
    const dy = p2.y - p1.y;
    const dist = Math.hypot(dx, dy);
    const midX = (p1.x + p2.x) * 0.5;
    const midY = (p1.y + p2.y) * 0.5;

    const panDx = midX - this.prevMidX;
    const panDy = midY - this.prevMidY;
    const pinchDeltaPx = dist - this.prevDist;
    const pinchScale = this.prevDist > 1 && dist > 1 ? dist / this.prevDist : 1;

    let twistRad = 0;
    if (dist >= this.minTwistSpanPx) {
      const angle = Math.atan2(dy, dx);
      if (this.hasPrevAngle) {
        const rawDelta = shortestAngleDelta(this.prevAngle, angle);
        if (!this.twistEngaged) {
          this.twistAccum += rawDelta;
          if (Math.abs(this.twistAccum) >= this.twistThresholdRad) {
            this.twistEngaged = true;
            twistRad = this.twistAccum - Math.sign(this.twistAccum) * this.twistThresholdRad;
          }
        } else {
          twistRad = rawDelta;
        }
      }
      this.prevAngle = angle;
      this.hasPrevAngle = true;
    } else {
      this.hasPrevAngle = false;
    }

    this.prevDist = dist;
    this.prevMidX = midX;
    this.prevMidY = midY;

    return { twistRad, pinchDeltaPx, pinchScale, panDx, panDy };
  }
}
