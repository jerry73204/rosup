//! Output of the commands a build task runs.
//!
//! Packages build in parallel, so letting every command write to the
//! terminal interleaves them. Each package has a log directory in colcon's
//! layout (`command.log`, `stdout.log`, `stderr.log`,
//! `stdout_stderr.log`); the commands run by the current thread write
//! there while [`with_log`] is active, and also to the terminal when
//! streaming is on (`-v`). Without a log, commands inherit stdio.

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

static STREAM: AtomicBool = AtomicBool::new(false);

/// Also show the output of every command on the terminal as it comes.
pub fn set_stream(on: bool) {
    STREAM.store(on, Ordering::Relaxed);
}

/// Whether [`set_stream`] is on.
pub fn streaming() -> bool {
    STREAM.load(Ordering::Relaxed)
}

thread_local! {
    static CURRENT: RefCell<Option<PackageLog>> = const { RefCell::new(None) };
}

/// The log files of one package in one run.
#[derive(Debug, Clone)]
pub struct PackageLog {
    dir: PathBuf,
    command: Arc<Mutex<File>>,
    stdout: Arc<Mutex<File>>,
    stderr: Arc<Mutex<File>>,
    combined: Arc<Mutex<File>>,
}

impl PackageLog {
    /// Create (or truncate) the log files in `dir`.
    pub fn create(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let open = |name: &str| File::create(dir.join(name)).map(|f| Arc::new(Mutex::new(f)));
        Ok(Self {
            dir: dir.to_path_buf(),
            command: open("command.log")?,
            stdout: open("stdout.log")?,
            stderr: open("stderr.log")?,
            combined: open("stdout_stderr.log")?,
        })
    }

    /// The file with everything the commands printed.
    pub fn combined_path(&self) -> PathBuf {
        self.dir.join("stdout_stderr.log")
    }

    /// What the commands wrote to stderr.
    pub fn stderr_text(&self) -> String {
        read_lossy(&self.dir.join("stderr.log"))
    }

    /// The last `lines` lines of `text`, with a note when some are left out.
    /// The first error line comes first when it is among those left out:
    /// it is usually the cause, the tail only its consequences.
    pub fn tail(text: &str, lines: usize) -> String {
        let all: Vec<&str> = text.lines().collect();
        let skipped = all.len().saturating_sub(lines);
        let mut out = String::new();
        if let Some(i) = all[..skipped].iter().position(|l| is_error_line(l)) {
            out.push_str(&format!("first error (line {}): {}\n", i + 1, all[i]));
        }
        if skipped > 0 {
            out.push_str(&format!("... ({skipped} earlier lines in the log)\n"));
        }
        for line in &all[skipped..] {
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// The end of the combined output.
    pub fn combined_tail(&self, lines: usize) -> String {
        Self::tail(&read_lossy(&self.combined_path()), lines)
    }
}

/// A compiler, CMake or make error line.
fn is_error_line(line: &str) -> bool {
    line.contains("error:")
        || line.contains("Error:")
        || line.starts_with("CMake Error")
        || (line.starts_with("make") && line.contains("Error "))
}

fn read_lossy(path: &Path) -> String {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// Run `f` with the commands of this thread writing to `log`.
pub fn with_log<T>(log: &PackageLog, f: impl FnOnce() -> T) -> T {
    /// Restores the previous log, also when `f` panics.
    struct Restore(Option<PackageLog>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.with(|c| *c.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(CURRENT.with(|c| c.borrow_mut().replace(log.clone())));
    f()
}

/// Run `cmd` to completion with its output going to the current log (or
/// inherited without one). `label` is the command line for `command.log`;
/// `stdin` is written to the command's standard input.
pub fn status(cmd: &mut Command, label: &str, stdin: Option<&[u8]>) -> std::io::Result<ExitStatus> {
    let log = CURRENT.with(|c| c.borrow().clone());
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    }
    if let Some(log) = &log {
        if let Ok(mut f) = log.command.lock() {
            let _ = writeln!(f, "{label}");
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    die_with_parent(cmd);
    let mut child = cmd.spawn()?;
    std::thread::scope(|scope| {
        if let Some(log) = &log {
            if let Some(out) = child.stdout.take() {
                scope.spawn(move || copy(out, &log.stdout, &log.combined, false));
            }
            if let Some(err) = child.stderr.take() {
                scope.spawn(move || copy(err, &log.stderr, &log.combined, true));
            }
        }
        if let (Some(body), Some(mut pipe)) = (stdin, child.stdin.take()) {
            // A command that does not read its input closes the pipe; its
            // exit status decides.
            let _ = pipe.write_all(body);
        }
        child.wait()
    })
}

/// A build or test step ends when rosup does: when rosup is killed (a
/// signal sent to it alone, as `timeout` or a CI runner sends), the
/// command gets SIGTERM instead of running on, reparented to init, into
/// the next run (ctest, launch tests, `cmake --build`).
fn die_with_parent(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl is async-signal-safe and only touches this child.
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

fn copy(mut from: impl Read, own: &Mutex<File>, combined: &Mutex<File>, is_stderr: bool) {
    let stream = streaming();
    let mut buf = [0u8; 8192];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for file in [own, combined] {
            if let Ok(mut f) = file.lock() {
                let _ = f.write_all(&buf[..n]);
            }
        }
        if stream {
            let _ = if is_stderr {
                std::io::stderr().write_all(&buf[..n])
            } else {
                std::io::stdout().write_all(&buf[..n])
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_goes_to_the_package_log() {
        let tmp = tempfile::TempDir::new().unwrap();
        let log = PackageLog::create(tmp.path()).unwrap();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat; echo err >&2; exit 3"]);
        let status = with_log(&log, || status(&mut cmd, "sh -c ...", Some(b"in\n"))).unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(read_lossy(&tmp.path().join("stdout.log")), "in\n");
        assert_eq!(log.stderr_text(), "err\n");
        assert_eq!(read_lossy(&tmp.path().join("command.log")), "sh -c ...\n");
        let all = read_lossy(&log.combined_path());
        assert!(all.contains("in\n") && all.contains("err\n"), "{all}");
        assert!(CURRENT.with(|c| c.borrow().is_none()));
    }

    #[test]
    fn tail_notes_what_it_leaves_out() {
        assert_eq!(PackageLog::tail("a\nb\n", 5), "a\nb\n");
        assert_eq!(
            PackageLog::tail("a\nb\nc\n", 1),
            "... (2 earlier lines in the log)\nc\n"
        );
        assert_eq!(
            PackageLog::tail("a\nx.cpp:3:5: error: bad\nnote: here\nb\nc\n", 2),
            "first error (line 2): x.cpp:3:5: error: bad\n\
             ... (3 earlier lines in the log)\nb\nc\n"
        );
    }
}
