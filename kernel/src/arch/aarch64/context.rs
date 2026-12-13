//! Kontextwechsel auf ARM64.
//!
//! Wie auf den anderen Architekturen: [`switch`] sichert die Register, die
//! eine Funktion laut Aufrufkonvention erhalten muss (x19–x30 und die
//! unteren Hälften von v8–v15, also d8–d15), merkt sich den Stackzeiger und
//! lädt den der neuen Aufgabe. Alles andere sichert der Aufrufer, beim
//! Timer-Interrupt der Rahmen in [`super::trap`].

use core::arch::naked_asm;

/// x19–x30 (12 Register) und d8–d15 (8 Register) zu je 8 Bytes.
const FRAME: u64 = 160;

/// Siehe die x86-Version: speichert den Stackzeiger nach `*old`, setzt
/// `*saved` auf 0 und macht mit dem Stack `new` weiter.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(old: *mut u64, new: u64, saved: *mut u8) {
    naked_asm!(
        "sub sp, sp, #160",
        "stp x19, x20, [sp, #0]",
        "stp x21, x22, [sp, #16]",
        "stp x23, x24, [sp, #32]",
        "stp x25, x26, [sp, #48]",
        "stp x27, x28, [sp, #64]",
        "stp x29, x30, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "mov x9, sp",
        "str x9, [x0]",
        // Ab hier fasst diese CPU den alten Stack nicht mehr an.
        "stlrb wzr, [x2]",
        "mov sp, x1",
        "ldp x19, x20, [sp, #0]",
        "ldp x21, x22, [sp, #16]",
        "ldp x23, x24, [sp, #32]",
        "ldp x25, x26, [sp, #48]",
        "ldp x27, x28, [sp, #64]",
        "ldp x29, x30, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "add sp, sp, #160",
        "ret",
    )
}

/// Der erste "Rücksprung" einer neuen Aufgabe landet hier. In x19 steht der
/// Parameter, den [`prepare`] abgelegt hat.
#[unsafe(naked)]
unsafe extern "C" fn trampoline() -> ! {
    naked_asm!("mov x0, x19", "bl {entry}", "brk #1", entry = sym crate::task::entry)
}

/// Bereitet einen frischen Stack so vor, dass [`switch`] zu ihm wechseln
/// kann. Beim ersten Wechsel wird `crate::task::entry(argument)` aufgerufen.
pub fn prepare(stack_top: u64, argument: u64) -> u64 {
    let sp = (stack_top & !0xF) - FRAME;
    unsafe {
        core::ptr::write_bytes(sp as *mut u8, 0, FRAME as usize);
        (sp as *mut u64).write(argument); // x19
        ((sp + 88) as *mut u64).write(trampoline as *const () as u64); // x30
    }
    sp
}
