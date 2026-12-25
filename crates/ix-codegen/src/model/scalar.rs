use prost_reflect::Kind;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Bool,
    I32,
    I64,
    U32,
    U64,
    F32,
    F64,
}

impl Scalar {
    pub fn from_kind(kind: &Kind) -> Option<Self> {
        match kind {
            Kind::Bool => Some(Self::Bool),
            Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Some(Self::I32),
            Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Some(Self::I64),
            Kind::Uint32 | Kind::Fixed32 => Some(Self::U32),
            Kind::Uint64 | Kind::Fixed64 => Some(Self::U64),
            Kind::Float => Some(Self::F32),
            Kind::Double => Some(Self::F64),
            Kind::String | Kind::Bytes | Kind::Message(_) | Kind::Enum(_) => None,
        }
    }

    pub fn c_name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::I32 => "int32_t",
            Self::I64 => "int64_t",
            Self::U32 => "uint32_t",
            Self::U64 => "uint64_t",
            Self::F32 => "float",
            Self::F64 => "double",
        }
    }

    /// The limits of an integer type.
    fn range(self) -> Option<(i128, i128)> {
        match self {
            Self::I32 => Some((i32::MIN.into(), i32::MAX.into())),
            Self::I64 => Some((i64::MIN.into(), i64::MAX.into())),
            Self::U32 => Some((0, u32::MAX.into())),
            Self::U64 => Some((0, u64::MAX.into())),
            Self::Bool | Self::F32 | Self::F64 => None,
        }
    }

    /// Returns the default as an expression in Rust.
    pub fn default_expression(self, default: &str, limits: Limits) -> Result<String> {
        let (expression, value) = match self {
            Self::Bool => match default {
                "true" | "false" => return Ok(default.into()),
                _ => return Err(format!("the default {default} is not true or false")),
            },
            Self::F32 | Self::F64 => match default.parse::<f64>() {
                Ok(value) if value.is_finite() => (format!("{value:?}"), value),
                _ => return Err(format!("the default {default} is not a number")),
            },
            Self::I32 | Self::I64 | Self::U32 | Self::U64 => match (default.parse::<i128>(), self.range()) {
                (Ok(value), Some((low, high))) if (low..=high).contains(&value) => (value.to_string(), value as f64),
                _ => return Err(format!("the default {default} is not possible for this type")),
            },
        };
        if !limits.contains(value) {
            return Err(format!("the default {default} is outside of the limits"));
        }
        Ok(expression)
    }
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl Limits {
    pub fn is_empty(self) -> bool {
        self.min.is_none() && self.max.is_none()
    }

    pub fn check(self, ty: Scalar) -> Result<()> {
        if let Some(limit) = [self.min, self.max].into_iter().flatten().find(|limit| !is_possible(*limit, ty)) {
            return Err(format!("the limit {limit} is not possible for this type"));
        }
        match (self.min, self.max) {
            (Some(min), Some(max)) if min > max => Err("(ix.min) is larger than (ix.max)".into()),
            _ => Ok(()),
        }
    }

    fn contains(self, value: f64) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }
}

fn is_possible(limit: f64, ty: Scalar) -> bool {
    /// An f64 is exact up to this value.
    const EXACT: f64 = 9_007_199_254_740_992.0;

    match ty.range() {
        Some((low, high)) => limit.fract() == 0.0 && limit.abs() <= EXACT && (low..=high).contains(&(limit as i128)),
        None => limit.is_finite(),
    }
}
