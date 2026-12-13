//! Die Architektur-Schicht: alles, was von der CPU-Familie abhängt.
//!
//! Wie in Linux (`arch/x86`, `arch/arm64`, `arch/riscv`) steckt hier jeder
//! Code, der Assembler, CPU-Register, Seitentabellen oder Interrupt-Controller
//! kennt. Der restliche Kernel (Shell, Scheduler, Speicherverwaltung,
//! Quanten-Subsystem) benutzt nur die Funktionen unten und läuft dadurch
//! später auch auf ARM (aarch64) und RISC-V (riscv64).
//!
//! Jede Architektur muss liefern:
//!
//! | Funktion                         | Bedeutung                                          |
//! |----------------------------------|----------------------------------------------------|
//! | `early_init()`                   | serielle Ausgabe, so früh wie möglich              |
//! | `init(&BootInfo)`                | Tabellen, Interrupt-Controller, Timer              |
//! | `enable_interrupts()` / `disable_interrupts()` / `without_interrupts(f)` |   |
//! | `wait_for_interrupt()`           | schlafen bis zum nächsten Interrupt                |
//! | `halt() -> !`                    | für immer anhalten                                 |
//! | `reboot() -> !`                  | neu starten                                        |
//! | `timestamp()`                    | schneller Zykluszähler (z. B. für Zufall)          |
//! | `serial_write(&str)`             | Text auf die serielle Schnittstelle                |
//! | `paging::{map_memory, map_mmio, map_physical}` | Seitentabellen                       |
//! | `context::{Context, switch, prepare}` | Kontextwechsel für den Scheduler              |
//! | `cpu_count()` / `cpus_online()`  | CPUs laut Firmware / davon gestartet              |
//! | `cpu_index()`                    | Nummer der CPU, auf der der Code läuft (0 = erste) |
//! | `start_secondary_cpus(mp)`       | weitere CPUs starten (SMP)                         |
//! | `NAME`                           | Name der Architektur                               |
//!
//! Ein Quantenprozessor (QPU) ist dagegen keine eigene Architektur, auf der
//! der Kernel läuft, sondern ein Gerät, das der Kernel verwaltet – genau wie
//! eine GPU. Siehe [`crate::qpu`] und `docs/architektur.md`.

#[cfg(target_arch = "x86_64")]
mod x86;
#[cfg(target_arch = "x86_64")]
pub use x86::*;

#[cfg(target_arch = "riscv64")]
mod riscv64;
#[cfg(target_arch = "riscv64")]
pub use riscv64::*;

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "aarch64")]
pub use aarch64::*;

#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "riscv64",
    target_arch = "aarch64"
)))]
compile_error!("lemOS laeuft auf x86_64, riscv64 und aarch64.");

/// Was der Bootloader dem Kernel über die Maschine verrät, unabhängig davon,
/// welcher Bootloader und welche Architektur es ist.
pub struct BootInfo {
    /// Ab dieser virtuellen Adresse ist der physische Speicher eingeblendet.
    pub hhdm_offset: u64,
    /// Physische Adresse der ACPI-Tabellen (RSDP), falls vorhanden.
    /// Bisher liest nur x86_64 ACPI; RISC-V und ARM nehmen später den Device Tree.
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    pub rsdp: Option<u64>,
}
