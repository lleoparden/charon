//! Explorer's right-click menu: what programs added, and switching entries off and back on.
//! Simple entries (shell verbs) get Windows' own "LegacyDisable" value; shell extensions go on
//! Windows' documented "Shell Extensions\Blocked" list. Both are undone by removing that one value.

use crate::uninstall::Hive;
use anyhow::{Context, Result};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, KEY_WOW64_64KEY};

/// Where Charon looks: the class roots of both hives, and the blocked list. Tests point these at scratch keys.
#[derive(Debug, Clone)]
pub struct Roots {
    pub classes: Vec<(Hive, String)>,
    pub blocked: (Hive, String),
}

impl Roots {
    pub fn real() -> Self {
        Roots {
            classes: vec![(Hive::Hkcu, r"Software\Classes".into()), (Hive::Hklm, r"Software\Classes".into())],
            blocked: (Hive::Hklm, r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked".into()),
        }
    }
}

/// Where in Explorer an entry shows up.
const PLACES: [(&str, &str); 5] = [("*", "Files"), ("AllFilesystemObjects", "Files and folders"), ("Directory", "Folders"), ("Directory\\Background", "Inside a folder"), ("Drive", "Drives")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A shell verb: `<class>\shell\<name>`.
    Verb { hive: Hive, key: String },
    /// A shell extension handler, blocked by its CLSID.
    Handler { clsid: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub place: &'static str,
    pub command: String,
    pub enabled: bool,
    pub kind: Kind,
}

fn root(h: Hive) -> RegKey {
    RegKey::predef(if h == Hive::Hklm { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER })
}

fn open(h: Hive, path: &str) -> Option<RegKey> {
    root(h).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY).ok()
}

/// A handler whose DLL lives in Windows' own folder belongs to Windows: never listed.
fn is_windows_dll(dll: &str) -> bool {
    let d = dll.to_ascii_lowercase().replace("%systemroot%", r"c:\windows").replace("%windir%", r"c:\windows");
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_ascii_lowercase();
    d.is_empty() || d.starts_with(&win) || !d.contains('\\')
}

fn clsid_dll(roots: &Roots, clsid: &str) -> String {
    for (h, base) in &roots.classes {
        if let Some(k) = open(*h, &format!(r"{base}\CLSID\{clsid}\InprocServer32")) {
            if let Ok(v) = k.get_value::<String, _>("") {
                return v;
            }
        }
    }
    String::new()
}

fn clsid_name(roots: &Roots, clsid: &str) -> Option<String> {
    roots.classes.iter().find_map(|(h, base)| open(*h, &format!(r"{base}\CLSID\{clsid}"))?.get_value::<String, _>("").ok()).filter(|n| !n.trim().is_empty())
}

/// Everything programs added to the right-click menu (Windows' own entries left out).
pub fn list(roots: &Roots) -> Vec<Entry> {
    let blocked = open(roots.blocked.0, &roots.blocked.1);
    let mut out: Vec<Entry> = Vec::new();
    for (class, place) in PLACES {
        for (hive, base) in &roots.classes {
            // Verbs.
            if let Some(shell) = open(*hive, &format!(r"{base}\{class}\shell")) {
                for name in shell.enum_keys().flatten() {
                    let key = format!(r"{base}\{class}\shell\{name}");
                    let Some(k) = open(*hive, &key) else { continue };
                    let Some(command) = k.open_subkey("command").ok().and_then(|c| c.get_value::<String, _>("").ok()) else { continue };
                    if is_windows_dll(crate::uninstall::split_command(&command).map(|(exe, _)| exe).unwrap_or_default().as_str()) {
                        continue;
                    }
                    let label = k.get_value::<String, _>("MUIVerb").ok().or_else(|| k.get_value::<String, _>("").ok()).filter(|l| !l.is_empty() && !l.starts_with('@')).unwrap_or_else(|| name.clone());
                    let enabled = k.get_raw_value("LegacyDisable").is_err();
                    if !out.iter().any(|e| matches!(&e.kind, Kind::Verb { key: k2, .. } if k2.rsplit('\\').next() == Some(name.as_str())) && e.place == place) {
                        out.push(Entry { name: label.replace('&', ""), place, command, enabled, kind: Kind::Verb { hive: *hive, key } });
                    }
                }
            }
            // Shell extensions.
            if let Some(hs) = open(*hive, &format!(r"{base}\{class}\shellex\ContextMenuHandlers")) {
                for name in hs.enum_keys().flatten() {
                    let Some(k) = hs.open_subkey(&name).ok() else { continue };
                    let clsid = if name.starts_with('{') { name.clone() } else { k.get_value::<String, _>("").unwrap_or_default() };
                    if !clsid.starts_with('{') {
                        continue;
                    }
                    let dll = clsid_dll(roots, &clsid);
                    if is_windows_dll(&dll) || out.iter().any(|e| e.kind == Kind::Handler { clsid: clsid.clone() }) {
                        continue;
                    }
                    let label = if name.starts_with('{') { clsid_name(roots, &clsid).unwrap_or(name.clone()) } else { name.clone() };
                    let enabled = blocked.as_ref().is_none_or(|b| b.get_raw_value(&clsid).is_err());
                    out.push(Entry { name: label, place, command: dll, enabled, kind: Kind::Handler { clsid } });
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Turns an entry on or off. Off writes one value; on removes it.
pub fn set_enabled(roots: &Roots, e: &Entry, on: bool) -> Result<()> {
    match &e.kind {
        Kind::Verb { hive, key } => {
            let k = root(*hive).open_subkey_with_flags(key, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).with_context(|| format!("Can't change {} (needs admin?)", e.name))?;
            if on { k.delete_value("LegacyDisable").or_else(|_| Ok::<(), std::io::Error>(()))? } else { k.set_value("LegacyDisable", &"")? }
        }
        Kind::Handler { clsid } => {
            let (k, _) = root(roots.blocked.0).create_subkey_with_flags(&roots.blocked.1, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).with_context(|| format!("Can't change {} (needs admin)", e.name))?;
            if on { k.delete_value(clsid).or_else(|_| Ok::<(), std::io::Error>(()))? } else { k.set_value(clsid, &e.name)? }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_toggles_verbs_and_handlers() {
        let base = format!(r"Software\CharonTestCtx{}", std::process::id());
        let roots = Roots { classes: vec![(Hive::Hkcu, format!(r"{base}\Classes"))], blocked: (Hive::Hkcu, format!(r"{base}\Blocked")) };
        let hk = RegKey::predef(HKEY_CURRENT_USER);
        let (v, _) = hk.create_subkey(format!(r"{base}\Classes\Directory\shell\DummyTool")).unwrap();
        v.set_value("", &"Open with &Dummy Tool").unwrap();
        v.create_subkey("command").unwrap().0.set_value("", &r#""C:\Tools\dummy.exe" "%1""#).unwrap();
        let (w, _) = hk.create_subkey(format!(r"{base}\Classes\*\shell\WinThing")).unwrap();
        w.create_subkey("command").unwrap().0.set_value("", &r"C:\Windows\system32\notepad.exe %1").unwrap();
        let clsid = "{11111111-2222-3333-4444-555555555555}";
        hk.create_subkey(format!(r"{base}\Classes\*\shellex\ContextMenuHandlers\DummyExt")).unwrap().0.set_value("", &clsid).unwrap();
        hk.create_subkey(format!(r"{base}\Classes\CLSID\{clsid}\InprocServer32")).unwrap().0.set_value("", &r"C:\Tools\dummyext.dll").unwrap();

        let l = list(&roots);
        assert_eq!(l.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["DummyExt", "Open with Dummy Tool"], "Windows' own entry is left out");
        assert!(l.iter().all(|e| e.enabled));
        for e in &l {
            set_enabled(&roots, e, false).unwrap();
        }
        assert!(list(&roots).iter().all(|e| !e.enabled));
        for e in &list(&roots) {
            set_enabled(&roots, e, true).unwrap();
        }
        assert!(list(&roots).iter().all(|e| e.enabled));
        hk.delete_subkey_all(&base).unwrap();
    }
}
