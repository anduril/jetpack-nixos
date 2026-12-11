//! Live validators for fuse-script UART traces. Two state machines:
//!
//! - `FskpValidator`: watches the FSKP burn protocol (`Start X burn`,
//!   `Dry run detected`, `N. X burnt successfully`, `XTag burnt successfully`,
//!   `FSKP finished`). Used by both the fskp_fuseburn.py path and the Orin
//!   odmfuse.sh path (odmfuse on Orin invokes FSKP under the hood).
//!
//! - `LegacyValidator`: watches the T194 (xavier) `--test` protocol (`Generic fusing
//!   path` -> `Dummy test successful` or `Burning fuses successful`).
//!
//! Both strip leading bracketed prefix tokens (stream tags from
//! `nvidia-serial-demux`, MB1 timestamps, etc.) and trailing `\r` before
//! matching, so they work against raw-tty captures and demuxed pty
//! captures interchangeably.

use std::collections::HashSet;

use crate::fuse::LOG_TARGET;

/// Result of processing a single line.
#[derive(Debug, Clone, PartialEq)]
pub enum LineAction {
    /// Keep feeding lines.
    Continue,
    /// Validator has decided.
    Terminal(TerminalOutcome),
}

/// The validator's verdict: Ok when it saw the run succeed, otherwise Err
/// with the reason it failed. A passing validator logs why before returning.
pub type TerminalOutcome = Result<(), String>;

pub trait Validator {
    fn process_line(&mut self, line: &str) -> LineAction;
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FskpState {
    Idle,
    AwaitingDry,
    AwaitingSuccess,
    PostBurn,
    AwaitingTag,
}

impl FskpState {
    fn as_str(self) -> &'static str {
        match self {
            FskpState::Idle => "idle",
            FskpState::AwaitingDry => "awaiting_dry",
            FskpState::AwaitingSuccess => "awaiting_success",
            FskpState::PostBurn => "post_burn",
            FskpState::AwaitingTag => "awaiting_tag",
        }
    }
}

pub struct FskpValidator {
    expected: HashSet<String>,
    state: FskpState,
    pending: String,
    dry_run: bool,
    failures: Vec<String>,
}

impl FskpValidator {
    pub fn new<I: IntoIterator<Item = String>>(expected: I, dry_run: bool) -> Self {
        Self {
            expected: expected.into_iter().collect(),
            state: FskpState::Idle,
            pending: String::new(),
            dry_run,
            failures: Vec::new(),
        }
    }

    fn record_fail(&mut self, msg: impl Into<String>) {
        self.failures.push(msg.into());
    }

    fn remaining_str(&self) -> String {
        let mut names: Vec<&str> = self.expected.iter().map(|s| s.as_str()).collect();
        names.sort();
        let mut out = String::new();
        for n in names {
            out.push(' ');
            out.push_str(n);
        }
        out
    }
}

impl Validator for FskpValidator {
    fn process_line(&mut self, raw: &str) -> LineAction {
        let line = strip_prefixes(raw.trim_end_matches('\r'));

        if let Some(name) = parse_start_burn(line) {
            if matches!(self.state, FskpState::PostBurn | FskpState::AwaitingTag) {
                self.state = FskpState::Idle;
            }
            if self.state != FskpState::Idle {
                let msg = format!(
                    "'Start {name} burn' while still awaiting {} for '{}'",
                    self.state.as_str(),
                    self.pending,
                );
                self.record_fail(msg);
            }
            self.pending = name.to_string();
            self.state = if self.dry_run {
                FskpState::AwaitingDry
            } else {
                FskpState::AwaitingSuccess
            };
            return LineAction::Continue;
        }

        if line == "I> Dry run detected, returning now." {
            if !self.dry_run {
                self.record_fail("'Dry run detected' seen in a real-burn run");
            } else if self.state == FskpState::AwaitingDry {
                self.state = FskpState::AwaitingSuccess;
            } else if self.state == FskpState::PostBurn {
                self.state = FskpState::AwaitingTag;
            } else {
                let msg = format!(
                    "'Dry run detected' seen in state '{}' (pending='{}')",
                    self.state.as_str(),
                    self.pending,
                );
                self.record_fail(msg);
            }
            return LineAction::Continue;
        }

        if let Some(name) = parse_burnt_successfully(line) {
            if self.state != FskpState::AwaitingSuccess {
                let msg = format!(
                    "'{name} burnt successfully' seen in state '{}' (pending='{}')",
                    self.state.as_str(),
                    self.pending,
                );
                self.record_fail(msg);
            } else if name != self.pending {
                let msg = format!(
                    "expected '{} burnt successfully', got '{name} burnt successfully'",
                    self.pending,
                );
                self.record_fail(msg);
            } else if self.expected.remove(name) {
            } else {
                let msg = format!("fuse '{name}' observed more than once or not declared in XML");
                self.record_fail(msg);
            }
            self.state = FskpState::PostBurn;
            self.pending.clear();
            return LineAction::Continue;
        }

        if parse_tag_burnt(line) {
            if matches!(self.state, FskpState::PostBurn | FskpState::AwaitingTag) {
                self.state = FskpState::Idle;
            } else {
                let msg = format!(
                    "'Tag burnt successfully' seen in state '{}' (pending='{}')",
                    self.state.as_str(),
                    self.pending,
                );
                self.record_fail(msg);
            }
            return LineAction::Continue;
        }

        if line.starts_with("I> FSKP finished") {
            if matches!(self.state, FskpState::PostBurn | FskpState::AwaitingTag) {
                self.state = FskpState::Idle;
            }
            if !self.expected.is_empty() {
                let msg = format!(
                    "FSKP finished before all expected fuses observed:{}",
                    self.remaining_str()
                );
                self.record_fail(msg);
            }
            if self.state != FskpState::Idle {
                let msg = format!(
                    "FSKP finished while awaiting {} for '{}'",
                    self.state.as_str(),
                    self.pending,
                );
                self.record_fail(msg);
            }
            let outcome = if self.failures.is_empty() {
                log::info!(target: LOG_TARGET, "validator passed: FSKP finished, all expected fuses observed");
                Ok(())
            } else {
                Err(format!(
                    "FSKP finished with validation errors: {}",
                    self.failures.join("; ")
                ))
            };
            return LineAction::Terminal(outcome);
        }

        if line.contains("Busy Spin") {
            return LineAction::Terminal(Err("firmware entered Busy Spin".into()));
        }
        if line.starts_with("E> Fuse burn failed") {
            return LineAction::Terminal(Err("'Fuse burn failed' reported by firmware".into()));
        }

        LineAction::Continue
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LegacyState {
    Idle,
    FusingEntered,
}

impl LegacyState {
    fn as_str(self) -> &'static str {
        match self {
            LegacyState::Idle => "idle",
            LegacyState::FusingEntered => "fusing_entered",
        }
    }
}

pub struct LegacyValidator {
    state: LegacyState,
    dry_run: bool,
    failures: Vec<String>,
}

impl LegacyValidator {
    pub fn new(dry_run: bool) -> Self {
        Self {
            state: LegacyState::Idle,
            dry_run,
            failures: Vec::new(),
        }
    }

    fn record_fail(&mut self, msg: impl Into<String>) {
        self.failures.push(msg.into());
    }

    fn finalize(&self, prefix: &str) -> TerminalOutcome {
        if self.failures.is_empty() {
            log::info!(target: LOG_TARGET, "validator passed: {prefix}");
            Ok(())
        } else {
            Err(format!("{prefix}: {}", self.failures.join("; ")))
        }
    }
}

impl Validator for LegacyValidator {
    fn process_line(&mut self, raw: &str) -> LineAction {
        let line = strip_prefixes(raw.trim_end_matches('\r'));

        if line.starts_with("I> Generic fusing path") {
            if self.state != LegacyState::Idle {
                let msg = format!(
                    "'Generic fusing path' seen in state '{}'",
                    self.state.as_str()
                );
                self.record_fail(msg);
            }
            self.state = LegacyState::FusingEntered;
            return LineAction::Continue;
        }

        if line.starts_with("I> Dummy test successful") {
            if !self.dry_run {
                return LineAction::Terminal(Err(
                    "'Dummy test successful' seen in a real-burn run".into(),
                ));
            }
            if self.state != LegacyState::FusingEntered {
                let msg = format!(
                    "'Dummy test successful' seen in state '{}'",
                    self.state.as_str()
                );
                self.record_fail(msg);
            }
            return LineAction::Terminal(self.finalize("Dummy test successful"));
        }

        if line.starts_with("I> Burning fuses successful") {
            if self.dry_run {
                return LineAction::Terminal(Err(
                    "'Burning fuses successful' seen in a dry-run".into()
                ));
            }
            if self.state != LegacyState::FusingEntered {
                let msg = format!(
                    "'Burning fuses successful' seen in state '{}'",
                    self.state.as_str()
                );
                self.record_fail(msg);
            }
            return LineAction::Terminal(self.finalize("Burning fuses successful"));
        }

        if line.starts_with("I> Dummy test failed") {
            return LineAction::Terminal(Err("'Dummy test failed' reported by firmware".into()));
        }
        if line.starts_with("E> Fuse burn failed") {
            return LineAction::Terminal(Err("'Fuse burn failed' reported by firmware".into()));
        }
        if line.contains("Busy Spin") {
            return LineAction::Terminal(Err("firmware entered Busy Spin".into()));
        }

        LineAction::Continue
    }
}

/// Strips leading `[prefix][ \t]+` segments.
fn strip_prefixes(mut line: &str) -> &str {
    while let Some(rest) = line.strip_prefix('[') {
        let Some(end) = rest.find(']') else { break };
        if end == 0 {
            // `[]` with no body - not a prefix tag.
            break;
        }
        let after = &rest[end + 1..];
        let ws_end = after
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        if ws_end == 0 {
            break;
        }
        line = &after[ws_end..];
    }
    line
}

/// Matches `^I> [0-9]+\. Start [A-Za-z0-9_]+ burn` and returns the fuse name.
fn parse_start_burn(line: &str) -> Option<&str> {
    let s = line.strip_prefix("I> ")?;
    let (num, rest) = s.split_once(". ")?;
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = rest.strip_prefix("Start ")?;
    let (name, rest) = rest.split_once(' ')?;
    if !is_ident(name) {
        return None;
    }
    if !rest.starts_with("burn") {
        return None;
    }
    Some(name)
}

/// Matches `^I> [0-9]+\. [A-Za-z0-9_]+ burnt successfully`.
fn parse_burnt_successfully(line: &str) -> Option<&str> {
    let s = line.strip_prefix("I> ")?;
    let (num, rest) = s.split_once(". ")?;
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (name, rest) = rest.split_once(' ')?;
    if !is_ident(name) {
        return None;
    }
    if !rest.starts_with("burnt successfully") {
        return None;
    }
    Some(name)
}

/// Matches `^I>[ \t]+<ident>Tag burnt successfully`. The Tag suffix is
/// appended directly to the fuse name with no separator.
fn parse_tag_burnt(line: &str) -> bool {
    let Some(s) = line.strip_prefix("I>") else {
        return false;
    };
    let after_ws = s.trim_start_matches([' ', '\t']);
    if after_ws.len() == s.len() {
        return false;
    }
    let Some(idx) = after_ws.find("Tag burnt successfully") else {
        return false;
    };
    if idx == 0 {
        return false;
    }
    is_ident(&after_ws[..idx])
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn expected_fuses_from_log(log: &str) -> HashSet<String> {
        log.lines()
            .filter_map(|line| parse_start_burn(strip_prefixes(line.trim_end_matches('\r'))))
            .map(str::to_string)
            .collect()
    }

    fn read_capture_lossy(path: &Path) -> Result<String, String> {
        let bytes = fs::read(path).map_err(|e| format!("{}: read failed: {e}", path.display()))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn is_legacy_capture(file_name: &str) -> bool {
        file_name.contains("-serial-xavier-")
    }

    fn feed_until_terminal(validator: &mut dyn Validator, log: &str) -> TerminalOutcome {
        for line in log.lines() {
            if let LineAction::Terminal(outcome) = validator.process_line(line) {
                return outcome;
            }
        }
        Err("no terminal line reached".into())
    }

    fn replay_capture(path: &Path) -> Result<(), String> {
        let file_name = path.file_name().unwrap().to_string_lossy();
        let log = read_capture_lossy(path)?;
        let outcome = if is_legacy_capture(&file_name) {
            feed_until_terminal(&mut LegacyValidator::new(true), &log)
        } else {
            let expected = expected_fuses_from_log(&log);
            if expected.is_empty() {
                return Err(format!("{file_name}: no 'Start X burn' markers"));
            }
            feed_until_terminal(&mut FskpValidator::new(expected, true), &log)
        };
        outcome.map_err(|message| format!("{file_name}: {message}"))
    }

    #[test]
    fn all_recorded_captures_pass() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-data/serial-captures");
        let mut captures: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "log"))
            .collect();
        captures.sort();
        assert!(
            !captures.is_empty(),
            "no captures found under {}",
            dir.display()
        );

        let failures: Vec<String> = captures
            .iter()
            .filter_map(|path| replay_capture(path).err())
            .collect();
        assert!(
            failures.is_empty(),
            "{} of {} captures failed:\n  {}",
            failures.len(),
            captures.len(),
            failures.join("\n  ")
        );
    }

    fn run_fskp(expected: &[&str], dry: bool, lines: &[&str]) -> LineAction {
        let mut v = FskpValidator::new(expected.iter().map(|s| s.to_string()), dry);
        let mut last = LineAction::Continue;
        for line in lines {
            last = v.process_line(line);
            if matches!(last, LineAction::Terminal(_)) {
                return last;
            }
        }
        last
    }

    fn run_legacy(dry: bool, lines: &[&str]) -> LineAction {
        let mut v = LegacyValidator::new(dry);
        let mut last = LineAction::Continue;
        for line in lines {
            last = v.process_line(line);
            if matches!(last, LineAction::Terminal(_)) {
                return last;
            }
        }
        last
    }

    #[test]
    fn strip_prefixes_handles_compound() {
        assert_eq!(strip_prefixes("[BPMP] [0010.735] I> hi"), "I> hi");
        assert_eq!(strip_prefixes("I> plain"), "I> plain");
        assert_eq!(strip_prefixes("[tag]no-space"), "[tag]no-space");
    }

    #[test]
    fn parse_start_burn_ok() {
        assert_eq!(parse_start_burn("I> 1. Start Foo burn"), Some("Foo"));
        assert_eq!(
            parse_start_burn("I> 42. Start Foo_Bar burn"),
            Some("Foo_Bar")
        );
    }

    #[test]
    fn parse_start_burn_rejects() {
        assert_eq!(parse_start_burn("I> Start Foo burn"), None);
        assert_eq!(parse_start_burn("I> 1. Begin Foo burn"), None);
        assert_eq!(parse_start_burn("I> 1. Start Foo-Bar burn"), None);
    }

    #[test]
    fn parse_tag_burnt_ok() {
        assert!(parse_tag_burnt("I>    PkcPubKeyHashTag burnt successfully"));
        assert!(parse_tag_burnt("I> \tFooTag burnt successfully"));
    }

    #[test]
    fn parse_tag_burnt_rejects_numbered() {
        assert!(!parse_tag_burnt("I> 1. FooTag burnt successfully"));
    }

    #[test]
    fn fskp_dry_run_single_fuse_pass() {
        let outcome = run_fskp(
            &["Foo"],
            true,
            &[
                "I> 1. Start Foo burn",
                "I> Dry run detected, returning now.",
                "I> 1. Foo burnt successfully",
                "I> FSKP finished",
            ],
        );
        assert_eq!(outcome, LineAction::Terminal(Ok(())));
    }

    #[test]
    fn fskp_dry_run_with_tag_addendum() {
        let outcome = run_fskp(
            &["PkcPubKeyHash"],
            true,
            &[
                "I> 1. Start PkcPubKeyHash burn",
                "I> Dry run detected, returning now.",
                "I> 1. PkcPubKeyHash burnt successfully",
                "I> Dry run detected, returning now.",
                "I>    PkcPubKeyHashTag burnt successfully",
                "I> FSKP finished",
            ],
        );
        assert!(matches!(outcome, LineAction::Terminal(Ok(()))));
    }

    #[test]
    fn fskp_real_burn_rejects_dry_marker() {
        let outcome = run_fskp(
            &["Foo"],
            false,
            &[
                "I> 1. Start Foo burn",
                "I> Dry run detected, returning now.",
                "I> 1. Foo burnt successfully",
                "I> FSKP finished",
            ],
        );
        assert!(matches!(outcome, LineAction::Terminal(Err(_))));
    }

    #[test]
    fn fskp_missing_expected_fuse_fails() {
        let outcome = run_fskp(
            &["Foo", "Bar"],
            true,
            &[
                "I> 1. Start Foo burn",
                "I> Dry run detected, returning now.",
                "I> 1. Foo burnt successfully",
                "I> FSKP finished",
            ],
        );
        let LineAction::Terminal(Err(msg)) = outcome else {
            panic!("expected fail, got {outcome:?}");
        };
        assert!(msg.contains("Bar"), "msg should name missing fuse: {msg}");
    }

    #[test]
    fn fskp_busy_spin_fails_immediately() {
        let outcome = run_fskp(&["Foo"], true, &["[BPMP] Busy Spin forever"]);
        assert!(matches!(outcome, LineAction::Terminal(Err(_))));
    }

    #[test]
    fn fskp_stripped_prefix_still_matches() {
        let outcome = run_fskp(
            &["Foo"],
            true,
            &[
                "[BPMP] [0010.735] I> 1. Start Foo burn",
                "[BPMP] [0010.740] I> Dry run detected, returning now.",
                "[BPMP] [0010.745] I> 1. Foo burnt successfully",
                "[BPMP] [0010.750] I> FSKP finished",
            ],
        );
        assert!(matches!(outcome, LineAction::Terminal(Ok(()))));
    }

    #[test]
    fn legacy_dry_run_pass() {
        let outcome = run_legacy(
            true,
            &["I> Generic fusing path start", "I> Dummy test successful"],
        );
        assert_eq!(outcome, LineAction::Terminal(Ok(())));
    }

    #[test]
    fn legacy_real_burn_pass() {
        let outcome = run_legacy(
            false,
            &[
                "I> Generic fusing path start",
                "I> Burning fuses successful",
            ],
        );
        assert!(matches!(outcome, LineAction::Terminal(Ok(()))));
    }

    #[test]
    fn legacy_dry_run_rejects_real_marker() {
        let outcome = run_legacy(
            true,
            &["I> Generic fusing path", "I> Burning fuses successful"],
        );
        assert!(matches!(outcome, LineAction::Terminal(Err(_))));
    }

    #[test]
    fn legacy_dummy_test_failed() {
        let outcome = run_legacy(true, &["I> Generic fusing path", "I> Dummy test failed"]);
        assert!(matches!(outcome, LineAction::Terminal(Err(_))));
    }

    #[test]
    fn expected_fuses_dedup() {
        let log = "\
I> 1. Start Foo burn
I> 1. Foo burnt successfully
I> 2. Start Bar burn
I> 2. Bar burnt successfully
";
        let set = expected_fuses_from_log(log);
        assert_eq!(set.len(), 2);
        assert!(set.contains("Foo"));
        assert!(set.contains("Bar"));
    }
}
