//! aarch64 (ARM64): Smartphones, Raspberry Pi, Apple-Rechner, Server.
//!
//! Getestet wird mit der Maschine `virt` in QEMU. Startreihenfolge:
//! 1. [`kernel_entry`] schaltet die Gleitkomma-Einheit ein und wählt den
//!    Stack der Ausnahmestufe EL1.
//! 2. [`paging::init`] übernimmt die Seitentabellen von Limine und blendet
//!    die serielle Schnittstelle (PL011) ein.
//! 3. [`init`] setzt die Vektortabelle, schaltet den Interrupt-Controller
//!    (GICv2) und den Timer der CPU ein.
//!
//! Noch nicht dabei: weitere CPUs und eine Grafik-Konsole. Die Adressen von
//! PL011 und GIC sind die der QEMU-Maschine `virt`; später kommen sie aus
//! dem Device Tree.

pub mod context;
mod gic;
pub mod paging;
mod trap;
mod uart;

use core::arch::asm;

use super::BootInfo;

pub const NAME: &str = "aarch64";

/// Hier springt Limine hinein (siehe `ENTRY` in `linker-aarch64.ld`).
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn kernel_entry() -> ! {
    core::arch::naked_asm!(
        // Gleitkomma- und SIMD-Befehle erlauben (CPACR_EL1.FPEN = 0b11),
        // der Compiler benutzt sie überall.
        "mrs x9, cpacr_el1",
        "orr x9, x9, #(3 << 20)",
        "msr cpacr_el1, x9",
        "isb",
        // Ausnahmen laufen auf SP_EL1. Damit Kernel und Ausnahmen denselben
        // Stack benutzen, schalten wir auch den Kernel auf SP_EL1.
        "mov x9, sp",
        "msr spsel, #1",
        "mov sp, x9",
        "b {kmain}",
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

/// Weitere CPUs starten kommt später; bis dahin rechnet nur die erste.
pub fn start_secondary_cpus(_mp: &limine::mp::MpRespData) {}

pub fn interrupt_controller() -> &'static str {
    "GICv2 + generic timer"
}

pub fn test_exceptions() -> bool {
    trap::test_exceptions()
}

pub fn enable_interrupts() {
    unsafe { asm!("msr daifclr, #2", options(nomem, nostack)) };
}

pub fn disable_interrupts() {
    unsafe { asm!("msr daifset, #2", options(nomem, nostack)) };
}

fn interrupts_enabled() -> bool {
    let daif: u64;
    unsafe { asm!("mrs {}, daif", out(reg) daif, options(nomem, nostack)) };
    daif & (1 << 7) == 0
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
/// `wfi` wacht auch bei gesperrten Interrupts auf, sobald einer ansteht.
pub fn enable_interrupts_and_wait() {
    unsafe { asm!("wfi", "msr daifclr, #2", options(nomem, nostack)) };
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

/// Der virtuelle Zähler der CPU.
pub fn timestamp() -> u64 {
    let count: u64;
    unsafe { asm!("mrs {}, cntvct_el0", out(reg) count, options(nomem, nostack)) };
    count
}

pub fn serial_write(s: &str) {
    for byte in s.bytes() {
        match byte {
            b'\n' => {
                uart::write_byte(b'\r');
                uart::write_byte(b'\n');
            }
            0x08 => {
                for b in [0x08, b' ', 0x08] {
                    uart::write_byte(b);
                }
            }
            _ => uart::write_byte(byte),
        }
    }
}

/// Neustart über PSCI (Power State Coordination Interface) der Firmware.
pub fn reboot() -> ! {
    disable_interrupts();
    const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;
    unsafe { asm!("hvc #0", in("x0") PSCI_SYSTEM_RESET, options(nostack)) };
    halt()
}
