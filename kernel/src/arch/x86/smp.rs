//! Mehrere CPUs (SMP, Symmetric Multiprocessing).
//!
//! Beim Start läuft nur eine CPU, der Bootstrap Processor (BSP). Die anderen,
//! die Application Processors (APs), warten. Limine hat sie schon in den
//! 64-Bit-Modus gebracht und lässt sie an der Adresse loslaufen, die wir mit
//! `bootstrap` hineinschreiben.
//!
//! Jede AP bekommt hier ihre eigene GDT mit TSS, lädt die gemeinsame IDT,
//! schaltet ihren Local APIC ein und meldet sich. Danach parkt sie. Der
//! nächste Schritt ist ein Scheduler pro CPU, dann rechnen alle mit, zum
//! Beispiel an den Shots eines QPU-Jobs.

use core::sync::atomic::{AtomicUsize, Ordering};

use limine::mp::{MpInfo, MpRespData};

use super::{apic, gdt, idt};
use crate::time;

/// CPUs, die laufen (der BSP zählt mit).
static ONLINE: AtomicUsize = AtomicUsize::new(1);

pub fn online() -> usize {
    ONLINE.load(Ordering::Acquire)
}

/// Weckt alle weiteren CPUs und wartet bis zu einer halben Sekunde, bis sie
/// sich gemeldet haben. Braucht Heap und laufenden Timer.
pub fn start(mp: &MpRespData) {
    let others = mp
        .cpus()
        .iter()
        .filter(|cpu| cpu.lapic_id != mp.bsp_lapic_id);
    let mut expected = 1;
    for cpu in others {
        cpu.bootstrap(ap_main, 0);
        expected += 1;
    }
    let deadline = time::ticks() + u64::from(time::TIMER_HZ / 2);
    while online() < expected && time::ticks() < deadline {
        super::wait_for_interrupt();
    }
}

unsafe extern "C" fn ap_main(_info: &MpInfo) -> ! {
    gdt::init_ap();
    idt::init();
    apic::init_ap();
    ONLINE.fetch_add(1, Ordering::AcqRel);
    // Parken: Interrupts aus und schlafen. Später weckt der Scheduler die
    // CPU mit einem Inter-Processor Interrupt (IPI).
    super::halt();
}
