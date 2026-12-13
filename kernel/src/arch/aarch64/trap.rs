//! Ausnahmen und Interrupts auf ARM64.
//!
//! Die Vektortabelle (`VBAR_EL1`) hat 16 Einträge zu je 128 Bytes: vier Arten
//! (synchron, IRQ, FIQ, SError) für vier Herkünfte. Jeder Eintrag legt einen
//! Rahmen auf den Stack und springt nach [`trap_common`], das alle Register
//! sichert (auch q0–q31 der Gleitkomma-Einheit), [`trap_handler`] aufruft und
//! danach alles wiederherstellt. Wie bei RISC-V gehören `ELR_EL1` (wo es
//! weitergeht) und `SPSR_EL1` (ob danach Interrupts an sind) in den Rahmen,
//! weil der Timer-Interrupt den Task wechseln kann.

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use super::{gic, uart};
use crate::{input, task, time};

/// Was die Einstiegs-Routinen auf den Stack legen.
#[repr(C)]
pub struct TrapFrame {
    regs: [u64; 31],
    elr: u64,
    spsr: u64,
    fpsr: u64,
    fpcr: u64,
    _pad: u64,
    fregs: [u128; 32],
}

const KIND_SYNC: u64 = 0;
const KIND_IRQ: u64 = 1;

/// Exception Class in ESR_EL1.
const EC_BRK: u64 = 0x3C;
const EC_INSTRUCTION_ABORT: u64 = 0x21;
const EC_DATA_ABORT: u64 = 0x25;

unsafe extern "C" {
    /// Die Vektortabelle (2-KiB-ausgerichtet, aus [`vectors`]).
    fn lemos_vectors();
}

pub fn init() {
    core::hint::black_box(vectors as *const ());
    unsafe { asm!("msr vbar_el1, {}", "isb", in(reg) lemos_vectors as *const () as u64) };
    gic::init();
    start_timer();
}

/// Stellt den virtuellen Timer auf den nächsten Tick und schaltet ihn ein.
fn start_timer() {
    let frequency: u64;
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) frequency) };
    let ticks = frequency / u64::from(time::TIMER_HZ);
    unsafe {
        asm!("msr cntv_tval_el0, {}", in(reg) ticks);
        asm!("msr cntv_ctl_el0, {}", in(reg) 1u64);
    }
}

#[unsafe(naked)]
unsafe extern "C" fn vectors() {
    core::arch::naked_asm!(
        // Eintrag 0: synchron
        ".balign 0x800",
        ".global lemos_vectors",
        "lemos_vectors:",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #0",
        "b {common}",
        // Eintrag 1: IRQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #1",
        "b {common}",
        // Eintrag 2: FIQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #2",
        "b {common}",
        // Eintrag 3: SError
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #3",
        "b {common}",
        // Eintrag 4: synchron
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #0",
        "b {common}",
        // Eintrag 5: IRQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #1",
        "b {common}",
        // Eintrag 6: FIQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #2",
        "b {common}",
        // Eintrag 7: SError
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #3",
        "b {common}",
        // Eintrag 8: synchron
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #0",
        "b {common}",
        // Eintrag 9: IRQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #1",
        "b {common}",
        // Eintrag 10: FIQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #2",
        "b {common}",
        // Eintrag 11: SError
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #3",
        "b {common}",
        // Eintrag 12: synchron
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #0",
        "b {common}",
        // Eintrag 13: IRQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #1",
        "b {common}",
        // Eintrag 14: FIQ
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #2",
        "b {common}",
        // Eintrag 15: SError
        ".balign 0x80",
        "sub sp, sp, #800",
        "stp x0, x1, [sp, #0]",
        "mov x1, #3",
        "b {common}",
        common = sym trap_common,
    )
}

#[unsafe(naked)]
unsafe extern "C" fn trap_common() {
    core::arch::naked_asm!(
        "stp x2, x3, [sp, #16]",
        "stp x4, x5, [sp, #32]",
        "stp x6, x7, [sp, #48]",
        "stp x8, x9, [sp, #64]",
        "stp x10, x11, [sp, #80]",
        "stp x12, x13, [sp, #96]",
        "stp x14, x15, [sp, #112]",
        "stp x16, x17, [sp, #128]",
        "stp x18, x19, [sp, #144]",
        "stp x20, x21, [sp, #160]",
        "stp x22, x23, [sp, #176]",
        "stp x24, x25, [sp, #192]",
        "stp x26, x27, [sp, #208]",
        "stp x28, x29, [sp, #224]",
        "str x30, [sp, #240]",
        "mrs x2, elr_el1",
        "mrs x3, spsr_el1",
        "stp x2, x3, [sp, #248]",
        "mrs x2, fpsr",
        "mrs x3, fpcr",
        "stp x2, x3, [sp, #264]",
        "stp q0, q1, [sp, #288]",
        "stp q2, q3, [sp, #320]",
        "stp q4, q5, [sp, #352]",
        "stp q6, q7, [sp, #384]",
        "stp q8, q9, [sp, #416]",
        "stp q10, q11, [sp, #448]",
        "stp q12, q13, [sp, #480]",
        "stp q14, q15, [sp, #512]",
        "stp q16, q17, [sp, #544]",
        "stp q18, q19, [sp, #576]",
        "stp q20, q21, [sp, #608]",
        "stp q22, q23, [sp, #640]",
        "stp q24, q25, [sp, #672]",
        "stp q26, q27, [sp, #704]",
        "stp q28, q29, [sp, #736]",
        "stp q30, q31, [sp, #768]",
        "mov x0, sp",
        "bl {handler}",
        "ldp q0, q1, [sp, #288]",
        "ldp q2, q3, [sp, #320]",
        "ldp q4, q5, [sp, #352]",
        "ldp q6, q7, [sp, #384]",
        "ldp q8, q9, [sp, #416]",
        "ldp q10, q11, [sp, #448]",
        "ldp q12, q13, [sp, #480]",
        "ldp q14, q15, [sp, #512]",
        "ldp q16, q17, [sp, #544]",
        "ldp q18, q19, [sp, #576]",
        "ldp q20, q21, [sp, #608]",
        "ldp q22, q23, [sp, #640]",
        "ldp q24, q25, [sp, #672]",
        "ldp q26, q27, [sp, #704]",
        "ldp q28, q29, [sp, #736]",
        "ldp q30, q31, [sp, #768]",
        "ldp x2, x3, [sp, #264]",
        "msr fpsr, x2",
        "msr fpcr, x3",
        // ELR und SPSR gehören zu diesem Task: Ein anderer Task kann sie
        // inzwischen bei seiner eigenen Ausnahme überschrieben haben.
        "ldp x2, x3, [sp, #248]",
        "msr elr_el1, x2",
        "msr spsr_el1, x3",
        "ldp x0, x1, [sp, #0]",
        "ldp x2, x3, [sp, #16]",
        "ldp x4, x5, [sp, #32]",
        "ldp x6, x7, [sp, #48]",
        "ldp x8, x9, [sp, #64]",
        "ldp x10, x11, [sp, #80]",
        "ldp x12, x13, [sp, #96]",
        "ldp x14, x15, [sp, #112]",
        "ldp x16, x17, [sp, #128]",
        "ldp x18, x19, [sp, #144]",
        "ldp x20, x21, [sp, #160]",
        "ldp x22, x23, [sp, #176]",
        "ldp x24, x25, [sp, #192]",
        "ldp x26, x27, [sp, #208]",
        "ldp x28, x29, [sp, #224]",
        "ldr x30, [sp, #240]",
        "add sp, sp, #800",
        "eret",
        handler = sym trap_handler,
    )
}

extern "C" fn trap_handler(frame: &mut TrapFrame, kind: u64) {
    match kind {
        KIND_IRQ => {
            let iar = gic::acknowledge();
            let id = iar & 0x3FF;
            if id == gic::SPURIOUS {
                return;
            }
            if id == gic::TIMER_IRQ {
                start_timer();
                time::tick();
                poll_console();
            }
            gic::end_of_interrupt(iar);
            if id == gic::TIMER_IRQ {
                // Erst nach dem End-of-Interrupt, sonst bliebe der Timer stumm.
                task::preempt();
            }
        }
        KIND_SYNC => synchronous(frame),
        _ => panic!("Exception: unexpected FIQ or SError at {:#x}", frame.elr),
    }
}

fn synchronous(frame: &mut TrapFrame) {
    let (esr, far): (u64, u64);
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) esr);
        asm!("mrs {}, far_el1", out(reg) far);
    }
    match esr >> 26 {
        EC_BRK => {
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
            if !SELF_TEST.load(Ordering::Relaxed) {
                crate::kprintln!("Exception: breakpoint at {:#x}", frame.elr);
            }
            frame.elr += 4;
        }
        EC_DATA_ABORT | EC_INSTRUCTION_ABORT if task::guard_page_owner(far).is_some() => panic!(
            "Exception: stack overflow in task {} (address {far:#x})",
            task::guard_page_owner(far).unwrap_or("?")
        ),
        EC_DATA_ABORT => panic!("Exception: data abort at {:#x} (address {far:#x})", frame.elr),
        EC_INSTRUCTION_ABORT => {
            panic!("Exception: instruction abort at {:#x} (address {far:#x})", frame.elr)
        }
        class => panic!(
            "Exception: class {class:#x} at {:#x} (ESR {esr:#x})",
            frame.elr
        ),
    }
}

static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);
static SELF_TEST: AtomicBool = AtomicBool::new(false);

pub fn test_exceptions() -> bool {
    let before = BREAKPOINTS.load(Ordering::Relaxed);
    SELF_TEST.store(true, Ordering::Relaxed);
    unsafe { asm!("brk #0") };
    SELF_TEST.store(false, Ordering::Relaxed);
    BREAKPOINTS.load(Ordering::Relaxed) > before
}

/// Zustand beim Lesen von Escape-Folgen (Pfeiltasten kommen als ESC [ A).
static ESCAPE: AtomicU8 = AtomicU8::new(0);

/// Holt Zeichen von der seriellen Schnittstelle, bei jedem Timer-Tick.
fn poll_console() {
    while let Some(byte) = uart::read_byte() {
        let key = match (ESCAPE.load(Ordering::Relaxed), byte) {
            (0, 0x1B) => {
                ESCAPE.store(1, Ordering::Relaxed);
                continue;
            }
            (1, b'[') => {
                ESCAPE.store(2, Ordering::Relaxed);
                continue;
            }
            (2, code) => {
                ESCAPE.store(0, Ordering::Relaxed);
                match code {
                    b'A' => input::KEY_UP,
                    b'B' => input::KEY_DOWN,
                    _ => continue,
                }
            }
            (_, b'\r') => {
                ESCAPE.store(0, Ordering::Relaxed);
                '\n'
            }
            (_, 0x7F) => {
                ESCAPE.store(0, Ordering::Relaxed);
                '\u{8}'
            }
            (_, byte) => {
                ESCAPE.store(0, Ordering::Relaxed);
                char::from(byte)
            }
        };
        input::push_key(key);
    }
}
