//! Small helpers the rest of the crate shares: paths, PATH lookup, shell
//! quoting, subprocesses with timeouts, random tokens.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::sys;

pub type Env = HashMap<String, String>;

/// Marker line every generated shim carries; PATH lookups skip such files.
pub const SHIM_MARKER: &str = "# plugpanel-shim";

/// Shims written before the rename; still recognised so `install-shims`
/// replaces them and `uninstall-shims` removes them.
pub const LEGACY_SHIM_MARKER: &str = "# hbridge-shim";

pub fn process_env() -> Env {
    std::env::vars().collect()
}

fn getenv(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// The first non-empty variable in `names`: the current name comes before
/// the pre-rename one, which is still read so old shell setups keep working.
pub fn env_first(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| getenv(name))
}

/// `$XDG_CONFIG_HOME/plugpanel`, defaulting to `~/.config/plugpanel`.
pub fn config_dir() -> PathBuf {
    migrate_legacy_config_dir();
    config_dir_raw()
}

fn config_dir_raw() -> PathBuf {
    let base = getenv("XDG_CONFIG_HOME").unwrap_or_else(|| "~/.config".into());
    expand(base).join("plugpanel")
}

/// Move a harness-bridge-era `~/.config/hbridge` to the plugpanel path, once
/// per process, so catalogs and saved keys survive the rename.
pub fn migrate_legacy_config_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let new = config_dir_raw();
        let Some(parent) = new.parent() else { return };
        let old = parent.join("hbridge");
        if new.exists() || !old.is_dir() {
            return;
        }
        if fs::rename(&old, &new).is_err() {
            // A rename can fail across filesystems or on a read-only parent;
            // a copy still carries the user's catalog and saved keys over.
            let _ = copy_tree(&old, &new);
        }
    });
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// The home directory as `~` expands it: $HOME, else the account's home.
pub fn home_dir() -> PathBuf {
    getenv("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(user_home()))
}

/// The account's real home, even when $HOME points at a sandbox.
pub fn user_home() -> String {
    crate::sys::account_home().or_else(|| getenv("HOME")).unwrap_or_else(|| "/".into())
}

/// Python's `os.path.expandvars(os.path.expanduser(path))`.
pub fn expand(path: impl AsRef<str>) -> PathBuf {
    let text = path.as_ref();
    let user = if text == "~" {
        home_dir().to_string_lossy().into_owned()
    } else if let Some(rest) = text.strip_prefix("~/") {
        let home = home_dir().to_string_lossy().into_owned();
        format!("{}/{}", home.trim_end_matches('/'), rest)
    } else {
        text.to_string()
    };
    PathBuf::from(expand_vars(&user))
}

fn expand_vars(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() {
            if chars[i + 1] == '{' {
                if let Some(end) = chars[i + 2..].iter().position(|&c| c == '}') {
                    let name: String = chars[i + 2..i + 2 + end].iter().collect();
                    if let Ok(value) = std::env::var(&name) {
                        out.push_str(&value);
                        i += end + 3;
                        continue;
                    }
                }
            } else if is_name(chars[i + 1]) {
                let mut j = i + 1;
                while j < chars.len() && is_name(chars[j]) {
                    j += 1;
                }
                let name: String = chars[i + 1..j].iter().collect();
                if let Ok(value) = std::env::var(&name) {
                    out.push_str(&value);
                    i = j;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Whether a file is one of plugpanel's generated shims (from this or the
/// previous name).
pub fn is_shim(path: &Path) -> bool {
    let mut buf = [0u8; 512];
    match fs::File::open(path) {
        Ok(mut file) => {
            let n = file.read(&mut buf).unwrap_or(0);
            let head = &buf[..n];
            [SHIM_MARKER, LEGACY_SHIM_MARKER]
                .iter()
                .any(|marker| head.windows(marker.len()).any(|w| w == marker.as_bytes()))
        }
        Err(_) => false,
    }
}

fn search_path(binary: &str, env: &Env, skip_shims: bool) -> Option<String> {
    if sys::is_path(binary) {
        let path = expand(binary);
        return sys::is_executable(&path).then(|| path_str(&path));
    }
    let path_var = env.get("PATH").cloned().unwrap_or_else(|| "/bin:/usr/bin".into());
    let files = sys::command_files(binary, env.get("PATHEXT").map(String::as_str));
    for dir in path_var.split(sys::PATH_SEPARATOR) {
        let dir = if dir.is_empty() { "." } else { dir };
        for file in &files {
            let candidate = Path::new(dir).join(file);
            if sys::is_executable(&candidate) && !(skip_shims && is_shim(&candidate)) {
                return Some(path_str(&candidate));
            }
        }
    }
    None
}

/// Find a harness binary on PATH, skipping plugpanel's own wrapper shims.
pub fn which(binary: &str, env: &Env) -> Option<String> {
    search_path(binary, env, true)
}

/// Plain PATH lookup (shims included), like `shutil.which`.
pub fn which_any(binary: &str) -> Option<String> {
    search_path(binary, &process_env(), false)
}

/// Python's `os.path.realpath`: resolve symlinks, even for a path that does
/// not exist yet (its existing parent is resolved).
pub fn realpath(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return without_verbatim_prefix(resolved);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    if let Ok(target) = fs::read_link(&absolute) {
        let parent = absolute.parent().unwrap_or(Path::new("/"));
        return realpath(&parent.join(target));
    }
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) if parent != absolute => realpath(parent).join(name),
        _ => normalize(&absolute),
    }
}

/// Windows' canonical paths start with `\\?\`, which many programs (and
/// config files) don't accept; drop it when the path has a drive letter.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Shell quoting, as Python's shlex.quote / shlex.join / shlex.split.
// ---------------------------------------------------------------------------

pub fn shell_quote(word: &str) -> String {
    if word.is_empty() {
        return "''".into();
    }
    let safe = word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\"'\"'"))
    }
}

pub fn shell_join<S: AsRef<str>>(words: &[S]) -> String {
    words.iter().map(|w| shell_quote(w.as_ref())).collect::<Vec<_>>().join(" ")
}

pub fn shell_split(text: &str) -> Vec<String> {
    shlex::split(text).unwrap_or_else(|| text.split_whitespace().map(String::from).collect())
}

/// Python's `urllib.parse.quote` with the default `safe="/"`.
pub fn url_quote(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~/".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Subprocesses
// ---------------------------------------------------------------------------

pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// Run a command to completion, capturing output. `None` when it cannot be
/// started or outlives `timeout` (it is then killed).
pub fn run(
    argv: &[String],
    stdin: Option<&str>,
    env: Option<&Env>,
    timeout: Option<Duration>,
) -> Option<Output> {
    let (program, args) = argv.split_first()?;
    let mut command = Command::new(program);
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    if let Some(env) = env {
        command.env_clear().envs(env);
    }
    let mut child = command.spawn().ok()?;
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            let input = input.to_string();
            thread::spawn(move || {
                let _ = pipe.write_all(input.as_bytes());
            });
        }
    }
    let mut out_pipe = child.stdout.take()?;
    let mut err_pipe = child.stderr.take()?;
    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        buf
    });
    let err_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = timeout.map(|t| Instant::now() + t);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    };
    let stdout = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_thread.join().unwrap_or_default()).into_owned();
    Some(Output { code: status.code(), stdout, stderr })
}

pub fn argv<S: AsRef<str>>(parts: &[S]) -> Vec<String> {
    parts.iter().map(|p| p.as_ref().to_string()).collect()
}

// ---------------------------------------------------------------------------
// Randomness
// ---------------------------------------------------------------------------

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).expect("the OS random number generator failed");
    buf
}

/// Python's `secrets.token_urlsafe(n)`.
pub fn token_urlsafe(n: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = random_bytes(n);
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let v = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(ALPHABET[((v >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Constant-time comparison, like `secrets.compare_digest`.
pub fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_matches_python_shlex() {
        assert_eq!(shell_quote("plugpanel"), "plugpanel");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(shell_join(&["/opt/h bridge", "key", "go"]), "'/opt/h bridge' key go");
    }

    #[test]
    fn url_quote_matches_python() {
        assert_eq!(url_quote("location[directory]"), "location%5Bdirectory%5D");
        assert_eq!(url_quote("/w/orca space"), "/w/orca%20space");
    }

    #[test]
    fn tokens_are_url_safe() {
        let token = token_urlsafe(24);
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert!(same_secret(&token, &token.clone()));
        assert!(!same_secret(&token, "x"));
    }
}
