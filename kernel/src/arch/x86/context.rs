//! Kontextwechsel: von einer Aufgabe (Task) zur nächsten springen.
//!
//! Jede Aufgabe hat ihren eigenen Stack. Um zu wechseln, legt [`switch`] die
//! Register, die eine Funktion laut C-Aufrufkonvention erhalten muss (rbx,
//! rbp, r12–r15), auf den alten Stack, merkt sich dessen Stackzeiger und lädt
//! den Stackzeiger der neuen Aufgabe. Das `ret` am Ende springt dann dorthin,
//! wo die neue Aufgabe zuletzt selbst `switch` aufgerufen hat.
//!
//! Alle anderen Register hat der Aufrufer schon gesichert – im Fall des
//! Timer-Interrupts der Interrupt-Handler. Das gilt auch für die
//! SSE-Register xmm0–xmm15: Laut Aufrufkonvention darf jede Funktion sie
//! verändern, also sichert sie ein freiwilliger Wechsel nie, und ein
//! Interrupt-Handler (`extern "x86-interrupt"`) sichert sie alle selbst.
//! Das Steuerregister MXCSR ändert im Kernel niemand.

use core::arch::naked_asm;

/// Wechselt den Stack: speichert den aktuellen Stackzeiger nach `*old` und
/// macht mit dem Stack `new` weiter. Sobald der alte Stack fertig gesichert
/// ist, wird `*saved` auf 0 gesetzt; erst dann darf eine andere CPU die alte
/// Aufgabe fortsetzen. Kehrt erst zurück, wenn jemand wieder zu dieser
/// Aufgabe wechselt. Muss mit ausgeschalteten Interrupts laufen.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(old: *mut u64, new: u64, saved: *mut u8) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        // Ab hier fasst diese CPU den alten Stack nicht mehr an.
        "mov byte ptr [rdx], 0",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Der erste "Rücksprung" einer neuen Aufgabe landet hier. In r12 steht der
/// Parameter, den [`prepare`] abgelegt hat.
#[unsafe(naked)]
unsafe extern "C" fn trampoline() -> ! {
    naked_asm!("mov rdi, r12", "call {entry}", "ud2", entry = sym crate::task::entry)
}

/// Bereitet einen frischen Stack so vor, dass [`switch`] zu ihm wechseln
/// kann, als hätte die Aufgabe selbst gewechselt. Beim ersten Wechsel wird
/// `crate::task::entry(argument)` aufgerufen. Gibt den Stackzeiger zurück.
pub fn prepare(stack_top: u64, argument: u64) -> u64 {
    // Nach den sechs `pop` und dem `ret` muss der Stack auf 16 Bytes
    // ausgerichtet sein, wie es die Aufrufkonvention verlangt.
    let top = (stack_top & !0xF) - 16;
    let rsp = top - 7 * 8;
    let slots = [
        0,                              // r15
        0,                              // r14
        0,                              // r13
        argument,                       // r12
        0,                              // rbx
        0,                              // rbp
        trampoline as *const () as u64, // Rücksprungadresse
    ];
    for (i, value) in slots.iter().enumerate() {
        unsafe { ((rsp + i as u64 * 8) as *mut u64).write(*value) };
    }
    rsp
}
