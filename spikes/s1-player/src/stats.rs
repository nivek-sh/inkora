use std::time::{Duration, Instant};

use inkora_core::MediaTime;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct SeekResult {
    pub target: MediaTime,
    pub landed: MediaTime,
    pub error_ms: i64,
    pub latency_ms: u64,
}

impl SeekResult {
    pub fn new(target: MediaTime, landed: MediaTime, latency: Duration) -> Self {
        Self {
            target,
            landed,
            error_ms: landed.as_millis() as i64 - target.as_millis() as i64,
            latency_ms: latency.as_millis() as u64,
        }
    }
}

impl serde::Serialize for SeekResult {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serde_json::json!({
            "target": self.target.to_string(),
            "target_ms": self.target.as_millis(),
            "landed_ms": self.landed.as_millis(),
            "error_ms": self.error_ms,
            "latency_ms": self.latency_ms,
        })
        .serialize(s)
    }
}

/// Process CPU time over wall time, as a percentage of one core.
pub struct CpuMeter {
    wall: Instant,
    cpu: Duration,
}

impl CpuMeter {
    pub fn start() -> Self {
        Self {
            wall: Instant::now(),
            cpu: process_cpu_time(),
        }
    }

    pub fn percent_of_one_core(&self) -> Value {
        let cpu = process_cpu_time().saturating_sub(self.cpu).as_secs_f64();
        let wall = self.wall.elapsed().as_secs_f64();
        Value::from((cpu / wall * 1000.0).round() / 10.0)
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetProcessTimes(
        process: isize,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
}

fn process_cpu_time() -> Duration {
    let (mut c, mut e, mut k, mut u) = Default::default();
    // SAFETY: the pseudo-handle is always valid; out-params are valid pointers.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    if ok == 0 {
        return Duration::ZERO;
    }
    let ticks = |f: FileTime| (u64::from(f.high) << 32) | u64::from(f.low);
    // FILETIME units are 100 ns.
    Duration::from_nanos((ticks(k) + ticks(u)) * 100)
}
