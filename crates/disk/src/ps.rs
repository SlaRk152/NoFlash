//! Running PowerShell scripts and reading their `key=value` output.

use std::collections::HashMap;
use std::process::Command;

use noflash_core::{Error, Result};

/// Quotes a value as a PowerShell single-quoted string.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Runs a script and returns its standard output. Any error stops the script.
pub fn run(script: &str) -> Result<String> {
    let full = format!("$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'\n{script}");
    let out = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &full])
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(Error::Disk(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("PowerShell failed").trim().to_owned()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Parses lines of `key=value`. Later keys win; other lines are ignored.
pub fn parse_kv(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

pub struct Kv(pub HashMap<String, String>);

impl Kv {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str).filter(|v| !v.is_empty())
    }

    pub fn num<T: std::str::FromStr>(&self, key: &str) -> Result<T> {
        self.str(key)
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| Error::Disk(format!("missing or invalid value: {key}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote(r"C:\it's.iso"), r"'C:\it''s.iso'");
    }

    #[test]
    fn kv() {
        let kv = Kv(parse_kv("a=1\nnoise\nlabel=Win=dows \nempty=\n"));
        assert_eq!(kv.num::<u64>("a").unwrap(), 1);
        assert_eq!(kv.str("label"), Some("Win=dows"));
        assert_eq!(kv.str("empty"), None);
        assert!(kv.num::<u64>("missing").is_err());
    }
}
