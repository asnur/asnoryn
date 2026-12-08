use std::sync::OnceLock;

use asnoryn_core::error::{AsnorynError, Result};
use serde::de::DeserializeOwned;

/// Env var holding the path of the env file, e.g. `ENV_FILE=/etc/app/.env`.
pub const ENV_FILE_KEY: &str = "ENV_FILE";

static DOTENV: OnceLock<std::result::Result<(), String>> = OnceLock::new();

pub struct Config;

impl Config {
    /// Bind env vars to `T`; field `database_url` reads `DATABASE_URL`.
    pub fn load<T: DeserializeOwned>() -> Result<T> {
        Self::init()?;
        envy::from_env::<T>().map_err(|e| AsnorynError::Config(e.to_string()))
    }

    /// Same as `load`, but with prefix `APP_`, field `port` reads `APP_PORT`.
    pub fn load_prefixed<T: DeserializeOwned>(prefix: &str) -> Result<T> {
        Self::init()?;
        envy::prefixed(prefix)
            .from_env::<T>()
            .map_err(|e| AsnorynError::Config(format!("{e} (env prefix {prefix})")))
    }

    pub fn get(key: &str) -> Option<String> {
        Self::init().ok();
        std::env::var(key).ok()
    }

    pub fn require(key: &str) -> Result<String> {
        Self::init()?;
        Self::get(key)
            .ok_or_else(|| AsnorynError::Config(format!("Missing environment variable: {key}")))
    }

    /// Read the file at `ENV_FILE` if set, otherwise search for `.env`; runs once.
    fn init() -> Result<()> {
        DOTENV
            .get_or_init(|| match std::env::var(ENV_FILE_KEY) {
                Ok(path) => dotenvy::from_path(&path)
                    .map_err(|e| format!("Failed to read {ENV_FILE_KEY}={path}: {e}")),
                Err(_) => {
                    dotenvy::dotenv().ok();
                    Ok(())
                }
            })
            .clone()
            .map_err(AsnorynError::Config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    struct TestConfig {
        host: String,
        port: u16,
        #[serde(default)]
        debug: bool,
    }

    #[test]
    fn load_prefixed_binds_struct() {
        unsafe {
            std::env::set_var("ASNORYN_TEST_HOST", "localhost");
            std::env::set_var("ASNORYN_TEST_PORT", "3000");
        }

        let config: TestConfig = Config::load_prefixed("ASNORYN_TEST_").unwrap();
        assert_eq!(config.host, "localhost");
        assert_eq!(config.port, 3000);
        assert!(!config.debug);
    }

    #[test]
    fn load_binds_struct() {
        unsafe {
            std::env::set_var("HOST", "localhost");
            std::env::set_var("PORT", "3000");
        }

        let config: TestConfig = Config::load().unwrap();
        assert_eq!(config.host, "localhost");
        assert_eq!(config.port, 3000);
        assert!(!config.debug);
    }

    #[test]
    fn load_fails_when_required_field_missing() {
        unsafe {
            std::env::set_var("ASNORYN_MISSING_HOST", "localhost");
        }

        let err = Config::load_prefixed::<TestConfig>("ASNORYN_MISSING_").unwrap_err();
        println!("{}", err);
        assert!(err.to_string().contains("port"));
    }
}