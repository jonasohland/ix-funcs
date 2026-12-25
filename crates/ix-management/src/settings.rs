use std::path::PathBuf;

use crate::Error;

/// What a process gets when it is deployed. Everything else comes from the control plane.
#[derive(Clone, Debug)]
pub struct Settings {
    /// For example `http://control-plane:50051`.
    pub control_plane: String,
    /// The name of this process for the control plane. It stays the same after a restart.
    pub identity: String,
    pub domain: PathBuf,
    /// Is empty if the process has no GPU.
    pub gpu: Option<i32>,
}

impl Settings {
    /// Reads `IX_CONTROL_PLANE`, `IX_IDENTITY`, `IX_MXL_DOMAIN` and, if it is set, `IX_GPU`.
    pub fn from_env() -> Result<Self, Error> {
        Self::read(|name| std::env::var(name).ok())
    }

    fn read(get: impl Fn(&str) -> Option<String>) -> Result<Self, Error> {
        let required = |name: &str| {
            get(name).filter(|value| !value.is_empty()).ok_or_else(|| Error::Settings(format!("{name} is not set")))
        };
        let gpu = match get("IX_GPU").filter(|value| !value.is_empty()) {
            Some(value) => match value.parse() {
                Ok(gpu) if gpu >= 0 => Some(gpu),
                _ => return Err(Error::Settings(format!("IX_GPU has the value {value}, which is not an index"))),
            },
            None => None,
        };
        Ok(Self {
            control_plane: required("IX_CONTROL_PLANE")?,
            identity: required("IX_IDENTITY")?,
            domain: required("IX_MXL_DOMAIN")?.into(),
            gpu,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_variables() {
        let read = |gpu: &'static str, identity: &'static str| {
            Settings::read(move |name| match name {
                "IX_GPU" => Some(gpu.into()),
                "IX_IDENTITY" => Some(identity.into()),
                _ => Some("value".into()),
            })
        };
        assert_eq!(read("1", "a").unwrap().gpu, Some(1));
        assert_eq!(read("", "a").unwrap().gpu, None);
        assert!(read("-1", "a").is_err());
        assert_eq!(read("0", "").unwrap_err().to_string(), "IX_IDENTITY is not set");
    }
}
