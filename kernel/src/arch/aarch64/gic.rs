//! GICv2: der Interrupt-Controller der ARM-Maschine `virt` in QEMU.
//!
//! Der Distributor verteilt Interrupts an die CPUs, jede CPU hat dazu eine
//! eigene CPU-Schnittstelle. Wir brauchen bisher nur einen Interrupt: den
//! Timer der CPU (PPI 27, der virtuelle Timer).

use core::sync::atomic::{AtomicPtr, Ordering};

use super::paging::map_mmio;

/// Adressen auf QEMU `virt` (später aus dem Device Tree).
const DISTRIBUTOR: u64 = 0x0800_0000;
const CPU_INTERFACE: u64 = 0x0801_0000;

const GICD_CTLR: usize = 0x000;
const GICD_ISENABLER: usize = 0x100;
const GICD_IPRIORITYR: usize = 0x400;
const GICC_CTLR: usize = 0x000;
const GICC_PMR: usize = 0x004;
const GICC_IAR: usize = 0x00C;
const GICC_EOIR: usize = 0x010;

/// Interrupt-Nummer des virtuellen Timers.
pub const TIMER_IRQ: u32 = 27;
/// So meldet der GIC "kein Interrupt".
pub const SPURIOUS: u32 = 1023;

static GICD: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static GICC: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());

fn write(base: &AtomicPtr<u8>, register: usize, value: u32) {
    let base = base.load(Ordering::Relaxed);
    unsafe { base.add(register).cast::<u32>().write_volatile(value) };
}

fn read(base: &AtomicPtr<u8>, register: usize) -> u32 {
    let base = base.load(Ordering::Relaxed);
    unsafe { base.add(register).cast::<u32>().read_volatile() }
}

pub fn init() {
    GICD.store(map_mmio(DISTRIBUTOR, 0x1_0000), Ordering::Relaxed);
    GICC.store(map_mmio(CPU_INTERFACE, 0x1_0000), Ordering::Relaxed);
    write(&GICD, GICD_CTLR, 1);
    // Priorität des Timers: mittel (kleiner = wichtiger).
    let shift = (TIMER_IRQ % 4) * 8;
    let register = GICD_IPRIORITYR + (TIMER_IRQ as usize / 4) * 4;
    let priority = read(&GICD, register) & !(0xFF << shift);
    write(&GICD, register, priority | (0x80 << shift));
    write(&GICD, GICD_ISENABLER, 1 << TIMER_IRQ);
    // Alle Prioritäten durchlassen und die CPU-Schnittstelle einschalten.
    write(&GICC, GICC_PMR, 0xFF);
    write(&GICC, GICC_CTLR, 1);
}

/// Welcher Interrupt gerade ansteht (bestätigt ihn zugleich).
pub fn acknowledge() -> u32 {
    read(&GICC, GICC_IAR)
}

pub fn end_of_interrupt(iar: u32) {
    write(&GICC, GICC_EOIR, iar);
}
