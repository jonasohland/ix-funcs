//! Used by the code that `ix-codegen` generates.

use std::{ffi::c_char, fmt::Display};

/// Converts a message to its C struct and checks it.
pub trait ToNative {
    type Native: Copy;

    fn to_native(&self) -> Result<Self::Native, InvalidField>;
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {reason}")]
pub struct InvalidField {
    /// For example `tiles[2].area.width`.
    pub path: String,
    pub reason: String,
}

impl InvalidField {
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { path: path.into(), reason: reason.into() }
    }

    pub fn missing(name: &str) -> Self {
        Self::new(name, "is missing")
    }

    pub fn within(mut self, parent: &str) -> Self {
        self.path = format!("{parent}.{}", self.path);
        self
    }
}

type Result<T, E = InvalidField> = std::result::Result<T, E>;

/// A number that can be compared with the limits. Integers above 2^53 are rounded for this.
pub trait Number: Copy + Display {
    fn to_f64(self) -> f64;
}

macro_rules! numbers {
    ($($ty:ty)*) => { $(impl Number for $ty { fn to_f64(self) -> f64 { self as f64 } })* };
}
numbers!(i32 i64 u32 u64 f32 f64);

pub fn number<T: Number>(value: T, min: Option<f64>, max: Option<f64>, name: &str) -> Result<T> {
    let number = value.to_f64();
    if !number.is_finite() {
        return Err(InvalidField::new(name, format!("{value} is not a finite number")));
    }
    if let Some(min) = min.filter(|min| number < *min) {
        return Err(InvalidField::new(name, format!("{value} is below the minimum {min}")));
    }
    if let Some(max) = max.filter(|max| number > *max) {
        return Err(InvalidField::new(name, format!("{value} is above the maximum {max}")));
    }
    Ok(value)
}

pub fn enumeration(value: i32, values: &[i32], name: &str) -> Result<u32> {
    match u32::try_from(value) {
        Ok(native) if values.contains(&value) => Ok(native),
        _ => Err(InvalidField::new(name, format!("{value} is not a value of the enum"))),
    }
}

/// A missing message has the defaults of its fields.
pub fn message<T: ToNative + Default>(value: Option<&T>, name: &str) -> Result<T::Native> {
    match value {
        Some(value) => value.to_native(),
        None => T::default().to_native(),
    }
    .map_err(|error| error.within(name))
}

/// The array has one more element than the maximum length, for the 0 at the end.
pub fn string<const N: usize>(value: &str, name: &str) -> Result<[c_char; N]> {
    if value.len() >= N {
        return Err(InvalidField::new(name, format!("has {} bytes, the maximum is {}", value.len(), N - 1)));
    }
    if value.contains('\0') {
        return Err(InvalidField::new(name, "contains a 0 character"));
    }
    let mut native = [0; N];
    native.iter_mut().zip(value.bytes()).for_each(|(target, byte)| *target = byte as c_char);
    Ok(native)
}

pub fn bytes<const N: usize>(value: Option<&[u8]>, native: &mut [u8; N], name: &str) -> Result<u32> {
    let value = value.ok_or(InvalidField::missing(name))?;
    let target = native.get_mut(..value.len()).ok_or_else(|| too_many(name, value.len(), N))?;
    target.copy_from_slice(value);
    Ok(value.len() as u32)
}

pub fn repeated<T, U, const N: usize>(
    values: &[T],
    native: &mut [U; N],
    name: &str,
    convert: impl Fn(&T) -> Result<U>,
) -> Result<u32> {
    if values.len() > N {
        return Err(too_many(name, values.len(), N));
    }
    for (index, (value, target)) in values.iter().zip(native).enumerate() {
        *target = convert(value).map_err(|mut error| {
            // The path starts with the name of the field.
            error.path.insert_str(name.len(), &format!("[{index}]"));
            error
        })?;
    }
    Ok(values.len() as u32)
}

fn too_many(name: &str, count: usize, max: usize) -> InvalidField {
    InvalidField::new(name, format!("has {count} elements, the maximum is {max}"))
}
