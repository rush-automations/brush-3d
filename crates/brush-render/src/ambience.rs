//! Cohesive lighting environment ("Ambience"): physical sky dome, air-mass sun lighting,
//! procedural horizon ground planes, and height-graded atmospheric fog.

use brush_mesh::detail::fbm;
use brush_mesh::math::{dot, floor, norm, Vec3};
use serde::{Deserialize, Serialize};

/// Named lighting & atmosphere presets.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum AmbiencePreset {
    #[default]
    Studio,
    Daylight,
    GoldenHour,
    Overcast,
    Dusk,
    Night,
}

impl AmbiencePreset {
    pub const ALL: &'static [AmbiencePreset] = &[
        AmbiencePreset::Studio,
        AmbiencePreset::Daylight,
        AmbiencePreset::GoldenHour,
        AmbiencePreset::Overcast,
        AmbiencePreset::Dusk,
        AmbiencePreset::Night,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AmbiencePreset::Studio => "Studio",
            AmbiencePreset::Daylight => "Daylight",
            AmbiencePreset::GoldenHour => "Golden Hour",
            AmbiencePreset::Overcast => "Overcast",
            AmbiencePreset::Dusk => "Dusk",
            AmbiencePreset::Night => "Night",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            AmbiencePreset::Studio => "studio",
            AmbiencePreset::Daylight => "daylight",
            AmbiencePreset::GoldenHour => "golden",
            AmbiencePreset::Overcast => "overcast",
            AmbiencePreset::Dusk => "dusk",
            AmbiencePreset::Night => "night",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "studio" => Some(AmbiencePreset::Studio),
            "day" | "daylight" => Some(AmbiencePreset::Daylight),
            "golden" | "goldenhour" | "golden-hour" | "sunset" => Some(AmbiencePreset::GoldenHour),
            "overcast" | "cloudy" => Some(AmbiencePreset::Overcast),
            "dusk" | "twilight" => Some(AmbiencePreset::Dusk),
            "night" => Some(AmbiencePreset::Night),
            _ => None,
        }
    }
}

/// Analytic infinite ground plane styles that sit directly under the mesh.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum GroundKind {
    None,
    #[default]
    StudioSweep,
    Tiles,
    Concrete,
    ShadowCatcher,
}

impl GroundKind {
    pub const ALL: &'static [GroundKind] = &[
        GroundKind::StudioSweep,
        GroundKind::Tiles,
        GroundKind::Concrete,
        GroundKind::ShadowCatcher,
        GroundKind::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            GroundKind::None => "None",
            GroundKind::StudioSweep => "Studio Sweep",
            GroundKind::Tiles => "Tiles",
            GroundKind::Concrete => "Concrete",
            GroundKind::ShadowCatcher => "Shadow Catcher",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            GroundKind::None => "none",
            GroundKind::StudioSweep => "studio",
            GroundKind::Tiles => "tiles",
            GroundKind::Concrete => "concrete",
            GroundKind::ShadowCatcher => "shadow",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(GroundKind::None),
            "studio" | "studiosweep" | "sweep" => Some(GroundKind::StudioSweep),
            "tiles" | "tile" | "grid" => Some(GroundKind::Tiles),
            "concrete" | "stone" => Some(GroundKind::Concrete),
            "shadow" | "shadowcatcher" | "catcher" => Some(GroundKind::ShadowCatcher),
            _ => None,
        }
    }
}

/// Height-graded exponential distance fog evaluated in linear radiance before tone mapping.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FogSettings {
    /// Optical density (`0.0..=1.0`, `0.0` disables fog).
    pub density: f32,
    /// Height above the ground plane where fog stays dense (meters).
    pub height: f32,
    /// Vertical falloff scale above `height` (meters).
    pub falloff: f32,
    /// Distance from camera before fog begins (meters).
    pub start: f32,
}

impl Default for FogSettings {
    fn default() -> Self {
        Self {
            density: 0.0,
            height: 2.0,
            falloff: 8.0,
            start: 0.5,
        }
    }
}

/// Evaluated surface sample on the analytic ground plane.
#[derive(Clone, Copy, Debug)]
pub struct GroundSample {
    pub albedo: [f32; 3],
    pub roughness: f32,
    pub metalness: f32,
    pub clearcoat: f32,
    pub normal: Vec3,
    pub is_shadow_catcher: bool,
}

/// Complete lighting, sky, ground, and atmospheric fog state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Ambience {
    pub preset: AmbiencePreset,
    /// Sun elevation above the horizon in degrees (`-35.0..=85.0`).
    pub sun_elevation_deg: f32,
    /// Sun azimuth around +Y in degrees (`0.0..=360.0`).
    pub sun_azimuth_deg: f32,
    /// Direct key / sun intensity multiplier (`0.0..=4.0`).
    pub sun_intensity: f32,
    /// Angular radius of the sun disc / soft shadow cone in degrees (`0.3..=18.0`).
    pub sun_softness_deg: f32,
    /// Atmospheric turbidity / haze (`0.2..=4.0`).
    pub sky_haze: f32,
    /// Indirect sky fill multiplier (`0.1..=3.0`).
    pub ambient_strength: f32,
    pub ground: GroundKind,
    /// Optional explicit ground plane height (`None` snaps to the mesh bounding box bottom).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_y: Option<f32>,
    pub fog: FogSettings,
    pub auto_exposure: bool,
}

impl Default for Ambience {
    fn default() -> Self {
        Self::from_preset(AmbiencePreset::Studio)
    }
}

impl Ambience {
    pub fn from_preset(preset: AmbiencePreset) -> Self {
        match preset {
            AmbiencePreset::Studio => Self {
                preset,
                sun_elevation_deg: 46.0,
                sun_azimuth_deg: 38.0,
                sun_intensity: 1.0,
                sun_softness_deg: 9.0,
                sky_haze: 0.6,
                ambient_strength: 1.0,
                ground: GroundKind::StudioSweep,
                ground_y: None,
                fog: FogSettings::default(),
                auto_exposure: true,
            },
            AmbiencePreset::Daylight => Self {
                preset,
                sun_elevation_deg: 44.0,
                sun_azimuth_deg: 42.0,
                sun_intensity: 1.0,
                sun_softness_deg: 1.1,
                sky_haze: 0.9,
                ambient_strength: 1.0,
                ground: GroundKind::Tiles,
                ground_y: None,
                fog: FogSettings {
                    density: 0.04,
                    height: 3.0,
                    falloff: 14.0,
                    start: 4.0,
                },
                auto_exposure: true,
            },
            AmbiencePreset::GoldenHour => Self {
                preset,
                sun_elevation_deg: 7.5,
                sun_azimuth_deg: 55.0,
                sun_intensity: 1.15,
                sun_softness_deg: 1.8,
                sky_haze: 1.6,
                ambient_strength: 1.0,
                ground: GroundKind::Concrete,
                ground_y: None,
                fog: FogSettings {
                    density: 0.09,
                    height: 2.5,
                    falloff: 10.0,
                    start: 3.0,
                },
                auto_exposure: true,
            },
            AmbiencePreset::Overcast => Self {
                preset,
                sun_elevation_deg: 52.0,
                sun_azimuth_deg: 30.0,
                sun_intensity: 0.35,
                sun_softness_deg: 16.0,
                sky_haze: 2.8,
                ambient_strength: 1.25,
                ground: GroundKind::Concrete,
                ground_y: None,
                fog: FogSettings {
                    density: 0.14,
                    height: 4.0,
                    falloff: 14.0,
                    start: 2.5,
                },
                auto_exposure: true,
            },
            AmbiencePreset::Dusk => Self {
                preset,
                sun_elevation_deg: -2.0,
                sun_azimuth_deg: 65.0,
                sun_intensity: 0.7,
                sun_softness_deg: 2.5,
                sky_haze: 1.7,
                ambient_strength: 1.1,
                ground: GroundKind::Concrete,
                ground_y: None,
                fog: FogSettings {
                    density: 0.08,
                    height: 2.0,
                    falloff: 9.0,
                    start: 2.5,
                },
                auto_exposure: true,
            },
            AmbiencePreset::Night => Self {
                preset,
                sun_elevation_deg: -22.0,
                sun_azimuth_deg: 135.0,
                sun_intensity: 1.0,
                sun_softness_deg: 1.4,
                sky_haze: 0.7,
                ambient_strength: 1.0,
                ground: GroundKind::Concrete,
                ground_y: None,
                fog: FogSettings {
                    density: 0.06,
                    height: 2.0,
                    falloff: 8.0,
                    start: 3.0,
                },
                auto_exposure: true,
            },
        }
    }

    /// Unit vector pointing toward the primary light source (sun, studio key, or moon at night).
    pub fn sun_direction(&self) -> Vec3 {
        if self.preset == AmbiencePreset::Night {
            let elev = 32.0_f32.to_radians();
            let az = (self.sun_azimuth_deg + 140.0).to_radians();
            let ce = libm::cosf(elev);
            return norm([ce * libm::sinf(az), libm::sinf(elev), ce * libm::cosf(az)]);
        }
        let elev = self.sun_elevation_deg.clamp(-85.0, 89.0).to_radians();
        let az = self.sun_azimuth_deg.to_radians();
        let ce = libm::cosf(elev);
        norm([ce * libm::sinf(az), libm::sinf(elev), ce * libm::cosf(az)])
    }

    /// Radiance emitted by the primary light source, attenuated by atmospheric air mass.
    pub fn sun_radiance(&self) -> [f32; 3] {
        let s = self.sun_intensity.max(0.0);
        if self.preset == AmbiencePreset::Studio {
            return [5.4 * s, 5.2 * s, 4.9 * s];
        }
        if self.preset == AmbiencePreset::Night {
            return [0.22 * s, 0.28 * s, 0.42 * s];
        }
        if self.sun_elevation_deg < -1.5 {
            return [0.0, 0.0, 0.0];
        }
        let e = self.sun_elevation_deg.max(0.1);
        // Kasten-Young approximate optical air mass
        let sin_e = libm::sinf(e.to_radians());
        let air_mass = 1.0 / (sin_e + 0.50572 * libm::powf(e + 6.07995, -1.6364)).max(0.05);
        let haze = self.sky_haze.clamp(0.1, 5.0);
        let ext = [
            0.052 + 0.015 * haze,
            0.105 + 0.020 * haze,
            0.255 + 0.032 * haze,
        ];
        let horizon_fade = ((self.sun_elevation_deg + 1.5) / 3.0).clamp(0.0, 1.0);
        let base = if self.preset == AmbiencePreset::Overcast {
            3.2 * s
        } else if self.preset == AmbiencePreset::GoldenHour {
            11.0 * s
        } else {
            8.5 * s
        } * horizon_fade;
        [
            base * libm::expf(-air_mass * ext[0]),
            base * libm::expf(-air_mass * ext[1]),
            base * libm::expf(-air_mass * ext[2]),
        ]
    }

    /// Automatic exposure compensation (EV) matched to the preset's overall radiance energy.
    pub fn auto_exposure_ev(&self) -> f32 {
        if !self.auto_exposure {
            return 0.0;
        }
        match self.preset {
            AmbiencePreset::Studio => -0.15,
            AmbiencePreset::Daylight => -1.05,
            AmbiencePreset::GoldenHour => -0.40,
            AmbiencePreset::Overcast => -0.40,
            AmbiencePreset::Dusk => 0.70,
            AmbiencePreset::Night => 1.75,
        }
    }

    /// Evaluates the procedural sky dome for direction `dir` (unit vector in world space).
    pub fn eval_sky(&self, dir: Vec3, include_sun_disc: bool) -> [f32; 3] {
        let d = norm(dir);
        let y = d[1].clamp(-1.0, 1.0);
        let amb = self.ambient_strength.clamp(0.05, 4.0);

        if self.preset == AmbiencePreset::Studio {
            // Smooth cyclorama studio dome with warm overhead key bounce and cool rim fill.
            let t = ((y + 0.25) / 1.25).clamp(0.0, 1.0);
            let t = t * t * (3.0 - 2.0 * t);
            let floor_col = [0.44, 0.45, 0.47];
            let zenith_col = [0.88, 0.90, 0.94];
            let mut sky = [
                floor_col[0] + (zenith_col[0] - floor_col[0]) * t,
                floor_col[1] + (zenith_col[1] - floor_col[1]) * t,
                floor_col[2] + (zenith_col[2] - floor_col[2]) * t,
            ];
            let sun_dir = self.sun_direction();
            let cos_theta = dot(d, sun_dir).clamp(-1.0, 1.0);
            // Large studio softbox glow
            let softbox = libm::powf(cos_theta.max(0.0), 16.0) * 1.45;
            let fill = libm::powf((-d[0] * 0.65 + d[1] * 0.45 - d[2] * 0.45).max(0.0), 4.0) * 0.28;
            for c in 0..3 {
                sky[c] = sky[c] * amb + softbox + fill * [0.75, 0.85, 1.0][c];
            }
            if include_sun_disc && cos_theta > 0.988 {
                let edge = ((cos_theta - 0.988) / 0.012).clamp(0.0, 1.0);
                let disc = edge * edge * 4.5 * self.sun_intensity;
                sky[0] += disc;
                sky[1] += disc * 0.97;
                sky[2] += disc * 0.92;
            }
            return sky;
        }

        if self.preset == AmbiencePreset::Night {
            let up = y.max(0.0);
            let horizon = libm::expf(-up * 6.0);
            let mut sky = [
                (0.012 + 0.028 * horizon) * amb,
                (0.018 + 0.036 * horizon) * amb,
                (0.042 + 0.068 * horizon) * amb,
            ];
            if y > 0.02 {
                // Deterministic starfield from quantized sky-sphere cells.
                let cell = [
                    floor(d[0] * 210.0) as i32,
                    floor(d[1] * 210.0) as i32,
                    floor(d[2] * 210.0) as i32,
                ];
                let h = star_hash(cell[0], cell[1], cell[2]);
                if h > 0.994 {
                    let b = ((h - 0.994) / 0.006) * 0.85;
                    sky[0] += b * 0.9;
                    sky[1] += b * 0.95;
                    sky[2] += b;
                }
            }
            let moon_dir = self.sun_direction();
            let cm = dot(d, moon_dir).clamp(-1.0, 1.0);
            let halo = libm::powf(cm.max(0.0), 28.0) * 0.14;
            sky[0] += halo * 0.65;
            sky[1] += halo * 0.78;
            sky[2] += halo;
            if include_sun_disc && cm > 0.9992 {
                let m = ((cm - 0.9992) / 0.0008).clamp(0.0, 1.0);
                sky[0] += m * 2.2;
                sky[1] += m * 2.3;
                sky[2] += m * 2.5;
            }
            return sky;
        }

        // Physical daylight / golden hour / overcast / dusk gradient.
        let sun_dir = self.sun_direction();
        let sun_elev = self.sun_elevation_deg;
        let haze = self.sky_haze.clamp(0.2, 4.0);
        let up = y.max(0.0);
        let cos_sun = dot(d, sun_dir).clamp(-1.0, 1.0);

        let warmth = (1.0 - (sun_elev / 28.0).clamp(0.0, 1.0)).clamp(0.0, 1.0);
        let dusk_dim = ((sun_elev + 10.0) / 14.0).clamp(0.18, 1.0);

        let mut zenith = [
            (0.11 + 0.16 * (haze - 0.6).max(0.0) * 0.28) * dusk_dim,
            (0.28 + 0.14 * (haze - 0.6).max(0.0) * 0.25) * dusk_dim,
            (0.76 - 0.12 * warmth) * dusk_dim,
        ];
        let mut horizon = [
            (0.56 + 0.36 * warmth) * dusk_dim,
            (0.68 + 0.12 * warmth) * dusk_dim,
            (0.86 - 0.28 * warmth) * dusk_dim,
        ];

        if self.preset == AmbiencePreset::Overcast {
            zenith = [0.46, 0.50, 0.56];
            horizon = [0.64, 0.67, 0.71];
        }

        let grad = libm::powf(1.0 - up, 2.6);
        let mut sky = [
            (zenith[0] + (horizon[0] - zenith[0]) * grad) * amb,
            (zenith[1] + (horizon[1] - zenith[1]) * grad) * amb,
            (zenith[2] + (horizon[2] - zenith[2]) * grad) * amb,
        ];

        // Mie forward scattering aureole around the sun.
        let mie_pow = 4.0 + 18.0 / haze;
        let mie = libm::powf(cos_sun.max(0.0), mie_pow) * (0.25 + 0.35 * warmth) * dusk_dim;
        let sun_col = self.sun_radiance();
        let sun_norm = (sun_col[0] + sun_col[1] + sun_col[2]).max(1e-3);
        sky[0] += mie * (sun_col[0] / sun_norm) * 2.2;
        sky[1] += mie * (sun_col[1] / sun_norm) * 2.2;
        sky[2] += mie * (sun_col[2] / sun_norm) * 2.2;

        // Subtle procedural cloud layer above horizon.
        if y > 0.04 && self.preset != AmbiencePreset::Dusk {
            let inv_y = 1.0 / (y + 0.12);
            let p = [d[0] * inv_y * 1.4, 0.0, d[2] * inv_y * 1.4];
            let c = fbm(p, 4, 41);
            let cloud_cover = if self.preset == AmbiencePreset::Overcast {
                0.78
            } else {
                0.35
            };
            let cloud_alpha = ((c - (1.0 - cloud_cover)) / cloud_cover.max(0.1)).clamp(0.0, 1.0)
                * ((y - 0.04) / 0.18).clamp(0.0, 1.0)
                * 0.55;
            let cloud_lit = [
                (0.92 + 0.25 * warmth) * dusk_dim * amb,
                (0.92 + 0.08 * warmth) * dusk_dim * amb,
                (0.95 - 0.10 * warmth) * dusk_dim * amb,
            ];
            for k in 0..3 {
                sky[k] = sky[k] * (1.0 - cloud_alpha) + cloud_lit[k] * cloud_alpha;
            }
        }

        // Below-horizon bounce for lower hemisphere rays.
        if y < 0.0 {
            let ground_fade = (-y * 4.0).clamp(0.0, 1.0);
            let ground_glow = [
                horizon[0] * 0.28 * amb,
                horizon[1] * 0.27 * amb,
                horizon[2] * 0.25 * amb,
            ];
            for k in 0..3 {
                sky[k] = sky[k] * (1.0 - ground_fade) + ground_glow[k] * ground_fade;
            }
        }

        if include_sun_disc && sun_elev > -1.0 {
            let half_angle = self.sun_softness_deg.clamp(0.35, 18.0).to_radians();
            let cos_edge = libm::cosf(half_angle);
            if cos_sun > cos_edge {
                let t = ((cos_sun - cos_edge) / (1.0 - cos_edge).max(1e-6)).clamp(0.0, 1.0);
                let disc_boost = t * t * (12.0 / (half_angle * 40.0).max(0.5));
                sky[0] += sun_col[0] * disc_boost;
                sky[1] += sun_col[1] * disc_boost;
                sky[2] += sun_col[2] * disc_boost;
            }
        }

        sky
    }

    /// Evaluates the analytic ground plane at world point `pos` and view distance `hit_dist`.
    pub fn eval_ground(&self, pos: Vec3, _ground_y: f32, hit_dist: f32) -> GroundSample {
        match self.ground {
            GroundKind::None => GroundSample {
                albedo: [0.0; 3],
                roughness: 1.0,
                metalness: 0.0,
                clearcoat: 0.0,
                normal: [0.0, 1.0, 0.0],
                is_shadow_catcher: false,
            },
            GroundKind::StudioSweep => {
                let r2 = pos[0] * pos[0] + pos[2] * pos[2];
                let fade = libm::expf(-r2 * 0.008);
                let base = 0.46 + 0.16 * fade;
                GroundSample {
                    albedo: [base, base * 0.995, base * 0.99],
                    roughness: 0.72,
                    metalness: 0.0,
                    clearcoat: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    is_shadow_catcher: false,
                }
            }
            GroundKind::Tiles => {
                let tile_size = 1.0_f32;
                let fx = pos[0] / tile_size;
                let fz = pos[2] / tile_size;
                let tx = floor(fx);
                let tz = floor(fz);
                let ux = fx - tx;
                let uz = fz - tz;
                let grout = ux < 0.028 || ux > 0.972 || uz < 0.028 || uz > 0.972;
                let n = fbm([pos[0] * 0.9, 0.0, pos[2] * 0.9], 3, 19);
                let tile_var = (star_hash(tx as i32, 0, tz as i32) - 0.5) * 0.05;
                let grout_fade = libm::expf(-hit_dist.max(0.0) * 0.055);
                let avg_v = 0.34f32;
                let (albedo, rough) = if grout {
                    let g_col = [0.14, 0.14, 0.135];
                    let avg_col = [avg_v, avg_v * 0.98, avg_v * 0.95];
                    (
                        [
                            avg_col[0] + (g_col[0] - avg_col[0]) * grout_fade,
                            avg_col[1] + (g_col[1] - avg_col[1]) * grout_fade,
                            avg_col[2] + (g_col[2] - avg_col[2]) * grout_fade,
                        ],
                        0.48 + (0.9 - 0.48) * grout_fade,
                    )
                } else {
                    let v = (avg_v + ((n - 0.5) * 0.08 + tile_var) * grout_fade).clamp(0.08, 0.85);
                    (
                        [v, v * 0.98, v * 0.95],
                        0.48 + (n - 0.5) * 0.16 * grout_fade,
                    )
                };
                GroundSample {
                    albedo,
                    roughness: rough,
                    metalness: 0.0,
                    clearcoat: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    is_shadow_catcher: false,
                }
            }
            GroundKind::Concrete => {
                let macro_n = fbm([pos[0] * 0.35, 0.0, pos[2] * 0.35], 4, 73);
                let micro_n = fbm([pos[0] * 2.4, 0.0, pos[2] * 2.4], 3, 131);
                let v = (0.20 + (macro_n - 0.5) * 0.11 + (micro_n - 0.5) * 0.05).clamp(0.05, 0.7);
                GroundSample {
                    albedo: [v, v * 0.99, v * 0.96],
                    roughness: (0.68 + (micro_n - 0.5) * 0.22).clamp(0.25, 0.95),
                    metalness: 0.0,
                    clearcoat: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    is_shadow_catcher: false,
                }
            }
            GroundKind::ShadowCatcher => GroundSample {
                albedo: [0.45, 0.45, 0.47],
                roughness: 0.92,
                metalness: 0.0,
                clearcoat: 0.0,
                normal: [0.0, 1.0, 0.0],
                is_shadow_catcher: true,
            },
        }
    }

    /// Applies height-graded exponential atmospheric fog along a ray segment in linear RGB.
    pub fn apply_fog(
        &self,
        radiance: [f32; 3],
        ray_origin: Vec3,
        ray_dir: Vec3,
        dist: f32,
        ground_y: f32,
    ) -> [f32; 3] {
        if self.fog.density <= 1e-4 || !dist.is_finite() || dist <= self.fog.start {
            return radiance;
        }
        let d_eff = (dist - self.fog.start).max(0.0);
        let h_start = (ray_origin[1] - ground_y).max(0.0);
        let h_end = (ray_origin[1] + ray_dir[1] * dist - ground_y).max(0.0);
        let h_mid = 0.5 * (h_start + h_end);
        let height_factor = if h_mid <= self.fog.height {
            1.0
        } else {
            libm::expf(-(h_mid - self.fog.height) / self.fog.falloff.max(0.5))
        };
        let tau = self.fog.density * 0.045 * d_eff * height_factor;
        let transmittance = libm::expf(-tau.min(12.0));
        let fog_col = self.eval_sky(norm([ray_dir[0], ray_dir[1].max(0.02), ray_dir[2]]), false);
        [
            radiance[0] * transmittance + fog_col[0] * (1.0 - transmittance),
            radiance[1] * transmittance + fog_col[1] * (1.0 - transmittance),
            radiance[2] * transmittance + fog_col[2] * (1.0 - transmittance),
        ]
    }
}

#[inline]
fn star_hash(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u32).wrapping_mul(668_265_263))
        .wrapping_add((z as u32).wrapping_mul(2_147_483_629));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0xff_ffff) as f32 / 16_777_216.0
}
