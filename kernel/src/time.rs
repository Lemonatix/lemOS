//! Zeit: der Takt des Kernels.
//!
//! Der Timer der Architektur (auf x86_64 der Local APIC) ruft [`tick`]
//! `TIMER_HZ`-mal pro Sekunde auf. Daraus ergeben sich die Laufzeit seit dem
//! Start und die Zeitscheiben des Schedulers.

use core::sync::atomic::{AtomicU64, Ordering};

/// So oft pro Sekunde meldet sich der Timer.
pub const TIMER_HZ: u32 = 100;

static TICKS: AtomicU64 = AtomicU64::new(0);

/// Wird vom Timer-Interrupt aufgerufen.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Anzahl der Timer-Ticks seit dem Start.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Millisekunden seit dem Start (in Schritten von 1000 / `TIMER_HZ`).
pub fn uptime_ms() -> u64 {
    ticks() * 1000 / u64::from(TIMER_HZ)
}
