use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::fuse_spec::{xml, CurrentFuses, FuseSpec, FuseSpecError, Validated};
use crate::mb2::Mb2Info;

#[derive(Debug, Error)]
pub enum FuseXmlError {
    #[error("reading {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },

    #[error("parsing {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: serde_xml_rs::Error,
    },
}

/// Reads and deserializes the fuse XML at `path` without checking the fuses
/// in it.
pub fn read_fuse_document(path: &Path) -> Result<xml::Document, FuseXmlError> {
    let file = File::open(path).map_err(|source| FuseXmlError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    serde_xml_rs::from_reader(BufReader::new(file)).map_err(|source| FuseXmlError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

/// Validates the fuse XML for the chip of the device that `info` was read
/// from, against the fuses in `info`. Every violation found is reported at
/// once in the error.
pub fn check_fuse_document(
    document: xml::Document,
    info: &Mb2Info,
) -> Result<Validated, FuseSpecError> {
    let chip = info.ecid.chip();
    let spec = FuseSpec::try_from_document(document, chip)?;
    let current = CurrentFuses::from_readout(chip, &info.fuses)?;
    spec.validate(&current)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_xml(dir: &tempfile::TempDir, text: &str) -> PathBuf {
        let path = dir.path().join("fuse.xml");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn a_fuse_xml_is_read_with_its_fuses_in_document_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_xml(
            &dir,
            r#"<genericfuse MagicId="0x45535546" version="1.0.0">
                <fuse name="B" size="4" value="0x1"/>
                <fuse name="A" size="4" value="0x2"/>
            </genericfuse>"#,
        );
        let names: Vec<_> = read_fuse_document(&path)
            .unwrap()
            .fuses
            .into_iter()
            .map(|fuse| fuse.name)
            .collect();
        assert_eq!(names, ["B", "A"]);
    }

    #[test]
    fn a_missing_file_is_a_read_error_naming_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.xml");
        let error = read_fuse_document(&path).unwrap_err();
        assert!(matches!(error, FuseXmlError::Read { .. }));
        assert!(error.to_string().contains("missing.xml"));
    }

    #[test]
    fn a_malformed_file_is_a_parse_error_naming_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_xml(&dir, "not xml");
        let error = read_fuse_document(&path).unwrap_err();
        assert!(matches!(error, FuseXmlError::Parse { .. }));
        assert!(error.to_string().contains("fuse.xml"));
    }
}
