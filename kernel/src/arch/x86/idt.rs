//! Die Interrupt Descriptor Table (IDT): CPU-Ausnahmen und Hardware-Interrupts.
//!
//! Die IDT sagt der CPU, welche Funktion sie bei welchem Interrupt aufrufen
//! soll. Die Nummern 0–31 sind für Ausnahmen der CPU reserviert (z. B. Page
//! Fault). Ab 32 liegen die Hardware-Interrupts, die der APIC (oder als
//! Notlösung der alte PIC, siehe [`super::apic`]) an die CPU weiterleitet.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use spin::LazyLock;
use x86_64::registers::control::Cr2;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

use super::{apic, gdt, ps2};
use crate::kprintln;

/// Vektor des Timers (Local APIC oder PIT).
pub const TIMER_VECTOR: u8 = 32;
/// Vektor der Tastatur (ISA-IRQ 1).
pub const KEYBOARD_VECTOR: u8 = 33;
/// Vektor für "falsche" Interrupts des Local APIC, die nichts bedeuten.
pub const SPURIOUS_VECTOR: u8 = 0xFF;

static IDT: LazyLock<InterruptDescriptorTable> = LazyLock::new(|| {
    let mut idt = InterruptDescriptorTable::new();
    idt.divide_error.set_handler_fn(divide_error);
    idt.breakpoint.set_handler_fn(breakpoint);
    idt.invalid_opcode.set_handler_fn(invalid_opcode);
    idt.general_protection_fault
        .set_handler_fn(general_protection_fault);
    idt.page_fault.set_handler_fn(page_fault);
    unsafe {
        idt.double_fault
            .set_handler_fn(double_fault)
            .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
    }
    idt[TIMER_VECTOR].set_handler_fn(timer);
    idt[KEYBOARD_VECTOR].set_handler_fn(keyboard);
    idt[SPURIOUS_VECTOR].set_handler_fn(spurious);
    idt
});

/// Lädt die IDT. Alle CPUs teilen sich dieselbe Tabelle.
pub fn init() {
    IDT.load();
}

// --- CPU-Ausnahmen --------------------------------------------------------------

static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);
/// Während des Selbsttests beim Start bleibt der Breakpoint-Handler still.
static SELF_TEST: AtomicBool = AtomicBool::new(false);

/// Prüft beim Start, ob die Ausnahmebehandlung funktioniert: Wir lösen
/// absichtlich einen Breakpoint (`int3`) aus und schauen, ob der Handler
/// gelaufen ist und die CPU danach normal weitermacht.
pub fn test_exceptions() -> bool {
    let before = BREAKPOINTS.load(Ordering::Relaxed);
    SELF_TEST.store(true, Ordering::Relaxed);
    x86_64::instructions::interrupts::int3();
    SELF_TEST.store(false, Ordering::Relaxed);
    BREAKPOINTS.load(Ordering::Relaxed) > before
}

extern "x86-interrupt" fn breakpoint(frame: InterruptStackFrame) {
    BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
    if SELF_TEST.load(Ordering::Relaxed) {
        return;
    }
    // Ein Breakpoint ist harmlos: melden und einfach weitermachen.
    kprintln!(
        "Exception: breakpoint at {:#x}",
        frame.instruction_pointer.as_u64()
    );
}

extern "x86-interrupt" fn divide_error(frame: InterruptStackFrame) {
    panic!("Exception: dividing zero\n{frame:#?}");
}

extern "x86-interrupt" fn invalid_opcode(frame: InterruptStackFrame) {
    panic!("Exception: invalid command\n{frame:#?}");
}

extern "x86-interrupt" fn general_protection_fault(frame: InterruptStackFrame, code: u64) {
    panic!("Exception: general protection fault (Code {code:#x})\n{frame:#?}");
}

extern "x86-interrupt" fn page_fault(frame: InterruptStackFrame, code: PageFaultErrorCode) {
    // CR2 enthält die Adresse, auf die zugegriffen werden sollte.
    let address = Cr2::read_raw();
    // Liegt die Adresse in der Schutzseite unter einem Task-Stack, ist der
    // Stack übergelaufen. Das sagen wir dann auch so deutlich.
    if let Some(task) = crate::task::guard_page_owner(address) {
        panic!("Exception: stack overflow in task {task} (address {address:#x})\n{frame:#?}");
    }
    panic!("Exception: page fault at adress {address:#x} ({code:?})\n{frame:#?}");
}

extern "x86-interrupt" fn double_fault(frame: InterruptStackFrame, _code: u64) -> ! {
    panic!("Exception: double fault\n{frame:#?}");
}

// --- Hardware-Interrupts --------------------------------------------------------

extern "x86-interrupt" fn timer(_frame: InterruptStackFrame) {
    // Die Uhr zählt nur die erste CPU, sonst ginge sie N-mal so schnell.
    if super::cpu_index() == 0 {
        crate::time::tick();
    }
    apic::end_of_interrupt(TIMER_VECTOR);
    // Zeitscheibe abgelaufen? Dann kommt die nächste Aufgabe an die Reihe.
    // Erst nach dem End-of-Interrupt, sonst bliebe der Timer stumm, bis
    // diese Aufgabe wieder läuft.
    crate::task::preempt();
}

extern "x86-interrupt" fn keyboard(_frame: InterruptStackFrame) {
    ps2::handle_interrupt();
    apic::end_of_interrupt(KEYBOARD_VECTOR);
}

extern "x86-interrupt" fn spurious(_frame: InterruptStackFrame) {
    // Hier darf kein End-of-Interrupt gesendet werden.
}
