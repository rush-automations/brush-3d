import { describe, expect, test } from 'bun:test';
import {
  FrameBudgetMonitor,
  classifyGpuTier,
  formatGpuLabel,
  resolveRenderTierConfig,
  stepDownTier,
  type GpuCapabilities,
} from '../src/gpu-profile';

function caps(patch: Partial<GpuCapabilities> = {}): GpuCapabilities {
  return {
    renderer: 'ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 SUPER (0x00002783) Direct3D11 vs_5_0 ps_5_0, D3D11)',
    vendor: 'Google Inc. (NVIDIA)',
    maxTextureSize: 16384,
    maxSamples: 8,
    webgpuAvailable: true,
    hardwareConcurrency: 16,
    deviceMemoryGb: 8,
    devicePixelRatio: 1,
    ...patch,
  };
}

describe('On-device GPU capability tiering', () => {
  test('classifies discrete RTX / Apple Silicon Pro / Radeon RX GPUs as high tier', () => {
    expect(classifyGpuTier(caps())).toBe('high');
    expect(classifyGpuTier(caps({ renderer: 'Apple M3 Max', webgpuAvailable: true }))).toBe('high');
    expect(classifyGpuTier(caps({ renderer: 'AMD Radeon RX 7800 XT' }))).toBe('high');
    // Privacy-masked desktop browser with WebGPU + 16k textures + >=8 cores still gets high tier.
    expect(classifyGpuTier(caps({ renderer: 'WebGL', vendor: 'Apple Inc.' }))).toBe('high');
  });

  test('classifies integrated mobile/laptop GPUs as medium tier', () => {
    expect(
      classifyGpuTier(
        caps({
          renderer: 'AMD Radeon 780M Graphics',
          webgpuAvailable: false,
          hardwareConcurrency: 8,
          maxTextureSize: 8192,
        }),
      ),
    ).toBe('medium');
    expect(
      classifyGpuTier(
        caps({
          renderer: 'Intel(R) Iris(R) Xe Graphics',
          webgpuAvailable: false,
          hardwareConcurrency: 8,
        }),
      ),
    ).toBe('medium');
  });

  test('classifies software rasterizers and constrained devices as low tier', () => {
    expect(classifyGpuTier(caps({ renderer: 'Google SwiftShader' }))).toBe('low');
    expect(classifyGpuTier(caps({ renderer: 'llvmpipe (LLVM 15.0.7, 256 bits)' }))).toBe('low');
    expect(classifyGpuTier(caps({ maxTextureSize: 2048 }))).toBe('low');
    expect(classifyGpuTier(caps({ deviceMemoryGb: 2 }))).toBe('low');
  });

  test('cleans up ANGLE renderer strings for UI display', () => {
    expect(formatGpuLabel('ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 SUPER (0x00002783) Direct3D11 vs_5_0 ps_5_0, D3D11)')).toBe(
      'NVIDIA GeForce RTX 4070 SUPER',
    );
    expect(formatGpuLabel('Apple M3 Pro')).toBe('Apple M3 Pro');
    expect(formatGpuLabel('')).toBe('On-device GPU');
  });

  test('maps tiers to concrete shadow, IBL, and pixel ratio budgets', () => {
    const hi = resolveRenderTierConfig('high');
    const med = resolveRenderTierConfig('medium');
    const lo = resolveRenderTierConfig('low');

    expect(hi.shadows && hi.softShadows && hi.ibl && hi.groundShadowCatcher).toBe(true);
    expect(hi.shadowMapSize).toBe(2048);
    expect(hi.exposure).toBeLessThanOrEqual(0.9);
    expect(med.shadows && med.ibl).toBe(true);
    expect(med.shadowMapSize).toBe(1024);
    expect(med.exposure).toBeLessThanOrEqual(0.9);
    expect(lo.shadows || lo.ibl || lo.groundShadowCatcher).toBe(false);
    expect(lo.exposure).toBeLessThanOrEqual(0.9);
    expect(stepDownTier('high')).toBe('medium');
    expect(stepDownTier('medium')).toBe('low');
    expect(stepDownTier('low')).toBe('low');
  });

  test('FrameBudgetMonitor only degrades after sustained slow frames and ignores tab-switch spikes', () => {
    const mon = new FrameBudgetMonitor(45, 5);
    // Tab switch (>250 ms) is ignored.
    expect(mon.record(1200)).toBe(false);
    // Occasional slow frames recover when fast frames return.
    expect(mon.record(60)).toBe(false);
    expect(mon.record(60)).toBe(false);
    expect(mon.record(16)).toBe(false);
    // Five sustained slow frames trigger step-down.
    expect(mon.record(55)).toBe(false);
    expect(mon.record(55)).toBe(false);
    expect(mon.record(55)).toBe(false);
    expect(mon.record(55)).toBe(false);
    expect(mon.record(55)).toBe(true);
  });
});
