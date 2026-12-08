// The 3D view. three.js only draws what the engine holds: a surface with vertex colours, or
// points when the file has no faces, plus placed objects, see-through build/carve ghosts,
// an optional architectural floor grid, wireframe overlay, and room-plan drawing preview.
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import {
  buildPresetEnvironment,
  createGroundStage,
  createSkyDome,
  kelvinWarmthColor,
  resolveAmbienceSpec,
  resolveMaterialFinishSpec,
  type GroundStageRig,
  type SkyDomeRig,
} from './atmosphere';
import {
  FrameBudgetMonitor,
  classifyGpuTier,
  formatGpuLabel,
  probeGpuCapabilities,
  resolveRenderTierConfig,
  stepDownTier,
  type GpuCapabilities,
  type GroundStyle,
  type LightingPreset,
  type MaterialFinish,
  type RenderQualitySetting,
  type RenderStatus,
  type RenderTier,
  type ToneMappingMode,
} from './gpu-profile';
import {
  DoubleTapDetector,
  TwoFingerGestureTracker,
  applyFirstPersonLook,
  applyThirdPersonOrbit,
  computeFlyDestination,
  resolvePedestalView,
  resolveThirdPersonPivot,
  type NavigationMode,
  type SurfaceHit,
} from './room-navigation';

export type Vec3 = [number, number, number];

export interface ModelBuffers {
  positions: Float32Array;
  colors: Uint8Array;
  indices: Uint32Array;
  normals: Float32Array;
}

export interface CameraView { position: Vec3; target: Vec3 }

export type CameraPreset = 'iso' | 'top' | 'front' | 'side' | 'eye';

export type SceneLightKind = 'point' | 'spot' | 'directional';

export interface SceneLightSpec {
  id: string;
  name: string;
  kind: SceneLightKind;
  color: string;
  intensity: number;
  position: Vec3;
  target?: Vec3;
  enabled: boolean;
}

/** A placed instance: which object it shows, and its object-to-world matrix (column-major, from the engine). */
export interface InstanceView { id: string; object: string; matrix: ArrayLike<number> }

/** What build mode would place: built geometry in world space, or an object's geometry under a matrix. */
export type Ghost = { buffers: Pick<ModelBuffers, 'positions' | 'indices'>; matrix?: undefined } | { object: string; matrix: ArrayLike<number> };

export interface GridOptions {
  visible: boolean;
  y?: number;
  cell?: number;
  extent?: number;
}

export interface OverlayCloudData {
  positions: Float32Array;
  colors: Uint8Array;
}

export interface OverlayCloudStyle {
  visible?: boolean;
  opacity?: number;
  pointSize?: number;
}

export interface PhotoCameraSpec {
  id: string;
  width: number;
  height: number;
  fov_deg: number;
  eye: Vec3;
  forward: Vec3;
  up: Vec3;
}

/** A theme colour (an `H S% L%` CSS variable), so the view follows light and dark. */
function themeColor(name: string, fallback: number): THREE.Color {
  const raw = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const m = raw.match(/^([\d.]+)\s+([\d.]+)%\s+([\d.]+)%$/);
  return m ? new THREE.Color().setHSL(Number(m[1]) / 360, Number(m[2]) / 100, Number(m[3]) / 100, THREE.SRGBColorSpace) : new THREE.Color(fallback);
}

const buffersGeometry = (m: ModelBuffers) => {
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.BufferAttribute(m.positions, 3));
  g.setAttribute('color', new THREE.BufferAttribute(m.colors, 3, true));
  g.setAttribute('normal', new THREE.BufferAttribute(m.normals, 3));
  g.setIndex(new THREE.BufferAttribute(m.indices, 1));
  g.computeBoundingBox();
  g.computeBoundingSphere();
  return g;
};

/** Paint splats as instanced quads with a Gaussian falloff, matching the engine's own software renderer. */
export class SplatCloud {
  readonly object: THREE.Mesh;
  private readonly geometry = new THREE.InstancedBufferGeometry();
  private readonly material: THREE.ShaderMaterial;

  constructor() {
    const g = this.geometry;
    g.setAttribute('position', new THREE.BufferAttribute(new Float32Array([-1, -1, 0, 1, -1, 0, 1, 1, 0, -1, 1, 0]), 3));
    g.setIndex([0, 1, 2, 0, 2, 3]);
    g.instanceCount = 0;
    this.material = new THREE.ShaderMaterial({
      transparent: true,
      depthWrite: false,
      side: THREE.DoubleSide,
      vertexShader: /* glsl */ `
        attribute vec3 iPos;
        attribute float iRadius;
        attribute vec3 iNormal;
        attribute float iDrip;
        attribute vec4 iColor;
        varying vec2 vQ;
        varying vec4 vColor;
        varying vec3 vN;
        void main() {
          vec3 n = normalize(iNormal);
          vec3 axis = abs(n.x) < 0.9 ? vec3(1.0, 0.0, 0.0) : vec3(0.0, 1.0, 0.0);
          vec3 t1 = normalize(cross(n, axis));
          vec3 t2 = normalize(cross(n, t1));
          float r = iRadius * 2.5;
          vec2 q = position.xy;
          vec3 off = t1 * q.x * r + t2 * q.y * r;
          if (iDrip > 0.001) {
            vec3 g = vec3(0.0, -1.0, 0.0);
            vec3 gd = g - n * dot(g, n);
            if (dot(gd, gd) > 1e-6) {
              gd = normalize(gd);
              float t = dot(gd, t1) * q.x + dot(gd, t2) * q.y;
              off += gd * iDrip * r * max(t + 1.0, 0.0);
            }
          }
          vQ = q;
          vColor = iColor;
          vN = n;
          gl_Position = projectionMatrix * modelViewMatrix * vec4(iPos + off, 1.0);
        }`,
      fragmentShader: /* glsl */ `
        varying vec2 vQ;
        varying vec4 vColor;
        varying vec3 vN;
        void main() {
          float m = dot(vQ, vQ) * 6.25;
          if (m > 6.25) discard;
          float a = vColor.a * exp(-0.5 * m);
          vec3 lit = vColor.rgb * (0.65 + 0.35 * max(vN.y, 0.0));
          gl_FragColor = vec4(lit, a);
        }`,
    });
    this.object = new THREE.Mesh(g, this.material);
    this.object.frustumCulled = false;
  }

  /** geo: 8 floats per splat (x, y, z, radius, nx, ny, nz, drip); colors: 4 bytes per splat (r, g, b, opacity). */
  setData(geo: Float32Array, colors: Uint8Array) {
    const n = geo.length / 8;
    const g = this.geometry;
    const pos = new Float32Array(n * 3);
    const radius = new Float32Array(n);
    const normal = new Float32Array(n * 3);
    const drip = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      pos.set(geo.subarray(i * 8, i * 8 + 3), i * 3);
      radius[i] = geo[i * 8 + 3];
      normal.set(geo.subarray(i * 8 + 4, i * 8 + 7), i * 3);
      drip[i] = geo[i * 8 + 7];
    }
    const rgba = new Float32Array(n * 4);
    for (let i = 0; i < n * 4; i++) rgba[i] = colors[i] / 255;
    g.setAttribute('iPos', new THREE.InstancedBufferAttribute(pos, 3));
    g.setAttribute('iRadius', new THREE.InstancedBufferAttribute(radius, 1));
    g.setAttribute('iNormal', new THREE.InstancedBufferAttribute(normal, 3));
    g.setAttribute('iDrip', new THREE.InstancedBufferAttribute(drip, 1));
    g.setAttribute('iColor', new THREE.InstancedBufferAttribute(rgba, 4));
    g.instanceCount = n;
  }

  dispose() {
    this.geometry.dispose();
    this.material.dispose();
  }
}

interface CameraAnimation {
  startPos: THREE.Vector3;
  startTarget: THREE.Vector3;
  endPos: THREE.Vector3;
  endTarget: THREE.Vector3;
  startedAt: number;
  duration: number;
}

export class Viewport {
  readonly controls: OrbitControls;
  private readonly renderer: THREE.WebGLRenderer;
  private readonly scene = new THREE.Scene();
  private readonly camera = new THREE.PerspectiveCamera(48, 1, 0.02, 400);
  private readonly surface = new THREE.MeshPhysicalMaterial({
    vertexColors: true,
    side: THREE.DoubleSide,
    roughness: 0.58,
    metalness: 0.05,
    clearcoat: 0.08,
    clearcoatRoughness: 0.25,
    ior: 1.5,
    polygonOffset: true,
    polygonOffsetFactor: 1,
    polygonOffsetUnits: 1,
  });
  private readonly wireframeMaterial = new THREE.MeshBasicMaterial({ color: 0x0f172a, wireframe: true, transparent: true, opacity: 0.16, depthWrite: false });
  private readonly cadEdgeMaterial = new THREE.LineBasicMaterial({ color: 0x0f172a, transparent: true, opacity: 0.28, depthWrite: false });
  private readonly dots = new THREE.PointsMaterial({ vertexColors: true, sizeAttenuation: true });
  private readonly geometry = new THREE.BufferGeometry();
  private object: THREE.Mesh | THREE.Points | null = null;
  private readonly splatCloud = new SplatCloud();
  private wireframeMesh: THREE.Mesh | null = null;
  private wireframeEnabled = false;
  private cadEdgesEnabled = false;
  private cadEdgeLines: THREE.LineSegments | null = null;
  private readonly instanceCadEdges = new THREE.Group();
  // On-device GPU lighting rig & adaptive render tiering.
  private readonly gpuCaps: GpuCapabilities;
  private readonly detectedTier: RenderTier;
  private qualitySetting: RenderQualitySetting = 'auto';
  private activeTier: RenderTier;
  private autoDegraded = false;
  private lightingPreset: LightingPreset = 'studio';
  private materialFinish: MaterialFinish = 'original';
  private groundStyle: GroundStyle = 'shadow-catcher';
  private toneMappingMode: ToneMappingMode = 'agx';
  private fogDensity = 0;
  private warmth = 0;
  private brightness = 1;
  private baseLightingEnabled = true;
  private renderStatusListener: ((status: RenderStatus) => void) | null = null;
  private readonly frameMonitor = new FrameBudgetMonitor();
  private lastRenderFrameAt = 0;
  private readonly hemiLight: THREE.HemisphereLight;
  private readonly keyLight: THREE.DirectionalLight;
  private readonly fillLight: THREE.DirectionalLight;
  private readonly rimLight: THREE.DirectionalLight;
  private keyLightDir = new THREE.Vector3(0.55, 0.92, 0.45).normalize();
  private readonly envCache = new Map<LightingPreset, THREE.WebGLRenderTarget>();
  private readonly customLights = new Map<string, {
    spec: SceneLightSpec;
    light: THREE.PointLight | THREE.SpotLight | THREE.DirectionalLight;
    target?: THREE.Object3D;
    marker: THREE.Mesh;
  }>();
  private nextLightNumber = 1;
  private showLightMarkers = false;
  private readonly skyDome: SkyDomeRig;
  private readonly groundStage: GroundStageRig;
  private readonly cursor: THREE.Mesh;
  private readonly resizer: ResizeObserver;
  private home: CameraView | null = null;
  private dotSize = 0.01;
  private hasGeometry = false;
  // Placed objects: geometry shared by every instance of an object.
  private readonly objects = new Map<string, THREE.BufferGeometry>();
  private readonly instances = new THREE.Group();
  private instanceList: InstanceView[] = [];
  private readonly ghostMaterial = new THREE.MeshBasicMaterial({ transparent: true, opacity: 0.42, depthWrite: false, side: THREE.DoubleSide });
  private readonly ghost = new THREE.Mesh(new THREE.BufferGeometry(), this.ghostMaterial);
  private ghostOwned: THREE.BufferGeometry | null = null; // built-piece geometry the ghost made, disposed on change
  private ghostTone: 'build' | 'carve' = 'build';
  // Outlines around selected instances: one box each, plus a dashed box around the whole group when several are selected.
  private readonly selection = new THREE.Group();
  private readonly selectionMaterial = new THREE.LineBasicMaterial({ depthTest: false, transparent: true });
  private readonly groupMaterial = new THREE.LineDashedMaterial({ depthTest: false, transparent: true, opacity: 0.7, dashSize: 0.08, gapSize: 0.06 });
  private selected: string[] = [];
  // Rotate rings around the selection: red turns about x, green about y (yaw), blue about z. Each ring has a thick
  // invisible twin that pointer picks hit, so the thin visible ring is easy to grab.
  private readonly gizmo = new THREE.Group();
  private readonly gizmoRings: Record<'x' | 'y' | 'z', { ring: THREE.Mesh; hit: THREE.Mesh; material: THREE.MeshBasicMaterial }>;
  private gizmoEnabled = false;
  private gizmoCenter: Vec3 | null = null;
  // Studio floor grid (off by default for scans, enabled on Canvas).
  private readonly gridGroup = new THREE.Group();
  private gridOptions: Required<GridOptions> = { visible: false, y: 0, cell: 0.5, extent: 20 };
  // Floorplan room-drawing overlay.
  private readonly planGroup = new THREE.Group();
  private readonly planLineMaterial = new THREE.LineBasicMaterial({ color: 0x007a52, depthTest: false });
  private readonly planDotMaterial = new THREE.MeshBasicMaterial({ color: 0x007a52, depthTest: false });
  private readonly planFillMaterial = new THREE.MeshBasicMaterial({ color: 0x007a52, transparent: true, opacity: 0.18, side: THREE.DoubleSide, depthWrite: false });
  // 3D point-to-point distance measurement line & endpoint markers.
  private readonly measureGroup = new THREE.Group();
  private readonly measureLineMaterial = new THREE.LineBasicMaterial({ color: 0xf97316, depthTest: false, transparent: true, opacity: 1 });
  private readonly measureDotMaterial = new THREE.MeshBasicMaterial({ color: 0xf97316, depthTest: false, transparent: true, opacity: 1 });
  private cameraAnim: CameraAnimation | null = null;
  private modelVisible = true;
  // Studio overlay layers: LiDAR point clouds and photogrammetry camera frustums.
  private readonly overlayCloudGroup = new THREE.Group();
  private readonly overlayClouds = new Map<string, { points: THREE.Points; geometry: THREE.BufferGeometry; material: THREE.PointsMaterial }>();
  private readonly photoCameraGroup = new THREE.Group();
  private activePhoto: PhotoCameraSpec | null = null;
  private savedFreeView: { view: CameraView; fov: number } | null = null;
  private onPhotoExit: (() => void) | null = null;
  private readonly defaultFov = 48;
  // Hybrid 1st/3rd-person navigation: 1-finger look + double-tap fly + 2-finger twist/pinch/pan (and Alt+drag orbit).
  private navigationMode: NavigationMode = 'first-person';
  private leftButtonFree = false;
  private doubleTapFlyEnabled = true;
  private surfacePicker: ((clientX: number, clientY: number) => SurfaceHit | null) | null = null;
  private readonly doubleTap = new DoubleTapDetector();
  private readonly twoFinger = new TwoFingerGestureTracker();
  private readonly activePointers = new Map<number, { x: number; y: number; button: number; pointerType: string }>();
  private fpDragKind: 'look' | 'pan' | 'orbit' | null = null;
  private fpLastX = 0;
  private fpLastY = 0;
  private fpTwoFingerIds: [number, number] | null = null;
  private fpOrbitPivot: THREE.Vector3 | null = null;
  private fpPendingDx = 0;
  private fpPendingDy = 0;
  private fpTargetDirty = false;
  private readonly fpLookDistance = 1.5;
  private readonly flyMarker: THREE.Mesh;
  private readonly flyMarkerMaterial: THREE.MeshBasicMaterial;
  private flyMarkerAnim: { startedAt: number; duration: number; baseRadius: number } | null = null;
  private readonly boundNavPointerDown: (e: PointerEvent) => void;
  private readonly boundNavPointerMove: (e: PointerEvent) => void;
  private readonly boundNavPointerUp: (e: PointerEvent) => void;
  private readonly boundNavPointerCancel: (e: PointerEvent) => void;
  private readonly boundNavWheel: (e: WheelEvent) => void;

  constructor(private readonly host: HTMLElement) {
    // Keep the normal viewport on the fast path. Agent screenshots use an on-demand render target below rather than
    // keeping the browser's drawing buffer alive on every animation frame.
    this.renderer = new THREE.WebGLRenderer({ antialias: true, powerPreference: 'high-performance', preserveDrawingBuffer: false });
    this.renderer.outputColorSpace = THREE.SRGBColorSpace;
    this.renderer.toneMapping = THREE.AgXToneMapping;
    this.gpuCaps = probeGpuCapabilities(this.renderer.getContext());
    this.detectedTier = classifyGpuTier(this.gpuCaps);
    this.activeTier = this.detectedTier;
    const canvas = this.renderer.domElement;
    canvas.style.display = 'block';
    canvas.style.touchAction = 'none';
    canvas.style.width = '100%';
    canvas.style.height = '100%';
    host.appendChild(canvas);

    // Adaptive studio lighting rig (scales real-time shadows + GPU PMREM IBL to device capabilities).
    this.hemiLight = new THREE.HemisphereLight(0xfcfcff, 0x8b8e99, 0.9);
    this.scene.add(this.hemiLight);
    this.keyLight = new THREE.DirectionalLight(0xfffaf2, 1.65);
    this.keyLight.position.set(6, 11, 5);
    this.scene.add(this.keyLight);
    this.scene.add(this.keyLight.target);
    this.fillLight = new THREE.DirectionalLight(0xdbeafe, 0.52);
    this.fillLight.position.set(-7, 5, -4);
    this.scene.add(this.fillLight);
    this.rimLight = new THREE.DirectionalLight(0xffffff, 0.35);
    this.rimLight.position.set(0, 4, -9);
    this.scene.add(this.rimLight);

    this.skyDome = createSkyDome();
    this.scene.add(this.skyDome.mesh);
    this.groundStage = createGroundStage();
    this.scene.add(this.groundStage.shadowCatcher);
    this.scene.add(this.groundStage.stageMesh);
    this.instanceCadEdges.renderOrder = 2;
    this.scene.add(this.instanceCadEdges);
    this.applyRenderTier(this.activeTier);
    this.applyLightingRig(this.lightingPreset);

    this.controls = new OrbitControls(this.camera, canvas);
    this.controls.enableDamping = true;
    this.controls.dampingFactor = 0.08;
    this.controls.screenSpacePanning = true;
    this.controls.autoRotateSpeed = 0.9;
    this.controls.enabled = this.navigationMode === 'pedestal';
    this.controls.addEventListener('start', () => {
      this.cameraAnim = null;
      this.cancelActivePhotoOnInteraction();
    });

    this.flyMarkerMaterial = new THREE.MeshBasicMaterial({
      color: 0x007a52,
      side: THREE.DoubleSide,
      depthTest: false,
      transparent: true,
      opacity: 0.85,
    });
    this.flyMarker = new THREE.Mesh(new THREE.RingGeometry(0.68, 1, 40), this.flyMarkerMaterial);
    this.flyMarker.renderOrder = 5;
    this.flyMarker.visible = false;
    this.scene.add(this.flyMarker);

    this.boundNavPointerDown = (e) => this.onNavPointerDown(e);
    this.boundNavPointerMove = (e) => this.onNavPointerMove(e);
    this.boundNavPointerUp = (e) => this.onNavPointerUp(e);
    this.boundNavPointerCancel = (e) => this.onNavPointerCancel(e);
    this.boundNavWheel = (e) => this.onNavWheel(e);
    canvas.addEventListener('pointerdown', this.boundNavPointerDown);
    canvas.addEventListener('pointermove', this.boundNavPointerMove);
    canvas.addEventListener('pointerup', this.boundNavPointerUp);
    canvas.addEventListener('pointercancel', this.boundNavPointerCancel);
    canvas.addEventListener('wheel', this.boundNavWheel, { passive: false });

    this.cursor = new THREE.Mesh(
      new THREE.RingGeometry(0.88, 1, 48),
      new THREE.MeshBasicMaterial({ color: 0xff6a00, side: THREE.DoubleSide, depthTest: false, transparent: true, opacity: 0.92 }),
    );
    this.cursor.renderOrder = 4;
    this.cursor.visible = false;
    this.scene.add(this.cursor);
    this.scene.add(this.splatCloud.object);
    this.scene.add(this.gridGroup);
    this.gridGroup.visible = false;
    this.scene.add(this.planGroup);
    this.planGroup.renderOrder = 3;
    this.scene.add(this.measureGroup);
    this.measureGroup.renderOrder = 6;
    this.scene.add(this.instances);
    this.ghost.matrixAutoUpdate = false;
    this.ghost.visible = false;
    this.ghost.renderOrder = 2;
    this.scene.add(this.ghost);
    this.selection.renderOrder = 3;
    const ringGeometry = new THREE.TorusGeometry(1, 0.012, 8, 96);
    const hitGeometry = new THREE.TorusGeometry(1, 0.07, 6, 48);
    const hitMaterial = new THREE.MeshBasicMaterial({ transparent: true, opacity: 0, depthWrite: false, depthTest: false, colorWrite: false });
    const ring = (axis: 'x' | 'y' | 'z', color: number) => {
      const material = new THREE.MeshBasicMaterial({ color, transparent: true, opacity: 0.85, depthTest: false, depthWrite: false });
      const visible = new THREE.Mesh(ringGeometry, material);
      const hit = new THREE.Mesh(hitGeometry, hitMaterial);
      hit.userData.axis = axis;
      // A torus lies in the xy plane (around z): turn it to lie square to its axis.
      for (const m of [visible, hit]) {
        if (axis === 'x') m.rotation.y = Math.PI / 2;
        if (axis === 'y') m.rotation.x = Math.PI / 2;
        m.renderOrder = 6;
        this.gizmo.add(m);
      }
      return { ring: visible, hit, material };
    };
    this.gizmoRings = { x: ring('x', 0xe5484d), y: ring('y', 0x30a46c), z: ring('z', 0x3e63dd) };
    this.gizmo.visible = false;
    this.scene.add(this.gizmo);
    this.scene.add(this.selection);
    this.scene.add(this.overlayCloudGroup);
    this.scene.add(this.photoCameraGroup);

    this.refreshTheme();

    this.resizer = new ResizeObserver(() => this.resize());
    this.resizer.observe(host);
    this.resize();
    this.renderer.setAnimationLoop(() => {
      const now = performance.now();
      if (this.lastRenderFrameAt > 0 && this.qualitySetting === 'auto' && this.activeTier !== 'low') {
        if (this.frameMonitor.record(now - this.lastRenderFrameAt)) {
          this.activeTier = stepDownTier(this.activeTier);
          this.autoDegraded = true;
          this.applyRenderTier(this.activeTier);
          this.applyLightingRig(this.lightingPreset);
          this.emitRenderStatus();
        }
      }
      this.lastRenderFrameAt = now;
      this.stepCameraAnimation();
      this.stepFirstPersonLook();
      this.stepFlyMarker();
      if (this.controls.enabled) {
        this.controls.update();
      }
      this.skyDome.mesh.position.copy(this.camera.position);
      this.skyDome.mesh.visible = this.baseLightingEnabled && !this.activePhoto;
      this.renderer.render(this.scene, this.camera);
    });
  }

  get canvas(): HTMLCanvasElement {
    return this.renderer.domElement;
  }

  /** Captures the current 3D viewport for the multimodal studio agent. */
  captureDataUrl(): string | null {
    const width = this.renderer.domElement.width;
    const height = this.renderer.domElement.height;
    if (!width || !height) return null;
    const target = new THREE.WebGLRenderTarget(width, height, { depthBuffer: true, stencilBuffer: false });
    const pixels = new Uint8Array(width * height * 4);
    const output = document.createElement('canvas');
    output.width = width;
    output.height = height;
    const context = output.getContext('2d');
    if (!context) { target.dispose(); return null; }
    try {
      this.renderer.setRenderTarget(target);
      this.renderer.render(this.scene, this.camera);
      this.renderer.readRenderTargetPixels(target, 0, 0, width, height, pixels);
      this.renderer.setRenderTarget(null);
      const image = context.createImageData(width, height);
      const rowBytes = width * 4;
      for (let y = 0; y < height; y++) {
        image.data.set(pixels.subarray((height - y - 1) * rowBytes, (height - y) * rowBytes), y * rowBytes);
      }
      context.putImageData(image, 0, 0);
      return output.toDataURL('image/jpeg', 0.82);
    } finally {
      this.renderer.setRenderTarget(null);
      target.dispose();
    }
  }

  /** Left drag looks/orbits (inspect mode), or is left to a tool (editing, where right drag looks/orbits). */
  setLeftButtonFree(free: boolean) {
    this.leftButtonFree = free;
    this.doubleTap.reset();
    if (free && this.fpDragKind === 'look' && this.activePointers.size === 1) {
      const only = this.activePointers.values().next().value;
      if (only && only.button === 0) this.fpDragKind = null;
    }
    this.controls.mouseButtons = { LEFT: free ? null : THREE.MOUSE.ROTATE, MIDDLE: THREE.MOUSE.PAN, RIGHT: free ? THREE.MOUSE.ROTATE : THREE.MOUSE.PAN };
    this.controls.touches = { ONE: free ? null : THREE.TOUCH.ROTATE, TWO: THREE.TOUCH.DOLLY_PAN } as OrbitControls['touches'];
  }

  /**
   * Switches between first-person room navigation (default: swipe looks around from the camera's eye)
   * and classic pedestal orbit around a focal target point.
   */
  setNavigationMode(mode: NavigationMode) {
    if (this.navigationMode === mode) return;
    this.navigationMode = mode;
    this.fpDragKind = null;
    this.fpPendingDx = 0;
    this.fpPendingDy = 0;
    this.fpTwoFingerIds = null;
    this.fpOrbitPivot = null;
    this.twoFinger.reset();
    this.activePointers.clear();
    if (mode === 'first-person') {
      this.controls.enabled = false;
      const fwd = new THREE.Vector3();
      this.camera.getWorldDirection(fwd);
      if (fwd.lengthSq() > 1e-6) {
        this.controls.target.copy(this.camera.position).addScaledVector(fwd.normalize(), this.fpLookDistance);
        this.fpTargetDirty = true;
      }
      this.camera.lookAt(this.controls.target);
    } else {
      this.controls.enabled = true;
      if (this.fpTargetDirty) {
        this.fpTargetDirty = false;
        const fwd = new THREE.Vector3();
        this.camera.getWorldDirection(fwd);
        const sphere = this.sceneBoundingSphere();
        const view = resolvePedestalView({
          cameraPos: this.camera.position.toArray() as Vec3,
          cameraForward: fwd.toArray() as Vec3,
          sceneCenter: sphere ? (sphere.center.toArray() as Vec3) : null,
          sceneRadius: sphere ? sphere.radius : 0,
          homeTarget: this.home ? this.home.target : null,
          minDistance: this.controls.minDistance,
        });
        this.cameraAnim = null;
        this.camera.position.set(...view.position);
        this.controls.target.set(...view.target);
        this.camera.lookAt(this.controls.target);
      }
      this.controls.update();
    }
  }

  getNavigationMode(): NavigationMode {
    return this.navigationMode;
  }

  /** Enables or disables double-tap / double-click flight when in inspect mode (`leftButtonFree === false`). */
  setDoubleTapFly(enabled: boolean) {
    this.doubleTapFlyEnabled = enabled;
    if (!enabled) this.doubleTap.reset();
  }

  /** Optional custom surface raycaster (e.g. `doc.raycast`) consulted before Three.js scene raycasting on double-tap. */
  setSurfacePicker(picker: ((clientX: number, clientY: number) => SurfaceHit | null) | null) {
    this.surfacePicker = picker;
  }

  /** Smoothly flies the camera to a target `{ position, target }` view. */
  flyTo(view: CameraView, duration = 420) {
    this.cancelActivePhotoOnInteraction();
    this.fpPendingDx = 0;
    this.fpPendingDy = 0;
    this.cameraAnim = {
      startPos: this.camera.position.clone(),
      startTarget: this.controls.target.clone(),
      endPos: new THREE.Vector3(...view.position),
      endTarget: new THREE.Vector3(...view.target),
      startedAt: performance.now(),
      duration: Math.max(1, duration),
    };
  }

  /** Raycasts visible scene geometry (mesh, instances, LiDAR point clouds, or floor plane) at a screen position. */
  pickSurface(clientX: number, clientY: number): SurfaceHit | null {
    if (this.surfacePicker) {
      const custom = this.surfacePicker(clientX, clientY);
      if (custom) return custom;
    }
    const r = this.canvas.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return null;
    const ndc = new THREE.Vector2(((clientX - r.left) / r.width) * 2 - 1, -((clientY - r.top) / r.height) * 2 + 1);
    const caster = new THREE.Raycaster();
    caster.setFromCamera(ndc, this.camera);
    caster.params.Points.threshold = Math.max(0.04, Math.min(0.35, this.modelScale() * 0.03));

    const targets: THREE.Object3D[] = [];
    if (this.object && this.object.visible && this.hasGeometry) targets.push(this.object);
    if (this.instances.children.length > 0) targets.push(...this.instances.children);
    for (const entry of this.overlayClouds.values()) {
      if (entry.points.visible) targets.push(entry.points);
    }

    if (targets.length > 0) {
      this.scene.updateMatrixWorld(true);
      const hits = caster.intersectObjects(targets, false);
      const first = hits.find((h) => h.distance > 0.05);
      if (first) {
        let normal: Vec3 | undefined;
        if (first.face) {
          const n = first.face.normal.clone();
          const normalMat = new THREE.Matrix3().getNormalMatrix(first.object.matrixWorld);
          n.applyMatrix3(normalMat).normalize();
          normal = n.toArray() as Vec3;
        }
        return {
          point: first.point.toArray() as Vec3,
          normal,
          distance: first.distance,
        };
      }
    }

    // Fallback: intersect the horizontal floor plane in front of the camera (within 60 m).
    const dy = caster.ray.direction.y;
    if (Math.abs(dy) > 1e-4) {
      const t = (this.gridOptions.y - caster.ray.origin.y) / dy;
      if (t > 0.1 && t <= 60) {
        const pt = caster.ray.origin.clone().addScaledVector(caster.ray.direction, t);
        return { point: pt.toArray() as Vec3, normal: [0, 1, 0], distance: t };
      }
    }
    return null;
  }

  /** Picks the 3D surface under `(clientX, clientY)` and smoothly flies the camera there. */
  flyToScreenPoint(clientX: number, clientY: number, duration = 420): boolean {
    const hit = this.pickSurface(clientX, clientY);
    if (!hit) return false;
    const fwd = new THREE.Vector3();
    this.camera.getWorldDirection(fwd);
    const dest = computeFlyDestination({
      cameraPos: this.camera.position.toArray() as Vec3,
      cameraForward: fwd.toArray() as Vec3,
      hit,
      navigationMode: this.navigationMode,
      lookDistance: this.fpLookDistance,
    });
    this.showFlyMarker(hit);
    this.fpTargetDirty = this.navigationMode === 'first-person';
    this.flyTo(dest, duration);
    return true;
  }

  private showFlyMarker(hit: SurfaceHit) {
    const normal = hit.normal ? new THREE.Vector3(...hit.normal).normalize() : new THREE.Vector3(0, 1, 0);
    const pos = new THREE.Vector3(...hit.point).addScaledVector(normal, 0.012);
    this.flyMarker.position.copy(pos);
    this.flyMarker.lookAt(pos.clone().add(normal));
    const baseRadius = Math.max(0.08, Math.min(0.32, (hit.distance ?? 2) * 0.045));
    this.flyMarker.scale.setScalar(baseRadius);
    this.flyMarkerMaterial.opacity = 0.85;
    this.flyMarker.visible = true;
    this.flyMarkerAnim = { startedAt: performance.now(), duration: 460, baseRadius };
  }

  private stepFlyMarker() {
    const anim = this.flyMarkerAnim;
    if (!anim) return;
    const raw = Math.min(1, (performance.now() - anim.startedAt) / anim.duration);
    const eased = 1 - Math.pow(1 - raw, 3);
    this.flyMarker.scale.setScalar(anim.baseRadius * (0.65 + eased * 0.95));
    this.flyMarkerMaterial.opacity = 0.85 * (1 - raw);
    if (raw >= 1) {
      this.flyMarker.visible = false;
      this.flyMarkerAnim = null;
    }
  }

  private cancelActivePhotoOnInteraction() {
    if (!this.activePhoto) return;
    const cb = this.onPhotoExit;
    this.activePhoto = null;
    this.onPhotoExit = null;
    this.camera.up.set(0, 1, 0);
    this.camera.fov = this.defaultFov;
    this.camera.updateProjectionMatrix();
    cb?.();
  }

  private stepFirstPersonLook() {
    if (this.navigationMode !== 'first-person') return;
    if (Math.abs(this.fpPendingDx) < 0.05 && Math.abs(this.fpPendingDy) < 0.05) {
      this.fpPendingDx = 0;
      this.fpPendingDy = 0;
      return;
    }
    const factor = 0.34;
    const stepX = this.fpPendingDx * factor;
    const stepY = this.fpPendingDy * factor;
    this.fpPendingDx -= stepX;
    this.fpPendingDy -= stepY;

    const fwd = new THREE.Vector3();
    this.camera.getWorldDirection(fwd);
    const next = applyFirstPersonLook(fwd.toArray() as Vec3, stepX, stepY);
    this.controls.target.set(
      this.camera.position.x + next[0] * this.fpLookDistance,
      this.camera.position.y + next[1] * this.fpLookDistance,
      this.camera.position.z + next[2] * this.fpLookDistance,
    );
    this.fpTargetDirty = true;
    this.camera.lookAt(this.controls.target);
  }

  private dollyForward(amount: number) {
    const fwd = new THREE.Vector3();
    this.camera.getWorldDirection(fwd);
    if (fwd.lengthSq() < 1e-6) return;
    fwd.normalize();
    this.camera.position.addScaledVector(fwd, amount);
    this.controls.target.copy(this.camera.position).addScaledVector(fwd, this.fpLookDistance);
    this.fpTargetDirty = true;
    this.camera.lookAt(this.controls.target);
  }

  private dollyFromPinch(pinchScale: number) {
    if (!Number.isFinite(pinchScale) || pinchScale <= 0 || Math.abs(pinchScale - 1) < 1e-4) return;
    const refDist = this.fpOrbitPivot
      ? Math.max(0.45, Math.min(35, this.camera.position.distanceTo(this.fpOrbitPivot)))
      : Math.max(1.0, Math.min(20, this.modelScale()));
    const rawStep = (1 - 1 / pinchScale) * refDist;
    const maxStep = refDist * 0.45;
    const step = Math.max(-maxStep, Math.min(maxStep, rawStep));
    if (Math.abs(step) > 1e-5) this.dollyForward(step);
  }

  private sceneBoundingSphere(): THREE.Sphere | null {
    const box = new THREE.Box3();
    if (this.object && this.object.visible && this.hasGeometry && this.geometry.boundingBox) {
      box.union(this.geometry.boundingBox);
    }
    if (this.instances.children.length > 0) {
      this.instances.updateMatrixWorld(true);
      box.expandByObject(this.instances);
    }
    for (const entry of this.overlayClouds.values()) {
      if (entry.points.visible && entry.geometry.boundingBox) {
        box.union(entry.geometry.boundingBox);
      }
    }
    if (box.isEmpty()) return null;
    const sphere = new THREE.Sphere();
    box.getBoundingSphere(sphere);
    return sphere;
  }

  private resolveOrbitPivot(clientX: number, clientY: number): THREE.Vector3 {
    const fwd = new THREE.Vector3();
    this.camera.getWorldDirection(fwd);
    const sphere = this.sceneBoundingSphere();
    let surfaceHit = this.pickSurface(clientX, clientY);
    if (!surfaceHit) {
      const r = this.canvas.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        surfaceHit = this.pickSurface(r.left + r.width * 0.5, r.top + r.height * 0.5);
      }
    }
    const pivot = resolveThirdPersonPivot({
      cameraPos: this.camera.position.toArray() as Vec3,
      cameraForward: fwd.toArray() as Vec3,
      selectionCenter: this.selected.length > 0 ? this.gizmoCenter : null,
      sceneCenter: sphere ? (sphere.center.toArray() as Vec3) : null,
      sceneRadius: sphere ? sphere.radius : 0,
      surfaceHit,
      fallbackDistance: Math.max(1.5, Math.min(6, this.modelScale() * 0.8)),
    });
    return new THREE.Vector3(...pivot);
  }

  private applyOrbitDelta(yawDeltaRad: number, pitchDeltaRad: number) {
    if (Math.abs(yawDeltaRad) < 1e-7 && Math.abs(pitchDeltaRad) < 1e-7) return;
    if (!this.fpOrbitPivot) {
      const r = this.canvas.getBoundingClientRect();
      this.fpOrbitPivot = this.resolveOrbitPivot(r.left + r.width * 0.5, r.top + r.height * 0.5);
    }
    const fwd = new THREE.Vector3();
    this.camera.getWorldDirection(fwd);
    const next = applyThirdPersonOrbit({
      cameraPos: this.camera.position.toArray() as Vec3,
      cameraForward: fwd.toArray() as Vec3,
      pivot: this.fpOrbitPivot.toArray() as Vec3,
      yawDeltaRad,
      pitchDeltaRad,
    });
    this.camera.position.set(...next.position);
    this.controls.target.set(
      next.position[0] + next.forward[0] * this.fpLookDistance,
      next.position[1] + next.forward[1] * this.fpLookDistance,
      next.position[2] + next.forward[2] * this.fpLookDistance,
    );
    this.fpTargetDirty = true;
    this.camera.lookAt(this.controls.target);
  }

  private panScreenSpace(deltaX: number, deltaY: number, shiftPivot = false) {
    const scale = Math.max(0.002, Math.min(0.025, this.modelScale() * 0.0022));
    const right = new THREE.Vector3().setFromMatrixColumn(this.camera.matrixWorld, 0).normalize();
    const up = new THREE.Vector3().setFromMatrixColumn(this.camera.matrixWorld, 1).normalize();
    const delta = new THREE.Vector3()
      .addScaledVector(right, -deltaX * scale)
      .addScaledVector(up, deltaY * scale);
    this.camera.position.add(delta);
    this.controls.target.add(delta);
    if (shiftPivot && this.fpOrbitPivot) {
      this.fpOrbitPivot.add(delta);
    }
    this.camera.lookAt(this.controls.target);
  }

  private onNavPointerDown(e: PointerEvent) {
    this.activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY, button: e.button, pointerType: e.pointerType });
    const isMulti = this.activePointers.size > 1;
    if (!this.leftButtonFree && this.doubleTapFlyEnabled) {
      this.doubleTap.onPointerDown(e.pointerId, e.clientX, e.clientY, performance.now(), e.button, isMulti);
    }
    if (this.navigationMode !== 'first-person') return;

    if (this.activePointers.size === 2) {
      this.fpDragKind = null;
      this.fpPendingDx = 0;
      this.fpPendingDy = 0;
      this.cameraAnim = null;
      this.cancelActivePhotoOnInteraction();
      if (!this.leftButtonFree) {
        try { this.canvas.setPointerCapture(e.pointerId); } catch { /* synthetic or already captured */ }
      }
      const entries = Array.from(this.activePointers.entries());
      this.fpTwoFingerIds = [entries[0][0], entries[1][0]];
      const p1 = entries[0][1];
      const p2 = entries[1][1];
      this.twoFinger.start(p1, p2);
      this.fpOrbitPivot = this.resolveOrbitPivot((p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5);
      return;
    }

    if (this.activePointers.size === 1) {
      let kind: 'look' | 'pan' | 'orbit' | null = null;
      if (e.button === 0 && !this.leftButtonFree) {
        kind = e.altKey ? 'orbit' : 'look';
      } else if (e.button === 2) {
        kind = this.leftButtonFree ? 'look' : 'pan';
      } else if (e.button === 1) {
        kind = 'pan';
      }
      this.fpDragKind = kind;
      if (kind !== null) {
        this.fpLastX = e.clientX;
        this.fpLastY = e.clientY;
        this.fpPendingDx = 0;
        this.fpPendingDy = 0;
        this.cameraAnim = null;
        this.cancelActivePhotoOnInteraction();
        this.fpOrbitPivot = kind === 'orbit' ? this.resolveOrbitPivot(e.clientX, e.clientY) : null;
        if (!this.leftButtonFree || e.button !== 0) {
          try { this.canvas.setPointerCapture(e.pointerId); } catch { /* synthetic or already captured */ }
        }
      }
    }
  }

  private onNavPointerMove(e: PointerEvent) {
    const entry = this.activePointers.get(e.pointerId);
    if (entry) {
      entry.x = e.clientX;
      entry.y = e.clientY;
    }
    if (!this.leftButtonFree && this.doubleTapFlyEnabled) {
      this.doubleTap.onPointerMove(e.pointerId, e.clientX, e.clientY);
    }
    if (this.navigationMode !== 'first-person') return;

    if (this.activePointers.size === 2 && this.fpTwoFingerIds) {
      const p1 = this.activePointers.get(this.fpTwoFingerIds[0]);
      const p2 = this.activePointers.get(this.fpTwoFingerIds[1]);
      if (!p1 || !p2) return;
      const delta = this.twoFinger.update(p1, p2);
      if (Math.abs(delta.twistRad) > 1e-6) {
        this.applyOrbitDelta(delta.twistRad, 0);
      }
      if (Math.abs(delta.pinchDeltaPx) > 1e-4) {
        this.dollyFromPinch(delta.pinchScale);
      }
      if (Math.abs(delta.panDx) > 1e-4 || Math.abs(delta.panDy) > 1e-4) {
        this.panScreenSpace(delta.panDx, delta.panDy, true);
      }
      return;
    }

    if (this.activePointers.size === 1 && this.fpDragKind !== null && entry) {
      const dx = e.clientX - this.fpLastX;
      const dy = e.clientY - this.fpLastY;
      this.fpLastX = e.clientX;
      this.fpLastY = e.clientY;
      if (this.fpDragKind === 'look') {
        this.fpPendingDx += dx;
        this.fpPendingDy += dy;
      } else if (this.fpDragKind === 'orbit') {
        this.applyOrbitDelta(-dx * 0.006, dy * 0.006);
      } else {
        this.panScreenSpace(dx, dy);
      }
    }
  }

  private onNavPointerUp(e: PointerEvent) {
    this.activePointers.delete(e.pointerId);
    try {
      if (this.canvas.hasPointerCapture(e.pointerId)) this.canvas.releasePointerCapture(e.pointerId);
    } catch { /* ignore */ }
    if (this.activePointers.size < 2) {
      this.fpTwoFingerIds = null;
      this.twoFinger.reset();
    }
    if (this.activePointers.size === 0) {
      this.fpDragKind = null;
      this.fpOrbitPivot = null;
    } else if (this.activePointers.size === 1) {
      const remaining = this.activePointers.values().next().value;
      if (remaining) {
        this.fpLastX = remaining.x;
        this.fpLastY = remaining.y;
      }
      this.fpDragKind = null;
      this.fpOrbitPivot = null;
    }
    if (!this.leftButtonFree && this.doubleTapFlyEnabled) {
      const tap = this.doubleTap.onPointerUp(e.pointerId, e.clientX, e.clientY, performance.now());
      if (tap) {
        this.flyToScreenPoint(tap.x, tap.y);
      }
    }
  }

  private onNavPointerCancel(e: PointerEvent) {
    this.activePointers.delete(e.pointerId);
    if (this.activePointers.size < 2) {
      this.fpTwoFingerIds = null;
      this.twoFinger.reset();
    }
    if (this.activePointers.size === 0) {
      this.fpDragKind = null;
      this.fpOrbitPivot = null;
    }
    this.doubleTap.onPointerCancel(e.pointerId);
  }

  private onNavWheel(e: WheelEvent) {
    if (this.navigationMode !== 'first-person') return;
    e.preventDefault();
    this.cameraAnim = null;
    this.cancelActivePhotoOnInteraction();
    const scale = Math.max(1.5, Math.min(12, this.modelScale()));
    const step = -e.deltaY * 0.0018 * scale;
    this.dollyForward(step);
  }

  /** Shows the model. The first call frames it; later calls (edits) keep the camera. */
  setModel(m: ModelBuffers) {
    const g = this.geometry;
    g.setAttribute('position', new THREE.BufferAttribute(m.positions, 3));
    g.setAttribute('color', new THREE.BufferAttribute(m.colors, 3, true));
    const points = m.indices.length === 0;
    this.hasGeometry = m.positions.length > 0;
    if (points) {
      g.deleteAttribute('normal');
      g.setIndex(null);
    } else {
      g.setAttribute('normal', new THREE.BufferAttribute(m.normals, 3));
      g.setIndex(new THREE.BufferAttribute(m.indices, 1));
    }
    g.computeBoundingBox();
    g.computeBoundingSphere();
    if (!this.object || (this.object instanceof THREE.Points) !== points) {
      if (this.object) this.scene.remove(this.object);
      this.object = points ? new THREE.Points(g, this.dots) : new THREE.Mesh(g, this.surface);
      this.object.visible = this.modelVisible;
      if (this.object instanceof THREE.Mesh) {
        this.object.castShadow = true;
        this.object.receiveShadow = true;
      }
      this.scene.add(this.object);
    }
    if (!points && this.wireframeEnabled && !this.wireframeMesh) {
      this.wireframeMesh = new THREE.Mesh(g, this.wireframeMaterial);
      this.wireframeMesh.renderOrder = 1;
      this.scene.add(this.wireframeMesh);
    } else if (this.wireframeMesh) {
      this.wireframeMesh.visible = this.modelVisible && this.wireframeEnabled && !points && this.hasGeometry;
    }
    this.rebuildModelCadEdges();
    this.updateShadowRig();
    if (!this.home) {
      this.frame();
    } else if (this.hasGeometry && this.geometry.boundingSphere && this.geometry.boundingSphere.radius >= 1e-4) {
      this.configureCameraBounds(Math.max(this.geometry.boundingSphere.radius, 0.5));
    }
  }

  /** Shows or hides the editable mesh layer (while keeping LiDAR / photo overlays visible). */
  setModelVisible(visible: boolean) {
    this.modelVisible = visible;
    if (this.object) this.object.visible = visible;
    this.splatCloud.object.visible = visible;
    if (this.wireframeMesh) this.wireframeMesh.visible = visible && this.wireframeEnabled && this.hasGeometry;
    if (this.cadEdgeLines) this.cadEdgeLines.visible = visible && this.cadEdgesEnabled && this.hasGeometry;
    this.updateShadowRig();
  }

  /** Adds, replaces, or removes a LiDAR point cloud overlay layer in the same 3D space as the mesh. */
  setOverlayCloud(id: string, cloud: OverlayCloudData | null, style: OverlayCloudStyle = {}) {
    const existing = this.overlayClouds.get(id);
    if (existing) {
      this.overlayCloudGroup.remove(existing.points);
      existing.geometry.dispose();
      existing.material.dispose();
      this.overlayClouds.delete(id);
    }
    if (!cloud || cloud.positions.length === 0) return;
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', new THREE.BufferAttribute(cloud.positions, 3));
    g.setAttribute('color', new THREE.BufferAttribute(cloud.colors, 3, true));
    g.computeBoundingBox();
    g.computeBoundingSphere();
    const opacity = style.opacity ?? 0.9;
    const material = new THREE.PointsMaterial({
      vertexColors: true,
      sizeAttenuation: true,
      size: Math.max(this.dotSize, 0.012) * (style.pointSize ?? 1.2),
      transparent: opacity < 0.99,
      opacity,
      depthWrite: opacity >= 0.99,
    });
    const points = new THREE.Points(g, material);
    points.visible = style.visible ?? true;
    this.overlayCloudGroup.add(points);
    this.overlayClouds.set(id, { points, geometry: g, material });
    // If the editable mesh is empty, reframe onto the newly overlaid LiDAR cloud.
    if (!this.home && !this.hasGeometry && points.visible) this.frame();
  }

  /** Updates visibility, opacity, or point size for an existing LiDAR overlay layer. */
  setOverlayCloudStyle(id: string, style: OverlayCloudStyle) {
    const entry = this.overlayClouds.get(id);
    if (!entry) return;
    if (style.visible !== undefined) entry.points.visible = style.visible;
    if (style.opacity !== undefined) {
      entry.material.opacity = style.opacity;
      entry.material.transparent = style.opacity < 0.99;
      entry.material.depthWrite = style.opacity >= 0.99;
      entry.material.needsUpdate = true;
    }
    if (style.pointSize !== undefined) {
      entry.material.size = Math.max(this.dotSize, 0.012) * style.pointSize;
    }
  }

  /** Draws 3D camera frustums for posed photogrammetry photos in Brush Y-up OpenGL space. */
  setPhotoCameras(photos: readonly PhotoCameraSpec[], visible: boolean, activeId: string | null) {
    this.clearGroup(this.photoCameraGroup);
    this.photoCameraGroup.visible = visible && photos.length > 0;
    if (!visible || photos.length === 0) return;
    const accent = themeColor('--primary', 0xd97706);
    const muted = themeColor('--muted-foreground', 0x64748b);
    const frustumDepth = 0.22;
    for (const photo of photos) {
      const eye = new THREE.Vector3(...photo.eye);
      const fwd = new THREE.Vector3(...photo.forward).normalize();
      const upRaw = new THREE.Vector3(...photo.up).normalize();
      const right = new THREE.Vector3().crossVectors(fwd, upRaw);
      if (right.lengthSq() < 1e-6) continue;
      right.normalize();
      const up = new THREE.Vector3().crossVectors(right, fwd).normalize();

      const halfH = Math.tan(THREE.MathUtils.degToRad(photo.fov_deg) / 2) * frustumDepth;
      const aspect = photo.height > 0 ? photo.width / photo.height : 4 / 3;
      const halfW = halfH * aspect;
      const center = eye.clone().addScaledVector(fwd, frustumDepth);
      const tl = center.clone().addScaledVector(up, halfH).addScaledVector(right, -halfW);
      const tr = center.clone().addScaledVector(up, halfH).addScaledVector(right, halfW);
      const br = center.clone().addScaledVector(up, -halfH).addScaledVector(right, halfW);
      const bl = center.clone().addScaledVector(up, -halfH).addScaledVector(right, -halfW);
      const upTip = center.clone().addScaledVector(up, halfH * 1.35);

      const verts = [
        eye, tl, eye, tr, eye, br, eye, bl,
        tl, tr, tr, br, br, bl, bl, tl,
        tl, upTip, tr, upTip,
      ];
      const geo = new THREE.BufferGeometry().setFromPoints(verts);
      const isActive = photo.id === activeId;
      const mat = new THREE.LineBasicMaterial({
        color: isActive ? accent : muted,
        transparent: true,
        opacity: isActive ? 1 : 0.65,
      });
      this.photoCameraGroup.add(new THREE.LineSegments(geo, mat));
    }
  }

  /** Computes the Three.js vertical FOV so an object-contain photo overlay aligns 1:1 with the 3D view. */
  private applyPhotoFov(photo: PhotoCameraSpec) {
    const photoAspect = photo.height > 0 ? photo.width / photo.height : 4 / 3;
    const canvasAspect = this.camera.aspect || 1;
    let vFovRad = THREE.MathUtils.degToRad(photo.fov_deg);
    if (canvasAspect < photoAspect) {
      // Narrower viewport: photo fits width-wise, so vertical span grows proportionally.
      vFovRad = 2 * Math.atan(Math.tan(vFovRad / 2) * (photoAspect / canvasAspect));
    }
    this.camera.fov = THREE.MathUtils.radToDeg(vFovRad);
    this.camera.updateProjectionMatrix();
  }

  /** Aligns the 3D camera to a posed capture photo (like Blender's "Look through"). */
  lookThroughPhoto(photo: PhotoCameraSpec, onExit?: () => void) {
    if (!this.activePhoto) {
      this.savedFreeView = { view: this.getView(), fov: this.defaultFov };
    }
    this.cameraAnim = null;
    this.activePhoto = photo;
    this.onPhotoExit = onExit ?? null;
    const eye = new THREE.Vector3(...photo.eye);
    const fwd = new THREE.Vector3(...photo.forward).normalize();
    const upRaw = new THREE.Vector3(...photo.up).normalize();
    const right = new THREE.Vector3().crossVectors(fwd, upRaw);
    const up = right.lengthSq() > 1e-6 ? new THREE.Vector3().crossVectors(right.normalize(), fwd).normalize() : new THREE.Vector3(0, 1, 0);
    this.camera.position.copy(eye);
    this.camera.up.copy(up);
    this.controls.target.copy(eye).addScaledVector(fwd, 1.5);
    this.fpTargetDirty = true;
    this.applyPhotoFov(photo);
    this.camera.lookAt(this.controls.target);
    if (this.controls.enabled) this.controls.update();
  }

  /** Leaves photo camera view and restores the previous free-orbit camera. */
  exitPhotoView(restoreView = true) {
    this.activePhoto = null;
    this.onPhotoExit = null;
    this.camera.up.set(0, 1, 0);
    this.camera.fov = this.savedFreeView?.fov ?? this.defaultFov;
    this.camera.updateProjectionMatrix();
    if (restoreView && this.savedFreeView) {
      this.setView(this.savedFreeView.view);
    }
    this.savedFreeView = null;
  }

  /** The model's paint splats: 8 floats and 4 bytes each, straight from the engine. */
  setSplats(geo: Float32Array, colors: Uint8Array) {
    this.splatCloud.setData(geo, colors);
  }

  /** Points the camera at the whole model (or visible LiDAR overlays, or a cozy 6m room studio when empty) and makes that the home view. */
  frame() {
    this.cameraAnim = null;
    let sphere: THREE.Sphere | null = this.hasGeometry ? this.geometry.boundingSphere : null;
    if (!sphere || sphere.radius < 1e-4) {
      const box = new THREE.Box3();
      for (const entry of this.overlayClouds.values()) {
        if (entry.points.visible && entry.geometry.boundingBox) box.union(entry.geometry.boundingBox);
      }
      if (!box.isEmpty()) {
        sphere = new THREE.Sphere();
        box.getBoundingSphere(sphere);
      }
    }
    if (!sphere || sphere.radius < 1e-4) {
      const target: Vec3 = [0, 0.75, 0];
      const position: Vec3 = [5.8, 4.9, 6.8];
      this.home = { position, target };
      this.camera.near = 0.02;
      this.camera.far = 400;
      this.camera.updateProjectionMatrix();
      this.controls.minDistance = 0.25;
      this.controls.maxDistance = 85;
      this.dotSize = 0.015;
      this.setPointSize(1);
      this.setView(this.home);
      return;
    }
    const radius = Math.max(sphere.radius, 0.5);
    const distance = radius / Math.sin((this.camera.fov * Math.PI) / 360);
    const position = sphere.center.clone().add(new THREE.Vector3(0.58, 0.48, 0.68).normalize().multiplyScalar(distance * 0.95));
    this.home = { position: position.toArray() as Vec3, target: sphere.center.toArray() as Vec3 };
    this.configureCameraBounds(radius);
    this.setView(this.home);
  }

  private configureCameraBounds(radius: number) {
    this.camera.near = Math.max(0.005, radius / 1000);
    this.camera.far = Math.max(250, radius * 120);
    this.camera.updateProjectionMatrix();
    this.controls.minDistance = Math.max(0.05, radius / 200);
    this.controls.maxDistance = Math.max(50, radius * 14);
    this.dotSize = radius / 450;
    this.setPointSize(1);
  }

  /** Smoothly animates the camera to a named architectural preset. */
  setCameraPreset(preset: CameraPreset, floorY = 0) {
    const sphere = this.hasGeometry ? this.geometry.boundingSphere : null;
    const center = sphere && sphere.radius > 1e-4 ? sphere.center.clone() : new THREE.Vector3(0, floorY + 0.8, 0);
    const radius = sphere && sphere.radius > 1e-4 ? Math.max(sphere.radius, 2.2) : 4.2;
    const dist = Math.max(radius * 2.1, 4.8);
    let endTarget = center.clone();
    let endPos = center.clone();

    if (preset === 'iso') {
      endPos = center.clone().add(new THREE.Vector3(0.62, 0.54, 0.68).normalize().multiplyScalar(dist));
    } else if (preset === 'top') {
      endTarget = new THREE.Vector3(center.x, floorY, center.z);
      // Slight +z offset prevents OrbitControls gimbal lock at straight vertical polar angle.
      endPos = new THREE.Vector3(center.x, floorY + dist * 1.15, center.z + 0.08);
    } else if (preset === 'front') {
      endPos = new THREE.Vector3(center.x, Math.max(center.y, floorY + 1.4), center.z + dist);
    } else if (preset === 'side') {
      endPos = new THREE.Vector3(center.x + dist, Math.max(center.y, floorY + 1.4), center.z);
    } else if (preset === 'eye') {
      const eyeY = floorY + 1.62;
      endTarget = new THREE.Vector3(center.x, eyeY - 0.08, center.z);
      endPos = new THREE.Vector3(center.x, eyeY, center.z + Math.min(Math.max(radius * 0.9, 2.6), 5.5));
    }

    this.fpTargetDirty = false;
    this.cameraAnim = {
      startPos: this.camera.position.clone(),
      startTarget: this.controls.target.clone(),
      endPos,
      endTarget,
      startedAt: performance.now(),
      duration: 280,
    };
  }

  /** Moves both camera and target along the camera's ground-projected axes (Minecraft/Fortnite WASD glide). */
  panLocal(forward: number, right: number, up = 0) {
    this.cameraAnim = null;
    const fwd = new THREE.Vector3();
    this.camera.getWorldDirection(fwd);
    fwd.y = 0;
    if (fwd.lengthSq() < 1e-6) fwd.set(0, 0, -1);
    else fwd.normalize();
    const side = new THREE.Vector3().crossVectors(fwd, new THREE.Vector3(0, 1, 0)).normalize();
    const delta = new THREE.Vector3()
      .addScaledVector(fwd, forward)
      .addScaledVector(side, right)
      .add(new THREE.Vector3(0, up, 0));
    this.camera.position.add(delta);
    this.controls.target.add(delta);
    this.camera.lookAt(this.controls.target);
    if (this.controls.enabled) this.controls.update();
  }

  private stepCameraAnimation() {
    const anim = this.cameraAnim;
    if (!anim) return;
    const raw = Math.min(1, (performance.now() - anim.startedAt) / anim.duration);
    const t = 1 - Math.pow(1 - raw, 3);
    this.camera.position.lerpVectors(anim.startPos, anim.endPos, t);
    this.controls.target.lerpVectors(anim.startTarget, anim.endTarget, t);
    this.camera.lookAt(this.controls.target);
    if (raw >= 1) this.cameraAnim = null;
  }

  resetCamera() {
    if (this.home) this.setView(this.home);
  }

  /** Sets or clears the saved home/default view for this scene, optionally moving the camera there immediately. */
  setHomeView(view: CameraView | null, apply = false) {
    if (!view) {
      this.home = null;
      return;
    }
    this.home = { position: [...view.position], target: [...view.target] };
    if (apply) this.setView(this.home);
  }

  /** Returns the current home/default view if one is set. */
  getHomeView(): CameraView | null {
    return this.home ? { position: [...this.home.position], target: [...this.home.target] } : null;
  }

  getView(): CameraView {
    return { position: this.camera.position.toArray() as Vec3, target: this.controls.target.toArray() as Vec3 };
  }

  setView(view: CameraView) {
    this.cameraAnim = null;
    this.fpPendingDx = 0;
    this.fpPendingDy = 0;
    this.fpTargetDirty = false;
    this.camera.position.set(...view.position);
    this.controls.target.set(...view.target);
    this.camera.lookAt(this.controls.target);
    if (this.controls.enabled) this.controls.update();
  }

  /** Point size as a multiple of the default, for point clouds. */
  setPointSize(scale: number) {
    this.dots.size = this.dotSize * scale;
  }

  setAutoRotate(on: boolean) {
    this.controls.autoRotate = on;
  }

  /** Toggles flat-shaded vs smooth-shaded surface rendering. */
  setFlatShading(flat: boolean) {
    this.surface.flatShading = flat;
    this.surface.needsUpdate = true;
  }

  /** Toggles a subtle wireframe overlay on top of the shaded surface mesh. */
  setWireframe(on: boolean) {
    this.wireframeEnabled = on;
    if (on && !this.wireframeMesh) {
      this.wireframeMesh = new THREE.Mesh(this.geometry, this.wireframeMaterial);
      this.wireframeMesh.renderOrder = 1;
      this.scene.add(this.wireframeMesh);
    }
    if (this.wireframeMesh) {
      this.wireframeMesh.visible = on && this.hasGeometry && !(this.object instanceof THREE.Points);
    }
  }

  /** Returns the current on-device GPU capabilities, active render tier, lighting preset, and look state. */
  getRenderStatus(): RenderStatus {
    return {
      setting: this.qualitySetting,
      detectedTier: this.detectedTier,
      activeTier: this.activeTier,
      lightingPreset: this.lightingPreset,
      materialFinish: this.materialFinish,
      groundStyle: this.groundStyle,
      toneMapping: this.toneMappingMode,
      fogDensity: this.fogDensity,
      warmth: this.warmth,
      brightness: this.brightness,
      baseLightingEnabled: this.baseLightingEnabled,
      cadEdges: this.cadEdgesEnabled,
      gpuLabel: formatGpuLabel(this.gpuCaps.renderer),
      webgpuAvailable: this.gpuCaps.webgpuAvailable,
      autoDegraded: this.autoDegraded,
    };
  }

  /** Subscribes to render status updates (e.g. if `'auto'` quality adapts on device under sustained load). */
  onRenderStatusChange(listener: ((status: RenderStatus) => void) | null) {
    this.renderStatusListener = listener;
  }

  /** Sets on-device GPU lighting/shadow quality (`'auto'`, `'high'`, `'medium'`, or `'low'`). */
  setRenderQuality(setting: RenderQualitySetting): RenderStatus {
    this.qualitySetting = setting;
    this.autoDegraded = false;
    this.frameMonitor.reset();
    this.activeTier = setting === 'auto' ? this.detectedTier : setting;
    this.applyRenderTier(this.activeTier);
    this.applyLightingRig(this.lightingPreset);
    return this.emitRenderStatus();
  }

  /** Switches the real-time on-device lighting environment. */
  setLightingPreset(preset: LightingPreset): RenderStatus {
    this.lightingPreset = preset;
    this.applyRenderTier(this.activeTier);
    this.applyLightingRig(preset);
    return this.emitRenderStatus();
  }

  /** Sets the physical surface finish (`'original'`, `'matte'`, `'ceramic'`, `'satin-metal'`, `'glass'`). */
  setMaterialFinish(finish: MaterialFinish): RenderStatus {
    this.materialFinish = finish;
    this.applyLightingRig(this.lightingPreset);
    return this.emitRenderStatus();
  }

  /** Sets the procedural ground stage (`'shadow-catcher'`, `'studio-sweep'`, `'tiles'`, `'concrete'`, `'none'`). */
  setGroundStyle(style: GroundStyle): RenderStatus {
    this.groundStyle = style;
    this.updateShadowRig();
    return this.emitRenderStatus();
  }

  /** Sets the display tone mapper (`'agx'`, `'neutral'`, `'aces'`, `'standard'`). */
  setToneMapping(mode: ToneMappingMode): RenderStatus {
    this.toneMappingMode = mode;
    switch (mode) {
      case 'agx':
        this.renderer.toneMapping = THREE.AgXToneMapping;
        break;
      case 'neutral':
        this.renderer.toneMapping = THREE.NeutralToneMapping;
        break;
      case 'aces':
        this.renderer.toneMapping = THREE.ACESFilmicToneMapping;
        break;
      case 'standard':
        this.renderer.toneMapping = THREE.NoToneMapping;
        break;
    }
    return this.emitRenderStatus();
  }

  /** Sets atmospheric height/distance fog density (`0..1`). */
  setFogDensity(density: number): RenderStatus {
    this.fogDensity = Math.max(0, Math.min(1, Number.isFinite(density) ? density : 0));
    this.applyLightingRig(this.lightingPreset);
    return this.emitRenderStatus();
  }

  /** Shifts lighting warmth (`-1` cool .. `+1` warm). */
  setWarmth(warmth: number): RenderStatus {
    this.warmth = Math.max(-1, Math.min(1, Number.isFinite(warmth) ? warmth : 0));
    this.applyLightingRig(this.lightingPreset);
    return this.emitRenderStatus();
  }

  /** Scales viewport brightness (exposure multiplier, clamped to 0.1..2.5, default 1.0). */
  setBrightness(brightness: number): RenderStatus {
    this.brightness = Math.max(0.1, Math.min(2.5, Number.isFinite(brightness) ? brightness : 1));
    const cfg = resolveRenderTierConfig(this.activeTier);
    this.renderer.toneMappingExposure = cfg.exposure * this.brightness;
    return this.emitRenderStatus();
  }

  /** Enables or disables the built-in studio lighting rig (hemi, key, fill, rim, and IBL). */
  setBaseLightingEnabled(enabled: boolean): RenderStatus {
    this.baseLightingEnabled = enabled;
    this.applyRenderTier(this.activeTier);
    this.applyLightingRig(this.lightingPreset);
    return this.emitRenderStatus();
  }

  /** Shows or hides 3D helper markers for user-added lights. */
  setLightMarkersVisible(visible: boolean) {
    this.showLightMarkers = visible;
    for (const entry of this.customLights.values()) {
      entry.marker.visible = visible && entry.spec.enabled;
    }
  }

  /** Returns a snapshot of all user-added scene lights. */
  getLights(): SceneLightSpec[] {
    return Array.from(this.customLights.values(), ({ spec }) => ({
      ...spec,
      position: [...spec.position],
      ...(spec.target ? { target: [...spec.target] } : {}),
    }));
  }

  /** Adds a user-configurable point, spot, or directional light to the scene. */
  addLight(input: Partial<Omit<SceneLightSpec, 'id'>> = {}): SceneLightSpec {
    const kind: SceneLightKind = input.kind ?? 'point';
    const index = this.nextLightNumber++;
    const id = `light-${index}-${Math.random().toString(36).slice(2, 7)}`;
    const defaultPos: Vec3 = [
      Number(this.controls.target.x.toFixed(2)),
      Number((this.controls.target.y + 1.8).toFixed(2)),
      Number(this.controls.target.z.toFixed(2)),
    ];
    const defaultTarget: Vec3 = [
      Number(this.controls.target.x.toFixed(2)),
      Number(this.controls.target.y.toFixed(2)),
      Number(this.controls.target.z.toFixed(2)),
    ];
    const spec: SceneLightSpec = {
      id,
      name: input.name ?? `${kind === 'point' ? 'Point' : kind === 'spot' ? 'Spot' : 'Directional'} ${index}`,
      kind,
      color: input.color ?? '#fff5e4',
      intensity: input.intensity ?? (kind === 'directional' ? 1.0 : 2.2),
      position: input.position ? [...input.position] : defaultPos,
      ...(kind !== 'point' ? { target: input.target ? [...input.target] : defaultTarget } : {}),
      enabled: input.enabled ?? true,
    };

    let light: THREE.PointLight | THREE.SpotLight | THREE.DirectionalLight;
    let targetObj: THREE.Object3D | undefined;
    if (kind === 'spot') {
      const spot = new THREE.SpotLight(spec.color, spec.intensity, 0, Math.PI / 5, 0.35, 1.5);
      spot.target.position.set(...(spec.target ?? defaultTarget));
      this.scene.add(spot.target);
      targetObj = spot.target;
      light = spot;
    } else if (kind === 'directional') {
      const dir = new THREE.DirectionalLight(spec.color, spec.intensity);
      dir.target.position.set(...(spec.target ?? defaultTarget));
      this.scene.add(dir.target);
      targetObj = dir.target;
      light = dir;
    } else {
      light = new THREE.PointLight(spec.color, spec.intensity, 0, 1.5);
    }
    light.position.set(...spec.position);
    light.visible = spec.enabled;
    this.scene.add(light);

    const markerMat = new THREE.MeshBasicMaterial({ color: spec.color });
    const marker = new THREE.Mesh(new THREE.SphereGeometry(0.08, 12, 12), markerMat);
    marker.position.set(...spec.position);
    marker.visible = this.showLightMarkers && spec.enabled;
    this.scene.add(marker);

    this.customLights.set(id, { spec, light, target: targetObj, marker });
    return { ...spec, position: [...spec.position], ...(spec.target ? { target: [...spec.target] } : {}) };
  }

  /** Updates an existing user-added light's properties. */
  updateLight(id: string, patch: Partial<Omit<SceneLightSpec, 'id' | 'kind'>>): SceneLightSpec | null {
    const entry = this.customLights.get(id);
    if (!entry) return null;
    const { spec, light, target, marker } = entry;
    if (patch.name !== undefined) spec.name = patch.name;
    if (patch.color !== undefined) {
      spec.color = patch.color;
      light.color.set(patch.color);
      (marker.material as THREE.MeshBasicMaterial).color.set(patch.color);
    }
    if (patch.intensity !== undefined) {
      spec.intensity = Math.max(0, Math.min(20, patch.intensity));
      light.intensity = spec.intensity;
    }
    if (patch.position !== undefined) {
      spec.position = [...patch.position];
      light.position.set(...spec.position);
      marker.position.set(...spec.position);
    }
    if (patch.target !== undefined && target) {
      spec.target = [...patch.target];
      target.position.set(...spec.target);
      target.updateMatrixWorld();
    }
    if (patch.enabled !== undefined) {
      spec.enabled = patch.enabled;
      light.visible = patch.enabled;
      marker.visible = this.showLightMarkers && patch.enabled;
    }
    return { ...spec, position: [...spec.position], ...(spec.target ? { target: [...spec.target] } : {}) };
  }

  /** Removes a user-added light from the scene. */
  removeLight(id: string): boolean {
    const entry = this.customLights.get(id);
    if (!entry) return false;
    this.scene.remove(entry.light);
    entry.light.dispose();
    if (entry.target) this.scene.remove(entry.target);
    this.scene.remove(entry.marker);
    entry.marker.geometry.dispose();
    (entry.marker.material as THREE.Material).dispose();
    this.customLights.delete(id);
    return true;
  }

  /** Removes all user-added lights from the scene. */
  clearLights() {
    for (const id of Array.from(this.customLights.keys())) {
      this.removeLight(id);
    }
  }

  /** Toggles crisp angle-thresholded CAD crease edges on the model and placed objects (skipped on >150k-face scans). */
  setCadEdges(enabled: boolean): RenderStatus {
    this.cadEdgesEnabled = enabled;
    this.rebuildModelCadEdges();
    this.rebuildInstanceCadEdges();
    return this.emitRenderStatus();
  }

  private emitRenderStatus(): RenderStatus {
    const status = this.getRenderStatus();
    this.renderStatusListener?.(status);
    return status;
  }

  private applyRenderTier(tier: RenderTier) {
    const cfg = resolveRenderTierConfig(tier);
    const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
    this.renderer.setPixelRatio(Math.min(dpr, cfg.maxPixelRatio));
    this.renderer.toneMappingExposure = cfg.exposure * this.brightness;

    const prevShadowType = this.renderer.shadowMap.type;
    const nextShadowType = cfg.softShadows ? THREE.PCFSoftShadowMap : THREE.PCFShadowMap;
    this.renderer.shadowMap.enabled = cfg.shadows;
    this.renderer.shadowMap.type = nextShadowType;
    this.keyLight.castShadow = cfg.shadows && this.baseLightingEnabled;
    if (
      this.keyLight.shadow.mapSize.width !== cfg.shadowMapSize ||
      this.keyLight.shadow.mapSize.height !== cfg.shadowMapSize ||
      prevShadowType !== nextShadowType
    ) {
      this.keyLight.shadow.mapSize.set(cfg.shadowMapSize, cfg.shadowMapSize);
      this.keyLight.shadow.map?.dispose();
      this.keyLight.shadow.map = null;
    }

    const spec = resolveAmbienceSpec(this.lightingPreset);
    const fin = resolveMaterialFinishSpec(this.materialFinish);
    if (cfg.ibl && this.baseLightingEnabled) {
      let rt = this.envCache.get(this.lightingPreset);
      if (!rt) {
        rt = buildPresetEnvironment(this.renderer, spec);
        this.envCache.set(this.lightingPreset, rt);
      }
      this.scene.environment = rt.texture;
    } else {
      this.scene.environment = null;
    }
    this.surface.envMapIntensity = this.baseLightingEnabled ? cfg.envIntensity * spec.envIntensity * fin.envMul : 0;
    this.surface.needsUpdate = true;
    this.updateShadowRig();
  }

  private applyLightingRig(preset: LightingPreset) {
    const cfg = resolveRenderTierConfig(this.activeTier);
    const spec = resolveAmbienceSpec(preset);
    const fin = resolveMaterialFinishSpec(this.materialFinish);
    const tint = kelvinWarmthColor(this.warmth);
    const noIblBoost = cfg.ibl ? 1 : 1.3;

    this.hemiLight.visible = this.baseLightingEnabled;
    this.keyLight.visible = this.baseLightingEnabled;
    this.fillLight.visible = this.baseLightingEnabled;
    this.rimLight.visible = this.baseLightingEnabled;

    this.hemiLight.color.setHex(spec.hemiSky).multiply(tint.sky);
    this.hemiLight.groundColor.setHex(spec.hemiGround);
    this.hemiLight.intensity = spec.hemiIntensity * noIblBoost;

    this.keyLight.color.setHex(spec.keyColor).multiply(tint.key);
    this.keyLight.intensity = spec.keyIntensity;
    this.keyLightDir.set(...spec.sunDir).normalize();

    this.fillLight.color.setHex(spec.fillColor).multiply(tint.fill);
    this.fillLight.intensity = spec.fillIntensity;

    this.rimLight.color.setHex(spec.rimColor).multiply(tint.key);
    this.rimLight.intensity = spec.rimIntensity;

    this.surface.roughness = Math.max(0.04, Math.min(1.0, fin.roughness * spec.roughnessMul));
    this.surface.metalness = Math.max(0.0, Math.min(1.0, fin.metalness + spec.metalnessAdd));
    this.surface.clearcoat = Math.max(0.0, Math.min(1.0, fin.clearcoat + (this.materialFinish === 'original' ? spec.clearcoatBoost : 0)));
    this.surface.clearcoatRoughness = fin.clearcoatRoughness;
    this.surface.sheen = fin.sheen;
    this.surface.ior = fin.ior;
    this.surface.opacity = fin.opacity;
    this.surface.transparent = fin.opacity < 0.99;
    this.surface.depthWrite = fin.opacity >= 0.99;
    this.surface.envMapIntensity = this.baseLightingEnabled ? cfg.envIntensity * spec.envIntensity * fin.envMul : 0;
    this.surface.needsUpdate = true;

    const bg = this.scene.background instanceof THREE.Color ? this.scene.background : new THREE.Color(0xeef0f7);
    this.skyDome.update(spec, bg, this.warmth, this.baseLightingEnabled && !this.activePhoto, this.activeTier);

    if (this.fogDensity > 0.002) {
      const fogCol = new THREE.Color(spec.fogColor).multiply(tint.sky);
      this.scene.fog = new THREE.FogExp2(fogCol.getHex(), this.fogDensity * 0.045);
    } else {
      this.scene.fog = null;
    }

    this.updateShadowRig();
  }

  private updateShadowRig() {
    const cfg = resolveRenderTierConfig(this.activeTier);
    const spec = resolveAmbienceSpec(this.lightingPreset);
    const box = new THREE.Box3();
    if (this.object instanceof THREE.Mesh && this.object.visible && this.hasGeometry && this.geometry.boundingBox) {
      box.union(this.geometry.boundingBox);
    }
    if (this.instances.children.length > 0) {
      this.instances.updateMatrixWorld(true);
      box.expandByObject(this.instances);
    }
    const sphere = new THREE.Sphere();
    if (box.isEmpty()) {
      sphere.set(new THREE.Vector3(0, this.gridOptions.y + 0.75, 0), 4.5);
    } else {
      box.getBoundingSphere(sphere);
    }
    const r = Math.max(sphere.radius, 0.6);
    const dist = r * 2.8 + 4;
    this.keyLight.target.position.copy(sphere.center);
    this.keyLight.position.copy(sphere.center).addScaledVector(this.keyLightDir, dist);
    this.keyLight.target.updateMatrixWorld();

    const half = r * 1.45 + 0.5;
    const cam = this.keyLight.shadow.camera;
    cam.left = -half;
    cam.right = half;
    cam.top = half;
    cam.bottom = -half;
    cam.near = 0.25;
    cam.far = r * 7.5 + 14;
    cam.updateProjectionMatrix();
    this.keyLight.shadow.bias = -0.00035;
    this.keyLight.shadow.normalBias = Math.max(0.012, Math.min(0.08, r * 0.006));

    const catcherY = box.isEmpty() ? this.gridOptions.y : Math.min(this.gridOptions.y, box.min.y);
    const span = Math.max(24, r * 6);
    const activeShadows = cfg.groundShadowCatcher && !box.isEmpty();
    this.groundStage.update(this.groundStyle, spec, sphere.center, catcherY, span, activeShadows);
  }

  private rebuildModelCadEdges() {
    if (this.cadEdgeLines) {
      this.scene.remove(this.cadEdgeLines);
      this.cadEdgeLines.geometry.dispose();
      this.cadEdgeLines = null;
    }
    if (!this.cadEdgesEnabled || !this.hasGeometry || !(this.object instanceof THREE.Mesh)) return;
    const triCount = (this.geometry.index ? this.geometry.index.count : this.geometry.attributes.position?.count ?? 0) / 3;
    if (triCount <= 0 || triCount > 150_000) return;
    const edgeGeo = new THREE.EdgesGeometry(this.geometry, 26);
    this.cadEdgeLines = new THREE.LineSegments(edgeGeo, this.cadEdgeMaterial);
    this.cadEdgeLines.visible = this.modelVisible;
    this.cadEdgeLines.renderOrder = 2;
    this.scene.add(this.cadEdgeLines);
  }

  private rebuildInstanceCadEdges() {
    while (this.instanceCadEdges.children.length) {
      const child = this.instanceCadEdges.children[0];
      this.instanceCadEdges.remove(child);
      if (child instanceof THREE.LineSegments) child.geometry.dispose();
    }
    if (!this.cadEdgesEnabled || this.instanceList.length === 0) return;
    const edgeCache = new Map<string, THREE.EdgesGeometry | null>();
    for (const item of this.instanceList) {
      const geo = this.objects.get(item.object);
      if (!geo) continue;
      let edgeGeo = edgeCache.get(item.object);
      if (edgeGeo === undefined) {
        const triCount = (geo.index ? geo.index.count : geo.attributes.position?.count ?? 0) / 3;
        edgeGeo = triCount > 0 && triCount <= 60_000 ? new THREE.EdgesGeometry(geo, 26) : null;
        edgeCache.set(item.object, edgeGeo);
      }
      if (!edgeGeo) continue;
      const lines = new THREE.LineSegments(edgeGeo.clone(), this.cadEdgeMaterial);
      lines.matrixAutoUpdate = false;
      lines.matrix.fromArray(item.matrix);
      lines.renderOrder = 2;
      this.instanceCadEdges.add(lines);
    }
    for (const cached of edgeCache.values()) cached?.dispose();
    this.instanceCadEdges.updateMatrixWorld(true);
  }

  /** Shows or updates the architectural floor grid at the active story elevation. */
  setGrid(options: GridOptions) {
    this.gridOptions = {
      visible: options.visible,
      y: options.y ?? this.gridOptions.y,
      cell: options.cell ?? this.gridOptions.cell,
      extent: options.extent ?? this.gridOptions.extent,
    };
    this.gridGroup.visible = this.gridOptions.visible;
    this.rebuildGrid();
    this.updateShadowRig();
  }

  private rebuildGrid() {
    this.clearGroup(this.gridGroup);
    if (!this.gridOptions.visible) return;
    const { y, cell, extent } = this.gridOptions;
    const dark = document.documentElement.classList.contains('dark');
    const majorColor = dark ? 0x3b4258 : 0xb8c0d4;
    const minorColor = dark ? 0x222738 : 0xdbe0ec;
    const axisXColor = dark ? 0xef4444 : 0xdc2626;
    const axisZColor = dark ? 0x3b82f6 : 0x2563eb;

    const half = Math.max(4, Math.round(extent / 2));
    const step = Math.max(0.1, cell);
    const minorPts: number[] = [];
    const majorPts: number[] = [];
    const count = Math.round(half / step);
    const span = count * step;
    for (let i = -count; i <= count; i++) {
      const coord = Math.round(i * step * 1000) / 1000;
      if (Math.abs(coord) < 1e-4) continue;
      const isMajor = Math.abs(coord - Math.round(coord)) < 1e-3;
      const target = isMajor ? majorPts : minorPts;
      target.push(coord, 0, -span, coord, 0, span);
      target.push(-span, 0, coord, span, 0, coord);
    }

    if (minorPts.length) {
      const geo = new THREE.BufferGeometry();
      geo.setAttribute('position', new THREE.Float32BufferAttribute(minorPts, 3));
      this.gridGroup.add(new THREE.LineSegments(geo, new THREE.LineBasicMaterial({ color: minorColor, transparent: true, opacity: dark ? 0.55 : 0.7 })));
    }
    if (majorPts.length) {
      const geo = new THREE.BufferGeometry();
      geo.setAttribute('position', new THREE.Float32BufferAttribute(majorPts, 3));
      this.gridGroup.add(new THREE.LineSegments(geo, new THREE.LineBasicMaterial({ color: majorColor, transparent: true, opacity: dark ? 0.72 : 0.85 })));
    }
    // Subtle origin X and Z axis guides so orientation is always intuitive.
    const xGeo = new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(-span, 0.002, 0), new THREE.Vector3(span, 0.002, 0)]);
    const zGeo = new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(0, 0.002, -span), new THREE.Vector3(0, 0.002, span)]);
    this.gridGroup.add(new THREE.Line(xGeo, new THREE.LineBasicMaterial({ color: axisXColor, transparent: true, opacity: 0.4 })));
    this.gridGroup.add(new THREE.Line(zGeo, new THREE.LineBasicMaterial({ color: axisZColor, transparent: true, opacity: 0.4 })));
    this.gridGroup.position.set(0, y - 0.002, 0);
  }

  /** Draws a glowing room floorplan outline while the user clicks out polygon corners. */
  setPlanPreview(points: Vec3[], cursor: Vec3 | null) {
    this.clearGroup(this.planGroup);
    const list = cursor ? [...points, cursor] : [...points];
    if (!list.length) return;
    const lift = 0.025;
    const vecs = list.map((p) => new THREE.Vector3(p[0], p[1] + lift, p[2]));
    if (vecs.length >= 2) {
      const loop = points.length >= 3 ? [...vecs, vecs[0]] : vecs;
      const lineGeo = new THREE.BufferGeometry().setFromPoints(loop);
      const line = new THREE.Line(lineGeo, this.planLineMaterial);
      line.renderOrder = 4;
      this.planGroup.add(line);
    }
    // Corner dots so clicking the start corner to close feels tactile.
    for (let i = 0; i < points.length; i++) {
      const dot = new THREE.Mesh(new THREE.SphereGeometry(i === 0 ? 0.09 : 0.065, 16, 12), this.planDotMaterial);
      dot.position.set(points[i][0], points[i][1] + lift, points[i][2]);
      dot.renderOrder = 5;
      this.planGroup.add(dot);
    }
    if (list.length >= 3) {
      const shape = new THREE.Shape(list.map((p) => new THREE.Vector2(p[0], -p[2])));
      const geo = new THREE.ShapeGeometry(shape);
      geo.rotateX(-Math.PI / 2);
      const fill = new THREE.Mesh(geo, this.planFillMaterial);
      fill.position.y = list[0][1] + 0.012;
      fill.renderOrder = 2;
      this.planGroup.add(fill);
    }
  }

  /** Draws a 3D point-to-point distance line with endpoint markers while measuring. */
  setMeasureLine(start: Vec3 | null, end: Vec3 | null, preview = false) {
    this.clearGroup(this.measureGroup);
    if (!start) return;
    const opacity = preview ? 0.8 : 1;
    this.measureLineMaterial.opacity = opacity;
    this.measureDotMaterial.opacity = opacity;

    const a = new THREE.Vector3(start[0], start[1], start[2]);
    const scale = this.modelScale();
    const dotRadius = Math.max(0.014, Math.min(0.065, scale * 0.011));
    const tubeRadius = Math.max(0.004, dotRadius * 0.28);

    const startDot = new THREE.Mesh(new THREE.SphereGeometry(dotRadius, 16, 12), this.measureDotMaterial);
    startDot.position.copy(a);
    startDot.renderOrder = 7;
    this.measureGroup.add(startDot);

    if (!end) return;
    const b = new THREE.Vector3(end[0], end[1], end[2]);
    const endDot = new THREE.Mesh(new THREE.SphereGeometry(dotRadius, 16, 12), this.measureDotMaterial);
    endDot.position.copy(b);
    endDot.renderOrder = 7;
    this.measureGroup.add(endDot);

    const delta = new THREE.Vector3().subVectors(b, a);
    const len = delta.length();
    if (len > 1e-5) {
      const lineGeo = new THREE.BufferGeometry().setFromPoints([a, b]);
      const line = new THREE.Line(lineGeo, this.measureLineMaterial);
      line.renderOrder = 6;
      this.measureGroup.add(line);

      const tubeGeo = new THREE.CylinderGeometry(tubeRadius, tubeRadius, len, 10, 1);
      const tube = new THREE.Mesh(tubeGeo, this.measureDotMaterial);
      tube.position.copy(a).addScaledVector(delta, 0.5);
      tube.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), delta.clone().divideScalar(len));
      tube.renderOrder = 6;
      this.measureGroup.add(tube);
    }
  }

  private clearGroup(group: THREE.Group) {
    while (group.children.length) {
      const child = group.children[0];
      group.remove(child);
      if ('geometry' in child && child.geometry instanceof THREE.BufferGeometry) child.geometry.dispose();
      if (
        'material' in child &&
        child.material instanceof THREE.Material &&
        child.material !== this.planLineMaterial &&
        child.material !== this.planDotMaterial &&
        child.material !== this.planFillMaterial &&
        child.material !== this.measureLineMaterial &&
        child.material !== this.measureDotMaterial
      ) {
        child.material.dispose();
      }
    }
  }

  /** Sets whether the placement preview represents adding geometry or carving a cutout. */
  setGhostTone(tone: 'build' | 'carve') {
    this.ghostTone = tone;
    const primary = themeColor('--primary', 0x007a52);
    const destructive = themeColor('--destructive', 0xdc2626);
    this.ghostMaterial.color.copy(tone === 'carve' ? destructive : primary);
    this.ghostMaterial.opacity = tone === 'carve' ? 0.45 : 0.38;
  }

  refreshTheme() {
    this.scene.background = themeColor('--background', 0xeef0f7);
    const primary = themeColor('--primary', 0x007a52);
    const fg = themeColor('--foreground', 0x111827);
    this.setGhostTone(this.ghostTone);
    this.selectionMaterial.color.copy(primary);
    this.groupMaterial.color.copy(primary);
    this.planLineMaterial.color.copy(primary);
    this.planDotMaterial.color.copy(primary);
    this.planFillMaterial.color.copy(primary);
    this.flyMarkerMaterial.color.copy(primary);
    this.wireframeMaterial.color.copy(fg);
    this.cadEdgeMaterial.color.copy(fg);
    this.cadEdgeMaterial.opacity = document.documentElement.classList.contains('dark') ? 0.34 : 0.28;
    const bg = this.scene.background instanceof THREE.Color ? this.scene.background : new THREE.Color(0xeef0f7);
    this.skyDome.update(
      resolveAmbienceSpec(this.lightingPreset),
      bg,
      this.warmth,
      this.baseLightingEnabled && !this.activePhoto,
      this.activeTier,
    );
    this.rebuildGrid();
  }

  /** Renders synchronously and captures a crisp PNG snapshot of the current viewport. */
  captureScreenshot(): string {
    const prevGrid = this.gridGroup.visible;
    const prevGhost = this.ghost.visible;
    const prevCursor = this.cursor.visible;
    this.ghost.visible = false;
    this.cursor.visible = false;
    this.renderer.render(this.scene, this.camera);
    const dataUrl = this.renderer.domElement.toDataURL('image/png');
    this.gridGroup.visible = prevGrid;
    this.ghost.visible = prevGhost;
    this.cursor.visible = prevCursor;
    return dataUrl;
  }

  /** Supplies or refreshes an object's geometry: every instance of it shows the new one. */
  setObject(key: string, m: ModelBuffers) {
    const old = this.objects.get(key);
    this.objects.set(key, buffersGeometry(m));
    this.setInstances(this.instanceList);
    old?.dispose();
  }

  hasObject(key: string) {
    return this.objects.has(key);
  }

  /** Shows these placed instances (objects not supplied yet are skipped until they are). */
  setInstances(list: InstanceView[]) {
    this.instanceList = list;
    this.instances.clear();
    for (const i of list) {
      const g = this.objects.get(i.object);
      if (!g) continue;
      const mesh = new THREE.Mesh(g, this.surface);
      mesh.castShadow = true;
      mesh.receiveShadow = true;
      mesh.matrixAutoUpdate = false;
      mesh.matrix.fromArray(i.matrix);
      mesh.name = i.id;
      this.instances.add(mesh);
    }
    this.instances.updateMatrixWorld(true);
    this.rebuildInstanceCadEdges();
    this.updateShadowRig();
    this.showSelection(this.selected);
  }

  /** Outlines placed instances (one, several, or none). Several also get a dashed box around the whole group. */
  showSelection(ids: string | readonly string[] | null) {
    this.selected = ids == null ? [] : typeof ids === 'string' ? [ids] : [...ids];
    for (const child of [...this.selection.children]) {
      (child as THREE.LineSegments).geometry.dispose();
      this.selection.remove(child);
    }
    const all = new THREE.Box3();
    let count = 0;
    for (const id of this.selected) {
      const mesh = this.instances.getObjectByName(id);
      if (!mesh) continue;
      const helper = new THREE.BoxHelper(mesh);
      (helper.material as THREE.Material).dispose();
      helper.material = this.selectionMaterial;
      helper.renderOrder = 3;
      this.selection.add(helper);
      all.expandByObject(mesh);
      count++;
    }
    if (count > 0 && !all.isEmpty()) {
      const center = all.getCenter(new THREE.Vector3());
      this.gizmoCenter = [center.x, center.y, center.z];
      this.gizmo.position.copy(center);
      this.gizmo.scale.setScalar(Math.max(0.25, all.getSize(new THREE.Vector3()).length() * 0.6));
    } else {
      this.gizmoCenter = null;
    }
    this.gizmo.visible = this.gizmoEnabled && this.gizmoCenter !== null;
    if (count > 1 && !all.isEmpty()) {
      all.expandByScalar(all.getSize(new THREE.Vector3()).length() * 0.02);
      const box = new THREE.Box3Helper(all);
      (box.material as THREE.Material).dispose();
      box.material = this.groupMaterial;
      box.computeLineDistances();
      box.renderOrder = 3;
      this.selection.add(box);
    }
  }

  /** Shows (or hides) the rotate rings around the current selection. */
  setRotateGizmo(enabled: boolean) {
    this.gizmoEnabled = enabled;
    this.gizmo.visible = enabled && this.gizmoCenter !== null;
  }

  /** The centre of the selection, where the rotate rings sit, or null with nothing selected. */
  selectionCenter(): Vec3 | null {
    return this.gizmoCenter;
  }

  /** Which rotate ring is under a pointer position: 'y' turns about the vertical, 'x' and 'z' tilt. */
  pickGizmo(clientX: number, clientY: number): 'x' | 'y' | 'z' | null {
    if (!this.gizmo.visible) return null;
    const r = this.canvas.getBoundingClientRect();
    const ndc = new THREE.Vector2(((clientX - r.left) / r.width) * 2 - 1, -((clientY - r.top) / r.height) * 2 + 1);
    const caster = new THREE.Raycaster();
    caster.setFromCamera(ndc, this.camera);
    this.gizmo.updateMatrixWorld(true);
    const hit = caster.intersectObjects(Object.values(this.gizmoRings).map((g) => g.hit), false)[0];
    return (hit?.object.userData.axis as 'x' | 'y' | 'z' | undefined) ?? null;
  }

  /** Brightens one ring (hovered or being dragged) and dims the others, or shows all evenly. */
  highlightGizmo(axis: 'x' | 'y' | 'z' | null) {
    for (const [a, g] of Object.entries(this.gizmoRings)) {
      g.material.opacity = axis === null ? 0.85 : a === axis ? 1 : 0.25;
    }
  }

  /**
   * Placed instances whose on-screen centre lies inside a rectangle given in client (page) pixels: what a box-select
   * drag picks up.
   */
  instancesInRect(x0: number, y0: number, x1: number, y1: number): string[] {
    const r = this.canvas.getBoundingClientRect();
    const [lx, hx] = [Math.min(x0, x1), Math.max(x0, x1)];
    const [ly, hy] = [Math.min(y0, y1), Math.max(y0, y1)];
    const out: string[] = [];
    const box = new THREE.Box3();
    const c = new THREE.Vector3();
    for (const mesh of this.instances.children) {
      box.setFromObject(mesh);
      if (box.isEmpty()) continue;
      box.getCenter(c).project(this.camera);
      if (c.z < -1 || c.z > 1) continue; // behind the camera or past the far plane
      const sx = r.left + ((c.x + 1) / 2) * r.width;
      const sy = r.top + ((1 - c.y) / 2) * r.height;
      if (sx >= lx && sx <= hx && sy >= ly && sy <= hy) out.push(mesh.name);
    }
    return out;
  }

  /** The see-through preview of what a click would place, or hidden. */
  showGhost(g: Ghost | null) {
    if (!g) { this.ghost.visible = false; return; }
    if (g.matrix === undefined) {
      const geo = new THREE.BufferGeometry();
      geo.setAttribute('position', new THREE.BufferAttribute(g.buffers.positions, 3));
      geo.setIndex(new THREE.BufferAttribute(g.buffers.indices, 1));
      this.setGhostGeometry(geo, geo);
      this.ghost.matrix.identity();
    } else {
      const geo = this.objects.get(g.object);
      if (!geo) { this.ghost.visible = false; return; }
      this.setGhostGeometry(geo, null);
      this.ghost.matrix.fromArray(g.matrix);
    }
    this.ghost.matrixWorld.copy(this.ghost.matrix);
    this.ghost.visible = true;
  }

  private setGhostGeometry(geo: THREE.BufferGeometry, owned: THREE.BufferGeometry | null) {
    if (this.ghost.geometry !== geo) {
      this.ghost.geometry = geo;
      this.ghostOwned?.dispose();
      this.ghostOwned = owned;
    }
  }

  /** The ray under a pointer position, in world space. */
  ray(clientX: number, clientY: number): { origin: Vec3; dir: Vec3 } {
    const r = this.canvas.getBoundingClientRect();
    const ndc = new THREE.Vector2(((clientX - r.left) / r.width) * 2 - 1, -((clientY - r.top) / r.height) * 2 + 1);
    const caster = new THREE.Raycaster();
    caster.setFromCamera(ndc, this.camera);
    return { origin: caster.ray.origin.toArray() as Vec3, dir: caster.ray.direction.toArray() as Vec3 };
  }

  /** The brush outline lying on the surface, or hidden. */
  showCursor(at: { point: Vec3; normal: Vec3 } | null, radius = 0) {
    this.cursor.visible = !!at;
    if (!at) return;
    this.cursor.position.set(...at.point);
    this.cursor.lookAt(new THREE.Vector3(...at.point).add(new THREE.Vector3(...at.normal)));
    this.cursor.scale.setScalar(radius);
  }

  /** A length that looks the same on screen whatever the model's size: a fraction of its bounding radius. */
  modelScale(): number {
    return this.hasGeometry ? Math.max(this.geometry.boundingSphere?.radius ?? 1, 0.5) : 3;
  }

  private resize() {
    const w = this.host.clientWidth || 1;
    const h = this.host.clientHeight || 1;
    this.renderer.setSize(w, h, false);
    this.camera.aspect = w / h;
    if (this.activePhoto) this.applyPhotoFov(this.activePhoto);
    else this.camera.updateProjectionMatrix();
  }

  dispose() {
    this.canvas.removeEventListener('pointerdown', this.boundNavPointerDown);
    this.canvas.removeEventListener('pointermove', this.boundNavPointerMove);
    this.canvas.removeEventListener('pointerup', this.boundNavPointerUp);
    this.canvas.removeEventListener('pointercancel', this.boundNavPointerCancel);
    this.canvas.removeEventListener('wheel', this.boundNavWheel);
    this.resizer.disconnect();
    this.renderer.setAnimationLoop(null);
    this.controls.dispose();
    this.flyMarker.geometry.dispose();
    this.flyMarkerMaterial.dispose();
    this.skyDome.dispose();
    this.groundStage.dispose();
    for (const rt of this.envCache.values()) rt.dispose();
    this.envCache.clear();
    this.clearLights();
    this.keyLight.shadow.map?.dispose();
    if (this.cadEdgeLines) {
      this.cadEdgeLines.geometry.dispose();
      this.cadEdgeLines = null;
    }
    while (this.instanceCadEdges.children.length) {
      const child = this.instanceCadEdges.children[0];
      this.instanceCadEdges.remove(child);
      if (child instanceof THREE.LineSegments) child.geometry.dispose();
    }
    this.cadEdgeMaterial.dispose();
    this.geometry.dispose();
    this.splatCloud.dispose();
    for (const entry of this.overlayClouds.values()) {
      entry.geometry.dispose();
      entry.material.dispose();
    }
    this.overlayClouds.clear();
    this.clearGroup(this.photoCameraGroup);
    this.clearGroup(this.gridGroup);
    this.clearGroup(this.planGroup);
    this.planLineMaterial.dispose();
    this.planDotMaterial.dispose();
    this.planFillMaterial.dispose();
    this.clearGroup(this.measureGroup);
    this.measureLineMaterial.dispose();
    this.measureDotMaterial.dispose();
    this.wireframeMaterial.dispose();
    for (const g of this.objects.values()) g.dispose();
    this.ghostOwned?.dispose();
    this.ghostMaterial.dispose();
    this.showSelection(null);
    this.selectionMaterial.dispose();
    this.groupMaterial.dispose();
    const disposed = new Set<{ dispose: () => void }>();
    for (const g of Object.values(this.gizmoRings)) {
      for (const d of [g.ring.geometry, g.hit.geometry, g.material, g.hit.material as THREE.Material]) disposed.add(d);
    }
    for (const d of disposed) d.dispose();
    this.surface.dispose();
    this.dots.dispose();
    this.renderer.dispose();
    this.renderer.forceContextLoss();
    this.canvas.remove();
  }
}
