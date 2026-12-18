use std::path::PathBuf;

use serde::Deserialize;

/// Mirror of the JSON written by `jetson-util-config` in
/// `jetpack-nixos/device-pkgs/default.nix`. Keep the two in sync; the
/// deny_unknown_fields attribute makes drift fail loudly at startup.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub usb_sysfs: PathBuf,
    pub fuse_script: PathBuf,
    #[serde(default)]
    pub fskp_fuse_script: Option<PathBuf>,
    pub fuse_validator: FuseValidator,
    pub tools: Tools,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FuseValidator {
    Fskp,
    Legacy,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tools {
    pub tegrarcm: PathBuf,
    pub chkbdinfo: PathBuf,
    pub read_info: PathBuf,
    #[serde(default)]
    pub read_fuses: Option<PathBuf>,
}
