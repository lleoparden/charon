//! Read-only: what the Health page will show on this PC.
use charon_core::health::*;
fn main() {
    let mut m = Monitor::new();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let s = m.sample();
    println!("{} | {} cores / {} threads | cpu {:.0}% | ram {:.1}/{:.1} GB | {} | {} | up {} h", s.cpu_name, s.cores, s.threads, s.cpu_usage, s.mem_used as f64 / 1e9, s.mem_total as f64 / 1e9, s.os, s.host, s.uptime_secs / 3600);
    for d in disk_health() {
        println!("disk: {d:?}");
    }
    for g in gpus() {
        println!("gpu: {g:?}");
    }
    println!("battery: {:?}", battery());
    let drives = charon_core::drives::list();
    for f in findings(&s, &drives, &disk_health(), battery().as_ref()) {
        println!("{:?}: {} [{}]", f.severity, f.text, f.action);
    }
}
