//! Asking Windows for administrator rights from inside the app.
//!
//! The app always starts without elevation (manifest `asInvoker`). When the user asks for
//! it, the same exe is started again through the "runas" verb, which shows the UAC prompt.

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

/// True when the process has administrator rights (always true off Windows).
#[cfg(windows)]
pub fn is_elevated() -> bool {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn IsUserAnAdmin() -> i32;
    }
    // SAFETY: no arguments.
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(not(windows))]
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

#[cfg(not(windows))]
pub fn relaunch_elevated(_real: bool) -> Outcome {
    Outcome::Failed("Administrator rights can only be requested on Windows.".into())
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
    fn quoting() {
        assert_eq!(quote_arg("abc"), "abc");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("C:\\x y\\"), "\"C:\\x y\\\\\"");
    }
}
