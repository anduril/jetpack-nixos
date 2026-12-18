//! Runs a fuse script (odmfuse.sh or fskp_fuseburn.py) as a child process
//! while capturing the DUT serial console, validating it, and logging both.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Error as StdIoError, ErrorKind as StdIoErrorKind, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::fuse_spec::FuseSpecError;
use crate::fuse_validator::{
    FskpValidator, LegacyValidator, LineAction, TerminalOutcome, Validator,
};
use crate::mb2::Mb2Info;
use crate::output::{LineSplitter, SerialLines};
use crate::tool::die_with_parent;
use crate::types::Chip;
use crate::utils::{check_fuse_document, read_fuse_document, FuseXmlError};

/// Log target for messages about a fuse run.
pub const LOG_TARGET: &str = "fuse";

const SCRIPT_EXIT_GRACE: Duration = Duration::from_secs(10);
const SCRIPT_OUTPUT_DRAIN: Duration = Duration::from_secs(3);
const PARTIAL_LINE_FLUSH: Duration = Duration::from_millis(150);
const SERIAL_LOG_TARGET: &str = "fuse-script-output-serial";
const SCRIPT_LOG_TARGET: &str = "fuse-script-output";
/// How long `run` waits for the first serial bytes when
/// `FuseScriptOptions::startup_timeout` is None.
pub const PRE_FIRST_LINE_TIMEOUT: Duration = Duration::from_secs(120);

const POLL_TICK: Duration = Duration::from_millis(100);

#[derive(Debug, Error)]
pub enum FuseError {
    #[error("{0}")]
    FuseScriptArgs(String),

    #[error("{0}")]
    FuseXml(String),

    #[error(transparent)]
    Document(#[from] FuseXmlError),

    #[error("{} failed validation: {source}", path.display())]
    Spec {
        path: PathBuf,
        source: FuseSpecError,
    },

    #[error(transparent)]
    Io(#[from] StdIoError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidatorKind {
    Fskp,
    Legacy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuseMode {
    DryRun,
    Burn,
    Help,
}

const ODMFUSE_TEST_FLAG: &str = "--test";
const ODMFUSE_HELP_LONG_FLAG: &str = "--help";
const ODMFUSE_HELP_SHORT_FLAG: char = 'h';
const ODMFUSE_FLAG_SHORT_OPTIONS: &str = "hjp";
const FSKP_BURN_LONG_FLAG: &str = "--burnfuse";
const FSKP_BURN_LONG_FLAG_MIN_ABBREVIATION: usize = 4;
const FSKP_BURN_SHORT_FLAG: char = 'b';
const FSKP_TEST_LONG_FLAG: &str = "--test";
const FSKP_TEST_LONG_FLAG_MIN_ABBREVIATION: usize = 3;
const FSKP_TEST_SHORT_FLAG: char = 't';
const FSKP_HELP_LONG_FLAG: &str = "--help";
const FSKP_HELP_LONG_FLAG_MIN_ABBREVIATION: usize = 4;
const FSKP_HELP_SHORT_FLAG: char = 'h';
const FSKP_FLAG_SHORT_OPTIONS: &str = "KVbdehstu";
const ODMFUSE_USB_INSTANCE_FLAG: &str = "--usb-instance";
const FSKP_INSTANCE_LONG_FLAG: &str = "--instance";
const FSKP_CHIP_LONG_FLAG: &str = "--chip";
const FSKP_CHIP_SHORT_FLAG: char = 'c';
const FSKP_FUSEFILE_SHORT_FLAG: char = 'f';
const FSKP_LONG_FLAG_MIN_ABBREVIATION: usize = 3;

/// The options through which a fuse script is told which device to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceOptions {
    /// `--usb-instance <id>`.
    Odmfuse,
    /// `--instance <id> --chip <id>`. The script requires the chip with the instance.
    Fskp,
}

impl DeviceOptions {
    /// Returns `passthru` with the options that select `instance` on `chip` put ahead of it.
    /// Fails when `passthru` already holds one of those options, since the script would
    /// use the later one and could act on a device other than the one that was selected.
    pub fn forward(
        self,
        instance: &str,
        chip: Chip,
        passthru: Vec<String>,
    ) -> Result<Vec<String>, FuseError> {
        if let Some(arg) =
            arguments_before_terminator(&passthru).find(|arg| self.is_device_option(arg))
        {
            return Err(FuseError::FuseScriptArgs(format!(
                "jetson-util selects the device, use --usb-instance to choose it and do not pass {arg} to the fuse script"
            )));
        }
        let mut forwarded = match self {
            Self::Odmfuse => vec![ODMFUSE_USB_INSTANCE_FLAG.to_string(), instance.to_string()],
            Self::Fskp => vec![
                FSKP_INSTANCE_LONG_FLAG.to_string(),
                instance.to_string(),
                FSKP_CHIP_LONG_FLAG.to_string(),
                chip.to_string(),
            ],
        };
        forwarded.extend(passthru);
        Ok(forwarded)
    }

    fn is_device_option(self, arg: &str) -> bool {
        match self {
            Self::Odmfuse => arg == ODMFUSE_USB_INSTANCE_FLAG,
            Self::Fskp => {
                if arg.starts_with("--") {
                    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
                    return name.len() >= FSKP_LONG_FLAG_MIN_ABBREVIATION
                        && [FSKP_INSTANCE_LONG_FLAG, FSKP_CHIP_LONG_FLAG]
                            .iter()
                            .any(|flag| flag.starts_with(name));
                }
                arg.strip_prefix('-').is_some_and(|cluster| {
                    cluster_has_flag(cluster, FSKP_CHIP_SHORT_FLAG, FSKP_FLAG_SHORT_OPTIONS)
                })
            }
        }
    }
}

/// Decides the mode of an `odmfuse.sh` run and returns the arguments to start it with. The
/// script runs in its test mode, with `--test` put ahead of `passthru`, unless `burn` is true.
/// Burning is the script's behaviour when it gets no `--test`, so `passthru` is then returned as
/// it is. Fails when `passthru` already holds `--test`, since jetson-util would not know which
/// mode the script runs in. Help is exempt: `passthru` is returned as it is, because the script
/// only prints its usage.
pub fn odmfuse_mode_and_args(
    burn: bool,
    passthru: Vec<String>,
) -> Result<(FuseMode, Vec<String>), FuseError> {
    if arguments_before_terminator(&passthru).any(is_odmfuse_help_argument) {
        return Ok((FuseMode::Help, passthru));
    }
    if let Some(arg) = arguments_before_terminator(&passthru).find(|arg| *arg == ODMFUSE_TEST_FLAG)
    {
        return Err(FuseError::FuseScriptArgs(format!(
            "jetson-util selects the mode, use --burn to burn and do not pass {arg} to the fuse script"
        )));
    }
    if burn {
        return Ok((FuseMode::Burn, passthru));
    }
    let mut forwarded = vec![ODMFUSE_TEST_FLAG.to_string()];
    forwarded.extend(passthru);
    Ok((FuseMode::DryRun, forwarded))
}

/// Decides the mode of an `fskp_fuseburn.py` run and returns the arguments to start it with.
/// The script runs in its test mode, and with `--burnfuse` only when `burn` is true. The
/// matching flag is put ahead of `passthru`. Fails when `passthru` already holds a mode flag,
/// since jetson-util would not know which mode the script runs in. Help is exempt: `passthru`
/// is returned as it is, because the script only prints its usage.
pub fn fskp_mode_and_args(
    burn: bool,
    passthru: Vec<String>,
) -> Result<(FuseMode, Vec<String>), FuseError> {
    if arguments_before_terminator(&passthru).any(is_fskp_help_argument) {
        return Ok((FuseMode::Help, passthru));
    }
    if let Some(arg) = arguments_before_terminator(&passthru)
        .find(|arg| is_fskp_burn_argument(arg) || is_fskp_test_argument(arg))
    {
        return Err(FuseError::FuseScriptArgs(format!(
            "jetson-util selects the mode, use --burn to burn and do not pass {arg} to the fuse script"
        )));
    }
    let (mode, flag) = if burn {
        (FuseMode::Burn, FSKP_BURN_LONG_FLAG)
    } else {
        (FuseMode::DryRun, FSKP_TEST_LONG_FLAG)
    };
    let mut forwarded = vec![flag.to_string()];
    forwarded.extend(passthru);
    Ok((mode, forwarded))
}

fn arguments_before_terminator(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(String::as_str)
        .take_while(|arg| *arg != "--")
}

fn cluster_has_flag(cluster: &str, flag: char, flags_without_value: &str) -> bool {
    cluster
        .chars()
        .find(|letter| *letter == flag || !flags_without_value.contains(*letter))
        == Some(flag)
}

fn is_odmfuse_help_argument(arg: &str) -> bool {
    if arg.starts_with("--") {
        return arg == ODMFUSE_HELP_LONG_FLAG;
    }
    arg.strip_prefix('-').is_some_and(|cluster| {
        cluster_has_flag(cluster, ODMFUSE_HELP_SHORT_FLAG, ODMFUSE_FLAG_SHORT_OPTIONS)
    })
}

fn is_fskp_help_argument(arg: &str) -> bool {
    if arg.starts_with("--") {
        return arg.len() >= FSKP_HELP_LONG_FLAG_MIN_ABBREVIATION
            && FSKP_HELP_LONG_FLAG.starts_with(arg);
    }
    arg.strip_prefix('-').is_some_and(|cluster| {
        cluster_has_flag(cluster, FSKP_HELP_SHORT_FLAG, FSKP_FLAG_SHORT_OPTIONS)
    })
}

fn is_fskp_test_argument(arg: &str) -> bool {
    if arg.starts_with("--") {
        return arg.len() >= FSKP_TEST_LONG_FLAG_MIN_ABBREVIATION
            && FSKP_TEST_LONG_FLAG.starts_with(arg);
    }
    arg.strip_prefix('-').is_some_and(|cluster| {
        cluster_has_flag(cluster, FSKP_TEST_SHORT_FLAG, FSKP_FLAG_SHORT_OPTIONS)
    })
}

fn is_fskp_burn_argument(arg: &str) -> bool {
    if arg.starts_with("--") {
        return arg.len() >= FSKP_BURN_LONG_FLAG_MIN_ABBREVIATION
            && FSKP_BURN_LONG_FLAG.starts_with(arg);
    }
    arg.strip_prefix('-').is_some_and(|cluster| {
        cluster_has_flag(cluster, FSKP_BURN_SHORT_FLAG, FSKP_FLAG_SHORT_OPTIONS)
    })
}

/// How the serial console is captured while the script runs.
pub struct SerialOptions<'a> {
    pub dev: &'a Path,
    /// Where to write the raw capture. None writes no file, the lines are
    /// logged either way.
    pub log: Option<&'a Path>,
    /// Some validates the serial output, None only captures it.
    pub validation: Option<SerialValidation>,
}

pub struct SerialValidation {
    pub validator: ValidatorKind,
    /// How long the serial console may stay silent once the first bytes
    /// have arrived. Any received bytes count as activity.
    pub fuse_timeout: Duration,
    /// How long to wait for the first serial bytes. None uses
    /// `PRE_FIRST_LINE_TIMEOUT`.
    pub startup_timeout: Option<Duration>,
}

pub struct FuseScriptOptions<'a> {
    pub script: &'a Path,
    pub passthru: &'a [String],
    /// Flag that precedes the fuse XML path inside `passthru`
    /// (`"-X"` for odmfuse.sh, `"--fusefile"` for fskp_fuseburn.py).
    pub xml_flag: &'a str,
    pub mode: FuseMode,
    /// The board info of the device being fused. Some checks the fuse XML
    /// against the device's fuses before the script starts, None skips the
    /// check. Ignored in `FuseMode::Help`.
    pub fuse_check: Option<&'a Mb2Info>,
    /// Ignored in `FuseMode::Help`.
    pub serial: SerialOptions<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptExit {
    Exited(u8),
    TerminatedByUs,
    Signaled(i32),
}

impl ScriptExit {
    fn is_clean(self) -> bool {
        matches!(self, ScriptExit::Exited(0) | ScriptExit::TerminatedByUs)
    }

    fn from_status(status: std::process::ExitStatus) -> Self {
        match status.code() {
            Some(code) => ScriptExit::Exited((code & 0xff) as u8),
            None => ScriptExit::Signaled(status.signal().unwrap_or(0)),
        }
    }
}

impl fmt::Display for ScriptExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptExit::Exited(code) => write!(f, "exited with status {code}"),
            ScriptExit::TerminatedByUs => write!(f, "was terminated by jetson-util"),
            ScriptExit::Signaled(signal) => write!(f, "was killed by signal {signal}"),
        }
    }
}

/// Why a fuse run that started counts as failed.
#[derive(Debug, PartialEq, Eq)]
pub enum FuseFailure {
    /// The validator saw the run fail. The script's own exit is irrelevant
    /// to the process exit code but is kept for the message.
    ValidatorFailed { message: String, script: ScriptExit },
    /// The validator passed but the script exited non-zero or was killed by
    /// a signal other than ours.
    ScriptFailed(ScriptExit),
}

impl fmt::Display for FuseFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FuseFailure::ValidatorFailed { message, script } => {
                write!(f, "validator failed: {message}")?;
                if !script.is_clean() {
                    write!(f, " (fuse script {script})")?;
                }
                Ok(())
            }
            FuseFailure::ScriptFailed(script) => write!(f, "fuse script {script}"),
        }
    }
}

impl std::error::Error for FuseFailure {}

impl FuseFailure {
    /// Returns 1 for a failed validator or a script killed by a signal, and
    /// the script's own status when it exited non-zero after a pass.
    pub fn exit_code(&self) -> ExitCode {
        match self {
            FuseFailure::ScriptFailed(ScriptExit::Exited(code)) if *code != 0 => {
                ExitCode::from(*code)
            }
            FuseFailure::ValidatorFailed { .. } | FuseFailure::ScriptFailed(_) => ExitCode::FAILURE,
        }
    }
}

fn judge(validator: TerminalOutcome, script: ScriptExit) -> Result<(), FuseFailure> {
    match validator {
        Err(message) => Err(FuseFailure::ValidatorFailed { message, script }),
        Ok(()) if script.is_clean() => Ok(()),
        Ok(()) => Err(FuseFailure::ScriptFailed(script)),
    }
}

struct ActiveValidation {
    validator: Box<dyn Validator>,
    timeouts: Timeouts,
}

struct SerialSession {
    serial: File,
    capture: Box<dyn Write>,
    validation: Option<ActiveValidation>,
}

fn open_capture(log: Option<&Path>) -> Result<Box<dyn Write>, StdIoError> {
    match log {
        Some(path) => {
            let file = File::create(path).inspect_err(|_| {
                log::error!("cannot write serial log capture path '{}'", path.display())
            })?;
            Ok(Box::new(file))
        }
        None => Ok(Box::new(io::sink())),
    }
}

fn build_validation(
    validation: &SerialValidation,
    mode: FuseMode,
    fuse_names: Vec<String>,
    xml_path: Option<&Path>,
) -> Result<ActiveValidation, FuseError> {
    let dry_run = mode == FuseMode::DryRun;
    let timeouts = Timeouts {
        startup: validation.startup_timeout.unwrap_or(PRE_FIRST_LINE_TIMEOUT),
        inter_line: validation.fuse_timeout,
        exit_grace: SCRIPT_EXIT_GRACE,
    };
    log::debug!(
        target: LOG_TARGET,
        "validator {:?}, {:?}",
        validation.validator,
        timeouts
    );
    let validator: Box<dyn Validator> = match validation.validator {
        ValidatorKind::Fskp => {
            let xml_path = xml_path.ok_or_else(|| {
                FuseError::FuseScriptArgs("the FSKP validator needs the fuse XML".into())
            })?;
            if fuse_names.is_empty() {
                return Err(FuseError::FuseXml(format!(
                    "no fuse names extracted from {}",
                    xml_path.display()
                )));
            }
            log::debug!(
                target: LOG_TARGET,
                "expecting {} fuses: {}",
                fuse_names.len(),
                fuse_names.join(", ")
            );
            Box::new(FskpValidator::new(fuse_names, dry_run))
        }
        ValidatorKind::Legacy => Box::new(LegacyValidator::new(dry_run)),
    };
    Ok(ActiveValidation {
        validator,
        timeouts,
    })
}

fn open_serial_session(
    options: &SerialOptions<'_>,
    mode: FuseMode,
    fuse_names: Vec<String>,
    xml_path: Option<&Path>,
) -> Result<SerialSession, FuseError> {
    let md = fs::metadata(options.dev)
        .inspect_err(|_| log::error!("failed to stat serial device {}", options.dev.display()))?;
    if !md.file_type().is_char_device() {
        return Err(StdIoError::new(
            StdIoErrorKind::Unsupported,
            format!(
                "--serial '{}' is not a character device",
                options.dev.display()
            ),
        )
        .into());
    }

    let capture = open_capture(options.log)?;
    configure_serial(options.dev).inspect_err(|_| {
        log::error!(
            "failed to configure serial device {}",
            options.dev.display()
        )
    })?;
    let serial = File::open(options.dev)
        .inspect_err(|_| log::error!("failed to open serial device {}", options.dev.display()))?;

    let validation = options
        .validation
        .as_ref()
        .map(|validation| build_validation(validation, mode, fuse_names, xml_path))
        .transpose()?;

    log::debug!(
        target: LOG_TARGET,
        "starting serial capture on {} (-> {})",
        options.dev.display(),
        options
            .log
            .map_or("the logs only".into(), |log| log.display().to_string())
    );

    Ok(SerialSession {
        serial,
        capture,
        validation,
    })
}

/// Runs the fuse script as a child process, always the same way: its output
/// is logged line by line and its exit status is judged. The serial console
/// is captured and logged, and validated unless that is skipped. The fuse
/// check is optional. `FuseMode::Help` skips the serial console and the fuse
/// check. The outer error means the run could not be set up or supervised.
/// The inner one means it ran and failed, either by the validator's verdict
/// or because the script itself exited badly.
pub fn run(opts: FuseScriptOptions<'_>) -> Result<Result<(), FuseFailure>, FuseError> {
    let (fuse_check, serial) = match opts.mode {
        FuseMode::Help => (None, None),
        FuseMode::DryRun | FuseMode::Burn => (opts.fuse_check, Some(&opts.serial)),
    };

    let needs_xml = fuse_check.is_some()
        || serial
            .and_then(|serial| serial.validation.as_ref())
            .is_some_and(|validation| validation.validator == ValidatorKind::Fskp);
    let (passthru, xml_path) = if needs_xml {
        let (passthru, xml_path) = canonicalize_xml_in_passthru(opts.passthru, opts.xml_flag)?;
        (passthru, Some(xml_path))
    } else {
        (opts.passthru.to_vec(), None)
    };
    let document = xml_path.as_deref().map(read_fuse_document).transpose()?;
    let fuse_names: Vec<String> = document
        .as_ref()
        .map(|document| {
            document
                .fuses
                .iter()
                .map(|fuse| fuse.name.clone())
                .collect()
        })
        .unwrap_or_default();
    if let (Some(info), Some(document), Some(path)) = (fuse_check, document, &xml_path) {
        check_fuse_document(document, info).map_err(|source| FuseError::Spec {
            path: path.clone(),
            source,
        })?;
    }

    match opts.mode {
        FuseMode::DryRun => {
            log::info!(target: LOG_TARGET, "fuse mode: dry run (no fuses will be burned)")
        }
        FuseMode::Burn => {
            log::warn!(target: LOG_TARGET, "fuse mode: BURN (fuses will be permanently written)")
        }
        FuseMode::Help => {}
    }

    let mut session = serial
        .map(|serial| open_serial_session(serial, opts.mode, fuse_names, xml_path.as_deref()))
        .transpose()?;

    let (mut child, script_output) = spawn_fuse_script(opts.script, &passthru)?;
    let script_output_done = spawn_script_output_logger(script_output);

    let (outcome, fuse_script_exit) = match session.as_mut() {
        Some(session) => supervise(
            &mut session.serial,
            &mut *session.capture,
            session
                .validation
                .as_mut()
                .map(|validation| -> (&mut dyn Validator, &Timeouts) {
                    (&mut *validation.validator, &validation.timeouts)
                }),
            &mut child,
        )?,
        None => (Ok(()), ScriptExit::from_status(child.wait()?)),
    };
    if script_output_done
        .recv_timeout(SCRIPT_OUTPUT_DRAIN)
        .is_err()
    {
        log::debug!(
            target: LOG_TARGET,
            "fuse script output still open {SCRIPT_OUTPUT_DRAIN:?} after the script exited; not waiting longer"
        );
    }

    Ok(judge(outcome, fuse_script_exit))
}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    /// Time allowed for the first serial bytes.
    startup: Duration,
    /// Silence allowed once serial bytes have been seen.
    inter_line: Duration,
    /// Time that the script has to exit by itself after the verdict, after which it is killed.
    exit_grace: Duration,
}

/// A failed serial console fails a validated run. Without validation the
/// capture just stops and the run continues.
fn serial_failed(
    verdict: &mut Option<(TerminalOutcome, Instant)>,
    validating: bool,
    message: String,
) {
    if validating {
        verdict.get_or_insert((Err(message), Instant::now()));
    } else {
        log::error!(target: LOG_TARGET, "{message}; the serial capture is incomplete");
    }
}

/// Reads the serial console until the validator has a verdict and the fuse
/// script has exited. The validator is never cut off: it keeps getting
/// lines until it decides or the serial console has been silent for
/// `inter_line`, even after the script has exited. Without a validator the
/// serial console is only captured until the script exits, which is a pass.
///
/// Every serial byte is written to `capture` and complete lines are logged,
/// including after the verdict while the script winds down. Any received
/// bytes count as activity. A script still running `exit_grace` after the
/// verdict is killed.
fn supervise<R: Read + AsRawFd, W: Write + ?Sized>(
    serial: &mut R,
    capture: &mut W,
    validation: Option<(&mut dyn Validator, &Timeouts)>,
    child: &mut Child,
) -> Result<(TerminalOutcome, ScriptExit), StdIoError> {
    let (mut validator, timeouts) = match validation {
        Some((validator, timeouts)) => (Some(validator), Some(timeouts)),
        None => (None, None),
    };
    let fd = serial.as_raw_fd();
    let mut lines = SerialLines::new();
    let mut chunk = [0u8; 4096];
    let mut serial_open = true;
    let mut capture_ok = true;
    let mut seen_bytes = false;
    let mut activity_deadline = timeouts.map(|timeouts| Instant::now() + timeouts.startup);
    let mut verdict: Option<(TerminalOutcome, Instant)> = None;
    let mut script: Option<(ScriptExit, Instant)> = None;

    let result = loop {
        let now = Instant::now();

        if script.is_none() {
            if let Some(status) = child.try_wait()? {
                script = Some((ScriptExit::from_status(status), now));
                if validator.is_none() {
                    verdict = Some((Ok(()), now));
                }
            } else if let (Some((_, decided_at)), Some(timeouts)) = (&verdict, timeouts) {
                if now >= *decided_at + timeouts.exit_grace {
                    log::debug!(
                        target: LOG_TARGET,
                        "validator decided; killing fuse script (pid {})",
                        child.id()
                    );
                    // odmfuse.sh and fskp_fuseburn.py do not handle SIGTERM so just SIGKILL it. Unfortunately this
                    // means that we may leak grandchildren but a proper fix for this will not be robust until we
                    // reimplement the fuse script itself.
                    let _ = child.kill();
                    child.wait()?;
                    script = Some((ScriptExit::TerminatedByUs, now));
                }
            }
        }

        if let (None, Some(deadline), Some(timeouts)) = (&verdict, activity_deadline, timeouts) {
            if now >= deadline {
                let budget = if seen_bytes {
                    timeouts.inter_line
                } else {
                    timeouts.startup
                };
                verdict = Some((Err(format!("no serial activity within {budget:?}")), now));
            }
        }

        if let (Some((outcome, _)), Some((exit, _))) = (&verdict, &script) {
            break (outcome.clone(), *exit);
        }

        let next_event = match (&verdict, activity_deadline, timeouts) {
            (Some((_, decided_at)), _, Some(timeouts)) => *decided_at + timeouts.exit_grace,
            (None, Some(deadline), _) => deadline,
            _ => now + POLL_TICK,
        };
        let wait = next_event.saturating_duration_since(now).min(POLL_TICK);

        if !serial_open {
            thread::sleep(wait);
            continue;
        }
        match poll_readable(fd, wait) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) if e.kind() == StdIoErrorKind::Interrupted => continue,
            Err(e) => {
                serial_open = false;
                serial_failed(
                    &mut verdict,
                    validator.is_some(),
                    format!("serial poll failed: {e}"),
                );
                continue;
            }
        }
        match serial.read(&mut chunk) {
            Ok(0) => {
                serial_open = false;
                serial_failed(
                    &mut verdict,
                    validator.is_some(),
                    "capture stream EOF".into(),
                );
            }
            Err(e) if e.kind() == StdIoErrorKind::Interrupted => {}
            Err(e) => {
                serial_open = false;
                serial_failed(
                    &mut verdict,
                    validator.is_some(),
                    format!("serial read failed: {e}"),
                );
            }
            Ok(n) => {
                seen_bytes = true;
                if let Some(timeouts) = timeouts {
                    activity_deadline = Some(Instant::now() + timeouts.inter_line);
                }
                if capture_ok {
                    if let Err(e) = capture
                        .write_all(&chunk[..n])
                        .and_then(|()| capture.flush())
                    {
                        capture_ok = false;
                        log::error!(
                            target: LOG_TARGET,
                            "writing the serial capture failed, the capture is incomplete: {e}"
                        );
                    }
                }
                for line in lines.push(&chunk[..n]) {
                    let text = String::from_utf8_lossy(&line);
                    let line = text.trim_end_matches('\n');
                    let display_line = line.trim_end_matches('\r');
                    if !display_line.is_empty() {
                        log::info!(target: SERIAL_LOG_TARGET, "{display_line}");
                    }
                    if verdict.is_none() {
                        if let Some(validator) = validator.as_mut() {
                            if let LineAction::Terminal(outcome) = validator.process_line(line) {
                                verdict = Some((outcome, Instant::now()));
                            }
                        }
                    }
                }
            }
        }
    };

    if let Some(partial) = lines.take_pending() {
        log::info!(target: SERIAL_LOG_TARGET, "{}", String::from_utf8_lossy(&partial));
    }
    Ok(result)
}

/// Waits up to `timeout` for `fd` to become readable. Returns false on
/// timeout.
fn poll_readable(fd: RawFd, timeout: Duration) -> io::Result<bool> {
    let mut poll_fd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = i32::try_from(timeout.as_micros().div_ceil(1000)).unwrap_or(i32::MAX);

    // SAFETY: `poll_fd` is a valid pollfd and the count passed is 1.
    let ready = unsafe { libc::poll(&mut poll_fd, 1, millis) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ready > 0)
}

/// Spawns the fuse script with stdin from /dev/tty (or /dev/null when there
/// is no controlling terminal) and its stdout and stderr merged into one
/// pipe, returned as the read end. PYTHONUNBUFFERED keeps Python scripts
/// from block-buffering their output when stdout is a pipe.
fn spawn_fuse_script(
    script: &Path,
    passthru: &[String],
) -> Result<(Child, io::PipeReader), StdIoError> {
    let stdin_source = OpenOptions::new()
        .read(true)
        .open("/dev/tty")
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let (reader, writer) = io::pipe()?;
    let child = die_with_parent(Command::new(script).args(passthru))
        .env("PYTHONUNBUFFERED", "1")
        .stdin(stdin_source)
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()
        .inspect_err(|_| log::error!("failed to spawn fuse script {}", script.display()))?;
    Ok((child, reader))
}

/// Reads `reader` until EOF and calls `emit` for every line. A partial
/// line that stays unterminated for `idle` is emitted as-is so prompts
/// that end without a newline are shown while the script waits for input.
fn pump_lines(mut reader: io::PipeReader, idle: Duration, mut emit: impl FnMut(String)) {
    let fd = reader.as_raw_fd();
    let mut splitter = LineSplitter::new();
    let mut chunk = [0u8; 4096];
    loop {
        match poll_readable(fd, idle) {
            Ok(true) => {}
            Ok(false) => {
                if let Some(line) = splitter.take_pending() {
                    emit(line);
                }
                continue;
            }
            Err(e) if e.kind() == StdIoErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => splitter.push(&chunk[..n]).into_iter().for_each(&mut emit),
        }
    }
    if let Some(line) = splitter.take_pending() {
        emit(line);
    }
}

/// Logs the fuse script's output on a detached thread. The returned
/// receiver yields once the script's output reaches EOF; if a grandchild
/// keeps the pipe open it never does and the thread is left running.
fn spawn_script_output_logger(reader: io::PipeReader) -> mpsc::Receiver<()> {
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        pump_lines(reader, PARTIAL_LINE_FLUSH, |line| {
            log::info!(target: SCRIPT_LOG_TARGET, "{line}");
        });
        let _ = done_tx.send(());
    });
    done_rx
}

/// Returns the index of the fuse XML path in the fuse script's passthrough arguments. The XML
/// option must be given once, as `flag <path>`. Every other spelling that the script accepts,
/// and a second XML option, is an error, because the script could then use another file than
/// the one that jetson-util checked. Hand-parsed to avoid a clap derive dependency for one flag.
fn xml_path_index(args: &[String], flag: &str) -> Result<usize, FuseError> {
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let options = &args[..end];
    let mut spellings = options
        .iter()
        .enumerate()
        .filter(|(_, arg)| is_xml_option(arg, flag));
    let Some((index, spelling)) = spellings.next() else {
        return Err(FuseError::FuseScriptArgs(format!(
            "expected '{flag} <path>' in passthru args to identify the fuse XML"
        )));
    };
    if spellings.next().is_some() {
        return Err(FuseError::FuseScriptArgs(format!(
            "the fuse XML is given more than once in passthru args, pass '{flag} <path>' once"
        )));
    }
    if spelling != flag {
        return Err(FuseError::FuseScriptArgs(format!(
            "pass the fuse XML as '{flag} <path>', not as '{spelling}'"
        )));
    }
    if index + 1 >= options.len() {
        return Err(FuseError::FuseScriptArgs(format!(
            "missing value for {flag} in passthru args"
        )));
    }
    Ok(index + 1)
}

/// Returns `args` with the fuse XML path replaced by its canonical form, and that path. The
/// fuse script changes its working directory before it opens the file, so a relative path
/// would name another file for the script than for jetson-util. Fails when the path does not
/// name a file.
pub fn canonicalize_xml_in_passthru(
    args: &[String],
    flag: &str,
) -> Result<(Vec<String>, PathBuf), FuseError> {
    let index = xml_path_index(args, flag)?;
    let given = Path::new(args[index].as_str());
    let canonical = fs::canonicalize(given).map_err(|source| FuseXmlError::Read {
        path: given.to_path_buf(),
        source,
    })?;
    if !canonical.is_file() {
        return Err(FuseError::FuseXml(format!(
            "{} is not a file",
            canonical.display()
        )));
    }
    let mut rewritten = args.to_vec();
    rewritten[index] = canonical.to_string_lossy().into_owned();
    Ok((rewritten, canonical))
}

fn is_xml_option(arg: &str, flag: &str) -> bool {
    match flag {
        "-X" => is_short_option_cluster_with(arg, 'X', ODMFUSE_FLAG_SHORT_OPTIONS),
        "--fusefile" => {
            if arg.starts_with("--") {
                let name = arg.split_once('=').map_or(arg, |(name, _)| name);
                return name.len() >= FSKP_LONG_FLAG_MIN_ABBREVIATION && flag.starts_with(name);
            }
            is_short_option_cluster_with(arg, FSKP_FUSEFILE_SHORT_FLAG, FSKP_FLAG_SHORT_OPTIONS)
        }
        _ => arg == flag,
    }
}

fn is_short_option_cluster_with(arg: &str, option: char, flags_without_value: &str) -> bool {
    arg.strip_prefix('-')
        .is_some_and(|cluster| cluster_has_flag(cluster, option, flags_without_value))
}

/// Puts the serial device in raw mode at 115200 8N1 with CLOCAL | CREAD.
/// Raw mode matters: in canonical mode the kernel withholds a partial line,
/// so bytes that do not end in a newline would never count as activity or
/// reach the capture. Raw mode also disables echo, signal characters,
/// software flow control and CR-to-NL rewriting, so the capture holds the
/// exact bytes the DUT sent, including \r\n.
fn configure_serial(dev: &Path) -> io::Result<()> {
    let f = OpenOptions::new().read(true).write(true).open(dev)?;
    let fd = f.as_raw_fd();

    // SAFETY: tcgetattr fully initializes the struct when it returns 0.
    let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
    if unsafe { libc::tcgetattr(fd, t.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut t = unsafe { t.assume_init() };

    // SAFETY: cfmakeraw only mutates the referenced termios.
    unsafe { libc::cfmakeraw(&mut t) };
    t.c_cc[libc::VMIN] = 1;
    t.c_cc[libc::VTIME] = 0;
    t.c_cflag &= !(libc::CSIZE | libc::PARENB | libc::CSTOPB);
    t.c_cflag |= libc::CS8 | libc::CLOCAL | libc::CREAD;

    // SAFETY: cfsetospeed/cfsetispeed mutate only the referenced termios
    // and validate the baud constant.
    if unsafe { libc::cfsetospeed(&mut t, libc::B115200) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::cfsetispeed(&mut t, libc::B115200) } != 0 {
        return Err(io::Error::last_os_error());
    }

    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn odmfuse_gets_the_usb_instance_ahead_of_its_arguments() {
        let forwarded = DeviceOptions::Odmfuse
            .forward("1-2.3", Chip::T234, strings(&["-X", "f.xml"]))
            .unwrap();
        assert_eq!(forwarded, ["--usb-instance", "1-2.3", "-X", "f.xml"]);
    }

    #[test]
    fn fskp_gets_the_instance_and_the_chip_ahead_of_its_arguments() {
        let forwarded = DeviceOptions::Fskp
            .forward("1-2.3", Chip::T264, strings(&["--fusefile", "f.xml"]))
            .unwrap();
        assert_eq!(
            forwarded,
            [
                "--instance",
                "1-2.3",
                "--chip",
                "0x26",
                "--fusefile",
                "f.xml"
            ]
        );
    }

    #[test]
    fn odmfuse_rejects_the_usb_instance_in_its_arguments() {
        let err = DeviceOptions::Odmfuse
            .forward("1-2", Chip::T234, strings(&["--usb-instance", "1-9"]))
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("do not pass --usb-instance to the fuse script"));
    }

    #[test]
    fn fskp_rejects_every_spelling_of_the_instance_and_chip_options() {
        for arg in [
            "--instance",
            "--instance=1-9",
            "--ins",
            "--chip",
            "--chip=0x23",
            "--ch",
            "-c",
            "-c0x23",
            "-dc",
        ] {
            assert!(
                DeviceOptions::Fskp
                    .forward("1-2", Chip::T234, strings(&[arg, "x"]))
                    .is_err(),
                "{arg} should be rejected"
            );
        }
    }

    #[test]
    fn fskp_accepts_other_options_and_ignores_what_follows_the_terminator() {
        for items in [
            &["-t", "--fusefile", "f.xml"][..],
            &["--board-spec", "s.env"],
            &["--", "--instance", "1-9"],
            &["-C", "random"],
        ] {
            assert!(
                DeviceOptions::Fskp
                    .forward("1-2", Chip::T234, strings(items))
                    .is_ok(),
                "{items:?} should be accepted"
            );
        }
    }

    fn failed(message: &str) -> TerminalOutcome {
        Err(message.to_string())
    }

    #[test]
    fn judge_accepts_a_pass_with_a_clean_script_exit_or_our_own_kill() {
        assert_eq!(judge(Ok(()), ScriptExit::Exited(0)), Ok(()));
        assert_eq!(judge(Ok(()), ScriptExit::TerminatedByUs), Ok(()));
    }

    #[test]
    fn judge_fails_a_pass_when_the_script_exited_badly() {
        assert_eq!(
            judge(Ok(()), ScriptExit::Exited(7)),
            Err(FuseFailure::ScriptFailed(ScriptExit::Exited(7)))
        );
        assert_eq!(
            judge(Ok(()), ScriptExit::Signaled(11)),
            Err(FuseFailure::ScriptFailed(ScriptExit::Signaled(11)))
        );
    }

    #[test]
    fn judge_reports_a_failed_verdict_with_the_script_exit() {
        for script in [
            ScriptExit::Exited(0),
            ScriptExit::Exited(7),
            ScriptExit::TerminatedByUs,
            ScriptExit::Signaled(9),
        ] {
            assert_eq!(
                judge(failed("no serial activity"), script),
                Err(FuseFailure::ValidatorFailed {
                    message: "no serial activity".to_string(),
                    script
                })
            );
        }
    }

    #[test]
    fn exit_code_is_failure_when_the_validator_failed_whatever_the_script_did() {
        for script in [
            ScriptExit::Exited(0),
            ScriptExit::Exited(7),
            ScriptExit::TerminatedByUs,
            ScriptExit::Signaled(9),
        ] {
            let failure = judge(failed("x"), script).unwrap_err();
            assert_eq!(failure.exit_code(), ExitCode::FAILURE, "{script:?}");
        }
    }

    #[test]
    fn exit_code_propagates_the_script_status_after_a_pass() {
        let failure = judge(Ok(()), ScriptExit::Exited(7)).unwrap_err();
        assert_eq!(failure.exit_code(), ExitCode::from(7));
    }

    #[test]
    fn exit_code_is_failure_when_the_script_died_of_an_unexpected_signal() {
        let failure = judge(Ok(()), ScriptExit::Signaled(11)).unwrap_err();
        assert_eq!(failure.exit_code(), ExitCode::FAILURE);
    }

    #[test]
    fn failure_messages_mention_the_script_only_when_it_ended_abnormally() {
        let clean = judge(failed("no serial activity"), ScriptExit::TerminatedByUs).unwrap_err();
        assert_eq!(clean.to_string(), "validator failed: no serial activity");
        let abnormal = judge(failed("no serial activity"), ScriptExit::Exited(7)).unwrap_err();
        assert_eq!(
            abnormal.to_string(),
            "validator failed: no serial activity (fuse script exited with status 7)"
        );
        assert_eq!(
            judge(Ok(()), ScriptExit::Exited(7))
                .unwrap_err()
                .to_string(),
            "fuse script exited with status 7"
        );
        assert_eq!(
            judge(Ok(()), ScriptExit::Signaled(11))
                .unwrap_err()
                .to_string(),
            "fuse script was killed by signal 11"
        );
    }

    struct NeverDecides;

    impl Validator for NeverDecides {
        fn process_line(&mut self, _line: &str) -> LineAction {
            LineAction::Continue
        }
    }

    struct DecidesOn {
        marker: &'static str,
        verdict: TerminalOutcome,
    }

    impl Validator for DecidesOn {
        fn process_line(&mut self, line: &str) -> LineAction {
            if line.contains(self.marker) {
                LineAction::Terminal(self.verdict.clone())
            } else {
                LineAction::Continue
            }
        }
    }

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("disk full"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn millis(startup: u64, inter_line: u64, exit_grace: u64) -> Timeouts {
        Timeouts {
            startup: Duration::from_millis(startup),
            inter_line: Duration::from_millis(inter_line),
            exit_grace: Duration::from_millis(exit_grace),
        }
    }

    fn spawn_sh(script: &str) -> Child {
        Command::new("sh").arg("-c").arg(script).spawn().unwrap()
    }

    /// Runs `supervise` over a pipe standing in for the serial device.
    /// `feed` plays the DUT on its own thread.
    fn supervise_with<W: Write>(
        script: &str,
        validator: &mut dyn Validator,
        timeouts: &Timeouts,
        capture: &mut W,
        feed: impl FnOnce(io::PipeWriter) + Send + 'static,
    ) -> (TerminalOutcome, ScriptExit) {
        let (mut serial, writer) = io::pipe().unwrap();
        let mut child = spawn_sh(script);
        let feeder = thread::spawn(move || feed(writer));
        let result = supervise(
            &mut serial,
            capture,
            Some((validator, timeouts)),
            &mut child,
        )
        .unwrap();
        feeder.join().unwrap();
        result
    }

    fn supervise_unvalidated<W: Write>(
        script: &str,
        capture: &mut W,
        feed: impl FnOnce(io::PipeWriter) + Send + 'static,
    ) -> (TerminalOutcome, ScriptExit) {
        let (mut serial, writer) = io::pipe().unwrap();
        let mut child = spawn_sh(script);
        let feeder = thread::spawn(move || feed(writer));
        let result = supervise(&mut serial, capture, None, &mut child).unwrap();
        feeder.join().unwrap();
        result
    }

    fn pause(ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }

    fn decides_on_done() -> DecidesOn {
        DecidesOn {
            marker: "DONE",
            verdict: Ok(()),
        }
    }

    #[test]
    fn supervise_fails_when_no_serial_bytes_arrive_within_the_startup_timeout() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_with(
            "exec sleep 30",
            &mut NeverDecides,
            &millis(100, 1000, 100),
            &mut capture,
            |_writer| pause(400),
        );
        assert_eq!(outcome, Err("no serial activity within 100ms".to_string()));
        assert_eq!(exit, ScriptExit::TerminatedByUs);
    }

    #[test]
    fn supervise_treats_any_bytes_as_activity_even_without_a_newline() {
        let mut capture = Vec::new();
        let (outcome, _) = supervise_with(
            "exec sleep 30",
            &mut NeverDecides,
            &millis(250, 300, 100),
            &mut capture,
            |mut writer| {
                pause(100);
                writer.write_all(b"a").unwrap();
                pause(200);
                writer.write_all(b"b").unwrap();
                pause(700);
            },
        );
        assert_eq!(outcome, Err("no serial activity within 300ms".to_string()));
        assert_eq!(capture, b"ab");
    }

    #[test]
    fn supervise_keeps_capturing_after_the_verdict_while_the_script_is_still_running() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_with(
            "sleep 0.4",
            &mut decides_on_done(),
            &millis(2000, 2000, 5000),
            &mut capture,
            |mut writer| {
                pause(50);
                writer.write_all(b"DONE\n").unwrap();
                pause(150);
                writer.write_all(b"while-running\n").unwrap();
                pause(450);
                let _ = writer.write_all(b"after-exit\n");
            },
        );
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::Exited(0));
        assert_eq!(String::from_utf8(capture).unwrap(), "DONE\nwhile-running\n");
    }

    #[test]
    fn supervise_lets_the_validator_finish_after_the_script_has_exited() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_with(
            "true",
            &mut decides_on_done(),
            &millis(2000, 2000, 5000),
            &mut capture,
            |mut writer| {
                pause(50);
                writer.write_all(b"first\n").unwrap();
                pause(400);
                writer.write_all(b"DONE\n").unwrap();
            },
        );
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::Exited(0));
        assert_eq!(String::from_utf8(capture).unwrap(), "first\nDONE\n");
    }

    #[test]
    fn supervise_kills_a_script_still_running_after_the_exit_grace() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_with(
            "exec sleep 30",
            &mut decides_on_done(),
            &millis(2000, 2000, 150),
            &mut capture,
            |mut writer| {
                pause(20);
                writer.write_all(b"DONE\n").unwrap();
                pause(500);
            },
        );
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::TerminatedByUs);
    }

    #[test]
    fn supervise_without_a_validator_captures_until_the_script_exits_and_passes() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_unvalidated("sleep 0.4", &mut capture, |mut writer| {
            pause(50);
            writer.write_all(b"first\n").unwrap();
            pause(150);
            writer.write_all(b"second\n").unwrap();
            pause(450);
            let _ = writer.write_all(b"after-exit\n");
        });
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::Exited(0));
        assert_eq!(String::from_utf8(capture).unwrap(), "first\nsecond\n");
    }

    #[test]
    fn supervise_without_a_validator_does_not_time_out_on_a_silent_console() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_unvalidated("sleep 0.5", &mut capture, |_writer| {
            pause(700);
        });
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::Exited(0));
        assert!(capture.is_empty());
    }

    #[test]
    fn supervise_without_a_validator_survives_the_serial_console_closing() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_unvalidated("sleep 0.3", &mut capture, |mut writer| {
            writer.write_all(b"early\n").unwrap();
        });
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::Exited(0));
        assert_eq!(String::from_utf8(capture).unwrap(), "early\n");
    }

    #[test]
    fn supervise_reports_the_script_exit_status() {
        let mut capture = Vec::new();
        let (_, exit) = supervise_with(
            "exit 7",
            &mut decides_on_done(),
            &millis(2000, 2000, 1000),
            &mut capture,
            |mut writer| {
                pause(20);
                writer.write_all(b"DONE\n").unwrap();
            },
        );
        assert_eq!(exit, ScriptExit::Exited(7));
    }

    #[test]
    fn supervise_reports_an_unexpected_signal_death() {
        let mut capture = Vec::new();
        let (_, exit) = supervise_with(
            "kill -TERM $$",
            &mut decides_on_done(),
            &millis(2000, 2000, 1000),
            &mut capture,
            |mut writer| {
                pause(20);
                writer.write_all(b"DONE\n").unwrap();
            },
        );
        assert_eq!(exit, ScriptExit::Signaled(libc::SIGTERM));
    }

    #[test]
    fn supervise_fails_on_serial_eof_and_still_waits_for_the_script() {
        let mut capture = Vec::new();
        let (outcome, exit) = supervise_with(
            "sleep 0.2",
            &mut NeverDecides,
            &millis(2000, 2000, 1000),
            &mut capture,
            drop,
        );
        assert_eq!(outcome, Err("capture stream EOF".to_string()));
        assert_eq!(exit, ScriptExit::Exited(0));
    }

    #[test]
    fn supervise_still_returns_the_verdict_when_the_capture_cannot_be_written() {
        let (outcome, exit) = supervise_with(
            "true",
            &mut decides_on_done(),
            &millis(2000, 2000, 1000),
            &mut FailingWriter,
            |mut writer| {
                pause(20);
                writer.write_all(b"DONE\n").unwrap();
            },
        );
        assert_eq!(outcome, Ok(()));
        assert_eq!(exit, ScriptExit::Exited(0));
    }

    fn open_pty() -> (File, std::path::PathBuf) {
        use std::os::unix::io::FromRawFd;
        // SAFETY: plain libc calls on a freshly opened pty master.
        unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(master >= 0, "posix_openpt failed");
            assert_eq!(libc::grantpt(master), 0);
            assert_eq!(libc::unlockpt(master), 0);
            let mut name = [0 as libc::c_char; 128];
            assert_eq!(libc::ptsname_r(master, name.as_mut_ptr(), name.len()), 0);
            let path = std::ffi::CStr::from_ptr(name.as_ptr())
                .to_str()
                .unwrap()
                .into();
            (File::from_raw_fd(master), path)
        }
    }

    #[test]
    fn configure_serial_selects_raw_mode_at_115200_8n1() {
        let (_master, slave_path) = open_pty();
        configure_serial(&slave_path).unwrap();
        let slave = File::open(&slave_path).unwrap();
        let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fully initializes the struct when it returns 0.
        let t = unsafe {
            assert_eq!(libc::tcgetattr(slave.as_raw_fd(), t.as_mut_ptr()), 0);
            t.assume_init()
        };
        assert_eq!(t.c_lflag & (libc::ICANON | libc::ECHO | libc::ISIG), 0);
        assert_eq!(t.c_iflag & (libc::ICRNL | libc::IXON), 0);
        assert_eq!(t.c_cc[libc::VMIN], 1);
        assert_eq!(t.c_cc[libc::VTIME], 0);
        assert_eq!(t.c_cflag & libc::CSIZE, libc::CS8);
        assert_eq!(t.c_cflag & (libc::PARENB | libc::CSTOPB), 0);
        // SAFETY: `t` is a valid termios.
        assert_eq!(unsafe { libc::cfgetispeed(&t) }, libc::B115200);
    }

    #[test]
    fn supervise_sees_bytes_without_a_newline_on_a_configured_serial_device() {
        let (mut master, slave_path) = open_pty();
        configure_serial(&slave_path).unwrap();
        let mut serial = File::open(&slave_path).unwrap();
        let mut child = spawn_sh("exec sleep 30");
        let feeder = thread::spawn(move || {
            pause(50);
            master.write_all(b"partial prompt: ").unwrap();
            pause(700);
        });
        let mut capture = Vec::new();
        let (outcome, _) = supervise(
            &mut serial,
            &mut capture,
            Some((&mut NeverDecides, &millis(2000, 300, 100))),
            &mut child,
        )
        .unwrap();
        feeder.join().unwrap();
        assert_eq!(outcome, Err("no serial activity within 300ms".to_string()));
        assert_eq!(capture, b"partial prompt: ");
    }

    fn collect_lines(reader: io::PipeReader, idle: Duration) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            pump_lines(reader, idle, |line| {
                let _ = tx.send(line);
            })
        });
        rx
    }

    #[test]
    fn pump_lines_emits_unterminated_prompt_after_idle() {
        let (reader, mut writer) = io::pipe().unwrap();
        let lines = collect_lines(reader, Duration::from_millis(100));
        writer.write_all(b"first\nProceed (Yes/No) ").unwrap();
        let wait = Duration::from_secs(5);
        assert_eq!(lines.recv_timeout(wait).unwrap(), "first");
        assert_eq!(lines.recv_timeout(wait).unwrap(), "Proceed (Yes/No) ");
        writer.write_all(b"Yes\n").unwrap();
        assert_eq!(lines.recv_timeout(wait).unwrap(), "Yes");
        drop(writer);
        assert!(lines.recv_timeout(wait).is_err());
    }

    #[test]
    fn pump_lines_emits_pending_tail_at_eof() {
        let (reader, mut writer) = io::pipe().unwrap();
        let lines = collect_lines(reader, Duration::from_secs(60));
        writer.write_all(b"no newline").unwrap();
        drop(writer);
        assert_eq!(
            lines.recv_timeout(Duration::from_secs(5)).unwrap(),
            "no newline"
        );
    }

    #[test]
    fn odmfuse_mode_is_help_for_the_help_spellings() {
        for spelling in [
            &["--help"][..],
            &["-h"],
            &["-ph"],
            &["-X", "/x.xml", "-h"],
            &["--test", "--help"],
        ] {
            for burn in [false, true] {
                assert_eq!(
                    odmfuse_mode_and_args(burn, args(spelling)).unwrap(),
                    (FuseMode::Help, args(spelling)),
                    "{spelling:?}"
                );
            }
        }
    }

    #[test]
    fn odmfuse_help_is_not_confused_with_other_arguments() {
        for not_help in [
            &["--helpx"][..],
            &["-X", "/x.xml"],
            &["-Xh"],
            &["-ch"],
            &["h"],
            &["-X", "/x.xml", "--", "--help"],
        ] {
            assert_eq!(
                odmfuse_mode_and_args(false, args(not_help)).unwrap().0,
                FuseMode::DryRun,
                "{not_help:?}"
            );
        }
    }

    #[test]
    fn fskp_mode_is_help_for_the_help_spellings_and_abbreviations() {
        for spelling in [
            &["--help"][..],
            &["--hel"],
            &["--he"],
            &["-h"],
            &["-sh"],
            &["-bh"],
            &["-t", "-h"],
        ] {
            for burn in [false, true] {
                assert_eq!(
                    fskp_mode_and_args(burn, args(spelling)).unwrap(),
                    (FuseMode::Help, args(spelling)),
                    "{spelling:?}"
                );
            }
        }
    }

    #[test]
    fn fskp_help_is_not_confused_with_other_arguments() {
        for not_help in [
            &["--h"][..],
            &["--hsm"],
            &["-Bh"],
            &["--helpx"],
            &["--", "--help"],
        ] {
            assert_eq!(
                fskp_mode_and_args(false, args(not_help)).unwrap().0,
                FuseMode::DryRun,
                "{not_help:?}"
            );
        }
    }

    fn validation(validator: ValidatorKind) -> Option<SerialValidation> {
        Some(SerialValidation {
            validator,
            fuse_timeout: Duration::from_secs(1),
            startup_timeout: None,
        })
    }

    fn options<'a>(
        passthru: &'a [String],
        mode: FuseMode,
        serial: SerialOptions<'a>,
    ) -> FuseScriptOptions<'a> {
        FuseScriptOptions {
            script: Path::new("/bin/sh"),
            passthru,
            xml_flag: "-X",
            mode,
            fuse_check: None,
            serial,
        }
    }

    fn serial_on<'a>(
        dev: &'a Path,
        log: Option<&'a Path>,
        validation: Option<SerialValidation>,
    ) -> SerialOptions<'a> {
        SerialOptions {
            dev,
            log,
            validation,
        }
    }

    #[test]
    fn run_without_validation_judges_the_script_by_its_exit_status() {
        let (_master, slave) = open_pty();
        let ok = args(&["-c", "exit 0"]);
        assert!(
            run(options(&ok, FuseMode::Burn, serial_on(&slave, None, None)))
                .unwrap()
                .is_ok()
        );
        let failing = args(&["-c", "exit 3"]);
        assert_eq!(
            run(options(
                &failing,
                FuseMode::DryRun,
                serial_on(&slave, None, None)
            ))
            .unwrap(),
            Err(FuseFailure::ScriptFailed(ScriptExit::Exited(3)))
        );
    }

    #[test]
    fn run_without_validation_still_captures_the_serial_console_to_the_log() {
        let (mut master, slave) = open_pty();
        let log = tempfile::NamedTempFile::new().unwrap();
        let feeder = thread::spawn(move || {
            pause(100);
            master.write_all(b"boot line\n").unwrap();
            pause(500);
        });
        let passthru = args(&["-c", "sleep 0.5"]);
        let result = run(options(
            &passthru,
            FuseMode::Burn,
            serial_on(&slave, Some(log.path()), None),
        ));
        feeder.join().unwrap();
        assert!(result.unwrap().is_ok());
        assert_eq!(fs::read_to_string(log.path()).unwrap(), "boot line\n");
    }

    #[test]
    fn run_in_help_mode_ignores_the_serial_options_and_needs_no_xml() {
        let passthru = args(&["-c", "exit 0"]);
        let missing = Path::new("/nonexistent/ttyS0");
        let serial = serial_on(missing, None, validation(ValidatorKind::Fskp));
        assert!(run(options(&passthru, FuseMode::Help, serial))
            .unwrap()
            .is_ok());
    }

    #[test]
    fn run_with_the_fskp_validator_needs_the_fuse_xml_in_the_arguments() {
        let passthru = args(&["-c", "exit 0"]);
        let missing = Path::new("/nonexistent/ttyS0");
        let serial = serial_on(missing, None, validation(ValidatorKind::Fskp));
        assert!(matches!(
            run(options(&passthru, FuseMode::Burn, serial)),
            Err(FuseError::FuseScriptArgs(_))
        ));
    }

    #[test]
    fn run_fails_for_a_missing_serial_device_with_or_without_validation() {
        let passthru = args(&["-c", "exit 0"]);
        let missing = Path::new("/nonexistent/ttyS0");
        for validation in [None, validation(ValidatorKind::Legacy)] {
            let serial = serial_on(missing, None, validation);
            match run(options(&passthru, FuseMode::Burn, serial)) {
                Err(FuseError::Io(error)) => {
                    assert_eq!(error.kind(), StdIoErrorKind::NotFound)
                }
                other => panic!("unexpected result: {other:?}"),
            }
        }
    }

    #[test]
    fn spawn_fuse_script_merges_stdout_and_stderr_in_order_and_unbuffers_python() {
        let passthru = vec![
            "-c".to_string(),
            "echo out; echo err >&2; echo unbuffered=$PYTHONUNBUFFERED".to_string(),
        ];
        let (mut child, reader) = spawn_fuse_script(Path::new("/bin/sh"), &passthru).unwrap();
        let lines = collect_lines(reader, Duration::from_secs(60));
        assert!(child.wait().unwrap().success());
        let wait = Duration::from_secs(5);
        assert_eq!(lines.recv_timeout(wait).unwrap(), "out");
        assert_eq!(lines.recv_timeout(wait).unwrap(), "err");
        assert_eq!(lines.recv_timeout(wait).unwrap(), "unbuffered=1");
        assert!(lines.recv_timeout(wait).is_err());
    }

    use super::*;

    fn xml_path_of<'a>(args: &'a [String], flag: &str) -> Result<&'a str, FuseError> {
        xml_path_index(args, flag).map(|index| args[index].as_str())
    }

    #[test]
    fn the_xml_path_follows_the_flag() {
        let args = [
            "--other".to_string(),
            "-X".to_string(),
            "/tmp/x".to_string(),
        ];
        assert_eq!(xml_path_of(&args, "-X").unwrap(), "/tmp/x");
    }

    #[test]
    fn the_xml_path_is_replaced_by_its_canonical_form() {
        let directory = tempfile::tempdir().unwrap();
        let xml = directory.path().join("fuse.xml");
        std::fs::write(&xml, "").unwrap();
        let link = directory.path().join("link.xml");
        std::os::unix::fs::symlink("fuse.xml", &link).unwrap();
        let given = link.to_str().unwrap();
        let (rewritten, path) = canonicalize_xml_in_passthru(
            &args(&[
                "--skipconfirmation",
                "--fusefile",
                given,
                "--",
                "--fusefile",
                "x",
            ]),
            "--fusefile",
        )
        .unwrap();
        let canonical = xml.canonicalize().unwrap();
        assert_eq!(path, canonical);
        assert_eq!(
            rewritten,
            args(&[
                "--skipconfirmation",
                "--fusefile",
                canonical.to_str().unwrap(),
                "--",
                "--fusefile",
                "x"
            ])
        );
    }

    #[test]
    fn a_xml_path_that_is_missing_or_a_directory_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.xml");
        for path in [
            missing.to_str().unwrap(),
            directory.path().to_str().unwrap(),
        ] {
            assert!(
                canonicalize_xml_in_passthru(&args(&["-X", path]), "-X").is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn the_xml_flag_needs_a_value() {
        let args = ["-X".to_string()];
        assert!(xml_path_of(&args, "-X").is_err());
    }

    #[test]
    fn the_xml_flag_must_be_present() {
        let args = ["--other".to_string()];
        assert!(xml_path_of(&args, "-X").is_err());
    }

    #[test]
    fn the_xml_option_is_accepted_once_in_its_plain_spelling_only() {
        for (flag, passthru) in [
            ("-X", &["-X", "a.xml", "-X", "b.xml"][..]),
            ("-X", &["-X", "a.xml", "-Xb.xml"]),
            ("-X", &["-pX", "a.xml"]),
            ("-X", &["-Xa.xml"]),
            (
                "--fusefile",
                &["--fusefile", "a.xml", "--fusefile", "b.xml"],
            ),
            ("--fusefile", &["--fusefile", "a.xml", "--fusefile=b.xml"]),
            ("--fusefile", &["--fusefile", "a.xml", "-f", "b.xml"]),
            ("--fusefile", &["-fa.xml"]),
            ("--fusefile", &["--fuse", "a.xml"]),
            ("--fusefile", &["--fusefile=a.xml"]),
        ] {
            assert!(
                matches!(
                    xml_path_of(&args(passthru), flag),
                    Err(FuseError::FuseScriptArgs(_))
                ),
                "{flag} {passthru:?}"
            );
        }
        for (flag, passthru) in [
            ("-X", &["-i", "0x23", "-X", "a.xml", "board"][..]),
            ("--fusefile", &["--skipconfirmation", "--fusefile", "a.xml"]),
        ] {
            assert_eq!(
                xml_path_of(&args(passthru), flag).unwrap(),
                "a.xml",
                "{flag} {passthru:?}"
            );
        }
    }

    #[test]
    fn the_xml_search_stops_at_the_terminator() {
        assert_eq!(
            xml_path_of(&args(&["-X", "a.xml", "--", "-X", "b.xml"]), "-X").unwrap(),
            "a.xml"
        );
        assert!(xml_path_of(&args(&["--", "-X", "a.xml"]), "-X").is_err());
        assert!(xml_path_of(&args(&["-X", "--", "a.xml"]), "-X").is_err());
    }

    #[test]
    fn the_fskp_xml_flag_is_found() {
        let args = [
            "--skipconfirmation".to_string(),
            "--fusefile".to_string(),
            "/some/fuse.xml".to_string(),
        ];
        assert_eq!(xml_path_of(&args, "--fusefile").unwrap(), "/some/fuse.xml",);
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn odmfuse_runs_the_script_in_test_mode_unless_burn_is_given() {
        let passthru = ["-X", "/x.xml", "board"];
        assert_eq!(
            odmfuse_mode_and_args(false, args(&passthru)).unwrap(),
            (FuseMode::DryRun, args(&["--test", "-X", "/x.xml", "board"]))
        );
        assert_eq!(
            odmfuse_mode_and_args(true, args(&passthru)).unwrap(),
            (FuseMode::Burn, args(&passthru))
        );
        assert_eq!(
            odmfuse_mode_and_args(false, Vec::new()).unwrap(),
            (FuseMode::DryRun, args(&["--test"]))
        );
        assert_eq!(
            odmfuse_mode_and_args(true, Vec::new()).unwrap(),
            (FuseMode::Burn, Vec::new())
        );
    }

    #[test]
    fn odmfuse_rejects_the_test_flag_in_the_arguments() {
        for burn in [false, true] {
            assert!(
                matches!(
                    odmfuse_mode_and_args(burn, args(&["-X", "/x.xml", "--test"])),
                    Err(FuseError::FuseScriptArgs(_))
                ),
                "burn={burn}"
            );
        }
    }

    #[test]
    fn odmfuse_accepts_only_the_exact_test_flag_before_the_terminator() {
        for passthru in [
            &["--tes"][..],
            &["--testing"],
            &["-X", "/x.xml", "--", "--test"],
        ] {
            assert!(
                odmfuse_mode_and_args(true, args(passthru)).is_ok(),
                "{passthru:?}"
            );
        }
    }

    #[test]
    fn fskp_runs_the_script_in_test_mode_unless_burn_is_given() {
        let passthru = ["--skipconfirmation", "--fusefile", "/x.xml"];
        assert_eq!(
            fskp_mode_and_args(false, args(&passthru)).unwrap(),
            (
                FuseMode::DryRun,
                args(&["--test", "--skipconfirmation", "--fusefile", "/x.xml"])
            )
        );
        assert_eq!(
            fskp_mode_and_args(true, args(&passthru)).unwrap(),
            (
                FuseMode::Burn,
                args(&["--burnfuse", "--skipconfirmation", "--fusefile", "/x.xml"])
            )
        );
        assert_eq!(
            fskp_mode_and_args(false, Vec::new()).unwrap(),
            (FuseMode::DryRun, args(&["--test"]))
        );
    }

    #[test]
    fn fskp_rejects_every_spelling_of_a_mode_flag_in_the_arguments() {
        for flag in [
            "-b",
            "--burnfuse",
            "--burn",
            "--bu",
            "-sb",
            "-bs",
            "-ub",
            "-sub",
            "-t",
            "--test",
            "--tes",
            "--te",
            "--t",
            "-st",
            "-ts",
        ] {
            for burn in [false, true] {
                assert!(
                    matches!(
                        fskp_mode_and_args(burn, args(&["--fusefile", "/x.xml", flag])),
                        Err(FuseError::FuseScriptArgs(_))
                    ),
                    "{flag} burn={burn}"
                );
            }
        }
    }

    #[test]
    fn fskp_ignores_mode_letters_inside_option_values_and_other_options() {
        for argument in [
            "-Pbuild",
            "-kb",
            "-sPb",
            "-s",
            "-Ptest",
            "-kt",
            "--board",
            "--board-spec",
            "--b",
            "--hsm",
        ] {
            assert_eq!(
                fskp_mode_and_args(false, args(&[argument, "/x"]))
                    .unwrap()
                    .0,
                FuseMode::DryRun,
                "{argument}"
            );
        }
        assert_eq!(
            fskp_mode_and_args(false, args(&["--fusefile", "b"]))
                .unwrap()
                .0,
            FuseMode::DryRun
        );
    }

    #[test]
    fn fskp_ignores_mode_flags_after_the_terminator() {
        assert_eq!(
            fskp_mode_and_args(false, args(&["--", "-b", "--test"])).unwrap(),
            (FuseMode::DryRun, args(&["--test", "--", "-b", "--test"]))
        );
    }
}
