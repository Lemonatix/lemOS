//! Interrupt-Controller: Local APIC, I/O APIC und der alte 8259-PIC.
//!
//! Jede CPU hat einen eigenen Local APIC mit einem eingebauten Timer. Geräte
//! wie die Tastatur melden sich beim I/O APIC, der den Interrupt an eine CPU
//! weiterleitet. So arbeiten alle PCs seit etwa 2000, und nur so lassen sich
//! später mehrere CPUs (SMP) mit Interrupts versorgen.
//!
//! Der 8259-PIC aus den 1980ern wird nur noch umgelegt und stummgeschaltet.
//! Fehlt die ACPI-Tabelle MADT, bleibt er als Notlösung im Einsatz.

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::instructions::port::Port;
use x86_64::registers::model_specific::Msr;

use super::acpi::Madt;
use super::idt::{KEYBOARD_VECTOR, SPURIOUS_VECTOR, TIMER_VECTOR};
use super::paging::map_mmio;
use crate::time::TIMER_HZ;

const PIC_1_OFFSET: u8 = TIMER_VECTOR;
const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

static PICS: Mutex<ChainedPics> =
    Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

/// Grundfrequenz des PIT (Programmable Interval Timer) in Hertz.
const PIT_FREQUENCY: u32 = 1_193_182;

// Register des Local APIC (Abstand zur Basisadresse).
const LAPIC_ID: usize = 0x20;
const LAPIC_EOI: usize = 0xB0;
const LAPIC_SPURIOUS: usize = 0xF0;
const LAPIC_LVT_TIMER: usize = 0x320;
const LAPIC_LVT_LINT0: usize = 0x350;
const LAPIC_LVT_LINT1: usize = 0x360;
const LAPIC_TIMER_INITIAL: usize = 0x380;
const LAPIC_TIMER_CURRENT: usize = 0x390;
const LAPIC_TIMER_DIVIDE: usize = 0x3E0;

const APIC_SOFTWARE_ENABLE: u32 = 1 << 8;
const LVT_MASKED: u32 = 1 << 16;
const LVT_PERIODIC: u32 = 1 << 17;
const DELIVERY_EXTINT: u32 = 0b111 << 8;
const DELIVERY_NMI: u32 = 0b100 << 8;

static LAPIC: AtomicPtr<u32> = AtomicPtr::new(core::ptr::null_mut());
/// Startwert des Local-APIC-Timers für einen Tick, gemessen auf der ersten CPU.
static TICKS_PER_PERIOD: AtomicU32 = AtomicU32::new(0);
/// true, wenn Timer und Tastatur über den APIC laufen (sonst über den PIC).
static APIC_MODE: AtomicBool = AtomicBool::new(false);

fn lapic_write(register: usize, value: u32) {
    let base = LAPIC.load(Ordering::Relaxed);
    unsafe { base.byte_add(register).write_volatile(value) };
}

fn lapic_read(register: usize) -> u32 {
    let base = LAPIC.load(Ordering::Relaxed);
    unsafe { base.byte_add(register).read_volatile() }
}

pub fn init(madt: Option<&Madt>) {
    // Den Local APIC einschalten. Limine lässt ihn ausgeschaltet zurück.
    let physical = madt.map_or_else(
        || unsafe { Msr::new(0x1B).read() } & 0x000F_FFFF_FFFF_F000,
        |m| m.local_apic,
    );
    LAPIC.store(map_mmio(physical, 4096).cast(), Ordering::Relaxed);
    lapic_write(
        LAPIC_SPURIOUS,
        APIC_SOFTWARE_ENABLE | u32::from(SPURIOUS_VECTOR),
    );
    lapic_write(LAPIC_LVT_LINT1, DELIVERY_NMI);

    // Den PIC hinter die CPU-Ausnahmen legen, sonst sähen seine Interrupts
    // wie Ausnahmen aus.
    unsafe { PICS.lock().initialize() };

    match madt.and_then(|m| m.io_apic.map(|io| (m, io))) {
        Some((madt, io)) => {
            // Moderner Weg: PIC stumm, Tastatur über den I/O APIC,
            // Timer aus dem Local APIC.
            unsafe { PICS.lock().write_masks(0xFF, 0xFF) };
            lapic_write(LAPIC_LVT_LINT0, LVT_MASKED);
            let ioapic = IoApic(map_mmio(io.address, 4096).cast());
            let keyboard = madt.overrides[1];
            let gsi = keyboard.map_or(1, |o| o.gsi);
            ioapic.route(
                gsi - io.gsi_base,
                KEYBOARD_VECTOR,
                lapic_read(LAPIC_ID) >> 24,
                keyboard.is_some_and(|o| o.active_low),
                keyboard.is_some_and(|o| o.level_triggered),
            );
            start_lapic_timer();
            APIC_MODE.store(true, Ordering::Relaxed);
        }
        None => {
            // Notlösung ohne ACPI: PIC und PIT wie früher, durchgereicht
            // über LINT0 des Local APIC ("Virtual Wire Mode").
            lapic_write(LAPIC_LVT_LINT0, DELIVERY_EXTINT);
            unsafe { PICS.lock().write_masks(0b1111_1100, 0xFF) };
            start_pit(TIMER_HZ);
        }
    }
}

/// Schaltet den Local APIC der CPU ein, auf der dieser Code läuft. Für
/// weitere CPUs: Jede hat ihren eigenen Local APIC, erreichbar unter
/// derselben Adresse. Timer und Geräte-Interrupts bekommt sie noch keine.
pub fn init_ap() {
    lapic_write(
        LAPIC_SPURIOUS,
        APIC_SOFTWARE_ENABLE | u32::from(SPURIOUS_VECTOR),
    );
    lapic_write(LAPIC_LVT_TIMER, LVT_MASKED);
    lapic_write(LAPIC_LVT_LINT0, LVT_MASKED);
    lapic_write(LAPIC_LVT_LINT1, DELIVERY_NMI);
}

/// Beschreibung für die Shell.
pub fn description() -> &'static str {
    if APIC_MODE.load(Ordering::Relaxed) {
        "Local APIC timer + I/O APIC"
    } else {
        "8259 PIC + PIT (fallback)"
    }
}

/// Meldet dem Interrupt-Controller, dass der Interrupt behandelt ist.
pub fn end_of_interrupt(vector: u8) {
    if APIC_MODE.load(Ordering::Relaxed) {
        lapic_write(LAPIC_EOI, 0);
    } else {
        unsafe { PICS.lock().notify_end_of_interrupt(vector) };
    }
}

/// Misst, wie schnell der Local-APIC-Timer zählt, und startet ihn dann
/// periodisch mit `TIMER_HZ`. Als Stoppuhr dient Kanal 2 des PIT, dessen
/// Frequenz auf jedem PC gleich ist.
fn start_lapic_timer() {
    const CALIBRATION_MS: u32 = 10;
    lapic_write(LAPIC_TIMER_DIVIDE, 0b0011); // durch 16 teilen
    lapic_write(LAPIC_LVT_TIMER, LVT_MASKED);

    let count = PIT_FREQUENCY / (1000 / CALIBRATION_MS);
    unsafe {
        let mut gate = Port::<u8>::new(0x61);
        let mut command = Port::<u8>::new(0x43);
        let mut channel2 = Port::<u8>::new(0x42);
        // Kanal 2 an, Lautsprecher aus.
        let value = gate.read();
        gate.write((value & !0b10) | 0b01);
        // Kanal 2, Low- dann High-Byte, Modus 0 (einmal herunterzählen).
        command.write(0b1011_0000);
        channel2.write(count as u8);
        channel2.write((count >> 8) as u8);
        // Gate kurz aus und wieder an, damit der Zähler startet.
        let value = gate.read();
        gate.write(value & !0b01);
        gate.write(value | 0b01);

        lapic_write(LAPIC_TIMER_INITIAL, u32::MAX);
        // Bit 5 geht auf 1, sobald der PIT bei 0 angekommen ist.
        while gate.read() & 0b10_0000 == 0 {}
    }
    let elapsed = u32::MAX - lapic_read(LAPIC_TIMER_CURRENT);
    lapic_write(LAPIC_TIMER_INITIAL, 0);

    let per_tick = (elapsed / CALIBRATION_MS * 1000 / TIMER_HZ).max(1);
    TICKS_PER_PERIOD.store(per_tick, Ordering::Relaxed);
    start_periodic(per_tick);
}

fn start_periodic(count: u32) {
    lapic_write(LAPIC_TIMER_DIVIDE, 0b0011); // durch 16 teilen
    lapic_write(LAPIC_LVT_TIMER, LVT_PERIODIC | u32::from(TIMER_VECTOR));
    lapic_write(LAPIC_TIMER_INITIAL, count);
}

/// Die ID des Local APIC der CPU, auf der dieser Code läuft.
pub fn lapic_id() -> u32 {
    if LAPIC.load(Ordering::Relaxed).is_null() {
        return 0;
    }
    lapic_read(LAPIC_ID) >> 24
}

/// Startet den Timer einer weiteren CPU mit dem Wert, den die erste CPU
/// gemessen hat. Alle Local APICs zählen gleich schnell.
pub fn start_timer_ap() {
    let count = TICKS_PER_PERIOD.load(Ordering::Relaxed);
    if APIC_MODE.load(Ordering::Relaxed) && count > 0 {
        start_periodic(count);
    }
}

/// Stellt den PIT so ein, dass er `hz`-mal pro Sekunde auslöst.
fn start_pit(hz: u32) {
    let divisor = (PIT_FREQUENCY / hz) as u16;
    unsafe {
        // Kanal 0, erst Low- dann High-Byte, Modus 3 (Rechteckwelle).
        Port::<u8>::new(0x43).write(0x36);
        let mut data = Port::<u8>::new(0x40);
        data.write(divisor as u8);
        data.write((divisor >> 8) as u8);
    }
}

/// Der I/O APIC hat nur zwei Register: eines wählt aus, das andere liest
/// und schreibt.
struct IoApic(*mut u32);

impl IoApic {
    fn write(&self, register: u32, value: u32) {
        unsafe {
            self.0.write_volatile(register);
            self.0.byte_add(0x10).write_volatile(value);
        }
    }

    /// Leitet Eingang `pin` als `vector` an die CPU mit APIC-ID `cpu` weiter.
    fn route(&self, pin: u32, vector: u8, cpu: u32, active_low: bool, level: bool) {
        let mut low = u32::from(vector);
        if active_low {
            low |= 1 << 13;
        }
        if level {
            low |= 1 << 15;
        }
        let register = 0x10 + pin * 2;
        self.write(register + 1, cpu << 24);
        self.write(register, low);
    }
}
