//! x86_64: PCs, Laptops und Server von Intel und AMD.
//!
//! Startreihenfolge in [`init`]:
//! 1. GDT und TSS (eigene Stacks für schwere Fehler),
//! 2. IDT (wer behandelt welchen Interrupt),
//! 3. ACPI lesen: Wo liegen Local APIC und I/O APIC, wie viele CPUs gibt es?
//! 4. APIC statt des alten 8259-PIC: Der Timer kommt aus dem Local APIC, die
//!    Tastatur über den I/O APIC. Das ist dieselbe Hardware, die Linux nutzt,
//!    und die Voraussetzung für mehrere CPUs (SMP).

mod acpi;
mod apic;
pub mod context;
mod gdt;
mod idt;
pub mod paging;
mod ps2;
mod serial;
mod smp;

use core::sync::atomic::{AtomicUsize, Ordering};

use super::BootInfo;

pub const NAME: &str = "x86_64";

static CPU_COUNT: AtomicUsize = AtomicUsize::new(1);

/// Schaltet SSE ein und springt dann nach `$target`. SSE-Befehle sind nach
/// dem Start verboten, bis CR0.EM gelöscht und CR4.OSFXSR gesetzt ist. Weil
/// der Compiler SSE überall benutzen darf (auch in `memcpy`), muss das vor
/// der ersten Zeile Rust passieren, also in Assembler.
macro_rules! enable_sse_then_jump {
    ($target:path) => {
        core::arch::naked_asm!(
            "mov rax, cr0",
            "and rax, ~(1 << 2)", // EM aus: kein x87-Emulator
            "or rax, 1 << 1",     // MP an: FPU-Befehle melden Taskwechsel
            "mov cr0, rax",
            "mov rax, cr4",
            "or rax, (1 << 9) | (1 << 10)", // OSFXSR und OSXMMEXCPT
            "mov cr4, rax",
            "jmp {target}",
            target = sym $target,
        )
    };
}
pub(crate) use enable_sse_then_jump;

/// Hier springt Limine hinein (siehe `ENTRY` in `linker-x86_64.ld`).
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn kernel_entry() -> ! {
    enable_sse_then_jump!(crate::kmain)
}

/// So früh wie möglich: die serielle Schnittstelle für Meldungen.
pub fn early_init() {
    serial::init();
}

/// Richtet die CPU und die Interrupt-Controller ein. Danach müssen
/// Interrupts noch mit [`enable_interrupts`] eingeschaltet werden.
pub fn init(boot: &BootInfo) {
    gdt::init();
    idt::init();
    let madt = boot.rsdp.and_then(|rsdp| acpi::read_madt(rsdp));
    if let Some(madt) = &madt {
        CPU_COUNT.store(madt.cpus.max(1), Ordering::Relaxed);
    }
    apic::init(madt.as_ref());
}

/// Wie viele CPUs die Firmware gemeldet hat (laut ACPI-MADT).
pub fn cpu_count() -> usize {
    CPU_COUNT.load(Ordering::Relaxed)
}

/// Die Nummer der CPU, auf der dieser Code läuft (0 = die erste).
pub fn cpu_index() -> usize {
    smp::cpu_index()
}

/// Wie viele CPUs laufen.
pub fn cpus_online() -> usize {
    smp::online()
}

/// Startet die weiteren CPUs, die der Bootloader gefunden hat.
pub fn start_secondary_cpus(mp: &limine::mp::MpRespData) {
    smp::start(mp);
}

/// Welcher Interrupt-Controller benutzt wird (für die Shell).
pub fn interrupt_controller() -> &'static str {
    apic::description()
}

/// Löst absichtlich einen Breakpoint aus und prüft, ob der Handler lief.
pub fn test_exceptions() -> bool {
    idt::test_exceptions()
}

pub fn enable_interrupts() {
    x86_64::instructions::interrupts::enable();
}

pub fn disable_interrupts() {
    x86_64::instructions::interrupts::disable();
}

/// Führt `f` mit ausgeschalteten Interrupts aus und stellt den alten Zustand
/// danach wieder her.
pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(f)
}

/// Schaltet Interrupts ein und schläft bis zum nächsten – in einem Schritt,
/// damit kein Interrupt dazwischen verloren geht.
pub fn enable_interrupts_and_wait() {
    x86_64::instructions::interrupts::enable_and_hlt();
}

/// Schläft bis zum nächsten Interrupt.
pub fn wait_for_interrupt() {
    x86_64::instructions::hlt();
}

/// Hält die CPU für immer an.
pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("cli; hlt") };
    }
}

/// Der Zeitstempelzähler der CPU (zählt Takte seit dem Einschalten).
pub fn timestamp() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Schreibt Text auf die serielle Schnittstelle COM1.
pub fn serial_write(s: &str) {
    serial::write(s);
}

/// Startet den Rechner neu.
pub fn reboot() -> ! {
    disable_interrupts();
    unsafe {
        // Der Tastatur-Controller kann die CPU zurücksetzen: erst warten, bis
        // er bereit ist, dann den Befehl 0xFE ("Reset-Leitung pulsen") senden.
        let mut status = x86_64::instructions::port::Port::<u8>::new(0x64);
        while status.read() & 0b10 != 0 {}
        status.write(0xFE);

        // Falls das nicht klappt: eine leere IDT laden und einen Interrupt
        // auslösen. Die CPU findet keinen Handler, gibt auf (Triple Fault)
        // und startet neu.
        x86_64::instructions::tables::lidt(&x86_64::structures::DescriptorTablePointer {
            limit: 0,
            base: x86_64::VirtAddr::zero(),
        });
        x86_64::instructions::interrupts::int3();
    }
    halt()
}
