// Pure WGSL compute pipeline for Brush Studio:
// - cs_trace: real-time PBR + progressive Monte Carlo BVH path tracer (with NEE, DoF, glass, clearcoat, splats, sky/ground/fog)
// - cs_denoise: edge-avoiding 5x5 A-Trous wavelet denoiser
// - cs_bloom_extract + cs_bloom_blur: 1/4-res separable highlight bloom
// - cs_post: exposure, bloom, Kelvin white balance, vignette, AgX / PBR Neutral / ACES / Standard, shadow/highlight recovery, contrast, saturation

struct Uniforms {
    dims: vec4<u32>,        // [width, height, step_samples, frame_seed]
    counts: vec4<u32>,      // [face_count, bvh_node_count, splat_count, reset_accum]
    render_cfg: vec4<u32>,  // [mode (0=PbrFast,1=PathTrace), max_bounces, ground_kind, tone_mapper]
    misc_cfg: vec4<u32>,    // [ambience_preset, denoise_enabled, spp_limit, out_stride_u32]

    cam_pos: vec4<f32>,     // xyz + fov_scale
    cam_right: vec4<f32>,   // xyz + aspect
    cam_up: vec4<f32>,      // xyz + aperture
    cam_fwd: vec4<f32>,     // xyz + focus_dist

    sun_dir: vec4<f32>,     // xyz + sun_cos_radius
    sun_rad: vec4<f32>,     // rgb + sky_intensity
    sky_horizon: vec4<f32>, // rgb + haze
    sky_zenith: vec4<f32>,  // rgb + stars

    ground_col: vec4<f32>,  // rgb + ground_y
    fog_col: vec4<f32>,     // rgb + fog_density
    fog_misc: vec4<f32>,    // [fog_height, fog_falloff, cloud_coverage, key_intensity]

    mat_params0: vec4<f32>,    // [roughness, metallic, ior, transmission]
    mat_params1: vec4<f32>,    // [clearcoat, clearcoat_rough, sheen, emission]
    mat_weather: vec4<f32>,    // [crevice_ao, micro_roughness, wetness, unused]
    mat_override: vec4<f32>,   // [r, g, b, has_override]

    post0: vec4<f32>,       // [exp_scale, bloom_amt, shadows, highlights]
    post1: vec4<f32>,       // [wb_r, wb_g, wb_b, vignette]
    post2: vec4<f32>,       // [contrast, saturation, unused, unused]

    splat_lo: vec4<f32>,    // xyz min bounds
    splat_hi: vec4<f32>,    // xyz max bounds
};

struct GpuVertex {
    pos: vec4<f32>,
    normal: vec4<f32>,
    color: vec4<f32>,
};

struct GpuBvhNode {
    lo: vec4<f32>,
    hi: vec4<f32>,
    node_meta: vec4<u32>, // [start, count, right, 0]
};

struct GpuSplat {
    pos_r: vec4<f32>,  // xyz + radius
    norm_o: vec4<f32>, // xyz + opacity
    col_d: vec4<f32>,  // rgb + drip
};

struct PassCfg {
    vals: vec4<u32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

// Pass 1: Trace (8 storage buffers = WebGPU limit)
@group(1) @binding(0) var<storage, read> vertices: array<GpuVertex>;
@group(1) @binding(1) var<storage, read> indices: array<u32>;
@group(1) @binding(2) var<storage, read> bvh_nodes: array<GpuBvhNode>;
@group(1) @binding(3) var<storage, read> bvh_faces: array<u32>;
@group(1) @binding(4) var<storage, read> splats: array<GpuSplat>;
@group(1) @binding(5) var<storage, read_write> accum_buf: array<vec4<f32>>;
@group(1) @binding(6) var<storage, read_write> albedo_buf: array<vec4<f32>>;
@group(1) @binding(7) var<storage, read_write> normal_depth_buf: array<vec4<f32>>;

// Pass 2: A-Trous Denoiser
@group(1) @binding(8) var<uniform> denoise_cfg: PassCfg; // [pass_idx, step_size, use_accum_src, 0]
@group(1) @binding(9) var<storage, read> denoise_src: array<vec4<f32>>;
@group(1) @binding(10) var<storage, read_write> denoise_dst: array<vec4<f32>>;
@group(1) @binding(11) var<storage, read> d_albedo_buf: array<vec4<f32>>;
@group(1) @binding(12) var<storage, read> d_normal_depth_buf: array<vec4<f32>>;

// Pass 3: Bloom Extract (1/4 res)
@group(1) @binding(13) var<uniform> bloom_cfg: PassCfg; // [use_accum_src, dir_x, dir_y, 0]
@group(1) @binding(14) var<storage, read> bloom_full_src: array<vec4<f32>>;
@group(1) @binding(15) var<storage, read_write> bloom_small_dst: array<vec4<f32>>;

// Pass 4: Bloom Blur (1/4 res separable)
@group(1) @binding(16) var<storage, read> bloom_blur_src: array<vec4<f32>>;
@group(1) @binding(17) var<storage, read_write> bloom_blur_dst: array<vec4<f32>>;

// Pass 5: Post / Finish
@group(1) @binding(18) var<storage, read> post_hdr_src: array<vec4<f32>>;
@group(1) @binding(19) var<storage, read> post_bloom_src: array<vec4<f32>>;
@group(1) @binding(20) var<storage, read_write> out_rgba_buf: array<u32>;

const PI: f32 = 3.14159265359;
const INF_T: f32 = 1.0e12;

fn pcg_hash(v_in: u32) -> u32 {
    var v = v_in * 747796405u + 2891336453u;
    let word = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (word >> 22u) ^ word;
}

fn rand01(state: ptr<function, u32>) -> f32 {
    *state = pcg_hash(*state);
    return f32(*state) * (1.0 / 4294967296.0);
}

fn hash3(p: vec3<f32>) -> f32 {
    let q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    let r = q + dot(q, q.yxz + 33.33);
    return fract((r.x + r.y) * r.z);
}

fn value_noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let n000 = hash3(i + vec3<f32>(0.0, 0.0, 0.0));
    let n100 = hash3(i + vec3<f32>(1.0, 0.0, 0.0));
    let n010 = hash3(i + vec3<f32>(0.0, 1.0, 0.0));
    let n110 = hash3(i + vec3<f32>(1.0, 1.0, 0.0));
    let n001 = hash3(i + vec3<f32>(0.0, 0.0, 1.0));
    let n101 = hash3(i + vec3<f32>(1.0, 0.0, 1.0));
    let n011 = hash3(i + vec3<f32>(0.0, 1.0, 1.0));
    let n111 = hash3(i + vec3<f32>(1.0, 1.0, 1.0));
    let nx00 = mix(n000, n100, s.x);
    let nx10 = mix(n010, n110, s.x);
    let nx01 = mix(n001, n101, s.x);
    let nx11 = mix(n011, n111, s.x);
    return mix(mix(nx00, nx10, s.y), mix(nx01, nx11, s.y), s.z);
}

fn fbm3(p_in: vec3<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.5;
    for (var i = 0; i < 4; i = i + 1) {
        sum = sum + amp * (value_noise3(p) * 2.0 - 1.0);
        p = p * 2.03 + vec3<f32>(13.7, 7.3, 19.1);
        amp = amp * 0.5;
    }
    return sum;
}

fn build_onb(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(1.0, -1.0, n.z < 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3<f32>(b, s + n.y * n.y * a, -n.y);
    return mat3x3<f32>(t, bt, n);
}

fn cosine_sample_hemisphere(u1: f32, u2: f32, n: vec3<f32>) -> vec3<f32> {
    let r = sqrt(u1);
    let phi = 2.0 * PI * u2;
    let local = vec3<f32>(r * cos(phi), r * sin(phi), sqrt(max(1.0 - u1, 0.0)));
    return normalize(build_onb(n) * local);
}

fn ggx_sample_half(u1: f32, u2: f32, alpha: f32, n: vec3<f32>) -> vec3<f32> {
    let a2 = alpha * alpha;
    let cos_t = sqrt(max((1.0 - u1) / (1.0 + (a2 - 1.0) * u1), 0.0));
    let sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
    let phi = 2.0 * PI * u2;
    let local = vec3<f32>(sin_t * cos(phi), sin_t * sin(phi), cos_t);
    return normalize(build_onb(n) * local);
}

fn ggx_d(ndoth: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = ndoth * ndoth * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-6);
}

fn smith_g1(ndotx: f32, alpha: f32) -> f32 {
    let k = (alpha + 1.0);
    let kk = (k * k) * 0.125;
    return ndotx / max(ndotx * (1.0 - kk) + kk, 1e-6);
}

fn schlick_fresnel(cos_t: f32, f0: vec3<f32>) -> vec3<f32> {
    let f = pow(clamp(1.0 - cos_t, 0.0, 1.0), 5.0);
    return f0 + (vec3<f32>(1.0) - f0) * f;
}

fn eval_bsdf(
    n: vec3<f32>,
    v: vec3<f32>,
    l: vec3<f32>,
    albedo: vec3<f32>,
    rough_in: f32,
    metallic: f32,
    clearcoat: f32,
    cc_rough: f32,
    specular: f32,
) -> vec3<f32> {
    let ndotl = max(dot(n, l), 0.0);
    let ndotv = max(dot(n, v), 1e-4);
    if ndotl <= 0.0 {
        return vec3<f32>(0.0);
    }
    let h = normalize(v + l);
    let ndoth = max(dot(n, h), 0.0);
    let vdoth = max(dot(v, h), 0.0);

    let rough = max(rough_in, 0.045);
    let alpha = rough * rough;
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f = schlick_fresnel(vdoth, f0);
    let d = ggx_d(ndoth, alpha);
    let g = smith_g1(ndotl, alpha) * smith_g1(ndotv, alpha);
    let spec = (d * g) * f / max(4.0 * ndotl * ndotv, 1e-4);

    let kd = (vec3<f32>(1.0) - f) * (1.0 - metallic);
    let diff = kd * albedo / PI;
    let sheen_term = specular * pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 5.0) * 0.25;

    var brdf = diff + spec + albedo * sheen_term;
    if clearcoat > 0.01 {
        let ca = max(cc_rough, 0.04) * max(cc_rough, 0.04);
        let cd = ggx_d(ndoth, ca);
        let cg = smith_g1(ndotl, ca) * smith_g1(ndotv, ca);
        let cf = 0.04 + 0.96 * pow(clamp(1.0 - vdoth, 0.0, 1.0), 5.0);
        brdf = brdf + vec3<f32>(clearcoat * 0.25 * cd * cg * cf / max(4.0 * ndotl * ndotv, 1e-4));
    }
    return brdf * ndotl;
}

fn eval_sky(dir_in: vec3<f32>, include_sun: bool) -> vec3<f32> {
    let dir = normalize(dir_in);
    let y = clamp(dir.y, -1.0, 1.0);
    let t = pow(max(y, 0.0), 0.48);
    var col = mix(u.sky_horizon.xyz, u.sky_zenith.xyz, t);

    // Subtle below-horizon bounce gradient so ground reflections look natural
    if y < 0.0 {
        col = mix(u.sky_horizon.xyz * 0.65, u.ground_col.xyz * 0.5, clamp(-y * 2.5, 0.0, 1.0));
    }

    // Mie horizon haze & sun glow
    let sun_d = normalize(u.sun_dir.xyz);
    let cos_sun = max(dot(dir, sun_d), 0.0);
    let haze = u.sky_horizon.w;
    if haze > 0.001 && y > -0.1 {
        let horizon_band = exp(-max(y, 0.0) * (6.0 - 3.5 * clamp(haze, 0.0, 1.0)));
        col = mix(col, u.sky_horizon.xyz * 1.15, horizon_band * clamp(haze * 0.6, 0.0, 0.85));
    }
    if u.sun_rad.w > 0.01 && dot(u.sun_rad.xyz, vec3<f32>(1.0)) > 0.001 {
        let mie = pow(cos_sun, 12.0) * 0.16 + pow(cos_sun, 96.0) * 0.45;
        col = col + u.sun_rad.xyz * mie * 0.22;
        if include_sun && cos_sun >= u.sun_dir.w {
            col = col + u.sun_rad.xyz * 2.5;
        }
    }

    // Procedural clouds in upper hemisphere
    let clouds = u.fog_misc.z;
    if clouds > 0.01 && y > 0.04 {
        let uv = dir.xz / max(y + 0.12, 0.12) * 0.85;
        let n = fbm3(vec3<f32>(uv.x, uv.y, 1.7));
        let cov = smoothstep(0.55 - clouds * 0.7, 0.92 - clouds * 0.5, n * 0.5 + 0.5);
        let lit = 0.65 + 0.35 * max(sun_d.y, 0.0) + 0.25 * pow(cos_sun, 8.0);
        let cloud_col = (u.sky_horizon.xyz * 0.55 + vec3<f32>(0.55)) * lit;
        col = mix(col, cloud_col, cov * smoothstep(0.04, 0.25, y) * 0.85);
    }

    // Crisp twinkling stars when night preset sets stars > 0
    if u.sky_zenith.w > 0.01 && y > 0.02 {
        let cell = floor(dir * 260.0);
        let rnd = hash3(cell);
        if rnd > (1.0 - 0.0045 * u.sky_zenith.w) {
            let twinkle = smoothstep(0.02, 0.25, y) * (0.6 + 0.8 * fract(rnd * 97.3));
            col = col + vec3<f32>(1.1, 1.05, 0.95) * twinkle * u.sky_zenith.w;
        }
    }

    return col * u.sun_rad.w;
}

fn apply_fog(col: vec3<f32>, ro: vec3<f32>, rd: vec3<f32>, dist: f32) -> vec3<f32> {
    let density = u.fog_col.w;
    if density <= 1e-5 || dist >= INF_T * 0.5 {
        return col;
    }
    let avg_y = ro.y + rd.y * min(dist, 60.0) * 0.5;
    let h_diff = max(avg_y - u.fog_misc.x, 0.0);
    let h_atten = exp(-h_diff * u.fog_misc.y);
    let optical = clamp(density * min(dist, 120.0) * h_atten, 0.0, 12.0);
    let trans = exp(-optical);
    let sun_scatter = pow(max(dot(rd, normalize(u.sun_dir.xyz)), 0.0), 6.0);
    let inscatter = u.fog_col.xyz * u.sun_rad.w + u.sun_rad.xyz * (sun_scatter * 0.05);
    return mix(inscatter, col, trans);
}

fn slab_dist(lo: vec3<f32>, hi: vec3<f32>, ro: vec3<f32>, inv_d: vec3<f32>, max_t: f32) -> f32 {
    let t0 = (lo - ro) * inv_d;
    let t1 = (hi - ro) * inv_d;
    let tmin = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), max(min(t0.z, t1.z), 0.0));
    let tmax = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), min(max(t0.z, t1.z), max_t));
    return select(INF_T, tmin, tmax >= tmin);
}

struct HitInfo {
    t: f32,
    face: u32,
    u: f32,
    v: f32,
    is_ground: u32,
    pos: vec3<f32>,
    normal: vec3<f32>,
    color: vec3<f32>,
};

fn intersect_mesh(ro: vec3<f32>, rd: vec3<f32>, max_t_in: f32, any_hit: bool) -> HitInfo {
    var hit: HitInfo;
    hit.t = max_t_in;
    hit.face = 0xffffffffu;
    hit.is_ground = 0u;
    hit.u = 0.0;
    hit.v = 0.0;
    hit.pos = vec3<f32>(0.0);
    hit.normal = vec3<f32>(0.0, 1.0, 0.0);
    hit.color = vec3<f32>(1.0);

    if u.counts.y == 0u || u.counts.x == 0u {
        return hit;
    }

    let safe_rd = vec3<f32>(
        select(rd.x, 1e-8, abs(rd.x) < 1e-8),
        select(rd.y, 1e-8, abs(rd.y) < 1e-8),
        select(rd.z, 1e-8, abs(rd.z) < 1e-8),
    );
    let inv_d = 1.0 / safe_rd;

    var stack: array<u32, 64>;
    var sp: i32 = 0;
    if slab_dist(bvh_nodes[0].lo.xyz, bvh_nodes[0].hi.xyz, ro, inv_d, hit.t) < hit.t {
        stack[0] = 0u;
        sp = 1;
    }

    while sp > 0 {
        sp = sp - 1;
        let idx = stack[sp];
        let node = bvh_nodes[idx];
        if node.node_meta.y > 0u {
            let start = node.node_meta.x;
            let count = node.node_meta.y;
            for (var k: u32 = 0u; k < count; k = k + 1u) {
                let f_idx = bvh_faces[start + k];
                let i0 = indices[f_idx * 3u];
                let i1 = indices[f_idx * 3u + 1u];
                let i2 = indices[f_idx * 3u + 2u];
                let p0 = vertices[i0].pos.xyz;
                let p1 = vertices[i1].pos.xyz;
                let p2 = vertices[i2].pos.xyz;
                let e1 = p1 - p0;
                let e2 = p2 - p0;
                let pvec = cross(rd, e2);
                let det = dot(e1, pvec);
                if abs(det) < 1e-8 {
                    continue;
                }
                let inv_det = 1.0 / det;
                let tvec = ro - p0;
                let u_b = dot(tvec, pvec) * inv_det;
                if u_b < 0.0 || u_b > 1.0 {
                    continue;
                }
                let qvec = cross(tvec, e1);
                let v_b = dot(rd, qvec) * inv_det;
                if v_b < 0.0 || (u_b + v_b) > 1.0 {
                    continue;
                }
                let t = dot(e2, qvec) * inv_det;
                if t > 1e-4 && t < hit.t {
                    hit.t = t;
                    hit.face = f_idx;
                    hit.u = u_b;
                    hit.v = v_b;
                    if any_hit {
                        return hit;
                    }
                }
            }
        } else {
            let left_idx = node.node_meta.x;
            let right_idx = node.node_meta.z;
            let d_l = slab_dist(bvh_nodes[left_idx].lo.xyz, bvh_nodes[left_idx].hi.xyz, ro, inv_d, hit.t);
            let d_r = slab_dist(bvh_nodes[right_idx].lo.xyz, bvh_nodes[right_idx].hi.xyz, ro, inv_d, hit.t);
            if d_l < hit.t && d_r < hit.t {
                if d_l < d_r {
                    if sp < 62 {
                        stack[sp] = right_idx;
                        stack[sp + 1] = left_idx;
                        sp = sp + 2;
                    }
                } else {
                    if sp < 62 {
                        stack[sp] = left_idx;
                        stack[sp + 1] = right_idx;
                        sp = sp + 2;
                    }
                }
            } else if d_l < hit.t {
                if sp < 63 {
                    stack[sp] = left_idx;
                    sp = sp + 1;
                }
            } else if d_r < hit.t {
                if sp < 63 {
                    stack[sp] = right_idx;
                    sp = sp + 1;
                }
            }
        }
    }

    if hit.face != 0xffffffffu {
        let i0 = indices[hit.face * 3u];
        let i1 = indices[hit.face * 3u + 1u];
        let i2 = indices[hit.face * 3u + 2u];
        let w_b = max(1.0 - hit.u - hit.v, 0.0);
        let p0 = vertices[i0].pos.xyz;
        let p1 = vertices[i1].pos.xyz;
        let p2 = vertices[i2].pos.xyz;
        hit.pos = ro + rd * hit.t;
        let n_interp = vertices[i0].normal.xyz * w_b + vertices[i1].normal.xyz * hit.u + vertices[i2].normal.xyz * hit.v;
        let n_len = length(n_interp);
        var n_geom = normalize(cross(p1 - p0, p2 - p0));
        var n = select(n_geom, n_interp / n_len, n_len > 1e-5);
        if dot(n, rd) > 0.0 {
            n = -n;
        }
        hit.normal = n;
        hit.color = vertices[i0].color.xyz * w_b + vertices[i1].color.xyz * hit.u + vertices[i2].color.xyz * hit.v;
    }

    return hit;
}

fn eval_ground_albedo_rough(pos: vec3<f32>, dist: f32, kind: u32, base: vec3<f32>) -> vec2<f32> {
    // Returns (shade_multiplier, roughness)
    let fade = 1.0 / (1.0 + dist * dist * 0.0025);
    if kind == 2u {
        // Tiles
        let cell = floor(pos.xz * 1.2);
        let checker = ((i32(cell.x) + i32(cell.y)) & 1);
        let edge_x = abs(fract(pos.x * 1.2) - 0.5);
        let edge_z = abs(fract(pos.z * 1.2) - 0.5);
        let grout = smoothstep(0.47, 0.495, max(edge_x, edge_z));
        let tile_tone = select(0.86, 1.0, checker == 0);
        let s = mix(1.0, mix(tile_tone, 0.62, grout), fade);
        return vec2<f32>(s, mix(0.32, 0.85, grout));
    } else if kind == 3u {
        // Concrete
        let n1 = fbm3(pos * 1.8) * 0.14;
        let n2 = fbm3(pos * 9.0) * 0.06;
        let s = mix(1.0, clamp(0.95 + n1 + n2, 0.65, 1.2), fade);
        return vec2<f32>(s, clamp(0.75 + n1, 0.5, 0.95));
    }
    // StudioSweep / ShadowCatcher
    return vec2<f32>(1.0, 0.55);
}

fn trace_scene(ro: vec3<f32>, rd: vec3<f32>, max_t_in: f32) -> HitInfo {
    var hit = intersect_mesh(ro, rd, max_t_in, false);
    let g_kind = u.render_cfg.z;
    if g_kind != 0u && abs(rd.y) > 1e-5 {
        let t_g = (u.ground_col.w - ro.y) / rd.y;
        if t_g > 1e-4 && t_g < hit.t && t_g < 350.0 {
            hit.t = t_g;
            hit.is_ground = 1u;
            hit.pos = ro + rd * t_g;
            hit.normal = vec3<f32>(0.0, select(-1.0, 1.0, rd.y < 0.0), 0.0);
            let gr = eval_ground_albedo_rough(hit.pos, t_g, g_kind, u.ground_col.xyz);
            hit.color = u.ground_col.xyz * gr.x;
        }
    }
    return hit;
}

fn occluded(ro: vec3<f32>, rd: vec3<f32>, max_t: f32) -> bool {
    let h = intersect_mesh(ro, rd, max_t, true);
    return h.face != 0xffffffffu;
}

fn blend_splats(pos: vec3<f32>, n: vec3<f32>, base_col: vec3<f32>) -> vec3<f32> {
    if u.counts.z == 0u {
        return base_col;
    }
    if any(pos < u.splat_lo.xyz) || any(pos > u.splat_hi.xyz) {
        return base_col;
    }
    var acc_col = vec3<f32>(0.0);
    var acc_w = 0.0;
    let count = u.counts.z;
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let sp = splats[i];
        let d = pos - sp.pos_r.xyz;
        let r = max(sp.pos_r.w, 1e-4);
        let dist2 = dot(d, d);
        if dist2 >= r * r {
            continue;
        }
        let nd = max(dot(n, sp.norm_o.xyz), 0.0);
        if nd <= 0.05 {
            continue;
        }
        let q = 1.0 - sqrt(dist2) / r;
        let w = q * q * sp.norm_o.w * nd;
        acc_col = acc_col + sp.col_d.xyz * w;
        acc_w = acc_w + w;
    }
    if acc_w > 1e-4 {
        let cover = 1.0 - exp(-acc_w * 1.4);
        return mix(base_col, acc_col / acc_w, cover);
    }
    return base_col;
}

fn apply_weathering(
    pos: vec3<f32>,
    n_in: vec3<f32>,
    albedo_in: vec3<f32>,
    rough_in: f32,
) -> vec4<f32> {
    var albedo = select(albedo_in, u.mat_override.xyz, u.mat_override.w > 0.5);
    var rough = rough_in;
    let micro = u.mat_weather.y;
    let wet = u.mat_weather.z;
    if micro > 0.001 {
        let pat = fbm3(pos * 11.0);
        rough = clamp(rough + pat * micro * 0.35, 0.03, 1.0);
    }
    if wet > 0.001 {
        let puddle = smoothstep(0.25, 0.85, fbm3(pos * 3.2) * 0.5 + 0.5) * wet * max(n_in.y * 0.5 + 0.5, 0.0);
        albedo = albedo * mix(1.0, 0.58, puddle);
        rough = mix(rough, 0.04, puddle);
    }
    return vec4<f32>(albedo, rough);
}

fn compute_ao_fast(pos: vec3<f32>, n: vec3<f32>, seed: u32) -> f32 {
    let strength = u.mat_weather.x;
    if strength <= 0.01 {
        return 1.0;
    }
    var rng = seed;
    var occ = 0.0;
    let origin = pos + n * 0.002;
    for (var i = 0; i < 4; i = i + 1) {
        let dir = cosine_sample_hemisphere(rand01(&rng), rand01(&rng), n);
        if occluded(origin, dir, 0.75) {
            occ = occ + 1.0;
        }
    }
    return clamp(1.0 - strength * (occ * 0.25) * 0.85, 0.15, 1.0);
}

fn shade_fast(ro: vec3<f32>, rd: vec3<f32>, hit: HitInfo, pixel_seed: u32) -> vec3<f32> {
    let pbr_albedo = select(blend_splats(hit.pos, hit.normal, hit.color), hit.color, hit.is_ground == 1u);
    let gr = eval_ground_albedo_rough(hit.pos, hit.t, u.render_cfg.z, u.ground_col.xyz);
    let base_rough = select(u.mat_params0.x, gr.y, hit.is_ground == 1u);
    let metallic = select(u.mat_params0.y, 0.0, hit.is_ground == 1u);
    let clearcoat = select(u.mat_params1.x, 0.0, hit.is_ground == 1u);
    let cc_rough = u.mat_params1.y;
    let sheen = select(u.mat_params1.z, 0.0, hit.is_ground == 1u);
    let emission = select(u.mat_params1.w, 0.0, hit.is_ground == 1u);

    let w_res = select(
        vec4<f32>(pbr_albedo, base_rough),
        apply_weathering(hit.pos, hit.normal, pbr_albedo, base_rough),
        hit.is_ground == 0u,
    );
    let albedo = w_res.xyz;
    let rough = w_res.w;

    var n = hit.normal;
    let v = -rd;
    let origin = hit.pos + hit.normal * 0.002;
    let sun_d = normalize(u.sun_dir.xyz);

    // Direct sun / key light with hard+soft jittered shadow
    var rng = pixel_seed;
    let jitter = vec3<f32>(rand01(&rng) - 0.5, rand01(&rng) - 0.5, rand01(&rng) - 0.5) * 0.035;
    let s_dir = normalize(sun_d + jitter);
    let vis = select(1.0, 0.0, occluded(origin, s_dir, 200.0));
    var lo = eval_bsdf(n, v, sun_d, albedo, rough, metallic, clearcoat, cc_rough, sheen) * u.sun_rad.xyz * vis
        + albedo * emission;

    // Secondary soft studio key / fill when in Studio mode or low sun
    if u.fog_misc.w > 0.01 {
        let fill_d = normalize(vec3<f32>(-sun_d.x * 0.7, 0.55, -sun_d.z * 0.7 + 0.4));
        lo = lo + eval_bsdf(n, v, fill_d, albedo, rough, metallic, clearcoat, cc_rough, sheen)
            * (u.sky_horizon.xyz * 0.35 * u.fog_misc.w);
    }

    // Hemisphere + mirror IBL + AO
    let ao = compute_ao_fast(hit.pos, hit.normal, pixel_seed ^ 0x9e3779b9u);
    let sky_diff = mix(u.ground_col.xyz * 0.35, (u.sky_horizon.xyz + u.sky_zenith.xyz) * 0.55, n.y * 0.5 + 0.5) * u.sun_rad.w;
    let kd = (1.0 - metallic) * 0.85;
    lo = lo + albedo * sky_diff * kd * ao;

    // Specular environment reflection (single trace for low-roughness metals/wet surfaces/glass)
    let refl = reflect(rd, n);
    let ndotv = max(dot(n, v), 0.05);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let fres = schlick_fresnel(ndotv, f0);
    let trans = select(0.0, u.mat_params0.w, hit.is_ground == 0u);
    if trans > 0.05 || rough < 0.45 || metallic > 0.35 || clearcoat > 0.2 {
        var env_col = eval_sky(refl, false);
        if rough < 0.3 {
            let rh = trace_scene(origin, refl, 80.0);
            if rh.face != 0xffffffffu || rh.is_ground == 1u {
                let bounce_sky = eval_sky(rh.normal, false);
                let bounce_sun = select(1.0, 0.0, occluded(rh.pos + rh.normal * 0.002, sun_d, 100.0));
                env_col = rh.color * (bounce_sky * 0.45 + u.sun_rad.xyz * max(dot(rh.normal, sun_d), 0.0) * 0.3 * bounce_sun);
                env_col = apply_fog(env_col, origin, refl, rh.t);
            }
        }
        lo = lo + env_col * fres * (1.0 - rough * 0.65) * ao;

        // Simple Beer-Lambert glass preview in fast PBR mode
        if trans > 0.05 {
            let ior = max(u.mat_params0.z, 1.02);
            let refr = refract(rd, n, 1.0 / ior);
            let tdir = select(refl, normalize(refr), length(refr) > 0.01);
            let bh = trace_scene(hit.pos - hit.normal * 0.003, tdir, 60.0);
            var through = eval_sky(tdir, false);
            if bh.is_ground == 1u || bh.face != 0xffffffffu {
                through = bh.color * (eval_sky(bh.normal, false) * 0.6 + u.sun_rad.xyz * max(dot(bh.normal, sun_d), 0.0) * 0.5);
                through = apply_fog(through, hit.pos, tdir, bh.t);
            }
            lo = mix(lo, through * mix(vec3<f32>(1.0), albedo, 0.55) + env_col * fres, trans);
        }
    } else {
        lo = lo + eval_sky(refl, false) * fres * 0.35 * ao;
    }

    // Shadow catcher shows floor shadow darkening against sky
    if hit.is_ground == 1u && u.render_cfg.z == 4u {
        let sky_bg = eval_sky(rd, true);
        let shadow_factor = mix(0.28, 1.0, vis);
        return sky_bg * shadow_factor;
    }

    return apply_fog(lo, ro, rd, hit.t);
}

fn trace_pathtrace(ro_in: vec3<f32>, rd_in: vec3<f32>, rng_in: ptr<function, u32>, out_albedo: ptr<function, vec3<f32>>, out_norm: ptr<function, vec3<f32>>, out_depth: ptr<function, f32>) -> vec3<f32> {
    var ro = ro_in;
    var rd = rd_in;
    var throughput = vec3<f32>(1.0);
    var radiance = vec3<f32>(0.0);
    var first_hit = true;
    let max_bounces = max(u.render_cfg.y, 1u);

    for (var bounce: u32 = 0u; bounce <= max_bounces; bounce = bounce + 1u) {
        let hit = trace_scene(ro, rd, INF_T);
        if hit.face == 0xffffffffu && hit.is_ground == 0u {
            let sky = eval_sky(rd, bounce == 0u);
            if first_hit {
                *out_albedo = sky;
                *out_norm = -rd;
                *out_depth = 1.0e9;
                first_hit = false;
            }
            radiance = radiance + throughput * sky;
            break;
        }

        let gr = eval_ground_albedo_rough(hit.pos, hit.t, u.render_cfg.z, u.ground_col.xyz);
        let base_col = select(blend_splats(hit.pos, hit.normal, hit.color), hit.color, hit.is_ground == 1u);
        let base_rough = select(u.mat_params0.x, gr.y, hit.is_ground == 1u);
        let w_res = select(
            vec4<f32>(base_col, base_rough),
            apply_weathering(hit.pos, hit.normal, base_col, base_rough),
            hit.is_ground == 0u,
        );
        let albedo = w_res.xyz;
        let rough = max(w_res.w, 0.04);
        let metallic = select(u.mat_params0.y, 0.0, hit.is_ground == 1u);
        let trans = select(u.mat_params0.w, 0.0, hit.is_ground == 1u);
        let clearcoat = select(u.mat_params1.x, 0.0, hit.is_ground == 1u);
        let cc_rough = u.mat_params1.y;
        let sheen = select(u.mat_params1.z, 0.0, hit.is_ground == 1u);
        let emission = select(u.mat_params1.w, 0.0, hit.is_ground == 1u);

        let n = hit.normal;
        if hit.is_ground == 0u && emission > 0.001 {
            radiance = radiance + throughput * albedo * emission;
        }

        if first_hit {
            *out_albedo = albedo;
            *out_norm = n;
            *out_depth = hit.t;
            first_hit = false;

            if hit.is_ground == 1u && u.render_cfg.z == 4u {
                let sun_d = normalize(u.sun_dir.xyz);
                let jitter = build_onb(sun_d) * vec3<f32>((rand01(rng_in) - 0.5) * 0.06, (rand01(rng_in) - 0.5) * 0.06, 1.0);
                let vis = select(1.0, 0.0, occluded(hit.pos + hit.normal * 0.002, normalize(jitter), 200.0));
                radiance = radiance + throughput * eval_sky(rd, true) * mix(0.28, 1.0, vis);
                break;
            }
        }

        let v = -rd;
        let origin = hit.pos + hit.normal * 0.002;

        // NEE direct sun light (jittered over sun angular cone for soft shadows)
        if dot(u.sun_rad.xyz, vec3<f32>(1.0)) > 0.001 && trans < 0.95 {
            let sun_d = normalize(u.sun_dir.xyz);
            let spread = 0.035;
            let s_jit = normalize(sun_d + build_onb(sun_d) * vec3<f32>((rand01(rng_in) - 0.5) * spread, (rand01(rng_in) - 0.5) * spread, 0.0));
            if dot(n, s_jit) > 0.0 && !occluded(origin, s_jit, 250.0) {
                let direct = eval_bsdf(n, v, s_jit, albedo, rough, metallic, clearcoat, cc_rough, sheen) * u.sun_rad.xyz * (1.0 - trans);
                let fog_t = exp(-clamp(u.fog_col.w * min(hit.t, 120.0), 0.0, 12.0));
                radiance = radiance + throughput * min(direct, vec3<f32>(18.0)) * fog_t;
            }
        }

        // Fog in-scattering along primary segment
        if bounce == 0u && u.fog_col.w > 1e-5 {
            let trans_f = exp(-clamp(u.fog_col.w * min(hit.t, 120.0), 0.0, 12.0));
            radiance = radiance + throughput * u.fog_col.xyz * u.sun_rad.w * (1.0 - trans_f);
            throughput = throughput * trans_f;
        }

        // Sample next bounce direction: Glass vs Clearcoat/Specular vs Diffuse
        let ndotv = max(dot(n, v), 1e-4);
        let f0 = mix(vec3<f32>(0.04), albedo, metallic);
        let fres = schlick_fresnel(ndotv, f0);
        let spec_prob = clamp(max(max(fres.x, fres.y), fres.z) * (1.0 - rough * 0.5) + metallic * 0.5 + clearcoat * 0.25, 0.1, 0.95);

        let choice = rand01(rng_in);
        if trans > 0.05 && choice < trans {
            let entering = dot(rd, hit.normal) < 0.0;
            let eta = select(u.mat_params0.z, 1.0 / max(u.mat_params0.z, 1.02), entering);
            let h_vec = select(n, ggx_sample_half(rand01(rng_in), rand01(rng_in), rough * rough, n), rough > 0.05);
            let r_refl = reflect(rd, h_vec);
            let r_refr = refract(rd, h_vec, eta);
            let fres_g = 0.04 + 0.96 * pow(clamp(1.0 - abs(dot(rd, h_vec)), 0.0, 1.0), 5.0);
            if length(r_refr) < 0.01 || rand01(rng_in) < fres_g {
                rd = normalize(r_refl);
                ro = hit.pos + hit.normal * 0.002;
            } else {
                rd = normalize(r_refr);
                ro = hit.pos - hit.normal * 0.002;
                throughput = throughput * mix(vec3<f32>(1.0), albedo, 0.35);
            }
        } else if choice < trans + (1.0 - trans) * spec_prob {
            let alpha = max(rough, 0.045) * max(rough, 0.045);
            let h_vec = ggx_sample_half(rand01(rng_in), rand01(rng_in), alpha, n);
            let l_dir = normalize(reflect(-v, h_vec));
            if dot(n, l_dir) <= 0.0 {
                break;
            }
            let vdoth = max(dot(v, h_vec), 1e-4);
            let ndotl = max(dot(n, l_dir), 1e-4);
            let ndoth = max(dot(n, h_vec), 1e-4);
            let g = smith_g1(ndotl, alpha) * smith_g1(ndotv, alpha);
            let f = schlick_fresnel(vdoth, f0);
            let weight = f * g * vdoth / max(ndotv * ndoth * max(spec_prob, 0.05), 1e-4);
            throughput = throughput * min(weight, vec3<f32>(4.0));
            rd = l_dir;
            ro = origin;
        } else {
            let l_dir = cosine_sample_hemisphere(rand01(rng_in), rand01(rng_in), n);
            let kd = (vec3<f32>(1.0) - fres) * (1.0 - metallic) / max(1.0 - spec_prob, 0.05);
            throughput = throughput * albedo * min(kd, vec3<f32>(3.0));
            rd = l_dir;
            ro = origin;
        }

        // Russian roulette after bounce 1
        if bounce >= 1u {
            let p_surv = clamp(max(max(throughput.x, throughput.y), throughput.z), 0.1, 0.95);
            if rand01(rng_in) > p_surv {
                break;
            }
            throughput = throughput / p_surv;
        }
    }

    return clamp(radiance, vec3<f32>(0.0), vec3<f32>(32.0));
}

@compute @workgroup_size(8, 8, 1)
fn cs_trace(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.dims.x;
    let h = u.dims.y;
    if gid.x >= w || gid.y >= h {
        return;
    }
    let idx = gid.y * w + gid.x;
    let is_pt = u.render_cfg.x == 1u;

    if is_pt && u.counts.w == 0u && u.misc_cfg.z > 0u && u32(accum_buf[idx].w) >= u.misc_cfg.z {
        return;
    }

    let step_spp = select(1u, max(u.dims.z, 1u), is_pt);
    var sum_rad = vec3<f32>(0.0);
    var sum_alb = vec3<f32>(0.0);
    var sum_nrm = vec3<f32>(0.0);
    var sum_dep = 0.0;
    var prev_samples = 0.0;

    if is_pt && u.counts.w == 0u {
        let prev = accum_buf[idx];
        sum_rad = prev.xyz;
        prev_samples = prev.w;
        sum_alb = albedo_buf[idx].xyz * prev_samples;
        let nd_prev = normal_depth_buf[idx];
        sum_nrm = nd_prev.xyz * prev_samples;
        sum_dep = nd_prev.w * prev_samples;
    }

    let base_seed = pcg_hash(gid.x * 1973u + gid.y * 9277u + u.dims.w * 26699u + 17u);

    for (var s: u32 = 0u; s < step_spp; s = s + 1u) {
        var rng = pcg_hash(base_seed ^ (s * 7919u + 1u));
        let jx = select(0.5, rand01(&rng), is_pt);
        let jy = select(0.5, rand01(&rng), is_pt);
        let ndc_x = ((f32(gid.x) + jx) / f32(w)) * 2.0 - 1.0;
        let ndc_y = 1.0 - ((f32(gid.y) + jy) / f32(h)) * 2.0;

        let pinhole_dir = normalize(
            u.cam_fwd.xyz
            + u.cam_right.xyz * (ndc_x * u.cam_pos.w * u.cam_right.w)
            + u.cam_up.xyz * (ndc_y * u.cam_pos.w)
        );

        var ro = u.cam_pos.xyz;
        var rd = pinhole_dir;

        // Thin-lens Depth of Field
        if is_pt && u.cam_up.w > 1e-4 {
            let r_lens = sqrt(rand01(&rng)) * u.cam_up.w;
            let phi_lens = 2.0 * PI * rand01(&rng);
            let lens_off = u.cam_right.xyz * (r_lens * cos(phi_lens)) + u.cam_up.xyz * (r_lens * sin(phi_lens));
            let focus_p = ro + pinhole_dir * max(u.cam_fwd.w, 0.2);
            ro = ro + lens_off;
            rd = normalize(focus_p - ro);
        }

        if is_pt {
            var alb = vec3<f32>(0.0);
            var nrm = vec3<f32>(0.0);
            var dep = 1.0e9;
            let rad = trace_pathtrace(ro, rd, &rng, &alb, &nrm, &dep);
            sum_rad = sum_rad + rad;
            sum_alb = sum_alb + alb;
            sum_nrm = sum_nrm + nrm;
            sum_dep = sum_dep + dep;
        } else {
            let hit = trace_scene(ro, rd, INF_T);
            if hit.face == 0xffffffffu && hit.is_ground == 0u {
                let sky = eval_sky(rd, true);
                sum_rad = sky;
                sum_alb = sky;
                sum_nrm = -rd;
                sum_dep = 1.0e9;
            } else {
                let rad = shade_fast(ro, rd, hit, rng);
                sum_rad = rad;
                sum_alb = hit.color;
                sum_nrm = hit.normal;
                sum_dep = hit.t;
            }
        }
    }

    let total_samples = prev_samples + f32(step_spp);
    accum_buf[idx] = vec4<f32>(sum_rad, total_samples);
    if is_pt {
        let inv_n = 1.0 / max(total_samples, 1.0);
        albedo_buf[idx] = vec4<f32>(sum_alb * inv_n, 1.0);
        normal_depth_buf[idx] = vec4<f32>(sum_nrm * inv_n, sum_dep * inv_n);
    } else {
        albedo_buf[idx] = vec4<f32>(sum_alb, 1.0);
        normal_depth_buf[idx] = vec4<f32>(sum_nrm, sum_dep);
    }
}

fn load_radiance_denoise(idx: u32) -> vec3<f32> {
    let raw = denoise_src[idx];
    if denoise_cfg.vals.z == 1u {
        return raw.xyz / max(raw.w, 1.0);
    }
    return raw.xyz;
}

@compute @workgroup_size(8, 8, 1)
fn cs_denoise(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.dims.x;
    let h = u.dims.y;
    if gid.x >= w || gid.y >= h {
        return;
    }
    let idx = gid.y * w + gid.x;
    let c0 = load_radiance_denoise(idx);
    if u.misc_cfg.y == 0u {
        denoise_dst[idx] = vec4<f32>(c0, 1.0);
        return;
    }

    let nd0 = d_normal_depth_buf[idx];
    let n0 = nd0.xyz;
    let d0 = nd0.w;
    let is_sky = d0 > 1.0e8;
    let a0 = d_albedo_buf[idx].xyz;

    let pass_idx = f32(denoise_cfg.vals.x);
    let step = i32(denoise_cfg.vals.y);
    var kern = array<f32, 3>(0.375, 0.25, 0.0625);

    var sum = vec3<f32>(0.0);
    var wsum = 0.0;

    for (var ky: i32 = -2; ky <= 2; ky = ky + 1) {
        let sy = clamp(i32(gid.y) + ky * step, 0, i32(h) - 1);
        let wy = kern[abs(ky)];
        for (var kx: i32 = -2; kx <= 2; kx = kx + 1) {
            let sx = clamp(i32(gid.x) + kx * step, 0, i32(w) - 1);
            let sidx = u32(sy) * w + u32(sx);
            let ndj = d_normal_depth_buf[sidx];
            let dj = ndj.w;
            let j_sky = dj > 1.0e8;
            if is_sky != j_sky {
                continue;
            }
            let wk = wy * kern[abs(kx)];
            var weight = wk;
            let c1 = load_radiance_denoise(sidx);
            if !is_sky {
                let ndot = max(dot(n0, ndj.xyz), 0.0);
                let w_n = pow(ndot, 32.0);
                let d_rel = abs(d0 - dj) / (max(d0, 0.05) * (1.0 + pass_idx * 0.5));
                let w_d = exp(-d_rel * 6.0);
                let da = a0 - d_albedo_buf[sidx].xyz;
                let w_a = exp(-dot(da, da) * 18.0);
                let dc = c0 - c1;
                let c_sigma = 0.8 + pass_idx * 0.35;
                let w_c = exp(-dot(dc, dc) / (c_sigma * c_sigma));
                weight = wk * w_n * w_d * w_a * w_c;
            }
            sum = sum + c1 * weight;
            wsum = wsum + weight;
        }
    }

    let out_c = select(c0, sum / max(wsum, 1e-6), wsum > 1e-6);
    denoise_dst[idx] = vec4<f32>(out_c, 1.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_bloom_extract(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.dims.x;
    let h = u.dims.y;
    let bw = max(w / 4u, 1u);
    let bh = max(h / 4u, 1u);
    if gid.x >= bw || gid.y >= bh {
        return;
    }
    var acc = vec3<f32>(0.0);
    let div_w = bloom_cfg.vals.x == 1u;
    let exp_s = u.post0.x;
    for (var dy: u32 = 0u; dy < 4u; dy = dy + 1u) {
        for (var dx: u32 = 0u; dx < 4u; dx = dx + 1u) {
            let sx = min(gid.x * 4u + dx, w - 1u);
            let sy = min(gid.y * 4u + dy, h - 1u);
            let raw = bloom_full_src[sy * w + sx];
            let lin = select(raw.xyz, raw.xyz / max(raw.w, 1.0), div_w) * exp_s;
            let luma = dot(lin, vec3<f32>(0.2126, 0.7152, 0.0722));
            let excess = max(luma - 1.05, 0.0);
            if luma > 1e-4 && excess > 0.0 {
                acc = acc + lin * (excess / luma) * (1.0 / 16.0);
            }
        }
    }
    bloom_small_dst[gid.y * bw + gid.x] = vec4<f32>(acc, 1.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_bloom_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bw = max(u.dims.x / 4u, 1u);
    let bh = max(u.dims.y / 4u, 1u);
    if gid.x >= bw || gid.y >= bh {
        return;
    }
    let dx = i32(bloom_cfg.vals.y);
    let dy = i32(bloom_cfg.vals.z);
    var wts = array<f32, 4>(0.227027, 0.1945946, 0.1216216, 0.054054);
    var acc = bloom_blur_src[gid.y * bw + gid.x].xyz * wts[0];
    for (var k: i32 = 1; k <= 3; k = k + 1) {
        let p_x = clamp(i32(gid.x) + dx * k, 0, i32(bw) - 1);
        let p_y = clamp(i32(gid.y) + dy * k, 0, i32(bh) - 1);
        let n_x = clamp(i32(gid.x) - dx * k, 0, i32(bw) - 1);
        let n_y = clamp(i32(gid.y) - dy * k, 0, i32(bh) - 1);
        acc = acc + (bloom_blur_src[u32(p_y) * bw + u32(p_x)].xyz + bloom_blur_src[u32(n_y) * bw + u32(n_x)].xyz) * wts[k];
    }
    bloom_blur_dst[gid.y * bw + gid.x] = vec4<f32>(acc, 1.0);
}

fn agx_tonemap(x_in: vec3<f32>) -> vec3<f32> {
    let x = max(x_in, vec3<f32>(0.0));
    var val = vec3<f32>(
        0.84247906 * x.x + 0.07843360 * x.y + 0.07922375 * x.z,
        0.04232824 * x.x + 0.87846864 * x.y + 0.07916613 * x.z,
        0.04237565 * x.x + 0.07843360 * x.y + 0.87914300 * x.z,
    );
    val = clamp((log2(max(val, vec3<f32>(1e-10))) + 12.47393) / (12.47393 + 4.026069), vec3<f32>(0.0), vec3<f32>(1.0));
    let x2 = val * val;
    let x4 = x2 * x2;
    val = 15.5 * x4 * x2 - 40.14 * x4 * val + 31.96 * x4 - 6.868 * x2 * val + 0.4298 * x2 + 0.1191 * val - 0.00232;
    let out_rgb = vec3<f32>(
         1.19687900 * val.x - 0.09802088 * val.y - 0.09902975 * val.z,
        -0.05289685 * val.x + 1.15190310 * val.y - 0.09896118 * val.z,
        -0.05297163 * val.x - 0.09804345 * val.y + 1.15076470 * val.z,
    );
    return clamp(pow(clamp(out_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2)), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn pbr_neutral_tonemap(c_in: vec3<f32>) -> vec3<f32> {
    var color = max(c_in, vec3<f32>(0.0));
    let start_c = 0.8 - 0.04;
    let x = min(min(color.x, color.y), color.z);
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    color = max(color - vec3<f32>(offset), vec3<f32>(0.0));
    let peak = max(max(color.x, color.y), color.z);
    if peak < start_c {
        return clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let d = 1.0 - start_c;
    let new_peak = 1.0 - d * d / (peak + d - start_c);
    color = color * (new_peak / peak);
    let g = 1.0 / (0.15 * (peak - new_peak) + 1.0);
    return clamp(mix(vec3<f32>(new_peak), color, g), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn aces_tonemap(x_in: vec3<f32>) -> vec3<f32> {
    let x = max(x_in, vec3<f32>(0.0)) * 0.6;
    let num = x * (2.51 * x + 0.03);
    let den = x * (2.43 * x + 0.59) + 0.14;
    return clamp(num / max(den, vec3<f32>(1e-5)), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(v: vec3<f32>) -> vec3<f32> {
    let lo = v * 12.92;
    let hi = 1.055 * pow(max(v, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, v <= vec3<f32>(0.0031308));
}

@compute @workgroup_size(8, 8, 1)
fn cs_post(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.dims.x;
    let h = u.dims.y;
    if gid.x >= w || gid.y >= h {
        return;
    }
    let idx = gid.y * w + gid.x;
    let raw = post_hdr_src[idx];
    let div_w = bloom_cfg.vals.x == 1u;
    var lin = select(raw.xyz, raw.xyz / max(raw.w, 1.0), div_w) * u.post0.x;

    let bloom_amt = u.post0.y;
    if bloom_amt > 0.002 && w >= 8u && h >= 8u {
        let bw = max(w / 4u, 1u);
        let bh = max(h / 4u, 1u);
        let bx = clamp(gid.x / 4u, 0u, bw - 1u);
        let by = clamp(gid.y / 4u, 0u, bh - 1u);
        lin = lin + post_bloom_src[by * bw + bx].xyz * (bloom_amt * 0.35);
    }

    lin = lin * u.post1.xyz;

    let vig = u.post1.w;
    if vig > 0.002 {
        let dx = f32(gid.x) + 0.5 - f32(w) * 0.5;
        let dy = f32(gid.y) + 0.5 - f32(h) * 0.5;
        let half_diag = 0.5 * max(sqrt(f32(w * w + h * h)), 1.0);
        let r = sqrt(dx * dx + dy * dy) / half_diag;
        let s = clamp((r - 0.35) / 0.7, 0.0, 1.0);
        lin = lin * (1.0 - vig * 0.65 * (s * s * (3.0 - 2.0 * s)));
    }

    let tm = u.render_cfg.w;
    var mapped: vec3<f32>;
    if tm == 0u {
        mapped = agx_tonemap(lin);
    } else if tm == 1u {
        mapped = pbr_neutral_tonemap(lin);
    } else if tm == 2u {
        mapped = aces_tonemap(lin);
    } else {
        mapped = clamp(lin, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    var d = linear_to_srgb(mapped);
    let shadows = u.post0.z;
    let highlights = u.post0.w;
    if shadows > 0.001 || highlights > 0.001 {
        let luma = dot(d, vec3<f32>(0.2126, 0.7152, 0.0722));
        let target_y = clamp(
            luma + 2.2 * shadows * luma * pow(max(1.0 - luma, 0.0), 6.0)
                - 0.8 * highlights * pow(max(luma, 0.0), 4.0) * (1.0 - luma),
            0.0,
            1.0,
        );
        let sc = select(1.0, target_y / luma, luma > 1e-5);
        d = d * sc;
        let peak = max(max(d.x, d.y), d.z);
        if peak > 1.0 {
            let t = clamp((peak - 1.0) / peak, 0.0, 1.0);
            d = min(d, vec3<f32>(1.0)) * (1.0 - t) + vec3<f32>(t);
        }
    }

    let contrast = u.post2.x;
    if abs(contrast) > 0.001 {
        let s = d * d * (3.0 - 2.0 * d);
        d = clamp(d + contrast * (s - d), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let sat = u.post2.y;
    if abs(sat - 1.0) > 0.001 {
        let luma = dot(d, vec3<f32>(0.2126, 0.7152, 0.0722));
        d = clamp(vec3<f32>(luma) + (d - vec3<f32>(luma)) * sat, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let out_idx = gid.y * u.misc_cfg.w + gid.x;
    out_rgba_buf[out_idx] = pack4x8unorm(vec4<f32>(clamp(d, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0));
}
