import * as THREE from 'three';
import type { GroundStyle, RenderTier } from './gpu-profile';
import { kelvinWarmthRgb, type AmbienceSpec } from './look-presets';

export {
  AMBIENCE_PRESETS,
  MATERIAL_FINISHES,
  kelvinWarmthRgb,
  resolveAmbienceSpec,
  resolveMaterialFinishSpec,
  type AmbienceSpec,
  type MaterialFinishSpec,
} from './look-presets';

/** Converts normalized warmth (-1 cool .. +1 warm) into Three.js key and sky tint multipliers. */
export function kelvinWarmthColor(warmth: number): {
  key: THREE.Color;
  fill: THREE.Color;
  sky: THREE.Color;
} {
  const rgb = kelvinWarmthRgb(warmth);
  return {
    key: new THREE.Color(...rgb.key),
    fill: new THREE.Color(...rgb.fill),
    sky: new THREE.Color(...rgb.sky),
  };
}

export interface SkyDomeRig {
  readonly mesh: THREE.Mesh;
  update(spec: AmbienceSpec, bgColor: THREE.Color, warmth: number, enabled: boolean, tier: RenderTier): void;
  dispose(): void;
}

/** Procedural analytic Rayleigh/Mie sky dome with soft FBM clouds and studio cyclorama fallback. */
export function createSkyDome(): SkyDomeRig {
  const uniforms = {
    uZenith: { value: new THREE.Color(0x2b62c4) },
    uHorizon: { value: new THREE.Color(0xc2daf2) },
    uGround: { value: new THREE.Color(0x524c44) },
    uBg: { value: new THREE.Color(0xeef0f7) },
    uSunDir: { value: new THREE.Vector3(0.7, 0.8, 0.5).normalize() },
    uSunColor: { value: new THREE.Color(0xfff5e0) },
    uParams: { value: new THREE.Vector4(0, 0.4, 0.35, 0) }, // x: isOutdoor, y: haze, z: clouds, w: stars
  };

  const material = new THREE.ShaderMaterial({
    uniforms,
    side: THREE.BackSide,
    depthWrite: false,
    depthTest: false,
    toneMapped: true,
    vertexShader: /* glsl */ `
      varying vec3 vWorldDir;
      void main() {
        vWorldDir = position;
        vec4 mv = modelViewMatrix * vec4(position, 1.0);
        gl_Position = projectionMatrix * mv;
      }`,
    fragmentShader: /* glsl */ `
      uniform vec3 uZenith;
      uniform vec3 uHorizon;
      uniform vec3 uGround;
      uniform vec3 uBg;
      uniform vec3 uSunDir;
      uniform vec3 uSunColor;
      uniform vec4 uParams;
      varying vec3 vWorldDir;

      float hash3(vec3 p) {
        p = fract(p * vec3(0.1031, 0.1030, 0.0973));
        p += dot(p, p.yxz + 33.33);
        return fract((p.x + p.y) * p.z);
      }

      float noise3(vec3 p) {
        vec3 i = floor(p);
        vec3 f = fract(p);
        vec3 s = f * f * (3.0 - 2.0 * f);
        float n000 = hash3(i);
        float n100 = hash3(i + vec3(1.0, 0.0, 0.0));
        float n010 = hash3(i + vec3(0.0, 1.0, 0.0));
        float n110 = hash3(i + vec3(1.0, 1.0, 0.0));
        float n001 = hash3(i + vec3(0.0, 0.0, 1.0));
        float n101 = hash3(i + vec3(1.0, 0.0, 1.0));
        float n011 = hash3(i + vec3(0.0, 1.0, 1.0));
        float n111 = hash3(i + vec3(1.0, 1.0, 1.0));
        return mix(
          mix(mix(n000, n100, s.x), mix(n010, n110, s.x), s.y),
          mix(mix(n001, n101, s.x), mix(n011, n111, s.x), s.y),
          s.z
        );
      }

      float fbm(vec3 p) {
        float sum = 0.0;
        float amp = 0.5;
        for (int i = 0; i < 4; i++) {
          sum += amp * (noise3(p) * 2.0 - 1.0);
          p = p * 2.03 + vec3(13.7, 7.3, 19.1);
          amp *= 0.5;
        }
        return sum;
      }

      void main() {
        vec3 d = normalize(vWorldDir);
        float y = clamp(d.y, -1.0, 1.0);
        if (uParams.x < 0.5) {
          // Clean editorial cyclorama backdrop tied to active UI theme background.
          float vGrad = smoothstep(-0.35, 0.75, y);
          vec3 topTint = uBg * vec3(0.95, 0.96, 0.99);
          vec3 botTint = uBg * vec3(0.88, 0.89, 0.92);
          vec3 col = mix(botTint, mix(uBg, topTint, 0.65), vGrad);
          gl_FragColor = vec4(col, 1.0);
          return;
        }

        float t = pow(max(y, 0.0), 0.46);
        vec3 col = mix(uHorizon, uZenith, t);
        if (y < 0.0) {
          col = mix(uHorizon * 0.72, uGround, clamp(-y * 2.4, 0.0, 1.0));
        }

        float cosSun = max(dot(d, normalize(uSunDir)), 0.0);
        float haze = uParams.y;
        if (haze > 0.01 && y > -0.1) {
          float band = exp(-max(y, 0.0) * (6.0 - 3.5 * clamp(haze, 0.0, 1.0)));
          col = mix(col, uHorizon * 1.12, band * clamp(haze * 0.55, 0.0, 0.85));
        }

        float mie = pow(cosSun, 10.0) * 0.14 + pow(cosSun, 96.0) * 0.45;
        float disc = smoothstep(0.9986, 0.9997, cosSun);
        col += uSunColor * (mie * 0.25 + disc * 1.85);

        float clouds = uParams.z;
        if (clouds > 0.01 && y > 0.04) {
          vec2 uv = d.xz / max(y + 0.14, 0.14) * 0.82;
          float n = fbm(vec3(uv.x, uv.y, 1.7));
          float cov = smoothstep(0.55 - clouds * 0.68, 0.92 - clouds * 0.48, n * 0.5 + 0.5);
          float lit = 0.65 + 0.35 * max(uSunDir.y, 0.0) + 0.22 * pow(cosSun, 8.0);
          vec3 cloudCol = mix(uHorizon, vec3(1.0), 0.65) * lit;
          col = mix(col, cloudCol, cov * smoothstep(0.04, 0.25, y) * 0.8);
        }

        float stars = uParams.w;
        if (stars > 0.01 && y > 0.02) {
          float rnd = hash3(floor(d * 240.0));
          if (rnd > (1.0 - 0.004 * stars)) {
            float tw = smoothstep(0.02, 0.25, y) * (0.65 + 0.7 * fract(rnd * 97.3));
            col += vec3(1.05, 1.0, 0.94) * tw * stars;
          }
        }

        gl_FragColor = vec4(col, 1.0);
      }`,
  });

  const geometry = new THREE.SphereGeometry(120, 40, 24);
  const mesh = new THREE.Mesh(geometry, material);
  mesh.renderOrder = -100;
  mesh.frustumCulled = false;

  return {
    mesh,
    update(spec, bgColor, warmth, enabled, tier) {
      const tint = kelvinWarmthColor(warmth);
      uniforms.uZenith.value.setHex(spec.skyZenith).multiply(tint.sky);
      uniforms.uHorizon.value.setHex(spec.skyHorizon).multiply(tint.sky);
      uniforms.uGround.value.setHex(spec.hemiGround);
      uniforms.uBg.value.copy(bgColor);
      uniforms.uSunDir.value.set(...spec.sunDir).normalize();
      uniforms.uSunColor.value.setHex(spec.sunDiscColor).multiply(tint.key);
      uniforms.uParams.value.set(
        spec.hasOutdoorSky ? 1.0 : 0.0,
        spec.haze,
        tier === 'low' ? 0.0 : spec.clouds,
        tier === 'low' ? 0.0 : spec.stars,
      );
      mesh.visible = enabled;
    },
    dispose() {
      geometry.dispose();
      material.dispose();
    },
  };
}

/** Builds a fast GPU PMREM environment cubemap matching a given ambience preset for realistic IBL reflections. */
export function buildPresetEnvironment(
  renderer: THREE.WebGLRenderer,
  spec: AmbienceSpec,
): THREE.WebGLRenderTarget {
  const pmrem = new THREE.PMREMGenerator(renderer);
  const envScene = new THREE.Scene();

  const domeGeo = new THREE.SphereGeometry(20, 24, 16);
  const domeMat = new THREE.ShaderMaterial({
    side: THREE.BackSide,
    uniforms: {
      uTop: { value: new THREE.Color(spec.hasOutdoorSky ? spec.skyZenith : spec.hemiSky) },
      uMid: { value: new THREE.Color(spec.hasOutdoorSky ? spec.skyHorizon : spec.keyColor) },
      uBot: { value: new THREE.Color(spec.hemiGround) },
    },
    vertexShader: /* glsl */ `
      varying vec3 vDir;
      void main() {
        vDir = normalize(position);
        gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
      }`,
    fragmentShader: /* glsl */ `
      uniform vec3 uTop;
      uniform vec3 uMid;
      uniform vec3 uBot;
      varying vec3 vDir;
      void main() {
        float y = vDir.y;
        vec3 col = y >= 0.0
          ? mix(uMid, uTop, pow(y, 0.55))
          : mix(uMid * 0.72, uBot, clamp(-y * 1.8, 0.0, 1.0));
        gl_FragColor = vec4(col, 1.0);
      }`,
  });
  envScene.add(new THREE.Mesh(domeGeo, domeMat));

  // Emissive key softbox / sun card & cool fill card to give sharp, sculpted specular highlights.
  const sunVec = new THREE.Vector3(...spec.sunDir).normalize();
  const keyCardGeo = new THREE.PlaneGeometry(5.5, 5.5);
  const keyCardMat = new THREE.MeshBasicMaterial({
    color: new THREE.Color(spec.keyColor).multiplyScalar(spec.hasOutdoorSky ? 4.5 : 3.2),
    side: THREE.DoubleSide,
  });
  const keyCard = new THREE.Mesh(keyCardGeo, keyCardMat);
  keyCard.position.copy(sunVec).multiplyScalar(12);
  keyCard.lookAt(0, 0, 0);
  envScene.add(keyCard);

  const fillCardGeo = new THREE.PlaneGeometry(7.0, 5.0);
  const fillCardMat = new THREE.MeshBasicMaterial({
    color: new THREE.Color(spec.fillColor).multiplyScalar(1.6),
    side: THREE.DoubleSide,
  });
  const fillCard = new THREE.Mesh(fillCardGeo, fillCardMat);
  fillCard.position.set(-sunVec.x * 10, 4, -sunVec.z * 10);
  fillCard.lookAt(0, 0, 0);
  envScene.add(fillCard);

  const rt = pmrem.fromScene(envScene, 0.04);
  domeGeo.dispose();
  domeMat.dispose();
  keyCardGeo.dispose();
  keyCardMat.dispose();
  fillCardGeo.dispose();
  fillCardMat.dispose();
  pmrem.dispose();
  return rt;
}

export interface GroundStageRig {
  readonly shadowCatcher: THREE.Mesh;
  readonly stageMesh: THREE.Mesh;
  update(
    style: GroundStyle,
    spec: AmbienceSpec,
    center: THREE.Vector3,
    floorY: number,
    span: number,
    shadowsEnabled: boolean,
  ): void;
  dispose(): void;
}

/** Procedural lit ground stage supporting shadow-catcher, studio sweep, distance-antialiased tiles, and concrete. */
export function createGroundStage(): GroundStageRig {
  const shadowCatcherMaterial = new THREE.ShadowMaterial({ opacity: 0.16, depthWrite: false });
  const catcherGeo = new THREE.PlaneGeometry(1, 1);
  catcherGeo.rotateX(-Math.PI / 2);
  const shadowCatcher = new THREE.Mesh(catcherGeo, shadowCatcherMaterial);
  shadowCatcher.receiveShadow = true;
  shadowCatcher.visible = false;
  shadowCatcher.renderOrder = 0;

  const uniforms = {
    uStageMode: { value: 0 },
    uStageCenter: { value: new THREE.Vector3() },
    uStageInvRadius: { value: 0.1 },
    uStageColor: { value: new THREE.Color(0xcfd5df) },
    uStageGrout: { value: new THREE.Color(0x8f96a3) },
  };

  const stageMaterial = new THREE.MeshStandardMaterial({
    color: 0xffffff,
    roughness: 0.65,
    metalness: 0.02,
    transparent: true,
    depthWrite: false,
  });
  stageMaterial.onBeforeCompile = (shader) => {
    Object.assign(shader.uniforms, uniforms);
    shader.vertexShader = shader.vertexShader
      .replace('#include <common>', '#include <common>\nvarying vec3 vStageWorld;')
      .replace(
        '#include <worldpos_vertex>',
        '#include <worldpos_vertex>\nvStageWorld = (modelMatrix * vec4(transformed, 1.0)).xyz;',
      );
    shader.fragmentShader = shader.fragmentShader
      .replace(
        '#include <common>',
        /* glsl */ `#include <common>
        uniform float uStageMode;
        uniform vec3 uStageCenter;
        uniform float uStageInvRadius;
        uniform vec3 uStageColor;
        uniform vec3 uStageGrout;
        varying vec3 vStageWorld;
        float stageHash(vec2 p) {
          vec3 p3 = fract(vec3(p.xyx) * 0.1031);
          p3 += dot(p3, p3.yzx + 33.33);
          return fract((p3.x + p3.y) * p3.z);
        }
        float stageNoise(vec2 p) {
          vec2 i = floor(p);
          vec2 f = fract(p);
          vec2 u = f * f * (3.0 - 2.0 * f);
          return mix(
            mix(stageHash(i), stageHash(i + vec2(1.0, 0.0)), u.x),
            mix(stageHash(i + vec2(0.0, 1.0)), stageHash(i + vec2(1.0, 1.0)), u.x),
            u.y
          );
        }`,
      )
      .replace(
        '#include <color_fragment>',
        /* glsl */ `#include <color_fragment>
        float distNorm = length(vStageWorld.xz - uStageCenter.xz) * uStageInvRadius;
        float radialFade = 1.0 - smoothstep(0.45, 0.98, distNorm);
        vec3 baseCol = uStageColor;
        if (uStageMode > 1.5 && uStageMode < 2.5) {
          // Distance-antialiased architectural tiles with subtle grout lines.
          vec2 uv = vStageWorld.xz * 1.25;
          vec2 cell = floor(uv);
          float checker = mod(cell.x + cell.y, 2.0);
          vec2 f = abs(fract(uv) - 0.5);
          float fw = clamp(length(fwidth(uv)) * 1.4, 0.01, 0.25);
          float grout = smoothstep(0.475 - fw, 0.495 + fw * 0.5, max(f.x, f.y));
          vec3 tileCol = mix(uStageColor, uStageColor * 0.87, checker);
          baseCol = mix(tileCol, uStageGrout, grout);
        } else if (uStageMode > 2.5) {
          // Multi-scale poured concrete variation.
          float n1 = stageNoise(vStageWorld.xz * 1.6) * 0.16;
          float n2 = stageNoise(vStageWorld.xz * 8.5) * 0.07;
          baseCol = uStageColor * clamp(0.9 + n1 + n2, 0.72, 1.18);
        }
        diffuseColor.rgb *= baseCol;
        diffuseColor.a *= radialFade * 0.96;`,
      );
  };
  stageMaterial.customProgramCacheKey = () => 'brush-ground-stage-v1';

  const stageGeo = new THREE.CircleGeometry(0.5, 64);
  stageGeo.rotateX(-Math.PI / 2);
  const stageMesh = new THREE.Mesh(stageGeo, stageMaterial);
  stageMesh.receiveShadow = true;
  stageMesh.visible = false;
  stageMesh.renderOrder = 0;

  return {
    shadowCatcher,
    stageMesh,
    update(style, spec, center, floorY, span, shadowsEnabled) {
      shadowCatcherMaterial.opacity = spec.shadowOpacity;
      if (style === 'none') {
        shadowCatcher.visible = false;
        stageMesh.visible = false;
        return;
      }
      if (style === 'shadow-catcher') {
        shadowCatcher.position.set(center.x, floorY - 0.003, center.z);
        shadowCatcher.scale.set(span, 1, span);
        shadowCatcher.visible = shadowsEnabled;
        stageMesh.visible = false;
        return;
      }
      shadowCatcher.visible = false;
      stageMesh.position.set(center.x, floorY - 0.003, center.z);
      stageMesh.scale.set(span * 1.35, 1, span * 1.35);
      stageMesh.visible = true;
      uniforms.uStageCenter.value.copy(center);
      uniforms.uStageInvRadius.value = 1.0 / Math.max(span * 0.675, 0.5);
      uniforms.uStageColor.value.setHex(spec.groundColor);
      uniforms.uStageGrout.value.setHex(spec.groutColor);
      if (style === 'tiles') {
        uniforms.uStageMode.value = 2.0;
        stageMaterial.roughness = 0.36;
      } else if (style === 'concrete') {
        uniforms.uStageMode.value = 3.0;
        stageMaterial.roughness = 0.84;
      } else {
        uniforms.uStageMode.value = 1.0;
        stageMaterial.roughness = 0.56;
      }
    },
    dispose() {
      catcherGeo.dispose();
      shadowCatcherMaterial.dispose();
      stageGeo.dispose();
      stageMaterial.dispose();
    },
  };
}
