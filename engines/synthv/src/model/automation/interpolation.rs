use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Interpolation {
    Linear,
    Cosine,
    Cubic,
}

impl Interpolation {
    pub const ALL: [Self; 3] = [Self::Linear, Self::Cosine, Self::Cubic];

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "linear" => Ok(Self::Linear),
            "cosine" => Ok(Self::Cosine),
            "cubic" => Ok(Self::Cubic),
            _ => Err(format!("Unknown parameter interpolation mode: {value}")),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Cosine => "cosine",
            Self::Cubic => "cubic",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Cosine => "Cosine",
            Self::Cubic => "Cubic spline",
        }
    }
}
