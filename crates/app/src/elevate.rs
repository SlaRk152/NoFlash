//! Asking for administrator rights (Windows) or root rights (Linux) from inside the app.
//!
//! The app always starts without elevation (Windows manifest `asInvoker`). When the user
//! asks for it, the same exe is started again: through the "runas" verb, which shows the
//! UAC prompt, on Windows; through `pkexec` (polkit) on Linux.

use std::ffi::OsString;

/// What happened when elevation was requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The elevated copy was started; this process should exit.
    Started,
    /// The user declined the UAC prompt.
    Cancelled,
    /// Windows refused for another reason.
    Failed(String),
}

/// Arguments for the elevated copy: the current ones without any `--real`,
/// plus `--real` when `real` is set.
pub fn relaunch_args(current: impl IntoIterator<Item = OsString>, real: bool) -> Vec<OsString> {
    let mut args: Vec<OsString> = current.into_iter().filter(|a| a != "--real").collect();
    if real {
        args.push("--real".into());
    }
    args
}

/// Quotes one argument following the rules of `CommandLineToArgvW`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// True when the process has administrator rights (Windows) or runs as root (Linux).
#[cfg(windows)]
pub fn is_elevated() -> bool {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn IsUserAnAdmin() -> i32;
    }
    // SAFETY: no arguments.
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(target_os = "linux")]
pub fn is_elevated() -> bool {
    noflash_disk::linux::is_elevated()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn is_elevated() -> bool {
    true
}

/// Starts this exe again with administrator rights. `real` adds `--real`.
#[cfg(windows)]
pub fn relaunch_elevated(real: bool) -> Outcome {
    use std::ffi::c_void;
    use std::ptr::null;

    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        mask: u32,
        hwnd: isize,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        inst_app: isize,
        id_list: *mut c_void,
        class: *const u16,
        hkey_class: isize,
        hot_key: u32,
        icon_or_monitor: isize,
        process: isize,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfoW) -> i32;
    }

    const SEE_MASK_NOASYNC: u32 = 0x100;
    const SW_SHOWNORMAL: i32 = 1;
    const ERROR_CANCELLED: i32 = 1223;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let args = relaunch_args(std::env::args_os().skip(1), real);
    let params = args.iter().map(|a| quote_arg(&a.to_string_lossy())).collect::<Vec<_>>().join(" ");

    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let params = wide(&params);
    let mut info = ShellExecuteInfoW {
        cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
        mask: SEE_MASK_NOASYNC,
        hwnd: 0,
        verb: verb.as_ptr(),
        file: file.as_ptr(),
        parameters: params.as_ptr(),
        directory: null(),
        show: SW_SHOWNORMAL,
        inst_app: 0,
        id_list: std::ptr::null_mut(),
        class: null(),
        hkey_class: 0,
        hot_key: 0,
        icon_or_monitor: 0,
        process: 0,
    };
    // SAFETY: `info` is fully initialised and the wide strings outlive the call.
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        return Outcome::Started;
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_CANCELLED) {
        Outcome::Cancelled
    } else {
        Outcome::Failed(err.to_string())
    }
}

/// Environment variables the GUI needs to open a window as root.
#[cfg(any(target_os = "linux", test))]
const GUI_ENV: [&str; 4] = ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"];

/// The command line of `pkexec`: `pkexec env VAR=value... <exe> <args>`. Only variables that are set are passed.
#[cfg(any(target_os = "linux", test))]
pub fn pkexec_args(
    exe: &std::path::Path,
    args: &[OsString],
    env: impl Fn(&str) -> Option<OsString>,
) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec!["env".into()];
    for name in GUI_ENV {
        if let Some(value) = env(name) {
            let mut pair = OsString::from(name);
            pair.push("=");
            pair.push(value);
            out.push(pair);
        }
    }
    out.push(exe.as_os_str().to_owned());
    out.extend(args.iter().cloned());
    out
}

/// What `pkexec` reported: 126 means the user dismissed the prompt or was not authorised,
/// 127 means authorisation could not be obtained at all (no agent, no polkit rule).
#[cfg(any(target_os = "linux", test))]
pub fn pkexec_outcome(code: Option<i32>) -> Outcome {
    match code {
        Some(126) => Outcome::Cancelled,
        Some(127) => Outcome::Failed(
            "polkit could not ask for a password (no authentication agent is running?). Start NoFlash from a terminal with \"sudo noflash\" instead.".into(),
        ),
        Some(c) => Outcome::Failed(format!("pkexec exited with status {c}. Start NoFlash from a terminal with \"sudo noflash\" instead.")),
        None => Outcome::Failed("pkexec was stopped by a signal.".into()),
    }
}

/// Starts this program again through `pkexec`, passing the display variables so the window
/// can open as root. pkexec stays alive as the parent of the elevated GUI, so the call
/// returns `Started` as soon as pkexec has a child process (the user has authenticated);
/// it returns `Cancelled` or `Failed` when pkexec exits first.
#[cfg(target_os = "linux")]
pub fn relaunch_elevated(real: bool) -> Outcome {
    use std::process::Command;
    use std::time::{Duration, Instant};

    let Ok(pkexec) = which("pkexec") else {
        return Outcome::Failed(
            "pkexec (polkit) is not installed. Start NoFlash from a terminal with \"sudo noflash\" instead.".into(),
        );
    };
    // /proc/self/exe also works when the binary was started through a relative path or a symlink.
    let exe = match std::fs::read_link("/proc/self/exe").or_else(|_| std::env::current_exe()) {
        Ok(p) => p,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let args = relaunch_args(std::env::args_os().skip(1), real);
    let full = pkexec_args(&exe, &args, |name| std::env::var_os(name));
    let mut child = match Command::new(pkexec).args(full).spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    // pkexec exits with 126/127 when the user cancels or authorisation fails; after a
    // successful login it starts the elevated program as its child.
    let children = format!("/proc/{0}/task/{0}/children", child.id());
    let until = Instant::now() + Duration::from_secs(600);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Outcome::Started,
            Ok(Some(status)) => return pkexec_outcome(status.code()),
            Ok(None) if std::fs::read_to_string(&children).is_ok_and(|c| !c.trim().is_empty()) => return Outcome::Started,
            Ok(None) if Instant::now() >= until => return Outcome::Started,
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return Outcome::Failed(e.to_string()),
        }
    }
}

#[cfg(target_os = "linux")]
fn which(name: &str) -> Result<std::path::PathBuf, ()> {
    let mut dirs: Vec<std::path::PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(std::path::PathBuf::from));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file()).ok_or(())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn relaunch_elevated(_real: bool) -> Outcome {
    Outcome::Failed("Administrator rights can only be requested on Windows and Linux.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_is_added_once() {
        let a = relaunch_args(["--x".into(), "--real".into()], true);
        assert_eq!(a, vec![OsString::from("--x"), OsString::from("--real")]);
        assert_eq!(relaunch_args(["--x".into()], false), vec![OsString::from("--x")]);
    }

    #[test]
    fn pkexec_gets_display_variables_and_arguments() {
        let env = |name: &str| match name {
            "DISPLAY" => Some(OsString::from(":0")),
            "XDG_RUNTIME_DIR" => Some(OsString::from("/run/user/1000")),
            _ => None,
        };
        let got = pkexec_args(std::path::Path::new("/usr/bin/noflash"), &[OsString::from("--real")], env);
        let want: Vec<OsString> = ["env", "DISPLAY=:0", "XDG_RUNTIME_DIR=/run/user/1000", "/usr/bin/noflash", "--real"].map(OsString::from).to_vec();
        assert_eq!(got, want);
    }

    #[test]
    fn pkexec_exit_codes() {
        assert_eq!(pkexec_outcome(Some(126)), Outcome::Cancelled);
        assert!(matches!(pkexec_outcome(Some(127)), Outcome::Failed(m) if m.contains("sudo noflash")));
        assert!(matches!(pkexec_outcome(Some(1)), Outcome::Failed(_)));
        assert!(matches!(pkexec_outcome(None), Outcome::Failed(_)));
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_arg("abc"), "abc");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("C:\\x y\\"), "\"C:\\x y\\\\\"");
    }
}
