use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Generator;
mod logger;

// Ignores a broken pipe so that a closed stdout does not panic. This is safer than restoring the
// SIGPIPE default, which could kill jetson-util in the middle of a critical operation. Other write
// errors are returned.
macro_rules! safe_print {
    ($($arg:tt)*) => {
        match write!(io::stdout().lock(), $($arg)*) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            result => result,
        }
    };
}

macro_rules! safe_println {
    ($($arg:tt)*) => {
        match writeln!(io::stdout().lock(), $($arg)*) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            result => result,
        }
    };
}

use jetson_util_lib::{
    board_spec::{BoardSpec, BoardSpecError, EnvBoardSpec, NixBoardSpec},
    config, fuse, fuse_spec, mb2, rcm,
    types::{Chip, EcidInfo, ToolError},
    usb, utils,
};

/// Diagnostic utilities for NVIDIA Jetson modules in USB recovery mode.
///
/// The per-closure config (flash-tools paths, fuse script, validator
/// selection, etc.) is passed via --config. The Nix wrapper injects this flag.
#[derive(Debug, Parser)]
#[command(name = "jetson-util", version)]
struct Cli {
    /// Path to the jetson-util config file.
    #[arg(long, value_name = "PATH")]
    config: PathBuf,

    /// Log more detail. Once (-v) enables debug output, including the live
    /// output of child tools (tegrarcm, jetson-read-info, etc.) and this
    /// program's own diagnostics. Twice (-vv) enables trace output.
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Enumerates attached Jetson recovery devices (USB sysfs only).
    List,
    /// Reads and decodes the ECID from a Jetson in USB recovery mode.
    RcmReadEcid(RcmReadEcidArgs),
    /// Loads MB2 applet; emits board, chip, fuses, and EEPROM as JSON.
    Mb2ReadInfo(Mb2ReadInfoArgs),
    /// Emits a hardware descriptor for the attached DUT.
    BoardSpec(BoardSpecArgs),
    /// Wraps odmfuse.sh with serial capture and validation.
    ///
    /// The script runs in its test mode unless --burn is given. To only prepare a fuse blob,
    /// pass --noburn to the script and also pass --no-check-serial. That run burns no fuses, so
    /// the serial validation cannot pass. The blob is a real one only with --burn, and the log
    /// then says BURN although no fuse is burned. Also pass --no-check-fuses, or jetson-util
    /// reads the board info first. One Jetson must still be in recovery mode, and --serial is
    /// still required.
    Fuse(FuseArgs),
    /// Wraps fskp_fuseburn.py with serial capture and validation.
    ///
    /// The script runs in its test mode unless --burn is given. To only generate a fuse blob,
    /// pass --fskp-blob-out or -g/--outdir to the script and also pass --no-check-serial. That
    /// run burns no fuses, so the serial validation cannot pass. The blob is a real one only
    /// with --burn, and the log then says BURN although no fuse is burned. Also pass
    /// --no-check-fuses, or jetson-util reads the board info first. One Jetson must still be in
    /// recovery mode, and --serial is still required.
    FskpFuse(FskpFuseArgs),
    /// Checks a fuse XML against the chip's fuse table and the device's current fuses.
    ValidateFuseXml(ValidateFuseXmlArgs),
    /// Prints a shell completion script to stdout.
    #[command(hide = true)]
    Completions { shell: clap_complete::Shell },
}

/// Parses a whole number of seconds into a `Duration`.
fn parse_seconds(text: &str) -> Result<Duration, std::num::ParseIntError> {
    text.parse().map(Duration::from_secs)
}

/// Resolves `text` to an absolute path without symlinks or `..`, and requires it to name a file.
fn parse_to_canonical_path(text: &str) -> Result<PathBuf, String> {
    let path = fs::canonicalize(text).map_err(|error| error.to_string())?;
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("{} is not a file", path.display()))
    }
}

#[derive(Debug, clap::Args)]
struct ValidateFuseXmlArgs {
    /// bus-port path (e.g. 1-2.3) for a specific device. Omit when
    /// exactly one Jetson is in recovery mode.
    #[arg(long, value_name = "INSTANCE")]
    usb_instance: Option<String>,

    /// Only check the structure of the XML for the given chip and skip
    /// reading the fuses from the device. Without this flag the chip is the
    /// one of the connected device.
    #[arg(
        long,
        value_name = "CHIP",
        value_parser = Chip::from_str,
        conflicts_with = "usb_instance"
    )]
    no_fuse_read: Option<Chip>,

    /// Path to the fuse XML file. Must exist. Symlinks are resolved.
    #[arg(value_name = "FUSE_XML", value_parser = parse_to_canonical_path)]
    fuse_xml: PathBuf,
}

#[derive(Debug, clap::Args)]
struct FuseArgs {
    /// Serial device to capture output from.
    #[arg(long, value_name = "TTY")]
    serial: PathBuf,

    /// Also write the captured serial output to this file. The capture is always logged.
    #[arg(long, value_name = "PATH")]
    serial_log: Option<PathBuf>,

    /// Skip validating the serial output. The output is still captured and logged.
    /// Required when the fuse script burns nothing: --noburn for fuse, and
    /// --fskp-blob-out or -g/--outdir for fskp-fuse.
    #[arg(long)]
    no_check_serial: bool,

    /// bus-port path (e.g. 1-2.3) for a specific device. Omit when
    /// exactly one Jetson is in recovery mode. The selected device is
    /// forwarded to the fuse script.
    #[arg(long, value_name = "INSTANCE")]
    usb_instance: Option<String>,

    /// Skip checking the fuse XML against the fuses of the device.
    #[arg(long)]
    no_check_fuses: bool,

    /// Burn the fuses. Without this flag the fuse script runs in its test
    /// mode and burns nothing. Do not pass the script's own mode flags
    /// (--test, and for fskp-fuse also -b, --burnfuse and -t) after `--`.
    #[arg(long)]
    burn: bool,

    /// No-activity timeout in seconds for the serial log validator.
    /// Ignored if --no-check-serial is set.
    #[arg(long, value_name = "SECONDS", value_parser = parse_seconds, default_value = "60")]
    fuse_timeout: Duration,

    /// Args forwarded to the fuse script. Use `--` to separate from wrapper flags.
    #[arg(last = true, allow_hyphen_values = true)]
    passthru: Vec<String>,
}

#[derive(Debug, clap::Args)]
struct FskpFuseArgs {
    /// Read the board-spec from the device (as `board-spec --format env`
    /// prints it) and pass it to fskp_fuseburn.py as --board-spec.
    #[arg(long)]
    autodetect_boardspec: bool,

    #[command(flatten)]
    fuse: FuseArgs,
}

#[derive(Debug, clap::Args)]
struct RcmReadEcidArgs {
    /// bus-port path (e.g. 1-2.3) for a specific device. Omit when
    /// exactly one Jetson is in recovery mode.
    #[arg(long, value_name = "INSTANCE")]
    usb_instance: Option<String>,

    #[arg(long, value_enum, default_value_t = EcidFormat::JsonPretty)]
    format: EcidFormat,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum EcidFormat {
    Text,
    Json,
    JsonPretty,
}

#[derive(Debug, clap::Args)]
struct Mb2ReadInfoArgs {
    /// bus-port path (e.g. 1-2.3) for a specific device. Omit when
    /// exactly one Jetson is in recovery mode.
    #[arg(long, value_name = "INSTANCE")]
    usb_instance: Option<String>,

    #[arg(long, value_enum, default_value_t = Mb2Format::JsonPretty)]
    format: Mb2Format,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum Mb2Format {
    Json,
    JsonPretty,
}

#[derive(Debug, clap::Args)]
struct BoardSpecArgs {
    /// bus-port path (e.g. 1-2.3) for a specific device. Omit when
    /// exactly one Jetson is in recovery mode.
    #[arg(long, value_name = "INSTANCE")]
    usb_instance: Option<String>,

    #[arg(long, value_enum, default_value_t = BoardSpecFormat::JsonPretty)]
    format: BoardSpecFormat,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum BoardSpecFormat {
    Env,
    Nix,
    Json,
    JsonPretty,
}

fn cmd_list(cfg: &config::Config) -> anyhow::Result<()> {
    let devices = usb::discover(&cfg.usb_sysfs)?;
    safe_print!("{}", usb::UsbDevicesTable(&devices))?;
    Ok(())
}

fn cmd_rcm_read_ecid(cfg: &config::Config, args: RcmReadEcidArgs) -> anyhow::Result<()> {
    let device = select_device(cfg, args.usb_instance.as_deref(), false)?;
    let ecid = rcm::read_ecid(
        &cfg.tools.tegrarcm,
        device.instance().as_str(),
        device.chip(),
    )
    .map_err(ecid_read_error)?;
    let info = EcidInfo(&ecid);
    match args.format {
        EcidFormat::Text => safe_println!("{info}")?,
        EcidFormat::Json => safe_println!("{}", serde_json::to_string(&info)?)?,
        EcidFormat::JsonPretty => safe_println!("{}", serde_json::to_string_pretty(&info)?)?,
    }
    Ok(())
}

const MAX_FAILED_TOOL_OUTPUT_LINES: usize = 20;

/// Wraps a failed ECID read with context. A tool that exited non-zero most
/// often means the recovery USB connection is broken, so say so.
fn ecid_read_error(err: rcm::RcmError) -> anyhow::Error {
    let tool_failed = matches!(&err, rcm::RcmError::Tegrarcm(ToolError::NonZeroExit { .. }));
    let context = if tool_failed {
        "ECID read failed (check the recovery USB connection and permissions)"
    } else {
        "ECID read failed"
    };
    anyhow::Error::new(err).context(context)
}

/// Wraps a failed board info read. The ECID pre-read gets the same context
/// as `rcm-read-ecid`; every other failure is passed through unchanged.
fn read_info_error(err: mb2::Mb2InfoError) -> anyhow::Error {
    match err {
        mb2::Mb2InfoError::RcmError(rcm_err) => ecid_read_error(rcm_err),
        other => anyhow::Error::new(other),
    }
}

fn parse_usb_instance(text: &str) -> anyhow::Result<usb::UsbInstance> {
    text.parse::<usb::UsbInstance>().map_err(|_| {
        anyhow!(
            "USB instance must be a bus-port path (e.g. 1-2.3), got: {text}\n\
             Run 'jetson-util list' or 'lsusb -t' to find it."
        )
    })
}

/// Selects the DUT for commands that need a specific device. If
/// `requested` is Some, matches exactly or fails. If None and a single
/// device is present, auto-selects. If None, stdin is a TTY, and
/// multiple devices are present, prompts. Otherwise, fails.
fn select_device(
    cfg: &config::Config,
    requested: Option<&str>,
    deny_multiple: bool,
) -> anyhow::Result<usb::Device> {
    let requested = requested.map(parse_usb_instance).transpose()?;
    let devices = usb::discover(&cfg.usb_sysfs)?;
    if devices.is_empty() {
        bail!("no Jetson recovery devices found. Connect the Jetson in recovery mode.");
    }
    if deny_multiple && devices.len() > 1 {
        eprint!("{}", usb::UsbDevicesTable(&devices));
        bail!(
            "{} Jetsons are in recovery. Disconnect all but the one to use.",
            devices.len()
        );
    }
    if let Some(inst) = requested {
        if let Some(d) = devices.iter().find(|d| d.instance() == &inst) {
            return Ok(d.clone());
        }
        eprint!("{}", usb::UsbDevicesTable(&devices));
        bail!("no Jetson recovery device matches --usb-instance {inst}");
    }
    if devices.len() == 1 {
        let selected = devices.into_iter().next().unwrap();
        log::debug!("Selected jetson device: {:?}", selected);
        return Ok(selected);
    }
    eprint!("{}", usb::UsbDevicesTable(&devices));
    if !io::stdin().is_terminal() {
        bail!("multiple Jetsons in recovery. Pass --usb-instance INSTANCE from the table above.");
    }
    prompt_for_device(&devices)
}

fn prompt_for_device(devices: &[usb::Device]) -> anyhow::Result<usb::Device> {
    let mut line = String::new();
    loop {
        eprint!("Select a Jetson [1-{}], or q to cancel: ", devices.len());
        io::stderr().flush().ok();
        line.clear();
        if io::stdin().read_line(&mut line)? == 0 {
            bail!("no selection received. Pass --usb-instance INSTANCE for noninteractive runs.");
        }
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("q") {
            bail!("selection canceled.");
        }
        if let Ok(n) = trimmed.parse::<usize>() {
            if (1..=devices.len()).contains(&n) {
                return Ok(devices[n - 1].clone());
            }
        }
        eprintln!(
            "Enter a number from 1 to {}, or q to cancel.",
            devices.len()
        );
    }
}

fn cmd_mb2_read_info(cfg: &config::Config, args: Mb2ReadInfoArgs) -> anyhow::Result<()> {
    let device = select_device(cfg, args.usb_instance.as_deref(), false)?;
    let info = mb2::read_info(cfg, &device).map_err(read_info_error)?;
    match args.format {
        Mb2Format::Json => safe_println!("{}", serde_json::to_string(&info)?)?,
        Mb2Format::JsonPretty => safe_println!("{}", serde_json::to_string_pretty(&info)?)?,
    }
    Ok(())
}

fn cmd_board_spec(cfg: &config::Config, args: BoardSpecArgs) -> anyhow::Result<()> {
    let device = select_device(cfg, args.usb_instance.as_deref(), false)?;
    let info = mb2::read_info(cfg, &device).map_err(read_info_error)?;
    let spec = BoardSpec::from_mb2(&info)?;
    match args.format {
        BoardSpecFormat::Env => safe_print!("{}", EnvBoardSpec(&spec, Some(info.ecid)))?,
        BoardSpecFormat::Nix => safe_print!("{}", NixBoardSpec(&spec))?,
        BoardSpecFormat::Json => safe_println!("{}", serde_json::to_string(&spec)?)?,
        BoardSpecFormat::JsonPretty => safe_println!("{}", serde_json::to_string_pretty(&spec)?)?,
    }
    Ok(())
}

struct FuseScript<'a> {
    path: &'a Path,
    xml_flag: &'static str,
    validator: fuse::ValidatorKind,
    mode: fuse::FuseMode,
    device_options: fuse::DeviceOptions,
}

fn cmd_fuse(cfg: &config::Config, mut args: FuseArgs) -> anyhow::Result<ExitCode> {
    let (mode, passthru) = fuse::odmfuse_mode_and_args(args.burn, args.passthru)?;
    args.passthru = passthru;
    let script = FuseScript {
        path: &cfg.fuse_script,
        xml_flag: "-X",
        validator: match cfg.fuse_validator {
            config::FuseValidator::Fskp => fuse::ValidatorKind::Fskp,
            config::FuseValidator::Legacy => fuse::ValidatorKind::Legacy,
        },
        mode,
        device_options: fuse::DeviceOptions::Odmfuse,
    };
    run_fuse_script(cfg, &script, args, false)
}

fn cmd_fskp_fuse(cfg: &config::Config, mut args: FskpFuseArgs) -> anyhow::Result<ExitCode> {
    let path = cfg
        .fskp_fuse_script
        .as_deref()
        .ok_or_else(|| {
            anyhow!("fskp_fuse_script is not configured on this closure (fskp is disabled or fskp.fuseBlob is not set)")
        })?;
    let (mode, passthru) = fuse::fskp_mode_and_args(args.fuse.burn, args.fuse.passthru)?;
    args.fuse.passthru = passthru;
    let script = FuseScript {
        path,
        xml_flag: "--fusefile",
        validator: fuse::ValidatorKind::Fskp,
        mode,
        device_options: fuse::DeviceOptions::Fskp,
    };
    run_fuse_script(cfg, &script, args.fuse, args.autodetect_boardspec)
}

fn run_fuse_script(
    cfg: &config::Config,
    script: &FuseScript<'_>,
    args: FuseArgs,
    autodetect_boardspec: bool,
) -> anyhow::Result<ExitCode> {
    let help = script.mode == fuse::FuseMode::Help;
    let check_fuses = !help && !args.no_check_fuses;
    let autodetect_boardspec = !help && autodetect_boardspec;

    let needs_info = check_fuses || autodetect_boardspec;

    let device = if help {
        None
    } else {
        // XXX don't allow more than one device until we port the fuse script(s) to jetson-util-lib.
        Some(select_device(cfg, args.usb_instance.as_deref(), true)?)
    };

    let info = match (&device, needs_info) {
        (Some(device), true) => {
            let info = mb2::read_info(cfg, device).map_err(|e| {
                read_info_error(e).context("reading the board info failed: can't autodetect boardspec or check fuses without it")
            })?;
            Some(info)
        }
        _ => None,
    };

    // The tempfile must outlive the fuse script run.
    let (passthru, boardspec_guard): (Vec<String>, Option<tempfile::NamedTempFile>) =
        match (&info, autodetect_boardspec) {
            (Some(info), true) => {
                let spec = BoardSpec::from_mb2(info)?;
                let mut tmp = tempfile::Builder::new()
                    .prefix("jetson-util-boardspec.")
                    .tempfile()?;
                write!(tmp, "{}", EnvBoardSpec(&spec, Some(info.ecid)))?;
                let bspath = tmp.path().to_string_lossy().into_owned();
                let mut new_passthru = vec!["--board-spec".to_string(), bspath];
                new_passthru.extend(args.passthru.iter().cloned());
                (new_passthru, Some(tmp))
            }
            _ => (args.passthru, None),
        };

    let passthru = match &device {
        Some(device) => {
            script
                .device_options
                .forward(device.instance().as_str(), device.chip(), passthru)?
        }
        None => passthru,
    };

    let result = fuse::run(fuse::FuseScriptOptions {
        script: script.path,
        passthru: &passthru,
        xml_flag: script.xml_flag,
        mode: script.mode,
        fuse_check: info.as_ref().filter(|_| check_fuses),
        serial: fuse::SerialOptions {
            dev: &args.serial,
            log: args.serial_log.as_deref(),
            validation: (!args.no_check_serial).then_some(fuse::SerialValidation {
                validator: script.validator,
                fuse_timeout: args.fuse_timeout,
                startup_timeout: None,
            }),
        },
    });

    report_fuse_result(&result);

    // Echo the autodetected board-spec for traceability before propagating any error.
    if let Some(tmp) = &boardspec_guard {
        let path = tmp.path();
        eprintln!();
        eprintln!(
            "=== autodetected board-spec passed via --board-spec {} ===",
            path.display()
        );
        if let Ok(content) = fs::read_to_string(path) {
            eprint!("{content}");
        }
        eprintln!("===");
    }

    fuse_exit_code(result)
}

const FUSE_SPEC_LOG_TARGET: &str = "fuse-spec";

/// Checks the fuse XML's structure and, unless `--no-fuse-read` is given,
/// its target values against the fuses read from the device. Violations
/// are printed to stderr and fail the command.
fn cmd_validate_fuse_xml(
    cfg: &config::Config,
    args: ValidateFuseXmlArgs,
) -> anyhow::Result<ExitCode> {
    let fuse_xml = utils::read_fuse_document(&args.fuse_xml)?;

    let Some(chip) = args.no_fuse_read else {
        let device = select_device(cfg, args.usb_instance.as_deref(), false)?;
        let info = mb2::read_info(cfg, &device).map_err(read_info_error)?;
        return match utils::check_fuse_document(fuse_xml, &info) {
            Ok(_validated) => {
                log::info!(
                    target: FUSE_SPEC_LOG_TARGET,
                    "{} is valid for {:?} and was checked against the fuses read from the device",
                    args.fuse_xml.display(),
                    info.ecid.chip()
                );
                Ok(ExitCode::SUCCESS)
            }
            Err(error) => report_fuse_spec_error(&args.fuse_xml, error),
        };
    };

    match fuse_spec::FuseSpec::try_from_document(fuse_xml, chip) {
        Ok(_spec) => {
            log::info!(
                target: FUSE_SPEC_LOG_TARGET,
                "{} is structurally valid for {chip:?}, the device's fuses were not checked",
                args.fuse_xml.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => report_fuse_spec_error(&args.fuse_xml, error),
    }
}

/// Prints every violation to stderr and fails the command. Errors without
/// violations are returned for `main` to report.
fn report_fuse_spec_error(
    path: &Path,
    error: fuse_spec::FuseSpecError,
) -> anyhow::Result<ExitCode> {
    let violations = error.violations();
    if violations.is_empty() {
        return Err(error.into());
    }
    eprintln!(
        "{} failed validation with {} violation(s):",
        path.display(),
        violations.len()
    );
    for violation in violations {
        eprintln!("  {violation}");
    }
    Ok(ExitCode::FAILURE)
}

/// Logs a failed fuse run once.
fn report_fuse_result(result: &Result<Result<(), fuse::FuseFailure>, fuse::FuseError>) {
    if let Ok(Err(failure)) = result {
        log::error!(target: fuse::LOG_TARGET, "{failure}");
    }
}

/// Maps the result of a fuse run to a process exit. A run that could not be
/// set up is an error for `main` to report.
fn fuse_exit_code(
    result: Result<Result<(), fuse::FuseFailure>, fuse::FuseError>,
) -> anyhow::Result<ExitCode> {
    match result {
        Err(fuse::FuseError::Spec { path, source }) => report_fuse_spec_error(&path, source),
        other => Ok(match other? {
            Ok(()) => ExitCode::SUCCESS,
            Err(failure) => failure.exit_code(),
        }),
    }
}

/// Logs a command failure once. The tail of a failed tool's output comes
/// first unless debug logging already streamed it.
fn report_error(err: &anyhow::Error) {
    if !log::log_enabled!(log::Level::Debug) {
        let tails = err
            .chain()
            .find_map(|cause| cause.downcast_ref::<ToolError>())
            .map(|tool_err| tool_err.output_tails(MAX_FAILED_TOOL_OUTPUT_LINES))
            .unwrap_or_default();
        let mut logged = Vec::new();
        for tail in tails {
            if logged.contains(&tail) {
                continue;
            }
            for line in &tail.1 {
                log::warn!(target: &tail.0, "{line}");
            }
            logged.push(tail);
        }
    }
    if let Some(BoardSpecError::InvalidFields { spec, .. }) = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<BoardSpecError>())
    {
        log::warn!(target: "board-spec", "rejected board-spec (values escaped): {spec:?}");
    }
    log::error!("{err:#}");
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    if let Command::Completions { shell } = cli.command {
        let mut command = Cli::command();
        command.set_bin_name("jetson-util");
        command.build();
        return match shell.try_generate(&command, &mut io::stdout()) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(ExitCode::SUCCESS),
            result => result.map(|()| ExitCode::SUCCESS).map_err(Into::into),
        };
    }
    let file = std::fs::File::open(&cli.config)
        .with_context(|| format!("opening config {}", cli.config.display()))?;
    let cfg = serde_json::from_reader(std::io::BufReader::new(file))
        .with_context(|| format!("parsing config {}", cli.config.display()))?;

    match cli.command {
        Command::List => cmd_list(&cfg).map(|_| ExitCode::SUCCESS),
        Command::RcmReadEcid(args) => cmd_rcm_read_ecid(&cfg, args).map(|_| ExitCode::SUCCESS),
        Command::Mb2ReadInfo(args) => cmd_mb2_read_info(&cfg, args).map(|_| ExitCode::SUCCESS),
        Command::BoardSpec(args) => cmd_board_spec(&cfg, args).map(|_| ExitCode::SUCCESS),
        Command::Fuse(args) => cmd_fuse(&cfg, args),
        Command::FskpFuse(args) => cmd_fskp_fuse(&cfg, args),
        Command::ValidateFuseXml(args) => cmd_validate_fuse_xml(&cfg, args),
        Command::Completions { .. } => unreachable!("handled before the config is read"),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(e) = logger::init(cli.verbose) {
        eprintln!("jetson-util: cannot initialize logging: {e}");
        return ExitCode::FAILURE;
    }
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            report_error(&err);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn ecid_read_error_adds_usb_hint_only_when_the_tool_failed() {
        let failed = rcm::RcmError::Tegrarcm(ToolError::NonZeroExit {
            tool: "/bin/tegrarcm_v2".into(),
            status: exit_status(1),
            log: Vec::new(),
        });
        assert_eq!(
            ecid_read_error(failed).to_string(),
            "ECID read failed (check the recovery USB connection and permissions)"
        );

        let bad_output = rcm::RcmError::Tegrarcm(ToolError::BadOutput {
            tool: "/bin/tegrarcm_v2".into(),
            reason: "no BR_CID found".into(),
            log: Vec::new(),
        });
        assert_eq!(ecid_read_error(bad_output).to_string(), "ECID read failed");
    }

    #[test]
    fn read_info_error_gives_a_failed_ecid_pre_read_the_ecid_context() {
        let failed = mb2::Mb2InfoError::RcmError(rcm::RcmError::Tegrarcm(ToolError::NonZeroExit {
            tool: "/bin/tegrarcm_v2".into(),
            status: exit_status(1),
            log: Vec::new(),
        }));
        assert_eq!(
            read_info_error(failed).to_string(),
            "ECID read failed (check the recovery USB connection and permissions)"
        );
    }

    #[test]
    fn read_info_error_passes_other_failures_through() {
        let err = read_info_error(mb2::Mb2InfoError::CvmBinNotFound);
        assert_eq!(err.to_string(), "cvm.bin not produced by jetson-read-info");
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        let mut argv = vec!["jetson-util", "--config", "cfg.json", "validate-fuse-xml"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv)
    }

    fn xml_file() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().unwrap()
    }

    fn parse_command(args: &[&str]) -> Result<Cli, clap::Error> {
        let mut argv = vec!["jetson-util", "--config", "cfg.json"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv)
    }

    #[test]
    fn the_fuse_commands_have_independent_serial_and_fuse_checks() {
        let cli = parse_command(&["fuse", "--no-check-fuses", "--serial", "/dev/ttyS0"]).unwrap();
        match cli.command {
            Command::Fuse(args) => {
                assert!(args.no_check_fuses);
                assert!(!args.no_check_serial);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let cli =
            parse_command(&["fskp-fuse", "--serial", "/dev/ttyS0", "--no-check-serial"]).unwrap();
        match cli.command {
            Command::FskpFuse(args) => {
                assert!(args.fuse.no_check_serial);
                assert!(!args.fuse.no_check_fuses);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn no_check_is_no_longer_a_flag() {
        for command in ["fuse", "fskp-fuse"] {
            let error =
                parse_command(&[command, "--serial", "/dev/ttyS0", "--no-check"]).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
        }
    }

    #[test]
    fn autodetect_boardspec_may_be_combined_with_no_check_serial() {
        let cli = parse_command(&[
            "fskp-fuse",
            "--serial",
            "/dev/ttyS0",
            "--autodetect-boardspec",
            "--no-check-serial",
        ])
        .unwrap();
        match cli.command {
            Command::FskpFuse(args) => {
                assert!(args.autodetect_boardspec);
                assert!(args.fuse.no_check_serial);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn the_fuse_commands_require_the_serial_device() {
        for command in ["fuse", "fskp-fuse"] {
            let error = parse_command(&[command, "--no-check-serial"]).unwrap_err();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::MissingRequiredArgument
            );
            let error = parse_command(&[command, "--", "--help"]).unwrap_err();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::MissingRequiredArgument
            );
        }
    }

    #[test]
    fn the_serial_log_and_the_timeout_are_optional() {
        let cli = parse_command(&["fuse", "--serial", "/dev/ttyS0"]).unwrap();
        match cli.command {
            Command::Fuse(args) => {
                assert_eq!(args.serial, PathBuf::from("/dev/ttyS0"));
                assert_eq!(args.serial_log, None);
                assert_eq!(args.fuse_timeout, Duration::from_secs(60));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn validate_fuse_xml_takes_a_chip_with_no_fuse_read() {
        let xml = xml_file();
        let cli = parse(&["--no-fuse-read", "0x23", xml.path().to_str().unwrap()]).unwrap();
        match cli.command {
            Command::ValidateFuseXml(args) => {
                assert_eq!(args.no_fuse_read, Some(Chip::T234));
                assert_eq!(args.fuse_xml, xml.path().canonicalize().unwrap());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn validate_fuse_xml_requires_a_chip_value_for_no_fuse_read() {
        let error = parse(&["--no-fuse-read", "fuse.xml"]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        let error = parse(&["--no-fuse-read"]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
    }

    #[test]
    fn validate_fuse_xml_reads_the_device_by_default() {
        let xml = xml_file();
        let cli = parse(&["--usb-instance", "1-2", xml.path().to_str().unwrap()]).unwrap();
        match cli.command {
            Command::ValidateFuseXml(args) => {
                assert_eq!(args.no_fuse_read, None);
                assert_eq!(args.usb_instance.as_deref(), Some("1-2"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn validate_fuse_xml_has_no_chip_flag() {
        let xml = xml_file();
        let error = parse(&["--chip", "0x23", xml.path().to_str().unwrap()]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn validate_fuse_xml_rejects_a_usb_instance_with_no_fuse_read() {
        let xml = xml_file();
        let error = parse(&[
            "--no-fuse-read",
            "0x23",
            "--usb-instance",
            "1-2",
            xml.path().to_str().unwrap(),
        ])
        .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn validate_fuse_xml_resolves_a_symlink_to_an_absolute_path() {
        let directory = tempfile::tempdir().unwrap();
        let xml = directory.path().join("fuse.xml");
        fs::write(&xml, "").unwrap();
        let link = directory.path().join("link.xml");
        std::os::unix::fs::symlink("fuse.xml", &link).unwrap();
        let cli = parse(&["--no-fuse-read", "0x23", link.to_str().unwrap()]).unwrap();
        match cli.command {
            Command::ValidateFuseXml(args) => {
                assert_eq!(args.fuse_xml, xml.canonicalize().unwrap());
                assert!(args.fuse_xml.is_absolute());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn validate_fuse_xml_rejects_a_missing_path_and_a_directory() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.xml");
        for path in [
            missing.to_str().unwrap(),
            directory.path().to_str().unwrap(),
        ] {
            let error = parse(&["--no-fuse-read", "0x23", path]).unwrap_err();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::ValueValidation,
                "{path}"
            );
        }
    }

    #[test]
    fn validate_fuse_xml_requires_the_xml_path() {
        assert!(parse(&["--no-fuse-read", "0x23"]).is_err());
    }

    #[test]
    fn rcm_read_ecid_has_no_chip_flag() {
        let error = Cli::try_parse_from([
            "jetson-util",
            "--config",
            "cfg.json",
            "rcm-read-ecid",
            "--chip",
            "0x23",
        ])
        .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }
}
