// Project: gree-local
// File: src/config.rs
// Description: Site configuration (addresses, keys, phones, location) read from a TOML file.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Everything specific to one home lives here, outside the repository.
//! See `deploy/config.example.toml`.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Debug, Clone)]
pub struct Config {
    pub unit: UnitCfg,
    #[serde(default)]
    pub auto: Option<AutoCfg>,
    #[serde(default)]
    pub ui: Option<UiCfg>,
    #[serde(default)]
    pub watch: Option<WatchCfg>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct UnitCfg {
    pub ip: String,
    pub mac: String,
    pub key: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct AutoCfg {
    pub state: PathBuf,
    pub log: PathBuf,
    pub latitude: f64,
    pub longitude: f64,
    /// IP address -> name; anyone of these on the LAN means someone is home.
    pub phones: BTreeMap<String, String>,
    /// Room sensor; without it the unit's own ceiling sensor is used.
    #[serde(default)]
    pub eye_mac: Option<String>,
    #[serde(default = "default_eye_unit")]
    pub eye_unit: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct UiCfg {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_title")]
    pub title: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct WatchCfg {
    /// Address of the machine running the automation; it must answer DNS queries.
    pub host: String,
    pub state: PathBuf,
}

fn default_eye_unit() -> String {
    "eye-scan".into()
}
fn default_listen() -> String {
    "0.0.0.0:8088".into()
}
fn default_title() -> String {
    "Air conditioner".into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// `--config <path>` from the arguments, else `GREE_CONFIG`, else `config.toml` next to the binary.
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        let path = args
            .iter()
            .position(|a| a == "--config")
            .and_then(|i| args.get(i + 1).map(PathBuf::from))
            .or_else(|| std::env::var_os("GREE_CONFIG").map(PathBuf::from))
            .unwrap_or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.join("config.toml")))
                    .unwrap_or_else(|| "config.toml".into())
            });
        Self::load(&path)
    }

    pub fn unit(&self) -> crate::unit::Unit {
        crate::unit::Unit::new(&self.unit.ip, &self.unit.mac, &self.unit.key)
    }
}
