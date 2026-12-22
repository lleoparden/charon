//! Charon's entries in Explorer's right-click menu, for this user only (HKCU\Software\Classes).
//! On Windows 11 they appear under "Show more options" unless the classic menu tweak is on.

use anyhow::{Context, Result};
use std::path::Path;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};

pub const CLASSES: &str = r"Software\Classes";

/// (class, key name, menu text, flag).
const ENTRIES: [(&str, &str, &str, &str); 2] = [
    ("*", "CharonHash", "Check this download with Charon", "--hash"),
    ("Directory", "CharonMove", "Move to another drive with Charon", "--move"),
];

fn key(base: &str, class: &str, name: &str) -> String {
    format!(r"{base}\{class}\shell\{name}")
}

pub fn installed(base: &str) -> bool {
    let hk = RegKey::predef(HKEY_CURRENT_USER);
    ENTRIES.iter().all(|(c, n, _, _)| hk.open_subkey(key(base, c, n) + r"\command").is_ok())
}

pub fn install(base: &str, exe: &Path) -> Result<()> {
    let hk = RegKey::predef(HKEY_CURRENT_USER);
    let exe = exe.display().to_string();
    for (class, name, text, flag) in ENTRIES {
        let (k, _) = hk.create_subkey_with_flags(key(base, class, name), KEY_READ | KEY_WRITE).context("Can't write the menu entry")?;
        k.set_value("", &text)?;
        k.set_value("Icon", &format!("\"{exe}\",0"))?;
        let (c, _) = k.create_subkey("command")?;
        c.set_value("", &format!("\"{exe}\" {flag} \"%1\""))?;
    }
    Ok(())
}

/// Removes only Charon's own two keys.
pub fn remove(base: &str) -> Result<()> {
    let hk = RegKey::predef(HKEY_CURRENT_USER);
    for (class, name, _, _) in ENTRIES {
        if let Ok(shell) = hk.open_subkey_with_flags(format!(r"{base}\{class}\shell"), KEY_READ | KEY_WRITE) {
            let _ = shell.delete_subkey_all(name);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_and_removes_only_its_own_keys() {
        let base = format!(r"Software\CharonTestClasses{}", std::process::id());
        let hk = RegKey::predef(HKEY_CURRENT_USER);
        hk.create_subkey(format!(r"{base}\Directory\shell\SomeoneElse")).unwrap();
        assert!(!installed(&base));
        install(&base, Path::new(r"C:\Tools\charon.exe")).unwrap();
        assert!(installed(&base));
        let cmd: String = hk.open_subkey(format!(r"{base}\Directory\shell\CharonMove\command")).unwrap().get_value("").unwrap();
        assert_eq!(cmd, r#""C:\Tools\charon.exe" --move "%1""#);
        remove(&base).unwrap();
        assert!(!installed(&base));
        assert!(hk.open_subkey(format!(r"{base}\Directory\shell\SomeoneElse")).is_ok(), "other entries stay");
        hk.delete_subkey_all(&base).unwrap();
    }
}
