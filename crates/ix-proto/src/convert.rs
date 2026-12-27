//! Used by the code that `ix-codegen` generates, except for `text`, which reads a string of a C struct.

use std::{
    ffi::{CStr, c_char},
    fmt::Display,
};

pub use crate::InvalidField;

/// Converts a message to its C struct and checks it.
///
/// # Safety
///
/// A `Native` whose bytes are all 0 must be a valid value.
pub unsafe trait ToNative {
    type Native: Copy;

    /// `native` must be zeroed. Its content is not complete after an error.
    fn write_native(&self, native: &mut Self::Native) -> Result<(), InvalidField>;

    fn to_native(&self) -> Result<Self::Native, InvalidField> {
        let mut native = unsafe { std::mem::zeroed() };
        self.write_native(&mut native)?;
        Ok(native)
    }

    /// Does not have the struct on the stack, which would overflow with a struct of some hundred
    /// kilobytes.
    fn to_boxed_native(&self) -> Result<Box<Self::Native>, InvalidField> {
        let mut native = unsafe { Box::<Self::Native>::new_zeroed().assume_init() };
        self.write_native(&mut native)?;
        Ok(native)
    }
}

type Result<T, E = InvalidField> = std::result::Result<T, E>;

/// A number that can be compared with the limits. Integers above 2^53 are rounded for this.
pub trait Number: Copy + Display {
    fn to_f64(self) -> f64;

    /// The value of a limit for this type. An `f32` has the nearest `f32`, because a value that is equal to
    /// the limit in the `.proto` file is also rounded.
    fn limit(limit: f64) -> f64 {
        limit
    }
}

macro_rules! numbers {
    ($($ty:ty)*) => { $(impl Number for $ty { fn to_f64(self) -> f64 { self as f64 } })* };
}
numbers!(i32 i64 u32 u64 f64);

impl Number for f32 {
    fn to_f64(self) -> f64 {
        self.into()
    }

    fn limit(limit: f64) -> f64 {
        (limit as f32).into()
    }
}

pub fn number<T: Number>(value: T, min: Option<f64>, max: Option<f64>, name: &str) -> Result<T> {
    let number = value.to_f64();
    if !number.is_finite() {
        return Err(InvalidField::new(name, format!("{value} is not a finite number")));
    }
    if let Some(min) = min.filter(|min| number < T::limit(*min)) {
        return Err(InvalidField::new(name, format!("{value} is below the minimum {min}")));
    }
    if let Some(max) = max.filter(|max| number > T::limit(*max)) {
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
pub fn message<T: ToNative + Default>(value: Option<&T>, native: &mut T::Native, name: &str) -> Result<()> {
    match value {
        Some(value) => value.write_native(native),
        None => T::default().write_native(native),
    }
    .map_err(|error| error.within(name))
}

/// The array has one more element than the maximum length, for the 0 at the end.
pub fn string<const N: usize>(value: &str, native: &mut [c_char; N], name: &str) -> Result<()> {
    if value.len() >= N {
        return Err(InvalidField::new(name, format!("has {} bytes, the maximum is {}", value.len(), N - 1)));
    }
    if value.contains('\0') {
        return Err(InvalidField::new(name, "contains a 0 character"));
    }
    native.iter_mut().zip(value.bytes()).for_each(|(target, byte)| *target = byte as c_char);
    Ok(())
}

/// The string in an array that `string` has written.
pub fn text(native: &[c_char]) -> &str {
    let bytes = unsafe { std::slice::from_raw_parts(native.as_ptr().cast(), native.len()) };
    CStr::from_bytes_until_nul(bytes).ok().and_then(|text| text.to_str().ok()).unwrap_or_default()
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
    convert: impl Fn(&T, &mut U) -> Result<()>,
) -> Result<u32> {
    if values.len() > N {
        return Err(too_many(name, values.len(), N));
    }
    for (index, (value, target)) in values.iter().zip(native).enumerate() {
        convert(value, target).map_err(|mut error| {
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
