//! Runs external tools with their output logged as it arrives.

use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::output::{tool_target, LineSplitter};
use crate::types::ToolError;

/// Makes the kernel send SIGKILL to the spawned child when the thread that
/// spawns it exits, which for a spawn from the main thread is when jetson-util
/// dies for any reason, SIGKILL included. Only the child itself is killed, not
/// the processes that it started. Spawning fails when jetson-util is already
/// gone, because the signal would never be sent.
pub(crate) fn die_with_parent(command: &mut Command) -> &mut Command {
    // SAFETY: getpid takes no arguments, cannot fail and has no preconditions.
    let parent = unsafe { libc::getpid() };
    // SAFETY: The closure runs in the forked child, where only the forking thread exists, so it
    // must be async-signal-safe. It only calls prctl and getppid, which are plain syscalls, and
    // builds io::Error values from an errno, which does not allocate.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        })
    }
}

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The most output that callers let a tool produce. The tools that jetson-util
/// runs print at most about 34 KiB.
pub(crate) const MAX_TOOL_OUTPUT: usize = 1024 * 1024;

/// Waits up to `limit` for `reader` to have data or to reach EOF. Returns
/// whether a read would not block. A signal that interrupts the wait counts
/// as no data.
fn poll_readable(reader: &io::PipeReader, limit: Duration) -> io::Result<bool> {
    let mut fds = libc::pollfd {
        fd: reader.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = limit.as_millis().try_into().unwrap_or(libc::c_int::MAX);
    // SAFETY: fds is a valid pollfd that lives through the call and the count is 1.
    match unsafe { libc::poll(&mut fds, 1, millis) } {
        -1 => {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error)
            }
        }
        0 => Ok(false),
        _ => Ok(true),
    }
}

/// Runs `cmd` with stdin from /dev/null and stdout and stderr merged into
/// one pipe so their order is preserved. The command line is logged at
/// debug level, then every output line as it arrives, under a target named
/// after `tool`. Returns the merged output, or `ToolError::NonZeroExit`
/// carrying it when the tool fails. The tool is killed when jetson-util dies, see
/// `die_with_parent`.
///
/// `timeout` is the total time the tool may run. When it expires the tool is
/// killed and `ToolError::TimedOut` carries the output received so far. Only
/// the tool itself is killed, not the processes that it started. Output that
/// a started process writes after the tool exits is not waited for.
///
/// `max_output` is the most output bytes the tool may write. When the tool
/// writes more, it is killed and `ToolError::OutputTooLarge` carries the first
/// `max_output` bytes.
///
/// `cmd` is taken by value so the write ends of the pipe held by the
/// `Command` are closed once the tool is spawned. Otherwise the read below
/// would never see EOF.
pub(crate) fn run_logged(
    mut cmd: Command,
    tool: &Path,
    timeout: Duration,
    max_output: usize,
) -> Result<Vec<u8>, ToolError> {
    let io_err = |source| ToolError::Io {
        tool: tool.to_path_buf(),
        source,
    };
    let target = tool_target(tool);
    let (mut reader, writer) = io::pipe().map_err(io_err)?;
    log::debug!(target: &target, "running {cmd:?}");
    let mut child = die_with_parent(&mut cmd)
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(io_err)?)
        .stderr(writer)
        .spawn()
        .map_err(io_err)?;
    drop(cmd);

    let deadline = Instant::now() + timeout;
    let mut output = Vec::new();
    let mut splitter = LineSplitter::new();
    let mut chunk = [0u8; 4096];
    let mut exited: Option<ExitStatus> = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ToolError::TimedOut {
                tool: tool.to_path_buf(),
                timeout,
                log: output,
            });
        }
        let wait = remaining.min(POLL_INTERVAL);
        match poll_readable(&reader, wait) {
            Ok(true) => match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = max_output - output.len();
                    if n > room {
                        output.extend_from_slice(&chunk[..room]);
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(ToolError::OutputTooLarge {
                            tool: tool.to_path_buf(),
                            limit: max_output,
                            log: output,
                        });
                    }
                    output.extend_from_slice(&chunk[..n]);
                    for line in splitter.push(&chunk[..n]) {
                        log::debug!(target: &target, "{line}");
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io_err(e));
                }
            },
            Ok(false) => {
                if exited.is_none() {
                    exited = child.try_wait().map_err(io_err)?;
                }
                if exited.is_some() {
                    break;
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io_err(e));
            }
        }
    }
    if let Some(line) = splitter.take_pending() {
        log::debug!(target: &target, "{line}");
    }

    let status = match exited {
        Some(status) => status,
        None => child.wait().map_err(io_err)?,
    };
    if !status.success() {
        return Err(ToolError::NonZeroExit {
            tool: tool.to_path_buf(),
            status,
            log: output,
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Child;
    use std::time::{Duration, Instant};

    use super::*;

    const TEST_TIMEOUT: Duration = Duration::from_secs(30);

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script);
        cmd
    }

    #[test]
    fn returns_merged_output_in_order() {
        let output = run_logged(
            sh("echo out; echo err >&2; echo out2"),
            Path::new("/bin/sh"),
            TEST_TIMEOUT,
            MAX_TOOL_OUTPUT,
        )
        .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "out\nerr\nout2\n");
    }

    #[test]
    fn non_zero_exit_carries_the_output() {
        let err = run_logged(
            sh("echo partial; exit 3"),
            Path::new("/bin/sh"),
            TEST_TIMEOUT,
            MAX_TOOL_OUTPUT,
        )
        .unwrap_err();
        match err {
            ToolError::NonZeroExit { status, log, .. } => {
                assert_eq!(status.code(), Some(3));
                assert_eq!(String::from_utf8(log).unwrap(), "partial\n");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn missing_tool_is_an_io_error_naming_the_tool() {
        let tool = Path::new("/nonexistent/jetson-util-test-tool");
        let err = run_logged(Command::new(tool), tool, TEST_TIMEOUT, MAX_TOOL_OUTPUT).unwrap_err();
        assert!(matches!(err, ToolError::Io { .. }));
        assert!(err
            .to_string()
            .contains("/nonexistent/jetson-util-test-tool"));
    }

    #[test]
    fn stdin_is_closed() {
        let output = run_logged(
            sh("cat; echo done"),
            Path::new("/bin/sh"),
            TEST_TIMEOUT,
            MAX_TOOL_OUTPUT,
        )
        .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "done\n");
    }

    #[test]
    fn output_without_trailing_newline_is_returned() {
        let output = run_logged(
            sh("printf tail"),
            Path::new("/bin/sh"),
            TEST_TIMEOUT,
            MAX_TOOL_OUTPUT,
        )
        .unwrap();
        assert_eq!(output, b"tail");
    }

    #[test]
    fn a_tool_that_runs_too_long_is_killed_and_its_output_kept() {
        let started = Instant::now();
        let err = run_logged(
            sh("echo started; exec sleep 30"),
            Path::new("/bin/sh"),
            Duration::from_millis(300),
            MAX_TOOL_OUTPUT,
        )
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        match err {
            ToolError::TimedOut { timeout, log, .. } => {
                assert_eq!(timeout, Duration::from_millis(300));
                assert_eq!(String::from_utf8(log).unwrap(), "started\n");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn a_tool_that_writes_too_much_is_killed_and_the_first_bytes_kept() {
        let err = run_logged(
            sh("echo 0123456789; exec sleep 30"),
            Path::new("/bin/sh"),
            TEST_TIMEOUT,
            5,
        )
        .unwrap_err();
        match err {
            ToolError::OutputTooLarge { limit, log, .. } => {
                assert_eq!(limit, 5);
                assert_eq!(log, b"01234");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn output_of_exactly_the_limit_is_accepted() {
        let output = run_logged(sh("printf 01234"), Path::new("/bin/sh"), TEST_TIMEOUT, 5).unwrap();
        assert_eq!(output, b"01234");
    }

    #[test]
    fn a_started_process_that_keeps_the_pipe_open_does_not_hold_up_the_result() {
        let started = Instant::now();
        let output = run_logged(
            sh("sleep 5 & echo done"),
            Path::new("/bin/sh"),
            TEST_TIMEOUT,
            MAX_TOOL_OUTPUT,
        )
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(String::from_utf8(output).unwrap(), "done\n");
    }

    fn spawn_from_a_short_lived_thread(with_helper: bool) -> Child {
        std::thread::spawn(move || {
            let mut command = Command::new("sleep");
            command.arg("30");
            if with_helper {
                die_with_parent(&mut command);
            }
            command.spawn().unwrap()
        })
        .join()
        .unwrap()
    }

    fn wait_for_exit(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().unwrap() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn a_child_dies_with_the_thread_that_spawned_it_when_it_asks_to() {
        let mut child = spawn_from_a_short_lived_thread(true);
        let status = wait_for_exit(&mut child, Duration::from_secs(5)).expect("the child lived");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn a_child_outlives_the_thread_that_spawned_it_by_default() {
        let mut child = spawn_from_a_short_lived_thread(false);
        assert!(wait_for_exit(&mut child, Duration::from_millis(300)).is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
