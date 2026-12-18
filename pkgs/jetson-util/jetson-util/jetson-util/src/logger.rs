use std::io::Write;

use log::{Level, LevelFilter, Log, Metadata, Record, SetLoggerError};

struct StderrLogger {
    level: LevelFilter,
}

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let line = format_record(record.level(), record.target(), &record.args().to_string());
            let _ = writeln!(std::io::stderr().lock(), "{line}");
        }
    }

    fn flush(&self) {}
}

fn display_target(target: &str) -> &str {
    if target.starts_with("jetson_util") {
        "jetson-util"
    } else {
        target
    }
}

fn format_record(level: Level, target: &str, message: &str) -> String {
    format!("[{level} {}] {message}", display_target(target))
}

fn level_for(verbosity: u8) -> LevelFilter {
    match verbosity {
        0 => LevelFilter::Info,
        1 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    }
}

/// Installs a logger that writes to stderr. Info and above by default,
/// debug and above for one `-v`, trace and above for two or more.
pub fn init(verbosity: u8) -> Result<(), SetLoggerError> {
    let level = level_for(verbosity);
    log::set_boxed_logger(Box::new(StderrLogger { level }))?;
    log::set_max_level(level);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_level_is_printed_with_its_target() {
        assert_eq!(
            format_record(Level::Info, "serial", "boot ok"),
            "[INFO serial] boot ok"
        );
        assert_eq!(
            format_record(Level::Debug, "fuse-script", "hello"),
            "[DEBUG fuse-script] hello"
        );
        assert_eq!(
            format_record(Level::Trace, "usb", "skipping"),
            "[TRACE usb] skipping"
        );
        assert_eq!(
            format_record(Level::Warn, "tegrarcm_v2", "oops"),
            "[WARN tegrarcm_v2] oops"
        );
        assert_eq!(
            format_record(Level::Error, "jetson_util_lib::rcm", "bad"),
            "[ERROR jetson-util] bad"
        );
    }

    #[test]
    fn verbosity_selects_level() {
        assert_eq!(level_for(0), LevelFilter::Info);
        assert_eq!(level_for(1), LevelFilter::Debug);
        assert_eq!(level_for(2), LevelFilter::Trace);
        assert_eq!(level_for(9), LevelFilter::Trace);
    }

    #[test]
    fn library_module_targets_are_shown_as_jetson_util() {
        assert_eq!(display_target("jetson_util_lib::fuse"), "jetson-util");
        assert_eq!(display_target("jetson_util"), "jetson-util");
        assert_eq!(display_target("serial"), "serial");
    }
}
