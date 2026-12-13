//! SBI: die Schnittstelle zur Firmware (OpenSBI) unter dem Kernel.
//!
//! Auf RISC-V läuft der Kernel im Supervisor-Modus. Darunter, im
//! Machine-Modus, liegt die Firmware. Einige Dinge erledigt sie für uns,
//! ähnlich wie ein BIOS: Zeichen ausgeben und lesen, den Timer stellen, den
//! Rechner neu starten. Man ruft sie mit `ecall` auf, in a7 steht die
//! Erweiterung (EID), in a6 die Funktion (FID).

use core::arch::asm;

fn call(eid: usize, fid: usize, arg0: usize, arg1: usize) -> (isize, usize) {
    let (error, value);
    unsafe {
        asm!(
            "ecall",
            inlateout("a0") arg0 => error,
            inlateout("a1") arg1 => value,
            in("a6") fid,
            in("a7") eid,
            options(nostack),
        );
    }
    (error, value)
}

/// Erweiterung "Debug Console" (DBCN): ein Byte ausgeben.
const DBCN: usize = 0x4442_434E;
/// Erweiterung "Timer" (TIME).
const TIME: usize = 0x5449_4D45;
/// Erweiterung "System Reset" (SRST).
const SRST: usize = 0x5352_5354;
/// Alte Konsolenfunktionen (v0.1), die OpenSBI weiter anbietet.
const LEGACY_CONSOLE_PUTCHAR: usize = 0x01;
const LEGACY_CONSOLE_GETCHAR: usize = 0x02;

pub fn put_byte(byte: u8) {
    let (error, _) = call(DBCN, 2, byte as usize, 0);
    if error != 0 {
        call(LEGACY_CONSOLE_PUTCHAR, 0, byte as usize, 0);
    }
}

/// Ein Zeichen von der Konsole, falls eines da ist.
pub fn get_byte() -> Option<u8> {
    let (value, _) = call(LEGACY_CONSOLE_GETCHAR, 0, 0, 0);
    (value >= 0).then_some(value as u8)
}

/// Stellt den Timer: Wenn die Zeit `time` erreicht, kommt ein Interrupt.
pub fn set_timer(time: u64) {
    call(TIME, 0, time as usize, 0);
}

/// Kaltstart des ganzen Systems.
pub fn reboot() {
    call(SRST, 0, 1, 0);
}
