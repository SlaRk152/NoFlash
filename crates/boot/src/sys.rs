//! Thin OS bindings. All `unsafe` of this crate lives here.

#[cfg(windows)]
pub use windows_impl::*;

#[cfg(target_os = "linux")]
pub use linux_impl::*;

#[cfg(not(any(windows, target_os = "linux")))]
pub use other_impl::*;

#[cfg(windows)]
mod windows_impl {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use noflash_core::boot::SecureBootState;
    use noflash_core::{Error, Result};

    type Bool = i32;
    type Handle = *mut c_void;

    const FIRMWARE_TYPE_UEFI: u32 = 2;
    const ERROR_ENVVAR_NOT_FOUND: i32 = 203;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
    const TOKEN_QUERY: u32 = 0x0008;
    const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

    #[repr(C)]
    struct Luid {
        low: u32,
        high: i32,
    }

    #[repr(C)]
    struct TokenPrivileges {
        count: u32,
        luid: Luid,
        attributes: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFirmwareType(firmware_type: *mut u32) -> Bool;
        fn GetFirmwareEnvironmentVariableExW(
            name: *const u16,
            guid: *const u16,
            buffer: *mut c_void,
            size: u32,
            attributes: *mut u32,
        ) -> u32;
        fn SetFirmwareEnvironmentVariableExW(
            name: *const u16,
            guid: *const u16,
            value: *const c_void,
            size: u32,
            attributes: u32,
        ) -> Bool;
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(handle: Handle) -> Bool;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> Bool;
        fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut Luid) -> Bool;
        fn AdjustTokenPrivileges(
            token: Handle,
            disable_all: Bool,
            new_state: *const TokenPrivileges,
            buffer_length: u32,
            previous: *mut c_void,
            return_length: *mut u32,
        ) -> Bool;
        fn RegGetValueW(
            key: isize,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn IsUserAnAdmin() -> Bool;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error() -> std::io::Error {
        std::io::Error::last_os_error()
    }

    pub fn is_uefi() -> Result<bool> {
        let mut kind = 0u32;
        // SAFETY: `kind` is a valid out pointer for the call.
        if unsafe { GetFirmwareType(&mut kind) } == 0 {
            return Err(Error::Boot(format!("GetFirmwareType failed: {}", last_error())));
        }
        Ok(kind == FIRMWARE_TYPE_UEFI)
    }

    pub fn is_elevated() -> bool {
        // SAFETY: no arguments.
        unsafe { IsUserAnAdmin() != 0 }
    }

    /// Reads `HKLM\SYSTEM\CurrentControlSet\Control\SecureBoot\State\UEFISecureBootEnabled`.
    /// Works without administrator rights.
    pub fn secure_boot() -> SecureBootState {
        let key = wide(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State");
        let value = wide("UEFISecureBootEnabled");
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: strings are NUL-terminated, data/size point to a u32.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        match (status, data) {
            (0, 1) => SecureBootState::On,
            (0, _) => SecureBootState::Off,
            _ => SecureBootState::Unknown,
        }
    }

    /// Enables SeSystemEnvironmentPrivilege for this process, once.
    /// This changes only our own process token, nothing on the system.
    fn enable_privilege() -> Result<()> {
        static RESULT: OnceLock<std::result::Result<(), i32>> = OnceLock::new();
        // SAFETY: the helper only touches our own process token.
        match RESULT.get_or_init(|| unsafe { try_enable_privilege() }) {
            Ok(()) => Ok(()),
            Err(_) => Err(Error::NotElevated),
        }
    }

    unsafe fn try_enable_privilege() -> std::result::Result<(), i32> {
        let mut token: Handle = std::ptr::null_mut();
        // SAFETY: valid out pointers; handle closed below.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
                return Err(last_error().raw_os_error().unwrap_or(-1));
            }
            let name = wide("SeSystemEnvironmentPrivilege");
            let mut tp = TokenPrivileges { count: 1, luid: Luid { low: 0, high: 0 }, attributes: SE_PRIVILEGE_ENABLED };
            let ok = LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut tp.luid) != 0
                && AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0;
            // AdjustTokenPrivileges "succeeds" without the privilege; check the error code.
            let err = last_error().raw_os_error().unwrap_or(0);
            CloseHandle(token);
            if !ok || err == ERROR_PRIVILEGE_NOT_HELD { Err(err) } else { Ok(()) }
        }
    }

    pub fn get_firmware_var(name: &str, guid: &str) -> Result<Option<Vec<u8>>> {
        enable_privilege()?;
        let (name, guid) = (wide(name), wide(guid));
        let mut size = 1024usize;
        loop {
            let mut buf = vec![0u8; size];
            let mut attrs = 0u32;
            // SAFETY: buffer of `size` bytes, NUL-terminated strings.
            let n = unsafe {
                GetFirmwareEnvironmentVariableExW(
                    name.as_ptr(),
                    guid.as_ptr(),
                    buf.as_mut_ptr().cast(),
                    size as u32,
                    &mut attrs,
                )
            };
            if n > 0 {
                buf.truncate(n as usize);
                return Ok(Some(buf));
            }
            let err = last_error();
            match err.raw_os_error() {
                Some(ERROR_ENVVAR_NOT_FOUND) => return Ok(None),
                Some(ERROR_INSUFFICIENT_BUFFER) if size < 1 << 20 => size *= 4,
                Some(ERROR_PRIVILEGE_NOT_HELD) => return Err(Error::NotElevated),
                _ => return Err(Error::Boot(format!("reading UEFI variable failed: {err}"))),
            }
        }
    }

    /// Writes a UEFI variable; an empty value deletes it.
    pub fn set_firmware_var(name: &str, guid: &str, value: &[u8], attributes: u32) -> Result<()> {
        enable_privilege()?;
        let (name, guid) = (wide(name), wide(guid));
        // SAFETY: value slice is valid for its length; strings are NUL-terminated.
        let ok = unsafe {
            SetFirmwareEnvironmentVariableExW(
                name.as_ptr(),
                guid.as_ptr(),
                value.as_ptr().cast(),
                value.len() as u32,
                attributes,
            )
        };
        if ok == 0 {
            let err = last_error();
            if value.is_empty() && err.raw_os_error() == Some(ERROR_ENVVAR_NOT_FOUND) {
                return Ok(());
            }
            return Err(Error::Boot(format!("writing UEFI variable failed: {err}")));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::fs::{self, File, OpenOptions};
    use std::io::{ErrorKind, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    use noflash_core::boot::SecureBootState;
    use noflash_core::{Error, Result};

    use crate::efivars::{self, EFIVARS_DIR};

    /// `EFI_GLOBAL_VARIABLE`, as used in efivarfs file names.
    const GLOBAL_GUID: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
    /// `FS_IMMUTABLE_FL`: the file cannot be modified or deleted.
    const IMMUTABLE: libc::c_long = 0x0000_0010;

    pub fn is_uefi() -> Result<bool> {
        Ok(Path::new("/sys/firmware/efi").exists())
    }

    pub fn is_elevated() -> bool {
        // SAFETY: geteuid has no arguments and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }

    /// Reads `SecureBoot-<global guid>`: one byte after the 4 attribute bytes.
    pub fn secure_boot() -> SecureBootState {
        match get_firmware_var("SecureBoot", GLOBAL_GUID) {
            Ok(Some(data)) => match data.first() {
                Some(1) => SecureBootState::On,
                Some(_) => SecureBootState::Off,
                None => SecureBootState::Unknown,
            },
            _ => SecureBootState::Unknown,
        }
    }

    fn describe(action: &str, err: &std::io::Error) -> Error {
        match err.kind() {
            ErrorKind::PermissionDenied => Error::NotElevated,
            _ if err.raw_os_error() == Some(libc::EROFS) => Error::Boot(format!(
                "{action}: efivarfs is mounted read-only. Remount it with: mount -o remount,rw -t efivarfs efivarfs {EFIVARS_DIR}"
            )),
            _ => Error::Boot(format!("{action}: {err}")),
        }
    }

    fn check_efivarfs(action: &str) -> Result<()> {
        if Path::new(EFIVARS_DIR).is_dir() {
            Ok(())
        } else {
            Err(Error::Boot(format!(
                "{action}: {EFIVARS_DIR} does not exist. The computer must start in UEFI mode, and efivarfs must be mounted (mount -t efivarfs efivarfs {EFIVARS_DIR})"
            )))
        }
    }

    pub fn get_firmware_var(name: &str, guid: &str) -> Result<Option<Vec<u8>>> {
        let path = efivars::var_path(name, guid);
        match fs::read(&path) {
            Ok(raw) => Ok(efivars::decode(&raw).map(|(_, data)| data.to_vec()).filter(|d| !d.is_empty())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(describe("reading UEFI variable failed", &e)),
        }
    }

    /// Removes the immutable flag that efivarfs puts on some variables, so they can be
    /// rewritten or deleted. Does nothing when the flag is not set.
    fn clear_immutable(path: &Path) -> Result<()> {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(describe("opening UEFI variable failed", &e)),
        };
        let fd = file.as_raw_fd();
        let mut flags: libc::c_long = 0;
        // SAFETY: `fd` is an open file and `flags` is a valid, writable c_long that outlives the call.
        let got = unsafe { libc::ioctl(fd, libc::FS_IOC_GETFLAGS as _, &mut flags as *mut libc::c_long) };
        if got != 0 {
            // Not a file system that knows these flags: nothing to clear.
            return Ok(());
        }
        if flags & IMMUTABLE == 0 {
            return Ok(());
        }
        flags &= !IMMUTABLE;
        // SAFETY: same as above; the kernel only reads `flags`.
        let set = unsafe { libc::ioctl(fd, libc::FS_IOC_SETFLAGS as _, &flags as *const libc::c_long) };
        if set != 0 {
            return Err(describe("clearing the immutable flag of a UEFI variable failed", &std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Writes a UEFI variable; an empty value deletes it.
    pub fn set_firmware_var(name: &str, guid: &str, value: &[u8], attributes: u32) -> Result<()> {
        check_efivarfs("writing UEFI variable failed")?;
        let path = efivars::var_path(name, guid);
        if value.is_empty() {
            if !path.exists() {
                return Ok(());
            }
            clear_immutable(&path)?;
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(describe("deleting UEFI variable failed", &e)),
            };
        }
        if path.exists() {
            clear_immutable(&path)?;
        }
        // The attributes and the data go to the kernel in one write call.
        let raw = efivars::encode(attributes, value);
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o644)
            .open(&path)
            .map_err(|e| describe("writing UEFI variable failed", &e))?;
        file.write_all(&raw).map_err(|e| describe("writing UEFI variable failed", &e))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod other_impl {
    use noflash_core::boot::SecureBootState;
    use noflash_core::{Error, Result};

    pub fn is_uefi() -> Result<bool> {
        Ok(std::path::Path::new("/sys/firmware/efi").exists())
    }

    pub fn is_elevated() -> bool {
        false
    }

    pub fn secure_boot() -> SecureBootState {
        SecureBootState::Unknown
    }

    pub fn get_firmware_var(_name: &str, _guid: &str) -> Result<Option<Vec<u8>>> {
        Err(Error::Unsupported("UEFI variables are only supported on Windows and Linux".into()))
    }

    pub fn set_firmware_var(_name: &str, _guid: &str, _value: &[u8], _attributes: u32) -> Result<()> {
        Err(Error::Unsupported("UEFI variables are only supported on Windows and Linux".into()))
    }
}
