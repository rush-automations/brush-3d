//! Edge-preserving À-Trous denoiser and non-destructive photographic finishing pipeline
//! (exposure, bloom, white balance, AgX / PBR Neutral / ACES tone mapping, shadow/highlight recovery, vignette).

use crate::material::linear_to_srgb_u8;
use brush_mesh::math::{dot, sub, Vec3};
use serde::{Deserialize, Serialize};

/// Display transform applied to linear HDR radiance.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ToneMapper {
    #[default]
    AgX,
    PbrNeutral,
    Aces,
    Standard,
}

impl ToneMapper {
    pub const ALL: &'static [ToneMapper] = &[
        ToneMapper::AgX,
        ToneMapper::PbrNeutral,
        ToneMapper::Aces,
        ToneMapper::Standard,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ToneMapper::AgX => "AgX",
            ToneMapper::PbrNeutral => "PBR Neutral",
            ToneMapper::Aces => "ACES",
            ToneMapper::Standard => "Standard",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            ToneMapper::AgX => "agx",
            ToneMapper::PbrNeutral => "neutral",
            ToneMapper::Aces => "aces",
            ToneMapper::Standard => "standard",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "agx" => Some(ToneMapper::AgX),
            "neutral" | "pbrneutral" | "pbr-neutral" => Some(ToneMapper::PbrNeutral),
            "aces" | "acesfilmic" => Some(ToneMapper::Aces),
            "standard" | "clamp" | "srgb" => Some(ToneMapper::Standard),
            _ => None,
        }
    }
}

/// Instant photographic finishing settings applied over linear HDR radiance without re-tracing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PostFx {
    pub tone_mapper: ToneMapper,
    /// Manual exposure offset in EV (`-5.0..=5.0`).
    pub exposure_ev: f32,
    /// Luminance-preserving shadow lift (`0.0..=1.0`).
    pub shadows: f32,
    /// Luminance-preserving highlight roll-off (`0.0..=1.0`).
    pub highlights: f32,
    /// White balance colour temperature in Kelvin (`2500.0..=10500.0`, neutral `6500.0`).
    pub temperature_k: f32,
    /// Green (`-1.0`) to magenta (`+1.0`) white-balance tint.
    pub tint: f32,
    /// S-curve contrast (`-1.0..=1.0`).
    pub contrast: f32,
    /// Colour saturation (`0.0..=2.0`, neutral `1.0`).
    pub saturation: f32,
    /// Linear highlight bloom (`0.0..=1.0`).
    pub bloom: f32,
    /// Radial lens vignette (`0.0..=1.0`).
    pub vignette: f32,
    /// Enable edge-preserving À-Trous denoising on path-traced buffers.
    pub denoise: bool,
}

impl Default for PostFx {
    fn default() -> Self {
        Self {
            tone_mapper: ToneMapper::AgX,
            exposure_ev: 0.0,
            shadows: 0.0,
            highlights: 0.0,
            temperature_k: 6500.0,
            tint: 0.0,
            contrast: 0.0,
            saturation: 1.0,
            bloom: 0.12,
            vignette: 0.10,
            denoise: true,
        }
    }
}

/// Edge-avoiding À-Trous wavelet filter guided by surface albedo, world normal, and primary hit depth.
pub fn denoise_atrous(
    radiance: &[[f32; 3]],
    albedo: &[[f32; 3]],
    normal: &[Vec3],
    depth: &[f32],
    width: usize,
    height: usize,
    passes: usize,
) -> Vec<[f32; 3]> {
    let n = width * height;
    if passes == 0 || n == 0 || radiance.len() != n {
        return radiance.to_vec();
    }
    const KERNEL: [f32; 3] = [3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];
    let mut ping = radiance.to_vec();
    let mut pong = vec![[0.0f32; 3]; n];

    for pass in 0..passes {
        let step = 1isize << pass;
        let ping_ref = &ping;
        for_each_row_mut(&mut pong, width, |y, row| {
            for (x, dst) in row.iter_mut().enumerate() {
                let idx = y * width + x;
                let c0 = ping_ref[idx];
                let a0 = albedo[idx];
                let n0 = normal[idx];
                let d0 = depth[idx];
                let is_sky = !d0.is_finite() || d0 > 1e8;

                let mut sum = [0.0f32; 3];
                let mut wsum = 0.0f32;

                for ky in -2isize..=2 {
                    let sy = (y as isize + ky * step).clamp(0, height as isize - 1) as usize;
                    let wy = KERNEL[ky.unsigned_abs()];
                    for kx in -2isize..=2 {
                        let sx = (x as isize + kx * step).clamp(0, width as isize - 1) as usize;
                        let sidx = sy * width + sx;
                        let dj = depth[sidx];
                        let j_sky = !dj.is_finite() || dj > 1e8;
                        if is_sky != j_sky {
                            continue;
                        }
                        let w_kern = wy * KERNEL[kx.unsigned_abs()];
                        let w = if is_sky {
                            w_kern
                        } else {
                            let ndot = dot(n0, normal[sidx]).max(0.0);
                            let w_n = libm::powf(ndot, 32.0);
                            let d_rel =
                                libm::fabsf(d0 - dj) / (d0.max(0.05) * (1.0 + pass as f32 * 0.5));
                            let w_d = libm::expf(-d_rel * 6.0);
                            let da = sub(a0, albedo[sidx]);
                            let w_a = libm::expf(-dot(da, da) * 18.0);
                            let dc = sub(c0, ping_ref[sidx]);
                            let c_sigma = 0.8 + pass as f32 * 0.35;
                            let w_c = libm::expf(-dot(dc, dc) / (c_sigma * c_sigma));
                            w_kern * w_n * w_d * w_a * w_c
                        };
                        let c1 = ping_ref[sidx];
                        sum[0] += c1[0] * w;
                        sum[1] += c1[1] * w;
                        sum[2] += c1[2] * w;
                        wsum += w;
                    }
                }

                *dst = if wsum > 1e-6 {
                    [sum[0] / wsum, sum[1] / wsum, sum[2] / wsum]
                } else {
                    c0
                };
            }
        });
        std::mem::swap(&mut ping, &mut pong);
    }

    ping
}

/// Applies exposure, bloom, white balance, tone mapping, shadow/highlight recovery, contrast, saturation, and vignette.
pub fn finish_frame(
    linear_hdr: &[[f32; 3]],
    width: usize,
    height: usize,
    auto_ev: f32,
    fx: &PostFx,
) -> Vec<u8> {
    let n = width * height;
    let mut out = vec![255u8; n * 4];
    if n == 0 || linear_hdr.len() != n {
        return out;
    }

    let exp_scale = libm::powf(2.0, (auto_ev + fx.exposure_ev).clamp(-10.0, 10.0));
    let mut exposed = vec![[0.0f32; 3]; n];
    for (i, &c) in linear_hdr.iter().enumerate() {
        exposed[i] = [
            sanitized(c[0] * exp_scale),
            sanitized(c[1] * exp_scale),
            sanitized(c[2] * exp_scale),
        ];
    }

    // Optional separable highlight bloom in linear HDR space.
    let bloom_amt = fx.bloom.clamp(0.0, 1.0);
    let bloom_buf = if bloom_amt > 0.002 && width >= 8 && height >= 8 {
        Some(compute_bloom(&exposed, width, height))
    } else {
        None
    };

    let wb = white_balance_gain(fx.temperature_k, fx.tint);
    let shadows = fx.shadows.clamp(0.0, 1.0);
    let highlights = fx.highlights.clamp(0.0, 1.0);
    let contrast = fx.contrast.clamp(-1.0, 1.0);
    let sat = fx.saturation.clamp(0.0, 2.0);
    let vig = fx.vignette.clamp(0.0, 1.0);

    let cx = width as f32 * 0.5;
    let cy = height as f32 * 0.5;
    let half_diag = 0.5 * libm::sqrtf((width * width + height * height) as f32).max(1.0);

    for_each_row_mut(&mut out, width * 4, |y, row| {
        for x in 0..width {
            let i = y * width + x;
            let mut lin = exposed[i];
            if let Some(ref b) = bloom_buf {
                let k = bloom_amt * 0.35;
                lin[0] += b[i][0] * k;
                lin[1] += b[i][1] * k;
                lin[2] += b[i][2] * k;
            }
            lin[0] *= wb[0];
            lin[1] *= wb[1];
            lin[2] *= wb[2];

            // Vignette in linear space before display transform.
            if vig > 0.002 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let r = libm::sqrtf(dx * dx + dy * dy) / half_diag;
                let s = ((r - 0.35) / 0.7).clamp(0.0, 1.0);
                let falloff = 1.0 - vig * 0.65 * (s * s * (3.0 - 2.0 * s));
                lin[0] *= falloff;
                lin[1] *= falloff;
                lin[2] *= falloff;
            }

            // Tone mapping outputs linear display-referred values in 0..1.
            let mapped = match fx.tone_mapper {
                ToneMapper::AgX => agx_tonemap(lin),
                ToneMapper::PbrNeutral => pbr_neutral_tonemap(lin),
                ToneMapper::Aces => aces_tonemap(lin),
                ToneMapper::Standard => [
                    lin[0].clamp(0.0, 1.0),
                    lin[1].clamp(0.0, 1.0),
                    lin[2].clamp(0.0, 1.0),
                ],
            };

            // Convert to gamma-encoded display space for perceptual shadow/highlight/contrast grading.
            let mut d = [
                linear_to_display(mapped[0]),
                linear_to_display(mapped[1]),
                linear_to_display(mapped[2]),
            ];

            if shadows > 0.001 || highlights > 0.001 {
                let luma = 0.2126 * d[0] + 0.7152 * d[1] + 0.0722 * d[2];
                let target_y = (luma + 2.2 * shadows * luma * libm::powf(1.0 - luma, 6.0)
                    - 0.8 * highlights * libm::powf(luma, 4.0) * (1.0 - luma))
                    .clamp(0.0, 1.0);
                let scale = if luma > 1e-5 { target_y / luma } else { 1.0 };
                d[0] *= scale;
                d[1] *= scale;
                d[2] *= scale;
                let peak = d[0].max(d[1].max(d[2]));
                if peak > 1.0 {
                    let t = ((peak - 1.0) / peak).clamp(0.0, 1.0);
                    for c in &mut d {
                        *c = c.min(1.0) * (1.0 - t) + t;
                    }
                }
            }

            if libm::fabsf(contrast) > 0.001 {
                for c in &mut d {
                    let s = *c * *c * (3.0 - 2.0 * *c);
                    *c = (*c + contrast * (s - *c)).clamp(0.0, 1.0);
                }
            }

            if libm::fabsf(sat - 1.0) > 0.001 {
                let luma = 0.2126 * d[0] + 0.7152 * d[1] + 0.0722 * d[2];
                for c in &mut d {
                    *c = (luma + (*c - luma) * sat).clamp(0.0, 1.0);
                }
            }

            row[x * 4] = libm::roundf(d[0].clamp(0.0, 1.0) * 255.0) as u8;
            row[x * 4 + 1] = libm::roundf(d[1].clamp(0.0, 1.0) * 255.0) as u8;
            row[x * 4 + 2] = libm::roundf(d[2].clamp(0.0, 1.0) * 255.0) as u8;
            row[x * 4 + 3] = 255;
        }
    });

    out
}

fn for_each_row_mut<T: Send + Sync>(
    buf: &mut [T],
    row_stride: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    if row_stride == 0 || buf.is_empty() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 16))
            .unwrap_or(1);
        let rows = buf.len() / row_stride;
        if threads > 1 && rows >= 8 {
            let rows_per_chunk = rows.div_ceil(threads);
            let f_ref = &f;
            std::thread::scope(|scope| {
                for (chunk_idx, chunk) in buf.chunks_mut(rows_per_chunk * row_stride).enumerate() {
                    let y_start = chunk_idx * rows_per_chunk;
                    scope.spawn(move || {
                        for (dy, row) in chunk.chunks_mut(row_stride).enumerate() {
                            f_ref(y_start + dy, row);
                        }
                    });
                }
            });
            return;
        }
    }
    for (y, row) in buf.chunks_mut(row_stride).enumerate() {
        f(y, row);
    }
}

#[inline]
fn sanitized(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

#[inline]
fn linear_to_display(v: f32) -> f32 {
    linear_to_srgb_u8(v) as f32 / 255.0
}

fn compute_bloom(exposed: &[[f32; 3]], width: usize, height: usize) -> Vec<[f32; 3]> {
    let f = 4usize;
    let bw = (width / f).max(1);
    let bh = (height / f).max(1);
    let mut small = vec![[0.0f32; 3]; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut acc = [0.0f32; 3];
            for dy in 0..f {
                let sy = (by * f + dy).min(height - 1);
                for dx in 0..f {
                    let sx = (bx * f + dx).min(width - 1);
                    let c = exposed[sy * width + sx];
                    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
                    if lum > 0.95 {
                        let w = ((lum - 0.95) / lum).min(1.0);
                        acc[0] += c[0] * w;
                        acc[1] += c[1] * w;
                        acc[2] += c[2] * w;
                    }
                }
            }
            let inv = 1.0 / (f * f) as f32;
            small[by * bw + bx] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
        }
    }

    let r = 6isize;
    let sigma = 2.6f32;
    let mut weights = [0.0f32; 13];
    let mut wsum = 0.0f32;
    for k in -r..=r {
        let w = libm::expf(-0.5 * (k as f32 / sigma) * (k as f32 / sigma));
        weights[(k + r) as usize] = w;
        wsum += w;
    }
    for w in &mut weights {
        *w /= wsum;
    }

    let mut tmp = vec![[0.0f32; 3]; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut s = [0.0f32; 3];
            for k in -r..=r {
                let sx = (bx as isize + k).clamp(0, bw as isize - 1) as usize;
                let w = weights[(k + r) as usize];
                let c = small[by * bw + sx];
                s[0] += c[0] * w;
                s[1] += c[1] * w;
                s[2] += c[2] * w;
            }
            tmp[by * bw + bx] = s;
        }
    }

    let mut blurred = vec![[0.0f32; 3]; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut s = [0.0f32; 3];
            for k in -r..=r {
                let sy = (by as isize + k).clamp(0, bh as isize - 1) as usize;
                let w = weights[(k + r) as usize];
                let c = tmp[sy * bw + bx];
                s[0] += c[0] * w;
                s[1] += c[1] * w;
                s[2] += c[2] * w;
            }
            blurred[by * bw + bx] = s;
        }
    }

    let mut full = vec![[0.0f32; 3]; width * height];
    for y in 0..height {
        let fy = ((y as f32 + 0.5) * bh as f32 / height as f32 - 0.5).clamp(0.0, (bh - 1) as f32);
        let y0 = libm::floorf(fy) as usize;
        let y1 = (y0 + 1).min(bh - 1);
        let ty = fy - y0 as f32;
        for x in 0..width {
            let fx =
                ((x as f32 + 0.5) * bw as f32 / width as f32 - 0.5).clamp(0.0, (bw - 1) as f32);
            let x0 = libm::floorf(fx) as usize;
            let x1 = (x0 + 1).min(bw - 1);
            let tx = fx - x0 as f32;
            let c00 = blurred[y0 * bw + x0];
            let c10 = blurred[y0 * bw + x1];
            let c01 = blurred[y1 * bw + x0];
            let c11 = blurred[y1 * bw + x1];
            let mut c = [0.0f32; 3];
            for k in 0..3 {
                let top = c00[k] + (c10[k] - c00[k]) * tx;
                let bot = c01[k] + (c11[k] - c01[k]) * tx;
                c[k] = top + (bot - top) * ty;
            }
            full[y * width + x] = c;
        }
    }
    full
}

fn kelvin_rgb(temp_k: f32) -> [f32; 3] {
    let t = temp_k.clamp(1500.0, 25000.0) / 100.0;
    let r = if t <= 66.0 {
        255.0
    } else {
        329.69873 * libm::powf(t - 60.0, -0.13320476)
    };
    let g = if t <= 66.0 {
        99.4708 * libm::logf(t) - 161.11957
    } else {
        288.12216 * libm::powf(t - 60.0, -0.07551485)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.51773 * libm::logf(t - 10.0) - 305.0448
    };
    [
        r.clamp(1.0, 255.0) / 255.0,
        g.clamp(1.0, 255.0) / 255.0,
        b.clamp(1.0, 255.0) / 255.0,
    ]
}

fn white_balance_gain(temp_k: f32, tint: f32) -> [f32; 3] {
    let a = kelvin_rgb(6500.0);
    let b = kelvin_rgb(temp_k);
    let t = tint.clamp(-1.0, 1.0);
    let g = [
        libm::powf(a[0] / b[0], 2.2) * (1.0 + 0.2 * t),
        libm::powf(a[1] / b[1], 2.2) * (1.0 - 0.2 * t),
        libm::powf(a[2] / b[2], 2.2) * (1.0 + 0.2 * t),
    ];
    let luma = (0.2126 * g[0] + 0.7152 * g[1] + 0.0722 * g[2]).max(1e-5);
    [g[0] / luma, g[1] / luma, g[2] / luma]
}

/// AgX display transform (inset primaries, 6th-order polynomial sigmoid, outset back to linear sRGB).
fn agx_tonemap(lin: [f32; 3]) -> [f32; 3] {
    let m_in = [
        [0.84247906, 0.0784336, 0.07922375],
        [0.04232824, 0.87846864, 0.07916613],
        [0.04237565, 0.0784336, 0.879143],
    ];
    let m_out = [
        [1.196879, -0.09802088, -0.09902975],
        [-0.05289685, 1.1519031, -0.09896118],
        [-0.05297163, -0.09804345, 1.1507647],
    ];
    let v = mul_mat3(m_in, lin);
    let mut x = [0.0f32; 3];
    const MIN_EV: f32 = -12.47393;
    const MAX_EV: f32 = 4.026069;
    for i in 0..3 {
        let log2v = libm::log2f(v[i].max(1e-10));
        let norm = ((log2v - MIN_EV) / (MAX_EV - MIN_EV)).clamp(0.0, 1.0);
        let t2 = norm * norm;
        let t4 = t2 * t2;
        x[i] = 15.5 * t4 * t2 - 40.14 * t4 * norm + 31.96 * t4 - 6.868 * t2 * norm
            + 0.4298 * t2
            + 0.1191 * norm
            - 0.00232;
    }
    let out = mul_mat3(m_out, x);
    [
        libm::powf(out[0].clamp(0.0, 1.0), 2.2),
        libm::powf(out[1].clamp(0.0, 1.0), 2.2),
        libm::powf(out[2].clamp(0.0, 1.0), 2.2),
    ]
}

/// Khronos PBR Neutral tone mapper: preserves midtones/saturated hues with smooth highlight compression.
fn pbr_neutral_tonemap(mut c: [f32; 3]) -> [f32; 3] {
    const START_COMP: f32 = 0.8 - 0.04;
    const DESAT: f32 = 0.15;
    let x = c[0].min(c[1].min(c[2]));
    let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    c[0] = (c[0] - offset).max(0.0);
    c[1] = (c[1] - offset).max(0.0);
    c[2] = (c[2] - offset).max(0.0);
    let peak = c[0].max(c[1].max(c[2]));
    if peak < START_COMP {
        return c;
    }
    const D: f32 = 1.0 - START_COMP;
    let new_peak = 1.0 - D * D / (peak + D - START_COMP);
    let scale = new_peak / peak;
    c[0] *= scale;
    c[1] *= scale;
    c[2] *= scale;
    let g = 1.0 / (DESAT * (peak - new_peak) + 1.0);
    [
        c[0] * g + new_peak * (1.0 - g),
        c[1] * g + new_peak * (1.0 - g),
        c[2] * g + new_peak * (1.0 - g),
    ]
}

fn aces_tonemap(c: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let x = c[i] * 0.6;
        out[i] = ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0);
    }
    out
}

#[inline]
fn mul_mat3(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}
