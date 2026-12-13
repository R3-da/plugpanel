//! The few things macOS/Linux and Windows do differently: permissions,
//! process launching, PATH lookup details and hidden terminal input.
//!
//! Windows support is experimental: it builds and runs in CI, but nobody has
//! used it day to day yet.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::Command;

/// Separator between entries of $PATH.
pub const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// Restore the default SIGPIPE action, so `plugpanel ... | head` exits quietly
/// instead of failing on a closed pipe. Nothing to do on Windows.
pub fn default_sigpipe() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// The account's home directory as the OS records it (not $HOME).
#[cfg(unix)]
pub fn account_home() -> Option<String> {
    use std::ffi::CStr;
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            return Some(CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(windows)]
pub fn account_home() -> Option<String> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    var("USERPROFILE").or_else(|| Some(format!("{}{}", var("HOMEDRIVE")?, var("HOMEPATH")?)))
}

/// Whether `text` names a path rather than a command to look up on PATH.
pub fn is_path(text: &str) -> bool {
    text.contains('/') || (cfg!(windows) && text.contains('\\'))
}

/// File names to try for a command: just `name` on Unix; on Windows `name`
/// with each PATHEXT extension (`claude.exe`, `claude.cmd`, ...).
pub fn command_files(name: &str, path_ext: Option<&str>) -> Vec<String> {
    if cfg!(unix) {
        return vec![name.to_string()];
    }
    let extensions = path_ext.filter(|v| !v.is_empty()).unwrap_or(".COM;.EXE;.BAT;.CMD");
    let mut files: Vec<String> = extensions
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| format!("{name}{}", e.to_lowercase()))
        .collect();
    let has_extension = Path::new(name).extension().is_some_and(|e| {
        extensions
            .split(';')
            .any(|known| known.trim_start_matches('.').eq_ignore_ascii_case(&e.to_string_lossy()))
    });
    if has_extension {
        files.insert(0, name.to_string());
    }
    files
}

/// Whether `path` is a file this OS would run.
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        meta.is_file()
    }
}

/// Run `command` in place of this process. Unix replaces the process; on
/// Windows plugpanel waits for it and exits with its code. Returns only on
/// failure to start.
pub fn exec(command: &mut Command) -> io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.exec()
    }
    #[cfg(windows)]
    {
        // Ctrl-C goes to the harness; plugpanel itself keeps waiting for it.
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 1) };
        match command.status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(error) => error,
        }
    }
}

/// Start `command` in its own process group, so Ctrl-C in plugpanel's
/// terminal doesn't reach it.
pub fn detach(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

/// argv that runs `script` with the system shell.
pub fn shell_argv(script: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".into(), "/C".into(), script.into()]
    } else {
        vec!["/bin/sh".into(), "-c".into(), script.into()]
    }
}

/// Open a URL in the default browser.
pub fn open_url(url: &str) {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new("xdg-open")
    };
    let _ = command.arg(url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

/// Create `path` (which must not exist) readable by its owner only.
pub fn create_private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Write `bytes` to `path`, replacing it, readable by its owner only. On
/// Windows the file inherits the folder's access list, which under the user
/// profile already excludes other users.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let mut file = options.open(path)?;
        file.write_all(bytes)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        options.open(path)?.write_all(bytes)
    }
}

/// Create a directory only its owner can enter.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Give `temporary` the permissions `original` has (0644 if it is new), so
/// an atomic replace keeps the file's mode.
pub fn copy_permissions(original: &Path, temporary: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(original).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o644);
        fs::set_permissions(temporary, fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        match fs::metadata(original) {
            Ok(meta) => fs::set_permissions(temporary, meta.permissions()),
            Err(_) => Ok(()),
        }
    }
}

/// Mark a generated script executable (no-op on Windows).
pub fn make_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let _ = path;
    Ok(())
}

/// Read a line from the terminal without echoing it, like `getpass`.
#[cfg(unix)]
pub fn read_hidden(prompt: &str) -> io::Result<String> {
    use std::os::fd::AsRawFd;
    let tty = fs::OpenOptions::new().read(true).write(true).open("/dev/tty");
    let (mut reader, fd): (Box<dyn BufRead>, i32) = match &tty {
        Ok(file) => (Box::new(io::BufReader::new(file.try_clone()?)), file.as_raw_fd()),
        Err(_) => (Box::new(io::stdin().lock()), io::stdin().as_raw_fd()),
    };
    eprint!("{prompt}");
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    let have_term = unsafe { libc::tcgetattr(fd, &mut old) } == 0;
    if have_term {
        let mut quiet = old;
        quiet.c_lflag &= !libc::ECHO;
        unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &quiet) };
    }
    let mut line = String::new();
    let result = reader.read_line(&mut line);
    if have_term {
        unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &old) };
    }
    eprintln!();
    result.map(|_| line)
}

#[cfg(windows)]
pub fn read_hidden(prompt: &str) -> io::Result<String> {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
    };
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut old = 0;
    let have_console = unsafe { GetConsoleMode(handle, &mut old) } != 0;
    if have_console {
        unsafe { SetConsoleMode(handle, old & !ENABLE_ECHO_INPUT) };
    }
    let mut line = String::new();
    let result = io::stdin().lock().read_line(&mut line);
    if have_console {
        unsafe { SetConsoleMode(handle, old) };
    }
    eprintln!();
    result.map(|_| line)
}
