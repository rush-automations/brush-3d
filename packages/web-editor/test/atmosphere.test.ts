import { describe, expect, test } from 'bun:test';
import {
  AMBIENCE_PRESETS,
  MATERIAL_FINISHES,
  kelvinWarmthRgb,
  resolveAmbienceSpec,
  resolveMaterialFinishSpec,
} from '../src/look-presets';
import type { LightingPreset, MaterialFinish } from '../src/gpu-profile';

describe('Atmosphere and material look presets', () => {
  test('every ambience preset resolves finite lighting and environment parameters', () => {
    expect(AMBIENCE_PRESETS.length).toBe(8);
    for (const preset of AMBIENCE_PRESETS) {
      const spec = resolveAmbienceSpec(preset);
      expect(spec.preset).toBe(preset);
      expect(spec.keyIntensity).toBeGreaterThan(0);
      expect(spec.hemiIntensity).toBeGreaterThan(0);
      expect(spec.envIntensity).toBeGreaterThan(0);
      expect(spec.sunDir.some((v) => v !== 0)).toBe(true);
    }
    expect(resolveAmbienceSpec('daylight').hasOutdoorSky).toBe(true);
    expect(resolveAmbienceSpec('golden-hour').hasOutdoorSky).toBe(true);
    expect(resolveAmbienceSpec('night').stars).toBeGreaterThan(0);
    expect(resolveAmbienceSpec('studio').hasOutdoorSky).toBe(false);
    expect(resolveAmbienceSpec('unknown' as LightingPreset).preset).toBe('studio');
  });

  test('every material finish has physical roughness, metalness, clearcoat, and opacity ranges', () => {
    expect(MATERIAL_FINISHES.length).toBe(5);
    for (const finish of MATERIAL_FINISHES) {
      const spec = resolveMaterialFinishSpec(finish);
      expect(spec.finish).toBe(finish);
      expect(spec.roughness).toBeGreaterThan(0);
      expect(spec.roughness).toBeLessThanOrEqual(1);
      expect(spec.metalness).toBeGreaterThanOrEqual(0);
      expect(spec.metalness).toBeLessThanOrEqual(1);
      expect(spec.clearcoat).toBeGreaterThanOrEqual(0);
      expect(spec.clearcoat).toBeLessThanOrEqual(1);
      expect(spec.opacity).toBeGreaterThan(0);
      expect(spec.opacity).toBeLessThanOrEqual(1);
    }
    expect(resolveMaterialFinishSpec('satin-metal').metalness).toBeGreaterThan(0.7);
    expect(resolveMaterialFinishSpec('glass').opacity).toBeLessThan(1);
    expect(resolveMaterialFinishSpec('unknown' as MaterialFinish).finish).toBe('original');
  });

  test('kelvinWarmthRgb warms positive shifts and cools negative shifts', () => {
    const neutral = kelvinWarmthRgb(0);
    const warm = kelvinWarmthRgb(1);
    const cool = kelvinWarmthRgb(-1);

    expect(neutral.key[0]).toBeCloseTo(1, 4);
    expect(neutral.key[2]).toBeCloseTo(1, 4);
    expect(warm.key[0]).toBeGreaterThan(warm.key[2]);
    expect(cool.key[2]).toBeGreaterThan(cool.key[0]);
  });
});
