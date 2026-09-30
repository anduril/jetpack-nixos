//! USB-side discovery of Jetson modules in recovery mode. Types that
//! represent USB identity (`UsbInstance`, `ProductId`, `Device`) are
//! private-field newtypes constructed through validated entry points
//! so downstream code cannot observe an invalid Jetson USB device.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::LazyLock;

use regex::Regex;
use thiserror::Error;

use crate::types::Chip;

const USB_LOG_TARGET: &str = "usb";

#[derive(Debug, Error)]
pub enum UsbError {
    #[error("USB instance must be a bus-port path (e.g. 1-2.3), got: {0:?}")]
    InstanceParse(String),

    #[error("USB product id must be four hex digits, got: {0:?}")]
    ProductIdParse(String),

    #[error("unknown Jetson USB product id: {0:#06x}")]
    UnknownProduct(u16),

    #[error("Sysfs read failed: {context}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
}

/// A validated USB bus-port path like `"1-2.3"`.
///
/// Internal string shape matches the regex
/// `^[1-9][0-9]*-[1-9][0-9]*(\.[1-9][0-9]*)*$`: leading-zero-free numeric
/// segments separated by `.`, with the bus number before the first `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsbInstance(String);

impl UsbInstance {
    /// Builds an instance from sysfs's `busnum` + `devpath` fields.
    pub fn from_sysfs(bus: &str, port: &str) -> Result<Self, UsbError> {
        let s = format!("{bus}-{port}");
        s.parse()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

static USB_INSTANCE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[1-9][0-9]*-[1-9][0-9]*(?:\.[1-9][0-9]*)*$").expect("Bad USB instance regex")
});

impl FromStr for UsbInstance {
    type Err = UsbError;

    fn from_str(s: &str) -> Result<Self, UsbError> {
        if !USB_INSTANCE_REGEX.is_match(s) {
            return Err(UsbError::InstanceParse(s.to_string()));
        }
        Ok(UsbInstance(s.to_string()))
    }
}

impl fmt::Display for UsbInstance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for UsbInstance {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

/// Jetson recovery-mode USB product ids (vendor 0955). Closed set; a PID
/// that isn't listed here is not a recognized Jetson and `discover` skips
/// it. Discriminants are the 16-bit PID values themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ProductId {
    AgxXavier = 0x7019,
    AgxXavierIndustrial7819 = 0x7819,
    AgxXavierIndustrial7919 = 0x7919,
    XavierNx = 0x7e19,
    AgxOrin = 0x7023,
    AgxOrinSku4 = 0x7223,
    OrinNx16gb = 0x7323,
    OrinNx8gb = 0x7423,
    OrinNano8gb = 0x7523,
    OrinNano4gb = 0x7623,
    AgxThor = 0x7026,
    AgxThorT4000 = 0x7226,
    AgxThorProdFused = 0x7326,
}

impl ProductId {
    pub fn as_u16(self) -> u16 {
        self as u16
    }

    pub fn model(self) -> &'static str {
        match self {
            ProductId::AgxXavier => "AGX Xavier",
            ProductId::AgxXavierIndustrial7819 | ProductId::AgxXavierIndustrial7919 => {
                "AGX Xavier Industrial"
            }
            ProductId::XavierNx => "Xavier NX",
            ProductId::AgxOrin => "AGX Orin",
            ProductId::AgxOrinSku4 => "AGX Orin SKU4",
            ProductId::OrinNx16gb => "Orin NX 16GB",
            ProductId::OrinNx8gb => "Orin NX 8GB",
            ProductId::OrinNano8gb => "Orin Nano 8GB",
            ProductId::OrinNano4gb => "Orin Nano 4GB",
            ProductId::AgxThor => "AGX Thor",
            ProductId::AgxThorT4000 => "AGX Thor T4000",
            ProductId::AgxThorProdFused => "AGX Thor prod fused",
        }
    }

    pub fn chip(self) -> Chip {
        match self {
            ProductId::AgxXavier
            | ProductId::AgxXavierIndustrial7819
            | ProductId::AgxXavierIndustrial7919
            | ProductId::XavierNx => Chip::T194,
            ProductId::AgxOrin
            | ProductId::AgxOrinSku4
            | ProductId::OrinNx16gb
            | ProductId::OrinNx8gb
            | ProductId::OrinNano8gb
            | ProductId::OrinNano4gb => Chip::T234,
            ProductId::AgxThor | ProductId::AgxThorT4000 | ProductId::AgxThorProdFused => {
                Chip::T264
            }
        }
    }
}

impl fmt::LowerHex for ProductId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.as_u16(), f)
    }
}

impl fmt::UpperHex for ProductId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::UpperHex::fmt(&self.as_u16(), f)
    }
}

impl TryFrom<u16> for ProductId {
    type Error = UsbError;

    fn try_from(v: u16) -> Result<Self, Self::Error> {
        Ok(match v {
            0x7019 => Self::AgxXavier,
            0x7819 => Self::AgxXavierIndustrial7819,
            0x7919 => Self::AgxXavierIndustrial7919,
            0x7e19 => Self::XavierNx,
            0x7023 => Self::AgxOrin,
            0x7223 => Self::AgxOrinSku4,
            0x7323 => Self::OrinNx16gb,
            0x7423 => Self::OrinNx8gb,
            0x7523 => Self::OrinNano8gb,
            0x7623 => Self::OrinNano4gb,
            0x7026 => Self::AgxThor,
            0x7226 => Self::AgxThorT4000,
            0x7326 => Self::AgxThorProdFused,
            pid => return Err(UsbError::UnknownProduct(pid)),
        })
    }
}

impl FromStr for ProductId {
    type Err = UsbError;

    /// Parses a USB product id written as exactly four hex digits, as in
    /// sysfs `idProduct`. A well-formed id that is not in the Jetson
    /// recovery table (other NVIDIA devices) is `UsbError::UnknownProduct`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UsbError::ProductIdParse(s.to_string()));
        }
        let value =
            u16::from_str_radix(s, 16).map_err(|_| UsbError::ProductIdParse(s.to_string()))?;
        Self::try_from(value)
    }
}

/// A Jetson module currently in USB recovery mode. Private fields;
/// construct via `discover`. Chip and model are derived from the product
/// id so they cannot drift out of sync.
#[derive(Debug, Clone)]
pub struct Device {
    instance: UsbInstance,
    product: ProductId,
}

impl Device {
    pub fn instance(&self) -> &UsbInstance {
        &self.instance
    }

    pub fn product(&self) -> ProductId {
        self.product
    }

    pub fn chip(&self) -> Chip {
        self.product.chip()
    }

    pub fn model(&self) -> &'static str {
        self.product.model()
    }
}

fn read_sysfs_field(dir: &Path, field: &str) -> Option<String> {
    fs::read_to_string(dir.join(field))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Scans a USB sysfs tree for NVIDIA Jetsons in recovery mode.
///
/// Entries are matched by vendor 0955 and the recovery product-id table.
/// Any read miss, foreign vendor, unknown product, or malformed bus/port
/// is skipped and logged:
/// at trace for entries that are not NVIDIA devices, at debug for NVIDIA
/// devices that are not recovery products, and at warn for recovery
/// products whose sysfs entry is unreadable or malformed.
/// Results are sorted by sysfs entry name (ASCII order).
pub fn discover(sysfs: &Path) -> Result<Vec<Device>, UsbError> {
    let entries = fs::read_dir(sysfs).map_err(|source| UsbError::Io {
        context: format!("cannot read USB sysfs at {}", sysfs.display()),
        source,
    })?;

    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    dirs.sort();

    let mut out = Vec::new();
    for dir in dirs {
        let name = dir.display();
        let Some(vendor) = read_sysfs_field(&dir, "idVendor") else {
            log::trace!(target: USB_LOG_TARGET, "skipping {name}: no readable idVendor");
            continue;
        };
        if vendor != "0955" {
            log::trace!(target: USB_LOG_TARGET, "skipping {name}: vendor {vendor} is not NVIDIA");
            continue;
        }
        let Some(product_hex) = read_sysfs_field(&dir, "idProduct") else {
            log::warn!(target: USB_LOG_TARGET, "skipping {name}: NVIDIA device has no readable idProduct");
            continue;
        };
        let product = match product_hex.parse::<ProductId>() {
            Ok(product) => product,
            Err(UsbError::UnknownProduct(pid)) => {
                log::debug!(
                    target: USB_LOG_TARGET,
                    "skipping {name}: 0955:{pid:04x} is not a known recovery product"
                );
                continue;
            }
            Err(e) => {
                log::warn!(target: USB_LOG_TARGET, "skipping {name}: idProduct: {e}");
                continue;
            }
        };
        let Some(bus) = read_sysfs_field(&dir, "busnum") else {
            log::warn!(target: USB_LOG_TARGET, "skipping {name}: recovery device has no readable busnum");
            continue;
        };
        let Some(port) = read_sysfs_field(&dir, "devpath") else {
            log::warn!(target: USB_LOG_TARGET, "skipping {name}: recovery device has no readable devpath");
            continue;
        };
        let instance = match UsbInstance::from_sysfs(&bus, &port) {
            Ok(instance) => instance,
            Err(e) => {
                log::warn!(target: USB_LOG_TARGET, "skipping {name}: {e}");
                continue;
            }
        };
        log::debug!(target: USB_LOG_TARGET, "found {instance} ({product:?}) at {name}");
        out.push(Device { instance, product });
    }
    Ok(out)
}

/// Renders a numbered table of discovered devices. Use via `Display`:
/// `println!("{}", UsbDevicesTable(&devs))`.
pub struct UsbDevicesTable<'a>(pub &'a [Device]);

impl fmt::Display for UsbDevicesTable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return writeln!(f, "No Jetson recovery devices found.");
        }
        writeln!(f, "{:<16} {:<20} USB_ID", "USB instance", "Model")?;
        for (i, dev) in self.0.iter().enumerate() {
            writeln!(
                f,
                "{:3}. {:<16} {:<20} 0955:{:04x}",
                i + 1,
                dev.instance(),
                dev.model(),
                dev.product(),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn mkdev(root: &Path, name: &str, fields: &[(&str, &str)]) {
        let d = root.join(name);
        fs::create_dir(&d).unwrap();
        for (k, v) in fields {
            fs::write(d.join(k), v).unwrap();
        }
    }

    fn orin_agx(bus: &str, port: &str) -> Vec<(&'static str, String)> {
        vec![
            ("idVendor", "0955\n".into()),
            ("idProduct", "7023\n".into()),
            ("busnum", format!("{bus}\n")),
            ("devpath", format!("{port}\n")),
        ]
    }

    fn as_ref_slice<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
        v.iter().map(|(k, v)| (*k, v.as_str())).collect()
    }

    #[test]
    fn product_id_parses_four_hex_digits_in_either_case() {
        assert_eq!("7023".parse::<ProductId>().unwrap(), ProductId::AgxOrin);
        assert_eq!("7e19".parse::<ProductId>().unwrap(), ProductId::XavierNx);
        assert_eq!("7E19".parse::<ProductId>().unwrap(), ProductId::XavierNx);
    }

    #[test]
    fn product_id_rejects_malformed_text_as_a_parse_error() {
        for bad in [
            "", "7", "702", "70234", "+702", "zz23", "0x7023", " 7023", "7023\n",
        ] {
            assert!(
                matches!(bad.parse::<ProductId>(), Err(UsbError::ProductIdParse(_))),
                "{bad:?} should be a parse error"
            );
        }
    }

    #[test]
    fn product_id_reports_a_well_formed_unknown_id_as_unknown_product() {
        assert!(matches!(
            "dead".parse::<ProductId>(),
            Err(UsbError::UnknownProduct(0xdead))
        ));
        assert!(matches!(
            ProductId::try_from(0x1234),
            Err(UsbError::UnknownProduct(0x1234))
        ));
        assert_eq!(
            UsbError::UnknownProduct(0xdead).to_string(),
            "unknown Jetson USB product id: 0xdead"
        );
        assert_eq!(
            "zz23".parse::<ProductId>().unwrap_err().to_string(),
            "USB product id must be four hex digits, got: \"zz23\""
        );
    }

    #[test]
    fn empty_sysfs_yields_nothing() {
        let tmp = TempDir::new().unwrap();
        assert!(discover(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn missing_sysfs_errors() {
        let err = discover(Path::new("/nonexistent/sysfs/path")).unwrap_err();
        assert!(err.to_string().contains("cannot read USB sysfs"));
    }

    #[test]
    fn skips_non_nvidia_vendor() {
        let tmp = TempDir::new().unwrap();
        mkdev(
            tmp.path(),
            "1-1",
            &[
                ("idVendor", "0bda\n"),
                ("idProduct", "0411\n"),
                ("busnum", "1\n"),
                ("devpath", "1\n"),
            ],
        );
        assert!(discover(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn skips_nvidia_unknown_product() {
        let tmp = TempDir::new().unwrap();
        mkdev(
            tmp.path(),
            "1-1",
            &[
                ("idVendor", "0955\n"),
                ("idProduct", "9999\n"),
                ("busnum", "1\n"),
                ("devpath", "1\n"),
            ],
        );
        assert!(discover(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn skips_nvidia_malformed_product_id_and_keeps_scanning() {
        let tmp = TempDir::new().unwrap();
        mkdev(
            tmp.path(),
            "1-1",
            &[
                ("idVendor", "0955\n"),
                ("idProduct", "zz23\n"),
                ("busnum", "1\n"),
                ("devpath", "1\n"),
            ],
        );
        mkdev(tmp.path(), "1-2", &as_ref_slice(&orin_agx("1", "2")));
        let found = discover(tmp.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].instance().as_str(), "1-2");
    }

    #[test]
    fn skips_entry_missing_field() {
        let tmp = TempDir::new().unwrap();
        mkdev(
            tmp.path(),
            "1-1",
            &[
                ("idVendor", "0955\n"),
                ("idProduct", "7023\n"),
                // no busnum, no devpath
            ],
        );
        assert!(discover(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn skips_malformed_instance() {
        let tmp = TempDir::new().unwrap();
        mkdev(
            tmp.path(),
            "1-1",
            &[
                ("idVendor", "0955\n"),
                ("idProduct", "7023\n"),
                ("busnum", "01\n"), // leading zero violates regex
                ("devpath", "1\n"),
            ],
        );
        assert!(discover(tmp.path()).unwrap().is_empty());
    }

    #[test]
    fn classifies_orin_agx() {
        let tmp = TempDir::new().unwrap();
        let fields = orin_agx("1", "2.3");
        mkdev(tmp.path(), "1-2.3", &as_ref_slice(&fields));
        let devs = discover(tmp.path()).unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].instance().as_str(), "1-2.3");
        assert_eq!(devs[0].product(), ProductId::AgxOrin);
        assert_eq!(devs[0].model(), "AGX Orin");
        assert_eq!(devs[0].chip(), Chip::T234);
    }

    #[test]
    fn classifies_xavier_nx_lowercase_hex() {
        let tmp = TempDir::new().unwrap();
        mkdev(
            tmp.path(),
            "2-1",
            &[
                ("idVendor", "0955\n"),
                ("idProduct", "7e19\n"),
                ("busnum", "2\n"),
                ("devpath", "1\n"),
            ],
        );
        let devs = discover(tmp.path()).unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].chip(), Chip::T194);
        assert_eq!(devs[0].model(), "Xavier NX");
    }

    #[test]
    fn sorts_by_sysfs_entry_name() {
        let tmp = TempDir::new().unwrap();
        for (dir, bus, port) in [
            ("2-1", "2", "1"),
            ("1-10", "1", "10"),
            ("1-2", "1", "2"),
            ("1-1", "1", "1"),
        ] {
            let fields = orin_agx(bus, port);
            mkdev(tmp.path(), dir, &as_ref_slice(&fields));
        }
        let devs = discover(tmp.path()).unwrap();
        let instances: Vec<String> = devs.iter().map(|d| d.instance().to_string()).collect();
        // ASCII sort of "1-1" < "1-10" < "1-2" < "2-1".
        assert_eq!(instances, vec!["1-1", "1-10", "1-2", "2-1"]);
    }

    #[test]
    fn usb_instance_accepts_plain() {
        assert!("1-2".parse::<UsbInstance>().is_ok());
        assert!("1-2.3".parse::<UsbInstance>().is_ok());
        assert!("3-1.2.3.4".parse::<UsbInstance>().is_ok());
    }

    #[test]
    fn usb_instance_rejects_bad_shapes() {
        for bad in ["", "1", "-1", "1-", "01-1", "1-01", "1-2.", "1-2.a"] {
            assert!(
                bad.parse::<UsbInstance>().is_err(),
                "expected error for {bad:?}"
            );
        }
    }
}
