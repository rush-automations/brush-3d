//! Curated physically based material presets, surface weathering controls, and deterministic sRGB/linear helpers.

use serde::{Deserialize, Serialize};

/// Physically based surface properties applied during interactive PBR and progressive path-traced rendering.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    /// Microfacet roughness in `0.02..=1.0`.
    pub roughness: f32,
    /// Dielectric (`0.0`) to conductor (`1.0`).
    pub metalness: f32,
    /// Clearcoat layer weight in `0.0..=1.0` (lacquer, enamel, ceramic glaze).
    pub clearcoat: f32,
    /// Clearcoat microfacet roughness in `0.02..=1.0`.
    pub clearcoat_roughness: f32,
    /// Refractive transmission weight in `0.0..=1.0` (glass, water, acrylic).
    pub transmission: f32,
    /// Index of refraction (`1.0..=2.5`).
    pub ior: f32,
    /// Retro-reflective grazing sheen in `0.0..=1.0` (velvet, fabric, chalky plaster).
    pub sheen: f32,
    /// Self-emission multiplier (`0.0..=20.0`).
    pub emission_strength: f32,
    /// Optional linear RGB albedo override. `None` uses mesh vertex colours (and paint splats).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo_override: Option<[f32; 3]>,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            roughness: 0.55,
            metalness: 0.0,
            clearcoat: 0.0,
            clearcoat_roughness: 0.06,
            transmission: 0.0,
            ior: 1.5,
            sheen: 0.0,
            emission_strength: 0.0,
            albedo_override: None,
        }
    }
}

/// Curated, texture-free physical material presets.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum MaterialPreset {
    #[default]
    VertexMatte,
    ClayStudio,
    Plaster,
    Concrete,
    Ceramic,
    GlossyPaint,
    BrushedAluminum,
    Chrome,
    Gold,
    Copper,
    ClearGlass,
    FrostedGlass,
    Velvet,
    MatteRubber,
    WarmGlow,
}

impl MaterialPreset {
    pub const ALL: &'static [MaterialPreset] = &[
        MaterialPreset::VertexMatte,
        MaterialPreset::ClayStudio,
        MaterialPreset::Plaster,
        MaterialPreset::Concrete,
        MaterialPreset::Ceramic,
        MaterialPreset::GlossyPaint,
        MaterialPreset::BrushedAluminum,
        MaterialPreset::Chrome,
        MaterialPreset::Gold,
        MaterialPreset::Copper,
        MaterialPreset::ClearGlass,
        MaterialPreset::FrostedGlass,
        MaterialPreset::Velvet,
        MaterialPreset::MatteRubber,
        MaterialPreset::WarmGlow,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MaterialPreset::VertexMatte => "Vertex Matte",
            MaterialPreset::ClayStudio => "Clay Studio",
            MaterialPreset::Plaster => "Plaster",
            MaterialPreset::Concrete => "Concrete",
            MaterialPreset::Ceramic => "Ceramic Glaze",
            MaterialPreset::GlossyPaint => "Glossy Paint",
            MaterialPreset::BrushedAluminum => "Brushed Aluminum",
            MaterialPreset::Chrome => "Chrome",
            MaterialPreset::Gold => "Gold 18k",
            MaterialPreset::Copper => "Copper",
            MaterialPreset::ClearGlass => "Clear Glass",
            MaterialPreset::FrostedGlass => "Frosted Glass",
            MaterialPreset::Velvet => "Velvet",
            MaterialPreset::MatteRubber => "Matte Rubber",
            MaterialPreset::WarmGlow => "Warm Glow",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            MaterialPreset::VertexMatte => "vertex",
            MaterialPreset::ClayStudio => "clay",
            MaterialPreset::Plaster => "plaster",
            MaterialPreset::Concrete => "concrete",
            MaterialPreset::Ceramic => "ceramic",
            MaterialPreset::GlossyPaint => "glossy",
            MaterialPreset::BrushedAluminum => "aluminum",
            MaterialPreset::Chrome => "chrome",
            MaterialPreset::Gold => "gold",
            MaterialPreset::Copper => "copper",
            MaterialPreset::ClearGlass => "glass",
            MaterialPreset::FrostedGlass => "frosted",
            MaterialPreset::Velvet => "velvet",
            MaterialPreset::MatteRubber => "rubber",
            MaterialPreset::WarmGlow => "glow",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        let key = s.trim().to_ascii_lowercase();
        match key.as_str() {
            "vertex" | "vertexmatte" | "vertex-matte" | "matte" => {
                Some(MaterialPreset::VertexMatte)
            }
            "clay" | "claystudio" | "clay-studio" => Some(MaterialPreset::ClayStudio),
            "plaster" => Some(MaterialPreset::Plaster),
            "concrete" => Some(MaterialPreset::Concrete),
            "ceramic" | "ceramicglaze" => Some(MaterialPreset::Ceramic),
            "glossy" | "glossypaint" | "glossy-paint" | "paint" => {
                Some(MaterialPreset::GlossyPaint)
            }
            "aluminum" | "aluminium" | "brushedaluminum" | "brushed-aluminum" => {
                Some(MaterialPreset::BrushedAluminum)
            }
            "chrome" => Some(MaterialPreset::Chrome),
            "gold" => Some(MaterialPreset::Gold),
            "copper" => Some(MaterialPreset::Copper),
            "glass" | "clearglass" | "clear-glass" => Some(MaterialPreset::ClearGlass),
            "frosted" | "frostedglass" | "frosted-glass" => Some(MaterialPreset::FrostedGlass),
            "velvet" => Some(MaterialPreset::Velvet),
            "rubber" | "matterubber" | "matte-rubber" => Some(MaterialPreset::MatteRubber),
            "glow" | "warmglow" | "warm-glow" | "emissive" => Some(MaterialPreset::WarmGlow),
            _ => None,
        }
    }

    pub fn material(self) -> Material {
        match self {
            MaterialPreset::VertexMatte => Material {
                roughness: 0.62,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.08,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: None,
            },
            MaterialPreset::ClayStudio => Material {
                roughness: 0.56,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.1,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.05,
                emission_strength: 0.0,
                albedo_override: Some([0.62, 0.59, 0.55]),
            },
            MaterialPreset::Plaster => Material {
                roughness: 0.88,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.2,
                transmission: 0.0,
                ior: 1.48,
                sheen: 0.18,
                emission_strength: 0.0,
                albedo_override: Some([0.74, 0.71, 0.65]),
            },
            MaterialPreset::Concrete => Material {
                roughness: 0.78,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.2,
                transmission: 0.0,
                ior: 1.52,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.32, 0.31, 0.29]),
            },
            MaterialPreset::Ceramic => Material {
                roughness: 0.28,
                metalness: 0.0,
                clearcoat: 0.92,
                clearcoat_roughness: 0.04,
                transmission: 0.0,
                ior: 1.54,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: None,
            },
            MaterialPreset::GlossyPaint => Material {
                roughness: 0.22,
                metalness: 0.0,
                clearcoat: 0.85,
                clearcoat_roughness: 0.03,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: None,
            },
            MaterialPreset::BrushedAluminum => Material {
                roughness: 0.28,
                metalness: 1.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.06,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.84, 0.86, 0.88]),
            },
            MaterialPreset::Chrome => Material {
                roughness: 0.04,
                metalness: 1.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.02,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.90, 0.91, 0.92]),
            },
            MaterialPreset::Gold => Material {
                roughness: 0.14,
                metalness: 1.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.04,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.98, 0.77, 0.34]),
            },
            MaterialPreset::Copper => Material {
                roughness: 0.18,
                metalness: 1.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.04,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.94, 0.56, 0.43]),
            },
            MaterialPreset::ClearGlass => Material {
                roughness: 0.02,
                metalness: 0.0,
                clearcoat: 0.2,
                clearcoat_roughness: 0.02,
                transmission: 0.96,
                ior: 1.52,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.95, 0.98, 0.99]),
            },
            MaterialPreset::FrostedGlass => Material {
                roughness: 0.32,
                metalness: 0.0,
                clearcoat: 0.1,
                clearcoat_roughness: 0.08,
                transmission: 0.90,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 0.0,
                albedo_override: Some([0.91, 0.95, 0.96]),
            },
            MaterialPreset::Velvet => Material {
                roughness: 0.88,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.2,
                transmission: 0.0,
                ior: 1.45,
                sheen: 0.95,
                emission_strength: 0.0,
                albedo_override: None,
            },
            MaterialPreset::MatteRubber => Material {
                roughness: 0.86,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.2,
                transmission: 0.0,
                ior: 1.42,
                sheen: 0.08,
                emission_strength: 0.0,
                albedo_override: Some([0.04, 0.042, 0.045]),
            },
            MaterialPreset::WarmGlow => Material {
                roughness: 0.45,
                metalness: 0.0,
                clearcoat: 0.0,
                clearcoat_roughness: 0.08,
                transmission: 0.0,
                ior: 1.5,
                sheen: 0.0,
                emission_strength: 3.2,
                albedo_override: Some([1.0, 0.78, 0.48]),
            },
        }
    }
}

/// Procedural surface weathering evaluated at shade time using deterministic 3D noise.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Weathering {
    /// Subtle spatial roughness breakup (`0.0..=1.0`).
    pub micro_roughness: f32,
    /// Rain / dampness on upward-facing surfaces (`0.0..=1.0`), darkening porous surfaces and adding glossy water coat.
    pub wetness: f32,
    /// Cavity / contact darkening (`0.0..=1.0`).
    pub crevice_ao: f32,
}

impl Default for Weathering {
    fn default() -> Self {
        Self {
            micro_roughness: 0.08,
            wetness: 0.0,
            crevice_ao: 0.0,
        }
    }
}

/// Converts one sRGB byte (`0..=255`) into linear radiance (`0.0..=1.0`) deterministically via `libm`.
#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let x = v as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        libm::powf((x + 0.055) / 1.055, 2.4)
    }
}

/// Converts an sRGB RGB triplet to linear RGB.
#[inline]
pub fn srgb_to_linear(c: [u8; 3]) -> [f32; 3] {
    [
        srgb_u8_to_linear(c[0]),
        srgb_u8_to_linear(c[1]),
        srgb_u8_to_linear(c[2]),
    ]
}

/// Converts a linear RGB channel (`0.0..=1.0`) to an sRGB byte (`0..=255`) via `libm`.
#[inline]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let x = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let s = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * libm::powf(x, 1.0 / 2.4) - 0.055
    };
    libm::roundf(s * 255.0).clamp(0.0, 255.0) as u8
}
