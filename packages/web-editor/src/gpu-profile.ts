/**
 * On-device GPU capability probing and adaptive edge-compute render tiering.
 *
 * Scales real-time GPU lighting (soft shadows, procedural studio IBL via PMREM,
 * tone mapping, ground shadow catcher, and pixel ratio) to match the host device —
 * unleashing discrete GPUs (RTX, Radeon RX, Apple Silicon Pro/Max) while staying
 * fast and battery-friendly on phones, tablets, and software renderers.
 */

export type RenderTier = 'low' | 'medium' | 'high';
export type RenderQualitySetting = 'auto' | RenderTier;
export type LightingPreset =
  | 'studio'
  | 'daylight'
  | 'golden-hour'
  | 'overcast'
  | 'dusk'
  | 'night'
  | 'warm-interior'
  | 'clay-cad';
export type MaterialFinish = 'original' | 'matte' | 'ceramic' | 'satin-metal' | 'glass';
export type GroundStyle = 'shadow-catcher' | 'studio-sweep' | 'tiles' | 'concrete' | 'none';
export type ToneMappingMode = 'agx' | 'neutral' | 'aces' | 'standard';

export interface GpuCapabilities {
  renderer: string;
  vendor: string;
  maxTextureSize: number;
  maxSamples: number;
  webgpuAvailable: boolean;
  hardwareConcurrency: number;
  deviceMemoryGb: number | null;
  devicePixelRatio: number;
}

export interface RenderTierConfig {
  tier: RenderTier;
  shadows: boolean;
  shadowMapSize: number;
  softShadows: boolean;
  ibl: boolean;
  envIntensity: number;
  groundShadowCatcher: boolean;
  maxPixelRatio: number;
  exposure: number;
}

export interface RenderStatus {
  setting: RenderQualitySetting;
  detectedTier: RenderTier;
  activeTier: RenderTier;
  lightingPreset: LightingPreset;
  materialFinish: MaterialFinish;
  groundStyle: GroundStyle;
  toneMapping: ToneMappingMode;
  fogDensity: number;
  warmth: number;
  brightness: number;
  baseLightingEnabled: boolean;
  cadEdges: boolean;
  gpuLabel: string;
  webgpuAvailable: boolean;
  autoDegraded: boolean;
}

const SOFTWARE_RENDERER_RE = /swiftshader|llvmpipe|softpipe|software|microsoft basic render|mesa offscreen|subzero/i;
const HIGH_TIER_GPU_RE =
  /\b(rtx|gtx\s*(16|20|1070|1080|980)|radeon\s*(rx|pro|vii)|rx\s*[5-9]\d{3}|intel.*arc\s*[ab]\d|quadro|tesla|l40|a[456]000|apple\s*m[1-9]\s*(pro|max|ultra)|apple\s*m[3-9]\b)/i;
const LOW_TIER_GPU_RE = /\b(mali-4|mali-t|adreno\s*[2345]\d\d|powervr|intel.*hd graphics\s*[2345]\d\d\d|uhd graphics\s*60\d)\b/i;

/** Extracts a concise human-readable GPU name from raw WebGL / ANGLE renderer strings. */
export function formatGpuLabel(renderer: string): string {
  const trimmed = renderer.trim();
  if (!trimmed) return 'On-device GPU';
  const angleMatch = trimmed.match(/^ANGLE\s*\(([^,]+),\s*([^,(]+)/i);
  if (angleMatch) {
    return angleMatch[2].trim().replace(/\s+Direct3D.*$/i, '').replace(/\s+OpenGL.*$/i, '').replace(/\s+Vulkan.*$/i, '');
  }
  return trimmed.replace(/\s+\(0x[0-9a-f]+\)/gi, '').slice(0, 48);
}

/** Classifies a device's GPU & system capabilities into a safe real-time rendering tier. */
export function classifyGpuTier(caps: GpuCapabilities): RenderTier {
  if (SOFTWARE_RENDERER_RE.test(caps.renderer)) return 'low';
  if (caps.maxTextureSize > 0 && caps.maxTextureSize < 4096) return 'low';
  if (caps.deviceMemoryGb !== null && caps.deviceMemoryGb <= 2) return 'low';
  if (LOW_TIER_GPU_RE.test(caps.renderer)) return 'low';

  if (HIGH_TIER_GPU_RE.test(caps.renderer) && (caps.maxTextureSize === 0 || caps.maxTextureSize >= 8192)) {
    return 'high';
  }
  // Privacy-masked browsers (e.g. Firefox/Safari on desktop) hide GPU model names; infer high tier
  // when WebGPU, large textures, and desktop CPU/memory are all present.
  if (
    caps.webgpuAvailable &&
    caps.maxTextureSize >= 8192 &&
    caps.hardwareConcurrency >= 8 &&
    (caps.deviceMemoryGb === null || caps.deviceMemoryGb >= 8)
  ) {
    return 'high';
  }
  return 'medium';
}

/** Returns the concrete WebGL lighting, shadow, IBL, and pixel-ratio budget for a tier. */
export function resolveRenderTierConfig(tier: RenderTier): RenderTierConfig {
  switch (tier) {
    case 'high':
      return {
        tier: 'high',
        shadows: true,
        shadowMapSize: 2048,
        softShadows: true,
        ibl: true,
        envIntensity: 0.42,
        groundShadowCatcher: true,
        maxPixelRatio: 2,
        exposure: 0.86,
      };
    case 'medium':
      return {
        tier: 'medium',
        shadows: true,
        shadowMapSize: 1024,
        softShadows: false,
        ibl: true,
        envIntensity: 0.34,
        groundShadowCatcher: true,
        maxPixelRatio: 1.5,
        exposure: 0.84,
      };
    case 'low':
      return {
        tier: 'low',
        shadows: false,
        shadowMapSize: 512,
        softShadows: false,
        ibl: false,
        envIntensity: 0,
        groundShadowCatcher: false,
        maxPixelRatio: 1,
        exposure: 0.82,
      };
  }
}

/** Steps a render tier down by one level when sustained frame times exceed the interactive budget. */
export function stepDownTier(tier: RenderTier): RenderTier {
  if (tier === 'high') return 'medium';
  return 'low';
}

/** Probes WebGL2 + browser navigator capabilities from a live WebGLRenderingContext. */
export function probeGpuCapabilities(gl: WebGLRenderingContext | WebGL2RenderingContext): GpuCapabilities {
  let renderer = '';
  let vendor = '';
  try {
    const dbg = gl.getExtension('WEBGL_debug_renderer_info');
    if (dbg) {
      renderer = String(gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) ?? '');
      vendor = String(gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL) ?? '');
    }
    if (!renderer) renderer = String(gl.getParameter(gl.RENDERER) ?? '');
    if (!vendor) vendor = String(gl.getParameter(gl.VENDOR) ?? '');
  } catch {
    // Ignore restricted WebGL parameter queries.
  }

  let maxTextureSize = 4096;
  let maxSamples = 0;
  try {
    maxTextureSize = Number(gl.getParameter(gl.MAX_TEXTURE_SIZE)) || 4096;
    if (typeof WebGL2RenderingContext !== 'undefined' && gl instanceof WebGL2RenderingContext) {
      maxSamples = Number(gl.getParameter(gl.MAX_SAMPLES)) || 0;
    }
  } catch {
    // Keep conservative defaults.
  }

  const nav = typeof navigator !== 'undefined' ? (navigator as Navigator & { deviceMemory?: number; gpu?: unknown }) : null;
  const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;

  return {
    renderer,
    vendor,
    maxTextureSize,
    maxSamples,
    webgpuAvailable: Boolean(nav && 'gpu' in nav && nav.gpu),
    hardwareConcurrency: nav?.hardwareConcurrency ?? 4,
    deviceMemoryGb: typeof nav?.deviceMemory === 'number' ? nav.deviceMemory : null,
    devicePixelRatio: dpr,
  };
}

/**
 * Rolling frame-time monitor for `'auto'` quality mode.
 * Triggers a graceful tier step-down only after sustained slow frames, avoiding knee-jerk drops on
 * single GC pauses or initial shader compilation spikes.
 */
export class FrameBudgetMonitor {
  private readonly slowThresholdMs: number;
  private readonly requiredSlowFrames: number;
  private consecutiveSlow = 0;

  constructor(slowThresholdMs = 45, requiredSlowFrames = 45) {
    this.slowThresholdMs = slowThresholdMs;
    this.requiredSlowFrames = requiredSlowFrames;
  }

  reset() {
    this.consecutiveSlow = 0;
  }

  /** Records one frame duration in milliseconds. Returns `true` when sustained lag warrants stepping down. */
  record(deltaMs: number): boolean {
    if (!Number.isFinite(deltaMs) || deltaMs <= 0 || deltaMs > 250) {
      // Ignore tab switches / background pauses (>250 ms).
      return false;
    }
    if (deltaMs > this.slowThresholdMs) {
      this.consecutiveSlow += 1;
      if (this.consecutiveSlow >= this.requiredSlowFrames) {
        this.consecutiveSlow = 0;
        return true;
      }
    } else {
      this.consecutiveSlow = Math.max(0, this.consecutiveSlow - 2);
    }
    return false;
  }
}
