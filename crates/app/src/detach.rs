use std::fs::{self, OpenOptions};
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const FOREGROUND_ENV: &str = "DBMNG_FOREGROUND";

/// Returns `true` when the desktop GUI should stay attached to the calling terminal.
pub fn should_run_foreground(args: &[String]) -> bool {
    if args
        .iter()
        .any(|arg| arg == "--foreground" || arg == "-f")
    {
        return true;
    }

    std::env::var_os(FOREGROUND_ENV).is_some_and(|val| !val.is_empty() && val != "0")
}

/// Re-executes the current `dbmng` binary detached from the calling terminal.
///
/// Stdout and stderr are redirected to the local log file (truncated per launch)
/// or `/dev/null` if the log directory is unavailable, so the terminal gets its
/// prompt back immediately with zero GPUI/driver log noise.
pub fn spawn_detached() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let (stdout, stderr) = detached_stdio();

    let mut cmd = Command::new(exe);
    cmd.env(FOREGROUND_ENV, "1")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    let _child = cmd.spawn()?;
    Ok(())
}

fn log_file_path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("dbmng").join("dbmng.log"))
}

fn detached_stdio() -> (Stdio, Stdio) {
    let Some(path) = log_file_path() else {
        return (Stdio::null(), Stdio::null());
    };
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return (Stdio::null(), Stdio::null());
        }
    }
    let Ok(file) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
    else {
        return (Stdio::null(), Stdio::null());
    };
    match file.try_clone() {
        Ok(err_file) => (Stdio::from(file), Stdio::from(err_file)),
        Err(_) => (Stdio::null(), Stdio::from(file)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_flags_are_recognized() {
        assert!(should_run_foreground(&["--foreground".to_string()]));
        assert!(should_run_foreground(&["-f".to_string()]));
    }
}
