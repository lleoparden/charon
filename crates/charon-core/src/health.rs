//! PC health: CPU, memory, OS, disks (with SMART-style health), GPU, battery,
//! and a short list of findings. Read-only.

use serde::Deserialize;
use std::collections::HashMap;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};
use wmi::WMIConnection;

/// All processes of one program (Chrome runs dozens), added up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcGroup {
    pub name: String,
    pub memory: u64,
    /// Share of the whole processor, 0-100.
    pub cpu: f32,
    pub pids: Vec<u32>,
    /// Windows needs it to run: no End task.
    pub protected: bool,
}

fn is_protected(name: &str) -> bool {
    const P: &[&str] = &[
        "system", "idle", "registry", "secure system", "memory compression", "memcompression", "csrss.exe", "wininit.exe", "winlogon.exe", "smss.exe", "services.exe", "lsass.exe",
        "lsaiso.exe", "svchost.exe", "fontdrvhost.exe", "dwm.exe", "sihost.exe", "ctfmon.exe", "charon.exe", "audiodg.exe", "spoolsv.exe", "msmpeng.exe",
    ];
    P.contains(&name.to_lowercase().as_str())
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub cpu_name: String,
    pub cores: usize,
    pub threads: usize,
    /// 0-100, average over all cores since the last sample.
    pub cpu_usage: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub os: String,
    pub host: String,
    pub uptime_secs: u64,
    /// Programs using the most memory, biggest first.
    pub top: Vec<ProcGroup>,
}

/// Keeps the sysinfo state so CPU usage can be measured between samples.
pub struct Monitor {
    sys: System,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    pub fn new() -> Self {
        let sys = System::new_with_specifics(RefreshKind::nothing().with_cpu(CpuRefreshKind::everything()).with_memory(MemoryRefreshKind::everything()));
        Self { sys }
    }

    pub fn sample(&mut self) -> Snapshot {
        self.sys.refresh_cpu_all();
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_memory().with_cpu());
        let threads = self.sys.cpus().len().max(1) as f32;
        let mut groups: HashMap<String, ProcGroup> = HashMap::new();
        for (pid, p) in self.sys.processes() {
            let name = p.name().to_string_lossy().into_owned();
            let g = groups.entry(name.to_lowercase()).or_insert_with(|| ProcGroup { protected: is_protected(&name), name: name.clone(), ..Default::default() });
            g.memory += p.memory();
            g.cpu += p.cpu_usage() / threads;
            g.pids.push(pid.as_u32());
        }
        let mut top: Vec<ProcGroup> = groups.into_values().collect();
        top.sort_by(|a, b| b.memory.cmp(&a.memory));
        // All programs, biggest memory first; the page shows the top few by memory or CPU.
        let cpus = self.sys.cpus();
        Snapshot {
            top,
            cpu_name: cpus.first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
            cores: System::physical_core_count().unwrap_or(cpus.len()),
            threads: cpus.len(),
            cpu_usage: self.sys.global_cpu_usage(),
            mem_used: self.sys.used_memory(),
            mem_total: self.sys.total_memory(),
            swap_used: self.sys.used_swap(),
            swap_total: self.sys.total_swap(),
            os: System::long_os_version().unwrap_or_default(),
            host: System::host_name().unwrap_or_default(),
            uptime_secs: System::uptime(),
        }
    }

    /// Ends every process of a group (like Task Manager's End task). Returns how many ended.
    pub fn end(&self, g: &ProcGroup) -> usize {
        if g.protected || is_protected(&g.name) {
            return 0;
        }
        g.pids.iter().filter_map(|p| self.sys.process(Pid::from_u32(*p))).filter(|p| p.kill()).count()
    }
}

/// A plain-text summary of this PC, for support requests and forums.
pub fn specs_text(s: &Snapshot, disks: &[DiskHealth], gpus: &[Gpu], drives: &[crate::drives::Drive]) -> String {
    let gb = |b: u64| format!("{:.1} GB", b as f64 / 1073741824.0);
    let mut t = format!("{}\nPC name: {}\nProcessor: {} ({} cores, {} threads)\nMemory: {}\n", s.os, s.host, s.cpu_name, s.cores, s.threads, gb(s.mem_total));
    for g in gpus {
        t.push_str(&format!("Graphics: {} (driver {})\n", g.name, g.driver));
    }
    for d in disks {
        t.push_str(&format!("Disk: {} - {} {} {} - {}\n", d.name, d.media, d.bus, gb(d.size), d.health));
    }
    for d in drives {
        t.push_str(&format!("Drive {}: {} free of {}\n", d.letter, gb(d.free), gb(d.total)));
    }
    t
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiskHealth {
    pub name: String,
    /// "SSD", "HDD" or "".
    pub media: String,
    /// "NVMe", "SATA", "USB", ...
    pub bus: String,
    pub size: u64,
    /// "Healthy", "Warning", "Unhealthy" or "Unknown".
    pub health: String,
    pub temp_c: Option<u32>,
    /// Percent of rated wear used (SSDs).
    pub wear: Option<u32>,
    pub power_on_hours: Option<u64>,
    pub firmware: String,
    /// Spindle speed of a hard disk.
    pub rpm: Option<u32>,
    /// Hottest the drive has been.
    pub temp_max_c: Option<u32>,
    /// Times the drive was powered up.
    pub power_cycles: Option<u32>,
    /// Read and write errors the drive could not correct: any at all is a bad sign.
    pub uncorrected_errors: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PhysicalDisk {
    device_id: Option<String>,
    firmware_version: Option<String>,
    spindle_speed: Option<u32>,
    friendly_name: Option<String>,
    media_type: Option<u16>,
    bus_type: Option<u16>,
    health_status: Option<u16>,
    size: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Reliability {
    device_id: Option<String>,
    temperature: Option<u8>,
    wear: Option<u8>,
    power_on_hours: Option<u32>,
    temperature_max: Option<u8>,
    start_stop_cycle_count: Option<u32>,
    read_errors_uncorrected: Option<u64>,
    write_errors_uncorrected: Option<u64>,
}

fn bus_name(b: u16) -> &'static str {
    match b {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        17 => "NVMe",
        _ => "",
    }
}

/// Disk health from Windows' storage service. Temperature, wear and hours need admin.
pub fn disk_health() -> Vec<DiskHealth> {
    let Ok(wmi) = WMIConnection::with_namespace_path(r"ROOT\Microsoft\Windows\Storage") else { return Vec::new() };
    let disks: Vec<PhysicalDisk> = wmi.raw_query("SELECT DeviceId, FriendlyName, MediaType, BusType, HealthStatus, Size, FirmwareVersion, SpindleSpeed FROM MSFT_PhysicalDisk").unwrap_or_default();
    let rel: Vec<Reliability> = wmi.raw_query("SELECT DeviceId, Temperature, Wear, PowerOnHours, TemperatureMax, StartStopCycleCount, ReadErrorsUncorrected, WriteErrorsUncorrected FROM MSFT_StorageReliabilityCounter").unwrap_or_default();
    disks
        .into_iter()
        .map(|d| {
            let r = rel.iter().find(|r| r.device_id.is_some() && r.device_id == d.device_id);
            DiskHealth {
                name: d.friendly_name.unwrap_or_default(),
                media: match d.media_type {
                    Some(3) => "HDD",
                    Some(4) => "SSD",
                    _ => "",
                }
                .into(),
                bus: bus_name(d.bus_type.unwrap_or(0)).into(),
                size: d.size.unwrap_or(0),
                health: match d.health_status {
                    Some(0) => "Healthy",
                    Some(1) => "Warning",
                    Some(2) => "Unhealthy",
                    _ => "Unknown",
                }
                .into(),
                temp_c: r.and_then(|r| r.temperature).filter(|t| *t > 0).map(u32::from),
                wear: r.and_then(|r| r.wear).map(u32::from),
                power_on_hours: r.and_then(|r| r.power_on_hours).filter(|h| *h > 0).map(u64::from),
                firmware: d.firmware_version.unwrap_or_default().trim().to_string(),
                // u32::MAX means "unknown"; 0 means it's not a spinning disk.
                rpm: d.spindle_speed.filter(|s| *s > 0 && *s != u32::MAX),
                temp_max_c: r.and_then(|r| r.temperature_max).filter(|t| *t > 0).map(u32::from),
                power_cycles: r.and_then(|r| r.start_stop_cycle_count).filter(|c| *c > 0),
                uncorrected_errors: r.and_then(|r| match (r.read_errors_uncorrected, r.write_errors_uncorrected) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                }),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub name: String,
    pub driver: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VideoController {
    name: Option<String>,
    driver_version: Option<String>,
}

pub fn gpus() -> Vec<Gpu> {
    let Ok(wmi) = WMIConnection::new() else { return Vec::new() };
    let v: Vec<VideoController> = wmi.raw_query("SELECT Name, DriverVersion FROM Win32_VideoController").unwrap_or_default();
    v.into_iter().map(|g| Gpu { name: g.name.unwrap_or_default(), driver: g.driver_version.unwrap_or_default() }).filter(|g| !g.name.is_empty()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battery {
    pub charge: u32,
    /// Full-charge capacity as a percent of the design capacity (battery wear).
    pub capacity_pct: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Win32Battery {
    estimated_charge_remaining: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StaticData {
    designed_capacity: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FullCharge {
    full_charged_capacity: Option<u32>,
}

/// None on desktops.
pub fn battery() -> Option<Battery> {
    let wmi = WMIConnection::new().ok()?;
    let b: Vec<Win32Battery> = wmi.raw_query("SELECT EstimatedChargeRemaining FROM Win32_Battery").ok()?;
    let charge = b.first()?.estimated_charge_remaining.unwrap_or(0) as u32;
    let capacity_pct = WMIConnection::with_namespace_path(r"ROOT\WMI").ok().and_then(|w| {
        let design = w.raw_query::<StaticData>("SELECT DesignedCapacity FROM BatteryStaticData").ok()?.first()?.designed_capacity?;
        let full = w.raw_query::<FullCharge>("SELECT FullChargedCapacity FROM BatteryFullChargedCapacity").ok()?.first()?.full_charged_capacity?;
        (design > 0).then(|| (full as u64 * 100 / design as u64) as u32)
    });
    Some(Battery { charge, capacity_pct })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Good,
    Tip,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub text: String,
    /// Which Charon page can help: "cleanup", "analyzer", "programs", "startup" or "".
    pub action: &'static str,
}

/// Plain-language findings from a snapshot, the drives, and disk health.
pub fn findings(s: &Snapshot, drives: &[crate::drives::Drive], disks: &[DiskHealth], battery: Option<&Battery>) -> Vec<Finding> {
    let mut out = Vec::new();
    let f = |severity, text: String, action| Finding { severity, text, action };
    for d in disks {
        match d.health.as_str() {
            "Unhealthy" => out.push(f(Severity::Warning, format!("{} reports a problem. Back up its files soon.", d.name), "")),
            "Warning" => out.push(f(Severity::Warning, format!("{} reports a warning. Keep a backup of its files.", d.name), "")),
            _ => {}
        }
        if d.wear.is_some_and(|w| w >= 80) {
            out.push(f(Severity::Warning, format!("{} has used {}% of its rated life.", d.name, d.wear.unwrap()), ""));
        }
        if let Some(n) = d.uncorrected_errors.filter(|n| *n > 0) {
            out.push(f(Severity::Warning, format!("{} had {n} read or write errors it couldn't fix. Back up its files.", d.name), ""));
        }
        if d.temp_c.is_some_and(|t| t >= 65) {
            out.push(f(Severity::Tip, format!("{} is running hot ({} °C).", d.name, d.temp_c.unwrap()), ""));
        }
    }
    if let Some(c) = drives.iter().find(|d| d.letter == 'C') {
        let pct = c.free as f64 * 100.0 / c.total.max(1) as f64;
        if pct < 10.0 {
            out.push(f(Severity::Warning, format!("C: is almost full ({pct:.0}% free). Clean up or move programs to another drive."), "cleanup"));
        } else if pct < 20.0 {
            out.push(f(Severity::Tip, format!("C: has {pct:.0}% free. Moving big programs off it keeps Windows fast."), "programs"));
        }
    }
    if s.mem_total > 0 && s.mem_used as f64 / s.mem_total as f64 > 0.9 {
        out.push(f(Severity::Tip, "Memory is nearly full. Close programs you're not using, or check what starts with Windows.".into(), "startup"));
    }
    if s.uptime_secs > 7 * 86400 {
        out.push(f(Severity::Tip, format!("Windows has been running for {} days. A restart clears memory and finishes updates.", s.uptime_secs / 86400), ""));
    }
    if let Some(cap) = battery.and_then(|b| b.capacity_pct) {
        if cap < 70 {
            out.push(f(Severity::Tip, format!("The battery holds {cap}% of its original charge."), ""));
        }
    }
    if out.is_empty() {
        out.push(f(Severity::Good, "Everything looks good.".into(), ""));
    }
    out
}

/// Windows is waiting for a restart to finish installing updates (readable without admin).
pub fn reboot_pending() -> bool {
    const KEYS: &[&str] = &[
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
    ];
    KEYS.iter().any(|k| crate::uninstall::RegPath::new(crate::uninstall::Hive::Hklm, *k).exists())
}

/// Findings from things other pages know: startup programs, Recycle Bin, pending restart.
pub fn extra_findings(startup_on: usize, recycle_bytes: u64, reboot: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    if reboot {
        out.push(Finding { severity: Severity::Tip, text: "Windows is waiting for a restart to finish installing updates.".into(), action: "" });
    }
    if startup_on > 12 {
        out.push(Finding { severity: Severity::Tip, text: format!("{startup_on} programs start with Windows. Turning off the ones you don't need makes startup faster."), action: "startup" });
    }
    if recycle_bytes > 5 * 1024 * 1024 * 1024 {
        out.push(Finding { severity: Severity::Tip, text: format!("The Recycle Bin holds {:.1} GB. Empty it on the Cleanup page.", recycle_bytes as f64 / 1073741824.0), action: "cleanup" });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn extra_findings_thresholds() {
        assert!(super::extra_findings(3, 0, false).is_empty());
        let f = super::extra_findings(20, 6 << 30, true);
        assert_eq!(f.len(), 3);
        assert!(f.iter().any(|x| x.action == "startup") && f.iter().any(|x| x.action == "cleanup"));
        let _ = super::reboot_pending(); // read-only
    }

    use super::*;

    #[test]
    fn snapshot_has_sane_numbers() {
        let mut m = Monitor::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let s = m.sample();
        assert!(s.threads > 0 && s.mem_total > 0 && s.mem_used <= s.mem_total);
        assert!((0.0..=100.0).contains(&s.cpu_usage));
        assert!(!s.top.is_empty() && s.top.windows(2).all(|w| w[0].memory >= w[1].memory));
        let fake = ProcGroup { name: "svchost.exe".into(), pids: vec![u32::MAX], ..Default::default() };
        assert_eq!(m.end(&fake), 0, "Windows processes are never ended");
        assert!(specs_text(&s, &[], &[], &[]).contains(&s.cpu_name));
    }

    #[test]
    fn findings_flag_full_drive_and_bad_disk() {
        let s = Snapshot { mem_total: 100, mem_used: 50, uptime_secs: 3600, ..Default::default() };
        let c = crate::drives::Drive { letter: 'C', label: String::new(), free: 5, total: 100, removable: false };
        let bad = DiskHealth { name: "Disk 1".into(), media: "SSD".into(), bus: "NVMe".into(), size: 1, health: "Unhealthy".into(), temp_c: None, wear: Some(90), power_on_hours: None, uncorrected_errors: Some(3), ..Default::default() };
        let f = findings(&s, &[c], &[bad], None);
        assert_eq!(f.iter().filter(|x| x.severity == Severity::Warning).count(), 4, "{f:#?}");
        assert!(f.iter().any(|x| x.action == "cleanup"));
        let ok = findings(&s, &[], &[], None);
        assert_eq!(ok[0].severity, Severity::Good);
    }

    #[test]
    fn reads_disks_without_panicking() {
        let d = disk_health();
        assert!(!d.is_empty(), "this PC has disks");
        assert!(d.iter().all(|x| !x.name.is_empty()));
    }
}
