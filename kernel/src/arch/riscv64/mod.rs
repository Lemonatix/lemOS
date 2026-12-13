//! riscv64: offene CPU-Architektur, von Mikrocontrollern bis zu Servern.
//!
//! Getestet wird mit der Maschine `virt` in QEMU. Startreihenfolge in [`init`]:
//! 1. Trap-Vektor setzen (`stvec`): Ausnahmen und Interrupts landen in
//!    [`trap`].
//! 2. Den Supervisor-Timer über die Firmware (SBI) stellen.
//!
//! Noch nicht dabei: weitere CPUs (Harts), der Interrupt-Controller PLIC für
//! Geräte und eine Grafik-Konsole. Ein- und Ausgabe laufen über die
//! Firmware-Konsole (SBI), die in QEMU am seriellen Port hängt.

pub mod context;
pub mod paging;
mod sbi;
mod trap;

use core::arch::asm;

use super::BootInfo;

pub const NAME: &str = "riscv64";

/// Frequenz des `time`-Zählers. Auf der QEMU-Maschine `virt` sind es 10 MHz.
/// Später lesen wir sie aus dem Device Tree.
pub const TIMEBASE_HZ: u64 = 10_000_000;

/// Hier springt Limine hinein (siehe `ENTRY` in `linker-riscv64.ld`). Vor
/// der ersten Zeile Rust schalten wir die Gleitkomma-Einheit ein
/// (`sstatus.FS`), denn der Compiler darf sie überall benutzen.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn kernel_entry() -> ! {
    core::arch::naked_asm!(
        "li t0, 1 << 13", // FS = Initial
        "csrs sstatus, t0",
        "fscsr zero",
        "j {kmain}",
        kmain = sym crate::kmain,
    )
}

pub fn early_init() {}

pub fn init(_boot: &BootInfo) {
    trap::init();
}

pub fn cpu_count() -> usize {
    1
}

pub fn cpus_online() -> usize {
    1
}

pub fn cpu_index() -> usize {
    0
}

/// Weitere Harts starten kommt später; bis dahin rechnet nur die erste.
pub fn start_secondary_cpus(_mp: &limine::mp::MpRespData) {}

pub fn interrupt_controller() -> &'static str {
    "SBI timer, console polled (no PLIC yet)"
}

pub fn test_exceptions() -> bool {
    trap::test_exceptions()
}

const SSTATUS_SIE: usize = 1 << 1;

pub fn enable_interrupts() {
    unsafe { asm!("csrsi sstatus, 2", options(nomem, nostack)) };
}

pub fn disable_interrupts() {
    unsafe { asm!("csrci sstatus, 2", options(nomem, nostack)) };
}

fn interrupts_enabled() -> bool {
    let sstatus: usize;
    unsafe { asm!("csrr {}, sstatus", out(reg) sstatus, options(nomem, nostack)) };
    sstatus & SSTATUS_SIE != 0
}

pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    let enabled = interrupts_enabled();
    if enabled {
        disable_interrupts();
    }
    let result = f();
    if enabled {
        enable_interrupts();
    }
    result
}

/// Schläft bis zum nächsten Interrupt und schaltet Interrupts dann ein.
/// `wfi` wacht auch bei ausgeschalteten Interrupts auf, sobald einer
/// ansteht, deshalb geht dazwischen keiner verloren.
pub fn enable_interrupts_and_wait() {
    unsafe { asm!("wfi", "csrsi sstatus, 2", options(nomem, nostack)) };
}

pub fn wait_for_interrupt() {
    unsafe { asm!("wfi", options(nomem, nostack)) };
}

pub fn halt() -> ! {
    loop {
        disable_interrupts();
        wait_for_interrupt();
    }
}

/// Der Zeitzähler `time` (läuft mit [`TIMEBASE_HZ`]).
pub fn timestamp() -> u64 {
    let time: u64;
    unsafe { asm!("rdtime {}", out(reg) time, options(nomem, nostack)) };
    time
}

pub fn serial_write(s: &str) {
    for byte in s.bytes() {
        match byte {
            b'\n' => {
                sbi::put_byte(b'\r');
                sbi::put_byte(b'\n');
            }
            0x08 => {
                for b in [0x08, b' ', 0x08] {
                    sbi::put_byte(b);
                }
            }
            _ => sbi::put_byte(byte),
        }
    }
}

pub fn reboot() -> ! {
    disable_interrupts();
    sbi::reboot();
    halt()
}
