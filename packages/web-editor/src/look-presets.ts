import type { LightingPreset, MaterialFinish } from './gpu-profile';

export interface AmbienceSpec {
  preset: LightingPreset;
  label: string;
  hasOutdoorSky: boolean;
  sunDir: [number, number, number];
  keyColor: number;
  keyIntensity: number;
  hemiSky: number;
  hemiGround: number;
  hemiIntensity: number;
  fillColor: number;
  fillIntensity: number;
  rimColor: number;
  rimIntensity: number;
  skyZenith: number;
  skyHorizon: number;
  sunDiscColor: number;
  haze: number;
  clouds: number;
  stars: number;
  shadowOpacity: number;
  envIntensity: number;
  roughnessMul: number;
  metalnessAdd: number;
  clearcoatBoost: number;
  fogColor: number;
  groundColor: number;
  groutColor: number;
}

export interface MaterialFinishSpec {
  finish: MaterialFinish;
  label: string;
  roughness: number;
  metalness: number;
  clearcoat: number;
  clearcoatRoughness: number;
  sheen: number;
  ior: number;
  opacity: number;
  envMul: number;
}

export const AMBIENCE_PRESETS: readonly LightingPreset[] = [
  'studio',
  'daylight',
  'golden-hour',
  'overcast',
  'dusk',
  'night',
  'warm-interior',
  'clay-cad',
];

export const MATERIAL_FINISHES: readonly MaterialFinish[] = [
  'original',
  'matte',
  'ceramic',
  'satin-metal',
  'glass',
];

const AMBIENCE_TABLE: Record<LightingPreset, AmbienceSpec> = {
  studio: {
    preset: 'studio',
    label: 'Studio',
    hasOutdoorSky: false,
    sunDir: [0.55, 0.92, 0.45],
    keyColor: 0xfffaf2,
    keyIntensity: 1.28,
    hemiSky: 0xfcfcff,
    hemiGround: 0x7b7f8c,
    hemiIntensity: 0.64,
    fillColor: 0xdbeafe,
    fillIntensity: 0.36,
    rimColor: 0xffffff,
    rimIntensity: 0.26,
    skyZenith: 0xdbe2ee,
    skyHorizon: 0xf2f4f8,
    sunDiscColor: 0xfff7ea,
    haze: 0.25,
    clouds: 0.0,
    stars: 0.0,
    shadowOpacity: 0.16,
    envIntensity: 1.0,
    roughnessMul: 1.0,
    metalnessAdd: 0.0,
    clearcoatBoost: 0.04,
    fogColor: 0xe9ecf2,
    groundColor: 0xcfd5df,
    groutColor: 0x8f96a3,
  },
  daylight: {
    preset: 'daylight',
    label: 'Sun',
    hasOutdoorSky: true,
    sunDir: [0.72, 1.05, 0.52],
    keyColor: 0xfff4df,
    keyIntensity: 1.75,
    hemiSky: 0xdbeafe,
    hemiGround: 0x7a7165,
    hemiIntensity: 0.68,
    fillColor: 0xbfdbfe,
    fillIntensity: 0.34,
    rimColor: 0xe0f2fe,
    rimIntensity: 0.2,
    skyZenith: 0x2b62c4,
    skyHorizon: 0xc2daf2,
    sunDiscColor: 0xfff7e2,
    haze: 0.5,
    clouds: 0.38,
    stars: 0.0,
    shadowOpacity: 0.22,
    envIntensity: 1.12,
    roughnessMul: 0.96,
    metalnessAdd: 0.0,
    clearcoatBoost: 0.04,
    fogColor: 0xc8dcf0,
    groundColor: 0xdbd7cf,
    groutColor: 0x8c877d,
  },
  'golden-hour': {
    preset: 'golden-hour',
    label: 'Golden',
    hasOutdoorSky: true,
    sunDir: [0.88, 0.26, 0.56],
    keyColor: 0xffb870,
    keyIntensity: 1.85,
    hemiSky: 0xffe4c4,
    hemiGround: 0x5c473e,
    hemiIntensity: 0.58,
    fillColor: 0x9ab8e6,
    fillIntensity: 0.28,
    rimColor: 0xffd199,
    rimIntensity: 0.34,
    skyZenith: 0x2f4d8a,
    skyHorizon: 0xf7a76c,
    sunDiscColor: 0xffcf87,
    haze: 0.82,
    clouds: 0.34,
    stars: 0.0,
    shadowOpacity: 0.24,
    envIntensity: 1.08,
    roughnessMul: 0.95,
    metalnessAdd: 0.02,
    clearcoatBoost: 0.05,
    fogColor: 0xefb182,
    groundColor: 0xcfc2b4,
    groutColor: 0x867468,
  },
  overcast: {
    preset: 'overcast',
    label: 'Soft',
    hasOutdoorSky: true,
    sunDir: [0.38, 1.15, 0.42],
    keyColor: 0xf5f7fb,
    keyIntensity: 0.95,
    hemiSky: 0xe6ecf4,
    hemiGround: 0x808792,
    hemiIntensity: 0.88,
    fillColor: 0xdce4ef,
    fillIntensity: 0.42,
    rimColor: 0xf8fafc,
    rimIntensity: 0.2,
    skyZenith: 0x7c8a9c,
    skyHorizon: 0xd0d6df,
    sunDiscColor: 0xeff3f8,
    haze: 0.9,
    clouds: 0.78,
    stars: 0.0,
    shadowOpacity: 0.12,
    envIntensity: 0.95,
    roughnessMul: 1.04,
    metalnessAdd: 0.0,
    clearcoatBoost: 0.0,
    fogColor: 0xcad1db,
    groundColor: 0xc8ced6,
    groutColor: 0x848b96,
  },
  dusk: {
    preset: 'dusk',
    label: 'Dusk',
    hasOutdoorSky: true,
    sunDir: [-0.82, 0.14, 0.55],
    keyColor: 0xff9b78,
    keyIntensity: 1.12,
    hemiSky: 0x8a95c9,
    hemiGround: 0x3b3545,
    hemiIntensity: 0.56,
    fillColor: 0x7c93d6,
    fillIntensity: 0.32,
    rimColor: 0xffb396,
    rimIntensity: 0.36,
    skyZenith: 0x162247,
    skyHorizon: 0xbe737a,
    sunDiscColor: 0xffab85,
    haze: 0.75,
    clouds: 0.24,
    stars: 0.3,
    shadowOpacity: 0.18,
    envIntensity: 0.92,
    roughnessMul: 0.94,
    metalnessAdd: 0.03,
    clearcoatBoost: 0.06,
    fogColor: 0x8e6474,
    groundColor: 0x7b7888,
    groutColor: 0x4f4c5c,
  },
  night: {
    preset: 'night',
    label: 'Night',
    hasOutdoorSky: true,
    sunDir: [-0.55, 0.78, 0.52],
    keyColor: 0xb9d1ff,
    keyIntensity: 0.92,
    hemiSky: 0x425b8f,
    hemiGround: 0x181c26,
    hemiIntensity: 0.52,
    fillColor: 0x526da3,
    fillIntensity: 0.26,
    rimColor: 0xdbe7ff,
    rimIntensity: 0.38,
    skyZenith: 0x050914,
    skyHorizon: 0x1b2b4a,
    sunDiscColor: 0xe6efff,
    haze: 0.35,
    clouds: 0.16,
    stars: 1.0,
    shadowOpacity: 0.2,
    envIntensity: 0.85,
    roughnessMul: 0.92,
    metalnessAdd: 0.04,
    clearcoatBoost: 0.08,
    fogColor: 0x17243d,
    groundColor: 0x394152,
    groutColor: 0x232936,
  },
  'warm-interior': {
    preset: 'warm-interior',
    label: 'Warm',
    hasOutdoorSky: false,
    sunDir: [0.35, 1.0, 0.48],
    keyColor: 0xffddb5,
    keyIntensity: 1.38,
    hemiSky: 0xfff3e0,
    hemiGround: 0x6f5e53,
    hemiIntensity: 0.62,
    fillColor: 0xfde68a,
    fillIntensity: 0.32,
    rimColor: 0xfed7aa,
    rimIntensity: 0.24,
    skyZenith: 0xe8d9c8,
    skyHorizon: 0xf4ebe0,
    sunDiscColor: 0xffe4bf,
    haze: 0.3,
    clouds: 0.0,
    stars: 0.0,
    shadowOpacity: 0.17,
    envIntensity: 1.02,
    roughnessMul: 0.94,
    metalnessAdd: 0.02,
    clearcoatBoost: 0.06,
    fogColor: 0xe8ddd0,
    groundColor: 0xd6cabd,
    groutColor: 0x948779,
  },
  'clay-cad': {
    preset: 'clay-cad',
    label: 'CAD',
    hasOutdoorSky: false,
    sunDir: [0.5, 0.85, 0.62],
    keyColor: 0xffffff,
    keyIntensity: 1.42,
    hemiSky: 0xffffff,
    hemiGround: 0x6d7582,
    hemiIntensity: 0.58,
    fillColor: 0xcbd5e1,
    fillIntensity: 0.42,
    rimColor: 0xf8fafc,
    rimIntensity: 0.34,
    skyZenith: 0xd8dfe8,
    skyHorizon: 0xeff2f6,
    sunDiscColor: 0xffffff,
    haze: 0.15,
    clouds: 0.0,
    stars: 0.0,
    shadowOpacity: 0.19,
    envIntensity: 0.9,
    roughnessMul: 0.86,
    metalnessAdd: 0.04,
    clearcoatBoost: 0.02,
    fogColor: 0xe3e7ee,
    groundColor: 0xd2d7df,
    groutColor: 0x8d94a0,
  },
};

const FINISH_TABLE: Record<MaterialFinish, MaterialFinishSpec> = {
  original: {
    finish: 'original',
    label: 'Original',
    roughness: 0.58,
    metalness: 0.05,
    clearcoat: 0.08,
    clearcoatRoughness: 0.25,
    sheen: 0.0,
    ior: 1.5,
    opacity: 1.0,
    envMul: 1.0,
  },
  matte: {
    finish: 'matte',
    label: 'Matte',
    roughness: 0.88,
    metalness: 0.0,
    clearcoat: 0.0,
    clearcoatRoughness: 0.6,
    sheen: 0.28,
    ior: 1.45,
    opacity: 1.0,
    envMul: 0.55,
  },
  ceramic: {
    finish: 'ceramic',
    label: 'Ceramic',
    roughness: 0.26,
    metalness: 0.02,
    clearcoat: 0.88,
    clearcoatRoughness: 0.07,
    sheen: 0.0,
    ior: 1.54,
    opacity: 1.0,
    envMul: 1.35,
  },
  'satin-metal': {
    finish: 'satin-metal',
    label: 'Metal',
    roughness: 0.28,
    metalness: 0.86,
    clearcoat: 0.18,
    clearcoatRoughness: 0.16,
    sheen: 0.0,
    ior: 1.5,
    opacity: 1.0,
    envMul: 1.55,
  },
  glass: {
    finish: 'glass',
    label: 'Glass',
    roughness: 0.08,
    metalness: 0.02,
    clearcoat: 0.95,
    clearcoatRoughness: 0.04,
    sheen: 0.0,
    ior: 1.52,
    opacity: 0.52,
    envMul: 1.65,
  },
};

export function resolveAmbienceSpec(preset: LightingPreset): AmbienceSpec {
  return AMBIENCE_TABLE[preset] ?? AMBIENCE_TABLE.studio;
}

export function resolveMaterialFinishSpec(finish: MaterialFinish): MaterialFinishSpec {
  return FINISH_TABLE[finish] ?? FINISH_TABLE.original;
}

/** Converts normalized warmth (-1 cool .. +1 warm) into key, fill, and sky RGB multipliers. */
export function kelvinWarmthRgb(warmth: number): {
  key: [number, number, number];
  fill: [number, number, number];
  sky: [number, number, number];
} {
  const w = Math.max(-1, Math.min(1, Number.isFinite(warmth) ? warmth : 0));
  return {
    key: [w >= 0 ? 1.0 : 1.0 + w * 0.14, 1.0 - Math.abs(w) * 0.03, w >= 0 ? 1.0 - w * 0.22 : 1.0],
    fill: [w >= 0 ? 1.0 + w * 0.06 : 1.0 + w * 0.08, 1.0, w >= 0 ? 1.0 - w * 0.08 : 1.0],
    sky: [w >= 0 ? 1.0 + w * 0.08 : 1.0 + w * 0.1, 1.0, w >= 0 ? 1.0 - w * 0.12 : 1.0],
  };
}
