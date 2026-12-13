//! Kontextwechsel auf RISC-V.
//!
//! Wie auf x86_64: [`switch`] legt die Register, die eine Funktion laut
//! Aufrufkonvention erhalten muss, auf den alten Stack, merkt sich den
//! Stackzeiger und lädt den der neuen Aufgabe. Auf RISC-V sind das ra,
//! s0–s11 und die Gleitkomma-Register fs0–fs11. Alles andere sichert der
//! Aufrufer, beim Timer-Interrupt der Trap-Rahmen.

use core::arch::naked_asm;

/// Platz auf dem Stack: ra, s0–s11 (13 Register) und fs0–fs11 (12),
/// aufgerundet auf ein Vielfaches von 16 Bytes.
const FRAME: u64 = 208;

/// Siehe die x86-Version: speichert den Stackzeiger nach `*old`, setzt
/// `*saved` auf 0 und macht mit dem Stack `new` weiter.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(old: *mut u64, new: u64, saved: *mut u8) {
    naked_asm!(
        "addi sp, sp, -208",
        "sd ra, 0(sp)",
        "sd s0, 8(sp)",
        "sd s1, 16(sp)",
        "sd s2, 24(sp)",
        "sd s3, 32(sp)",
        "sd s4, 40(sp)",
        "sd s5, 48(sp)",
        "sd s6, 56(sp)",
        "sd s7, 64(sp)",
        "sd s8, 72(sp)",
        "sd s9, 80(sp)",
        "sd s10, 88(sp)",
        "sd s11, 96(sp)",
        "fsd fs0, 104(sp)",
        "fsd fs1, 112(sp)",
        "fsd fs2, 120(sp)",
        "fsd fs3, 128(sp)",
        "fsd fs4, 136(sp)",
        "fsd fs5, 144(sp)",
        "fsd fs6, 152(sp)",
        "fsd fs7, 160(sp)",
        "fsd fs8, 168(sp)",
        "fsd fs9, 176(sp)",
        "fsd fs10, 184(sp)",
        "fsd fs11, 192(sp)",
        "sd sp, 0(a0)",
        // Ab hier fasst diese CPU den alten Stack nicht mehr an.
        "fence rw, w",
        "sb zero, 0(a2)",
        "mv sp, a1",
        "ld ra, 0(sp)",
        "ld s0, 8(sp)",
        "ld s1, 16(sp)",
        "ld s2, 24(sp)",
        "ld s3, 32(sp)",
        "ld s4, 40(sp)",
        "ld s5, 48(sp)",
        "ld s6, 56(sp)",
        "ld s7, 64(sp)",
        "ld s8, 72(sp)",
        "ld s9, 80(sp)",
        "ld s10, 88(sp)",
        "ld s11, 96(sp)",
        "fld fs0, 104(sp)",
        "fld fs1, 112(sp)",
        "fld fs2, 120(sp)",
        "fld fs3, 128(sp)",
        "fld fs4, 136(sp)",
        "fld fs5, 144(sp)",
        "fld fs6, 152(sp)",
        "fld fs7, 160(sp)",
        "fld fs8, 168(sp)",
        "fld fs9, 176(sp)",
        "fld fs10, 184(sp)",
        "fld fs11, 192(sp)",
        "addi sp, sp, 208",
        "ret",
    )
}

/// Der erste "Rücksprung" einer neuen Aufgabe landet hier. In s0 steht der
/// Parameter, den [`prepare`] abgelegt hat.
#[unsafe(naked)]
unsafe extern "C" fn trampoline() -> ! {
    naked_asm!("mv a0, s0", "call {entry}", "unimp", entry = sym crate::task::entry)
}

/// Bereitet einen frischen Stack so vor, dass [`switch`] zu ihm wechseln
/// kann. Beim ersten Wechsel wird `crate::task::entry(argument)` aufgerufen.
pub fn prepare(stack_top: u64, argument: u64) -> u64 {
    let sp = (stack_top & !0xF) - FRAME;
    unsafe {
        core::ptr::write_bytes(sp as *mut u8, 0, FRAME as usize);
        (sp as *mut u64).write(trampoline as *const () as u64); // ra
        ((sp + 8) as *mut u64).write(argument); // s0
    }
    sp
}
