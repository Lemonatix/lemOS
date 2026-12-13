//! PL011: die serielle Schnittstelle der ARM-Maschine `virt` in QEMU.
//!
//! Ihre Register liegen als MMIO bei 0x0900_0000 und sind erst nach dem
//! Einrichten der Seitentabellen erreichbar. Bis dahin sammelt [`write`]
//! die Ausgabe in einem Puffer und gibt sie danach aus, so geht keine
//! Startmeldung verloren.

use core::sync::atomic::{AtomicPtr, Ordering};

use spin::Mutex;

/// Physische Adresse des PL011 auf QEMU `virt` (später aus dem Device Tree).
const PL011: u64 = 0x0900_0000;
const DATA: usize = 0x00;
const FLAGS: usize = 0x18;
const FLAG_RX_EMPTY: u32 = 1 << 4;
const FLAG_TX_FULL: u32 = 1 << 5;

static BASE: AtomicPtr<u32> = AtomicPtr::new(core::ptr::null_mut());

struct Early {
    bytes: [u8; 4096],
    len: usize,
}

static EARLY: Mutex<Early> = Mutex::new(Early {
    bytes: [0; 4096],
    len: 0,
});

fn read(register: usize) -> u32 {
    let base = BASE.load(Ordering::Relaxed);
    unsafe { base.byte_add(register).read_volatile() }
}

fn write_register(register: usize, value: u32) {
    let base = BASE.load(Ordering::Relaxed);
    unsafe { base.byte_add(register).write_volatile(value) };
}

fn put(byte: u8) {
    while read(FLAGS) & FLAG_TX_FULL != 0 {}
    write_register(DATA, u32::from(byte));
}

/// Blendet die Register ein und gibt aus, was bis dahin gepuffert wurde.
pub fn init() {
    BASE.store(super::paging::map_mmio(PL011, 4096).cast(), Ordering::Release);
    let early = EARLY.lock();
    for &byte in &early.bytes[..early.len] {
        put(byte);
    }
}

pub fn write_byte(byte: u8) {
    if BASE.load(Ordering::Acquire).is_null() {
        let mut early = EARLY.lock();
        if early.len < early.bytes.len() {
            let len = early.len;
            early.bytes[len] = byte;
            early.len += 1;
        }
        return;
    }
    put(byte);
}

/// Ein Zeichen, falls eines angekommen ist.
pub fn read_byte() -> Option<u8> {
    if BASE.load(Ordering::Acquire).is_null() || read(FLAGS) & FLAG_RX_EMPTY != 0 {
        return None;
    }
    Some(read(DATA) as u8)
}
