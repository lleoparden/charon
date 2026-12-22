//! Windows tweaks: small, reversible settings for the current user (a few are machine policies),
//! plus the power plan. Each tweak writes known values; turning it off writes
//! Windows' defaults back.

use crate::uninstall::{Hive, RegPath};
use anyhow::{Context, Result, bail};
use std::os::windows::process::CommandExt;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Val {
    Dword(u32),
    /// A string value (used for a key's default value with name "").
    Str(&'static str),
    /// The value is removed (Windows falls back to its default).
    Absent,
    /// The whole key is removed (only for keys a tweak creates itself).
    NoKey,
}

#[derive(Debug, Clone)]
pub struct RegSet {
    pub key: RegPath,
    pub name: &'static str,
    pub on: Val,
    pub off: Val,
}

#[derive(Debug, Clone)]
pub struct Tweak {
    pub id: &'static str,
    pub group: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub sets: Vec<RegSet>,
    /// Takes effect after Explorer restarts (or after signing out).
    pub needs_explorer_restart: bool,
}

fn root(h: Hive) -> RegKey {
    RegKey::predef(if h == Hive::Hklm { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER })
}

fn read(set: &RegSet) -> Val {
    let Some(k) = set.key.open() else { return Val::NoKey };
    match &set.on {
        Val::Str(_) => k.get_value::<String, _>(set.name).map(|_| Val::Str("")).unwrap_or(Val::Absent),
        _ => k.get_value::<u32, _>(set.name).map(Val::Dword).unwrap_or(Val::Absent),
    }
}

fn matches(set: &RegSet, want: &Val) -> bool {
    let now = read(set);
    match want {
        Val::Absent => matches!(now, Val::Absent | Val::NoKey),
        Val::NoKey => now == Val::NoKey,
        Val::Str(w) => set.key.open().and_then(|k| k.get_value::<String, _>(set.name).ok()).is_some_and(|v| v == *w),
        v => &now == v,
    }
}

impl Tweak {
    pub fn is_on(&self) -> bool {
        self.sets.iter().all(|s| matches(s, &s.on) || (self.on_by_default() && matches(s, &Val::Absent)))
    }

    /// On in a fresh Windows, so "Turn all off" (back to normal) leaves it on.
    pub fn on_by_default(&self) -> bool {
        self.id == "game-mode"
    }

    pub fn set(&self, on: bool) -> Result<()> {
        for s in &self.sets {
            let v = if on { &s.on } else { &s.off };
            let r = root(s.key.hive);
            match v {
                Val::Dword(d) => {
                    let (k, _) = r.create_subkey_with_flags(&s.key.path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY).with_context(|| format!("Cannot open {}", s.key.display()))?;
                    k.set_value(s.name, d)?;
                }
                Val::Str(text) => {
                    let (k, _) = r.create_subkey_with_flags(&s.key.path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)?;
                    k.set_value(s.name, &text.to_string())?;
                }
                Val::Absent => {
                    if let Ok(k) = r.open_subkey_with_flags(&s.key.path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
                        let _ = k.delete_value(s.name);
                    }
                }
                Val::NoKey => {
                    // Only ever a key this tweak created (e.g. the classic-menu CLSID).
                    if let Some((parent, leaf)) = s.key.path.rsplit_once('\\') {
                        if let Ok(p) = r.open_subkey_with_flags(parent, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
                            let _ = p.delete_subkey_all(leaf);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

const ADV: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const CDM: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";
const CLASSIC_MENU: &str = r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}";

fn hkcu(path: &str) -> RegPath {
    RegPath::new(Hive::Hkcu, path)
}

/// A policy value: set when on, removed when off (Windows' default is "no policy").
fn policy(hive: Hive, path: &str, name: &'static str, on: u32) -> RegSet {
    RegSet { key: RegPath::new(hive, path), name, on: Val::Dword(on), off: Val::Absent }
}

fn dw(path: &str, name: &'static str, on: u32, off: u32) -> RegSet {
    RegSet { key: hkcu(path), name, on: Val::Dword(on), off: Val::Dword(off) }
}

/// Groups the "Debloat" button turns on in one go.
pub const DEBLOAT_GROUPS: &[&str] = &["Ads and suggestions", "Privacy", "AI"];

pub fn all() -> Vec<Tweak> {
    vec![
        Tweak { id: "ext", group: "Files and folders", name: "Show file extensions", about: "See .exe, .pdf and so on, so it's clear what a file really is.", sets: vec![dw(ADV, "HideFileExt", 0, 1)], needs_explorer_restart: false },
        Tweak { id: "hidden", group: "Files and folders", name: "Show hidden files", about: "Show files and folders that are hidden.", sets: vec![dw(ADV, "Hidden", 1, 2)], needs_explorer_restart: false },
        Tweak {
            id: "classic-menu",
            group: "Files and folders",
            name: "Classic right-click menu",
            about: "Right-click shows the full menu right away, without \"Show more options\".",
            sets: vec![RegSet { key: hkcu(&format!(r"{CLASSIC_MENU}\InprocServer32")), name: "", on: Val::Str(""), off: Val::NoKey }, RegSet { key: hkcu(CLASSIC_MENU), name: "", on: Val::Absent, off: Val::NoKey }],
            needs_explorer_restart: true,
        },
        Tweak { id: "end-task", group: "Taskbar", name: "End task on the taskbar", about: "Right-click a taskbar app to force it closed, without opening Task Manager.", sets: vec![dw(&format!(r"{ADV}\TaskbarDeveloperSettings"), "TaskbarEndTask", 1, 0)], needs_explorer_restart: false },
        Tweak { id: "taskbar-left", group: "Taskbar", name: "Taskbar icons on the left", about: "Puts Start and the taskbar icons on the left, like older Windows.", sets: vec![dw(ADV, "TaskbarAl", 0, 1)], needs_explorer_restart: false },
        Tweak {
            id: "start-ads",
            group: "Ads and suggestions",
            name: "No suggestions in Start",
            about: "Stops Windows from suggesting apps to install in Start.",
            sets: vec![dw(CDM, "SubscribedContent-338388Enabled", 0, 1), dw(CDM, "SystemPaneSuggestionsEnabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "tips",
            group: "Ads and suggestions",
            name: "No tips and tricks pop-ups",
            about: "Stops \"Get tips and suggestions\" notifications.",
            sets: vec![dw(CDM, "SubscribedContent-338389Enabled", 0, 1), dw(CDM, "SoftLandingEnabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "lock-ads",
            group: "Ads and suggestions",
            name: "No ads on the lock screen",
            about: "Removes fun facts, tips and ads from the lock screen.",
            sets: vec![dw(CDM, "RotatingLockScreenOverlayEnabled", 0, 1), dw(CDM, "SubscribedContent-338387Enabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "bing",
            group: "Ads and suggestions",
            name: "No web results in Start search",
            about: "Start search shows only your apps, files and settings, not Bing results.",
            sets: vec![RegSet { key: hkcu(r"Software\Policies\Microsoft\Windows\Explorer"), name: "DisableSearchBoxSuggestions", on: Val::Dword(1), off: Val::Absent }],
            needs_explorer_restart: true,
        },
        Tweak {
            id: "ad-id",
            group: "Privacy",
            name: "Turn off the advertising ID",
            about: "Apps can't use your advertising ID to show personalized ads.",
            sets: vec![dw(r"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "tailored",
            group: "Privacy",
            name: "No tailored experiences",
            about: "Microsoft doesn't use your diagnostic data to personalize tips and ads.",
            sets: vec![dw(r"Software\Microsoft\Windows\CurrentVersion\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak { id: "game-mode", group: "Gaming", name: "Game Mode", about: "Windows gives games priority and pauses updates while you play.", sets: vec![dw(r"Software\Microsoft\GameBar", "AutoGameModeEnabled", 1, 0)], needs_explorer_restart: false },
        Tweak {
            id: "mouse-accel",
            group: "Gaming",
            name: "Turn off mouse acceleration",
            about: "The pointer moves the same distance however fast you move the mouse (\"Enhance pointer precision\" off). Takes effect after signing out.",
            sets: vec![
                RegSet { key: hkcu(r"Control Panel\Mouse"), name: "MouseSpeed", on: Val::Str("0"), off: Val::Str("1") },
                RegSet { key: hkcu(r"Control Panel\Mouse"), name: "MouseThreshold1", on: Val::Str("0"), off: Val::Str("6") },
                RegSet { key: hkcu(r"Control Panel\Mouse"), name: "MouseThreshold2", on: Val::Str("0"), off: Val::Str("10") },
            ],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "sticky-keys",
            group: "Gaming",
            name: "No Sticky Keys pop-up",
            about: "Pressing Shift five times no longer opens the Sticky Keys question.",
            sets: vec![RegSet { key: hkcu(r"Control Panel\Accessibility\StickyKeys"), name: "Flags", on: Val::Str("506"), off: Val::Str("510") }],
            needs_explorer_restart: false,
        },
        Tweak { id: "start-recommended", group: "Ads and suggestions", name: "No tips in Start's Recommended", about: "Start stops recommending apps and tips in its Recommended section.", sets: vec![dw(ADV, "Start_IrisRecommendations", 0, 1)], needs_explorer_restart: false },
        Tweak { id: "copilot-button", group: "Taskbar", name: "Hide the Copilot button", about: "Removes the Copilot button from the taskbar.", sets: vec![dw(ADV, "ShowCopilotButton", 0, 1)], needs_explorer_restart: false },
        Tweak { id: "taskview-button", group: "Taskbar", name: "Hide the Task View button", about: "Removes the Task View button from the taskbar (Win+Tab still works).", sets: vec![dw(ADV, "ShowTaskViewButton", 0, 1)], needs_explorer_restart: false },
        Tweak {
            id: "telemetry",
            group: "Privacy",
            name: "Send Microsoft as little diagnostic data as allowed",
            about: "Windows sends only the required diagnostic data. Needs admin.",
            sets: vec![policy(Hive::Hklm, r"Software\Policies\Microsoft\Windows\DataCollection", "AllowTelemetry", 0)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "activity",
            group: "Privacy",
            name: "No activity history",
            about: "Windows stops keeping a history of the apps, files and sites you use. Needs admin.",
            sets: vec![policy(Hive::Hklm, r"Software\Policies\Microsoft\Windows\System", "PublishUserActivities", 0), policy(Hive::Hklm, r"Software\Policies\Microsoft\Windows\System", "UploadUserActivities", 0)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "recall",
            group: "AI",
            name: "Turn off Recall snapshots",
            about: "Copilot+ PCs stop saving snapshots of your screen.",
            sets: vec![policy(Hive::Hkcu, r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableAIDataAnalysis", 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "feedback",
            group: "Privacy",
            name: "No feedback prompts",
            about: "Windows stops asking how you like it.",
            sets: vec![RegSet { key: hkcu(r"Software\Microsoft\Siuf\Rules"), name: "NumberOfSIUFInPeriod", on: Val::Dword(0), off: Val::Absent }],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "auto-apps",
            group: "Ads and suggestions",
            name: "No automatically installed apps",
            about: "Windows stops quietly installing suggested apps and games (like Candy Crush).",
            sets: vec![dw(CDM, "SilentInstalledAppsEnabled", 0, 1), dw(CDM, "PreInstalledAppsEnabled", 0, 1), dw(CDM, "OemPreInstalledAppsEnabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "settings-ads",
            group: "Ads and suggestions",
            name: "No suggestions in Settings",
            about: "The Settings app stops suggesting content and Microsoft services.",
            sets: vec![dw(CDM, "SubscribedContent-338393Enabled", 0, 1), dw(CDM, "SubscribedContent-353694Enabled", 0, 1), dw(CDM, "SubscribedContent-353696Enabled", 0, 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "widgets",
            group: "Taskbar",
            name: "Turn off Widgets",
            about: "Removes the news and weather Widgets board and its taskbar button. Needs admin.",
            sets: vec![policy(Hive::Hklm, r"Software\Policies\Microsoft\Dsh", "AllowNewsAndInterests", 0)],
            needs_explorer_restart: true,
        },
        Tweak {
            id: "copilot",
            group: "AI",
            name: "Turn off Copilot in Windows",
            about: "Turns off the built-in Copilot sidebar (the Copilot app from the Store isn't removed).",
            sets: vec![policy(Hive::Hkcu, r"Software\Policies\Microsoft\Windows\WindowsCopilot", "TurnOffWindowsCopilot", 1)],
            needs_explorer_restart: true,
        },
        Tweak {
            id: "click-to-do",
            group: "AI",
            name: "Turn off Click to Do",
            about: "Windows stops offering AI actions on what's on your screen.",
            sets: vec![policy(Hive::Hkcu, r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableClickToDo", 1)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "edge-copilot",
            group: "AI",
            name: "No Copilot sidebar in Edge",
            about: "Edge hides its Copilot sidebar. Needs admin.",
            sets: vec![policy(Hive::Hklm, r"Software\Policies\Microsoft\Edge", "HubsSidebarEnabled", 0)],
            needs_explorer_restart: false,
        },
        Tweak {
            id: "notepad-ai",
            group: "AI",
            name: "No AI in Notepad",
            about: "Notepad drops its rewrite and summarize features. Needs admin.",
            sets: vec![policy(Hive::Hklm, r"Software\Policies\WindowsNotepad", "DisableAIFeatures", 1)],
            needs_explorer_restart: false,
        },
        Tweak { id: "clock-seconds", group: "Taskbar", name: "Seconds on the clock", about: "The taskbar clock shows seconds.", sets: vec![dw(ADV, "ShowSecondsInSystemClock", 1, 0)], needs_explorer_restart: false },
    ]
}

/// Tweaks under a private test key), for CHARON_TEST_ROOT mode and tests.
pub fn test_tweaks(base: &str) -> Vec<Tweak> {
    vec![
        Tweak { id: "t1", group: "Test", name: "Test tweak A", about: "Writes a dummy value.", sets: vec![dw(base, "A", 1, 0)], needs_explorer_restart: false },
        Tweak {
            id: "t2",
            group: "Test",
            name: "Test tweak B",
            about: "Creates and removes a dummy key.",
            sets: vec![RegSet { key: hkcu(&format!(r"{base}\Made\Inner")), name: "", on: Val::Str(""), off: Val::NoKey }],
            needs_explorer_restart: true,
        },
        Tweak { id: "t3", group: "Test", name: "Test tweak C", about: "Text value.", sets: vec![RegSet { key: hkcu(base), name: "C", on: Val::Str("0"), off: Val::Str("1") }], needs_explorer_restart: false },
    ]
}

/// Restarts Explorer so taskbar/menu changes show (open windows close).
pub fn restart_explorer() -> Result<()> {
    crate::tool("taskkill").args(["/f", "/im", "explorer.exe"]).creation_flags(0x0800_0000).status()?;
    std::thread::sleep(std::time::Duration::from_millis(800));
    crate::tool("explorer.exe").spawn()?;
    Ok(())
}

// ---------- power plans ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

/// Parses `powercfg /list` (any language: the GUID, "(name)" and "*" don't change).
pub fn parse_plans(out: &str) -> Vec<PowerPlan> {
    out.lines()
        .filter_map(|l| {
            let open = l.find('(')?;
            let close = l.rfind(')')?;
            let guid = l[..open].split_whitespace().last()?.to_string();
            (guid.len() == 36 && guid.matches('-').count() == 4).then(|| PowerPlan { guid, name: l[open + 1..close].to_string(), active: l[close..].contains('*') })
        })
        .collect()
}

pub fn power_plans() -> Vec<PowerPlan> {
    crate::tool("powercfg").arg("/list").creation_flags(0x0800_0000).output().map(|o| parse_plans(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

pub fn set_power_plan(guid: &str) -> Result<()> {
    if guid.len() != 36 || !guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        bail!("Not a power plan id: {guid}");
    }
    let ok = crate::tool("powercfg").args(["/setactive", guid]).creation_flags(0x0800_0000).status()?.success();
    if !ok {
        bail!("Windows didn't switch the power plan.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tweaks_turn_on_and_back_off() {
        let base = format!(r"Software\CharonUnitTest{}T\Tweaks", std::process::id());
        let ts = test_tweaks(&base);
        for t in &ts {
            assert!(!t.is_on(), "{} starts off", t.id);
            t.set(true).unwrap();
            assert!(t.is_on(), "{} on", t.id);
            t.set(false).unwrap();
            assert!(!t.is_on(), "{} off again", t.id);
        }
        assert!(RegPath::new(Hive::Hkcu, format!(r"{base}\Made")).exists(), "only the leaf key a tweak made is removed");
        assert!(!RegPath::new(Hive::Hkcu, format!(r"{base}\Made\Inner")).exists());
        RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(base.rsplit_once('\\').unwrap().0).unwrap();
    }

    #[test]
    fn real_tweaks_only_touch_the_current_user_or_policies() {
        for t in all() {
            // Machine-wide changes only as policy values, which Windows documents and removing undoes.
            assert!(t.sets.iter().all(|s| s.key.hive == Hive::Hkcu || (s.key.path.starts_with(r"Software\Policies\") && s.off == Val::Absent)), "{}", t.id);
            assert!(t.sets.iter().all(|s| s.off != Val::NoKey || s.key.path.contains("{86ca1aa0")), "{} may only delete its own key", t.id);
            let _ = t.is_on(); // read-only
        }
    }

    #[test]
    fn parses_power_plans() {
        let out = "Vorhandene Energieschemas (* Aktiv)\r\n-----\r\nGUID des Energieschemas: 381b4222-f694-41f0-9685-ff5bb260df2e  (Ausbalanciert) *\r\nGUID des Energieschemas: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (Höchstleistung)\r\n";
        let p = parse_plans(out);
        assert_eq!(p.len(), 2);
        assert!(p[0].active && !p[1].active);
        assert_eq!(p[1].name, "Höchstleistung");
        assert!(set_power_plan("bad id").is_err());
        assert!(!power_plans().is_empty(), "this PC has power plans");
    }

    #[test]
    fn no_two_tweaks_share_a_setting() {
        let mut seen = std::collections::HashMap::new();
        for t in all() {
            for s in &t.sets {
                if let Some(other) = seen.insert((s.key.display().to_lowercase(), s.name.to_lowercase()), t.id) {
                    panic!("{} and {other} both change {}\\{}: switching one flips half of the other", t.id, s.key.display(), s.name);
                }
            }
        }
    }
}
