//! Traps: Ausnahmen und Interrupts auf RISC-V.
//!
//! RISC-V kennt nur einen Einstiegspunkt für alles, die Adresse in `stvec`.
//! [`trap_entry`] sichert sämtliche Register (auch die Gleitkomma-Register)
//! auf dem Stack, ruft [`trap_handler`] auf und stellt danach alles wieder
//! her. Weil der Timer-Interrupt den Task wechseln kann, gehören auch `sepc`
//! (wo es weitergeht) und `sstatus` (ob danach Interrupts an sind) in diesen
//! Rahmen.

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use super::{TIMEBASE_HZ, sbi};
use crate::{input, task, time};

/// Was [`trap_entry`] auf den Stack legt.
#[repr(C)]
pub struct TrapFrame {
    /// x1 bis x31 (x0 ist immer 0).
    regs: [u64; 31],
    fregs: [u64; 32],
    fcsr: u64,
    sepc: u64,
    sstatus: u64,
}

const SCAUSE_INTERRUPT: u64 = 1 << 63;
const SUPERVISOR_TIMER: u64 = 5;
const BREAKPOINT: u64 = 3;
const SIE_STIE: usize = 1 << 5;

pub fn init() {
    // Die Funktion selbst wird nur über ihre Marke benutzt; so bleibt sie drin.
    core::hint::black_box(trap_entry as *const ());
    unsafe {
        asm!("csrw stvec, {}", in(reg) lemos_trap_vector as *const () as usize);
        asm!("csrs sie, {}", in(reg) SIE_STIE);
    }
    next_timer();
}

/// Stellt den Timer auf den nächsten Tick.
fn next_timer() {
    sbi::set_timer(super::timestamp() + TIMEBASE_HZ / u64::from(time::TIMER_HZ));
}

unsafe extern "C" {
    /// Die ausgerichtete Marke am Anfang von [`trap_entry`].
    fn lemos_trap_vector();
}

#[unsafe(naked)]
unsafe extern "C" fn trap_entry() {
    core::arch::naked_asm!(
        // stvec braucht eine durch 4 teilbare Adresse. Die Marke nach
        // `.align` ist es sicher, der Anfang der Funktion nicht unbedingt.
        ".align 4",
        ".global lemos_trap_vector",
        "lemos_trap_vector:",
        "addi sp, sp, -528",
        "sd x1, 0(sp)",
        "sd x3, 16(sp)",
        "sd x4, 24(sp)",
        "sd x5, 32(sp)",
        "sd x6, 40(sp)",
        "sd x7, 48(sp)",
        "sd x8, 56(sp)",
        "sd x9, 64(sp)",
        "sd x10, 72(sp)",
        "sd x11, 80(sp)",
        "sd x12, 88(sp)",
        "sd x13, 96(sp)",
        "sd x14, 104(sp)",
        "sd x15, 112(sp)",
        "sd x16, 120(sp)",
        "sd x17, 128(sp)",
        "sd x18, 136(sp)",
        "sd x19, 144(sp)",
        "sd x20, 152(sp)",
        "sd x21, 160(sp)",
        "sd x22, 168(sp)",
        "sd x23, 176(sp)",
        "sd x24, 184(sp)",
        "sd x25, 192(sp)",
        "sd x26, 200(sp)",
        "sd x27, 208(sp)",
        "sd x28, 216(sp)",
        "sd x29, 224(sp)",
        "sd x30, 232(sp)",
        "sd x31, 240(sp)",
        // Den alten Stackzeiger (vor dem Trap) merken wir als x2.
        "addi t0, sp, 528",
        "sd t0, 8(sp)",
        "fsd f0, 248(sp)",
        "fsd f1, 256(sp)",
        "fsd f2, 264(sp)",
        "fsd f3, 272(sp)",
        "fsd f4, 280(sp)",
        "fsd f5, 288(sp)",
        "fsd f6, 296(sp)",
        "fsd f7, 304(sp)",
        "fsd f8, 312(sp)",
        "fsd f9, 320(sp)",
        "fsd f10, 328(sp)",
        "fsd f11, 336(sp)",
        "fsd f12, 344(sp)",
        "fsd f13, 352(sp)",
        "fsd f14, 360(sp)",
        "fsd f15, 368(sp)",
        "fsd f16, 376(sp)",
        "fsd f17, 384(sp)",
        "fsd f18, 392(sp)",
        "fsd f19, 400(sp)",
        "fsd f20, 408(sp)",
        "fsd f21, 416(sp)",
        "fsd f22, 424(sp)",
        "fsd f23, 432(sp)",
        "fsd f24, 440(sp)",
        "fsd f25, 448(sp)",
        "fsd f26, 456(sp)",
        "fsd f27, 464(sp)",
        "fsd f28, 472(sp)",
        "fsd f29, 480(sp)",
        "fsd f30, 488(sp)",
        "fsd f31, 496(sp)",
        "frcsr t0",
        "sd t0, 504(sp)",
        "csrr t0, sepc",
        "sd t0, 512(sp)",
        "csrr t0, sstatus",
        "sd t0, 520(sp)",
        "mv a0, sp",
        "call {handler}",
        // sepc und sstatus gehören zu diesem Task: Ein anderer Task kann
        // sie inzwischen bei seinem eigenen Trap überschrieben haben.
        "ld t0, 520(sp)",
        "csrw sstatus, t0",
        "ld t0, 512(sp)",
        "csrw sepc, t0",
        "ld t0, 504(sp)",
        "fscsr t0",
        "fld f0, 248(sp)",
        "fld f1, 256(sp)",
        "fld f2, 264(sp)",
        "fld f3, 272(sp)",
        "fld f4, 280(sp)",
        "fld f5, 288(sp)",
        "fld f6, 296(sp)",
        "fld f7, 304(sp)",
        "fld f8, 312(sp)",
        "fld f9, 320(sp)",
        "fld f10, 328(sp)",
        "fld f11, 336(sp)",
        "fld f12, 344(sp)",
        "fld f13, 352(sp)",
        "fld f14, 360(sp)",
        "fld f15, 368(sp)",
        "fld f16, 376(sp)",
        "fld f17, 384(sp)",
        "fld f18, 392(sp)",
        "fld f19, 400(sp)",
        "fld f20, 408(sp)",
        "fld f21, 416(sp)",
        "fld f22, 424(sp)",
        "fld f23, 432(sp)",
        "fld f24, 440(sp)",
        "fld f25, 448(sp)",
        "fld f26, 456(sp)",
        "fld f27, 464(sp)",
        "fld f28, 472(sp)",
        "fld f29, 480(sp)",
        "fld f30, 488(sp)",
        "fld f31, 496(sp)",
        "ld x1, 0(sp)",
        "ld x3, 16(sp)",
        "ld x4, 24(sp)",
        "ld x5, 32(sp)",
        "ld x6, 40(sp)",
        "ld x7, 48(sp)",
        "ld x8, 56(sp)",
        "ld x9, 64(sp)",
        "ld x10, 72(sp)",
        "ld x11, 80(sp)",
        "ld x12, 88(sp)",
        "ld x13, 96(sp)",
        "ld x14, 104(sp)",
        "ld x15, 112(sp)",
        "ld x16, 120(sp)",
        "ld x17, 128(sp)",
        "ld x18, 136(sp)",
        "ld x19, 144(sp)",
        "ld x20, 152(sp)",
        "ld x21, 160(sp)",
        "ld x22, 168(sp)",
        "ld x23, 176(sp)",
        "ld x24, 184(sp)",
        "ld x25, 192(sp)",
        "ld x26, 200(sp)",
        "ld x27, 208(sp)",
        "ld x28, 216(sp)",
        "ld x29, 224(sp)",
        "ld x30, 232(sp)",
        "ld x31, 240(sp)",
        "addi sp, sp, 528",
        "sret",
        handler = sym trap_handler,
    )
}

extern "C" fn trap_handler(frame: &mut TrapFrame) {
    let scause: u64;
    let stval: u64;
    unsafe {
        asm!("csrr {}, scause", out(reg) scause);
        asm!("csrr {}, stval", out(reg) stval);
    }
    if scause & SCAUSE_INTERRUPT != 0 {
        if scause & !SCAUSE_INTERRUPT == SUPERVISOR_TIMER {
            next_timer();
            time::tick();
            poll_console();
            task::preempt();
        }
        return;
    }
    match scause {
        BREAKPOINT => {
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
            if !SELF_TEST.load(Ordering::Relaxed) {
                crate::kprintln!("Exception: breakpoint at {:#x}", frame.sepc);
            }
            // Hinter den Befehl springen: 2 Bytes (komprimiert) oder 4.
            let low = unsafe { (frame.sepc as *const u16).read() };
            frame.sepc += if low & 0b11 == 0b11 { 4 } else { 2 };
        }
        // Page Fault in der Schutzseite eines Task-Stacks: Stack übergelaufen.
        12 | 13 | 15 if task::guard_page_owner(stval).is_some() => panic!(
            "Exception: stack overflow in task {} (address {stval:#x})",
            task::guard_page_owner(stval).unwrap_or("?")
        ),
        _ => panic!(
            "Exception: {} at {:#x} (stval {:#x})",
            describe(scause),
            frame.sepc,
            stval
        ),
    }
}

fn describe(scause: u64) -> &'static str {
    match scause {
        0 => "instruction address misaligned",
        1 => "instruction access fault",
        2 => "illegal instruction",
        4 => "load address misaligned",
        5 => "load access fault",
        6 => "store address misaligned",
        7 => "store access fault",
        12 => "instruction page fault",
        13 => "load page fault",
        15 => "store page fault",
        _ => "unknown exception",
    }
}

static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);
static SELF_TEST: AtomicBool = AtomicBool::new(false);

/// Löst absichtlich einen Breakpoint aus und prüft, ob der Handler lief.
pub fn test_exceptions() -> bool {
    let before = BREAKPOINTS.load(Ordering::Relaxed);
    SELF_TEST.store(true, Ordering::Relaxed);
    unsafe { asm!("ebreak") };
    SELF_TEST.store(false, Ordering::Relaxed);
    BREAKPOINTS.load(Ordering::Relaxed) > before
}

/// Zustand beim Lesen von Escape-Folgen (Pfeiltasten kommen als ESC [ A).
static ESCAPE: AtomicU8 = AtomicU8::new(0);

/// Holt Zeichen von der Firmware-Konsole. Ein Interrupt dafür gibt es ohne
/// PLIC nicht, also schauen wir bei jedem Timer-Tick nach.
fn poll_console() {
    while let Some(byte) = sbi::get_byte() {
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
