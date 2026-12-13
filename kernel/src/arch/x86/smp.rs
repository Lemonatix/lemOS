//! Mehrere CPUs (SMP, Symmetric Multiprocessing).
//!
//! Beim Start läuft nur eine CPU, der Bootstrap Processor (BSP). Die anderen,
//! die Application Processors (APs), warten. Limine hat sie schon in den
//! 64-Bit-Modus gebracht und lässt sie an der Adresse loslaufen, die wir mit
//! `bootstrap` hineinschreiben.
//!
//! Jede AP bekommt hier ihre eigene GDT mit TSS, lädt die gemeinsame IDT,
//! schaltet ihren Local APIC samt Timer ein und meldet sich beim Scheduler
//! an. Ab dann rechnet sie mit: Der Scheduler verteilt die Tasks auf alle
//! CPUs, zum Beispiel die Shots eines QPU-Jobs.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use limine::mp::{MpInfo, MpRespData};

use super::{apic, gdt, idt};
use crate::task::{self, MAX_CPUS};
use crate::time;

/// CPUs, die laufen (die erste zählt mit).
static ONLINE: AtomicUsize = AtomicUsize::new(1);

/// Local-APIC-ID je CPU-Nummer. Die erste CPU hat immer die Nummer 0.
static LAPIC_IDS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(u32::MAX) }; MAX_CPUS];

/// Namen der Leerlauf-Tasks der weiteren CPUs.
const IDLE_NAMES: [&str; MAX_CPUS] = [
    "idle/0", "idle/1", "idle/2", "idle/3", "idle/4", "idle/5", "idle/6", "idle/7", "idle/8",
    "idle/9", "idle/10", "idle/11", "idle/12", "idle/13", "idle/14", "idle/15",
];

pub fn online() -> usize {
    ONLINE.load(Ordering::Acquire)
}

/// Die Nummer der CPU, auf der dieser Code läuft (0 = die erste).
pub fn cpu_index() -> usize {
    let id = apic::lapic_id();
    LAPIC_IDS
        .iter()
        .position(|known| known.load(Ordering::Relaxed) == id)
        .unwrap_or(0)
}

/// Weckt alle weiteren CPUs und wartet bis zu einer halben Sekunde, bis sie
/// sich gemeldet haben. Braucht Heap, Scheduler und laufenden Timer.
pub fn start(mp: &MpRespData) {
    LAPIC_IDS[0].store(apic::lapic_id(), Ordering::Relaxed);
    let others = mp
        .cpus()
        .iter()
        .filter(|cpu| cpu.lapic_id != mp.bsp_lapic_id)
        .take(MAX_CPUS - 1);
    let mut expected = 1;
    for (i, cpu) in others.enumerate() {
        LAPIC_IDS[i + 1].store(cpu.lapic_id, Ordering::Relaxed);
        cpu.bootstrap(ap_entry, (i + 1) as u64);
        expected += 1;
    }
    let deadline = time::ticks() + u64::from(time::TIMER_HZ / 2);
    while online() < expected && time::ticks() < deadline {
        super::wait_for_interrupt();
    }
}

/// Hier startet eine weitere CPU. Auch sie muss erst SSE einschalten; das
/// Argument von Limine (in rdi) bleibt dabei erhalten.
#[unsafe(naked)]
unsafe extern "C" fn ap_entry(_info: &MpInfo) -> ! {
    super::enable_sse_then_jump!(ap_main)
}

extern "C" fn ap_main(info: &MpInfo) -> ! {
    let cpu = info.extra_argument() as usize;
    gdt::init_ap();
    idt::init();
    apic::init_ap();
    // Der Boot-Code dieser CPU wird ihr Leerlauf-Task. Ab dem ersten
    // Timer-Tick holt sie sich Arbeit aus der gemeinsamen Tabelle.
    task::init_ap(cpu, IDLE_NAMES[cpu]);
    apic::start_timer_ap();
    ONLINE.fetch_add(1, Ordering::AcqRel);
    task::idle_loop();
}
