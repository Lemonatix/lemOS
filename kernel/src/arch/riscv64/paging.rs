//! Seitentabellen auf RISC-V (Sv39, Sv48 oder Sv57).
//!
//! Limine hat die Seitentabellen eingerichtet und ihre Art in `satp`
//! eingetragen: Sv39 hat 3 Ebenen, Sv48 4 und Sv57 5. Jede Tabelle hat 512
//! Einträge zu 8 Bytes. Ein Eintrag ist ein Blatt (zeigt auf Speicher),
//! sobald eines der Bits R, W oder X gesetzt ist, sonst zeigt er auf die
//! nächste Tabelle. Die physischen Rahmen für neue Tabellen kommen aus
//! [`crate::frames`]; beschrieben werden sie über die HHDM.

use core::arch::asm;

use spin::Mutex;

use crate::frames::{self, FRAME_SIZE};

const VALID: u64 = 1 << 0;
const READ: u64 = 1 << 1;
const WRITE: u64 = 1 << 2;
const EXECUTE: u64 = 1 << 3;
const GLOBAL: u64 = 1 << 5;
const ACCESSED: u64 = 1 << 6;
const DIRTY: u64 = 1 << 7;

/// Daten: lesen und schreiben, nicht ausführen. A und D setzen wir gleich,
/// sonst gäbe es bei manchen CPUs beim ersten Zugriff einen Page Fault.
const DATA: u64 = VALID | READ | WRITE | GLOBAL | ACCESSED | DIRTY;

struct Paging {
    hhdm_offset: u64,
    root: u64,
    levels: usize,
}

static PAGING: Mutex<Option<Paging>> = Mutex::new(None);

pub fn init(hhdm_offset: u64) {
    let satp: u64;
    unsafe { asm!("csrr {}, satp", out(reg) satp) };
    let levels = match satp >> 60 {
        8 => 3,
        9 => 4,
        10 => 5,
        mode => panic!("unbekannte Paging-Art in satp: {mode}"),
    };
    let root = (satp & ((1 << 44) - 1)) * FRAME_SIZE;
    *PAGING.lock() = Some(Paging {
        hhdm_offset,
        root,
        levels,
    });
}

fn with<R>(f: impl FnOnce(&mut Paging) -> R) -> R {
    super::without_interrupts(|| {
        let mut guard = PAGING.lock();
        f(guard.as_mut().expect("paging::init wurde nicht aufgerufen"))
    })
}

impl Paging {
    fn table(&self, physical: u64) -> *mut u64 {
        (self.hhdm_offset + physical) as *mut u64
    }

    /// Der Eintrag auf Ebene 0 für `virt`. Mit `create` werden fehlende
    /// Tabellen angelegt. `None`, wenn die Adresse schon von einem großen
    /// Blatt weiter oben abgedeckt ist oder eine Tabelle fehlt.
    fn entry(&mut self, virt: u64, create: bool) -> Option<*mut u64> {
        let mut table = self.root;
        for level in (1..self.levels).rev() {
            let index = (virt >> (12 + 9 * level)) & 0x1FF;
            let entry = unsafe { self.table(table).add(index as usize) };
            let value = unsafe { entry.read_volatile() };
            if value & VALID == 0 {
                if !create {
                    return None;
                }
                let frame = frames::alloc().expect("Kein Speicher fuer Seitentabellen");
                unsafe { core::ptr::write_bytes(self.table(frame), 0, 512) };
                unsafe { entry.write_volatile((frame / FRAME_SIZE) << 10 | VALID) };
                table = frame;
            } else if value & (READ | WRITE | EXECUTE) != 0 {
                return None;
            } else {
                table = (value >> 10) * FRAME_SIZE;
            }
        }
        let index = (virt >> 12) & 0x1FF;
        Some(unsafe { self.table(table).add(index as usize) })
    }

    /// Ob `virt` eingeblendet ist (auch über ein großes Blatt).
    fn is_mapped(&self, virt: u64) -> bool {
        let mut table = self.root;
        for level in (0..self.levels).rev() {
            let index = (virt >> (12 + 9 * level)) & 0x1FF;
            let value = unsafe { self.table(table).add(index as usize).read_volatile() };
            if value & VALID == 0 {
                return false;
            }
            if value & (READ | WRITE | EXECUTE) != 0 {
                return true;
            }
            table = (value >> 10) * FRAME_SIZE;
        }
        false
    }

    fn map(&mut self, virt: u64, physical: u64, flags: u64) {
        let entry = self
            .entry(virt, true)
            .expect("Adresse liegt schon in einer grossen Seite");
        unsafe { entry.write_volatile((physical / FRAME_SIZE) << 10 | flags) };
        flush(virt);
    }
}

fn flush(virt: u64) {
    unsafe { asm!("sfence.vma {}, zero", in(reg) virt) };
}

fn map_in_hhdm(physical: u64, size: u64) -> *mut u8 {
    with(|paging| {
        let first = physical / FRAME_SIZE;
        let last = (physical + size.max(1) - 1) / FRAME_SIZE;
        for frame in first..=last {
            let virt = paging.hhdm_offset + frame * FRAME_SIZE;
            if !paging.is_mapped(virt) {
                paging.map(virt, frame * FRAME_SIZE, DATA);
            }
        }
        (paging.hhdm_offset + physical) as *mut u8
    })
}

/// Blendet Geräte-Register ein. (Eigene Speicherattribute für Geräte gibt
/// es erst mit der Erweiterung Svpbmt; QEMU braucht sie nicht.)
#[allow(dead_code)]
pub fn map_mmio(physical: u64, size: u64) -> *mut u8 {
    map_in_hhdm(physical, size)
}

/// Blendet normalen physischen Speicher ein.
#[allow(dead_code)]
pub fn map_physical(physical: u64, size: u64) -> *const u8 {
    map_in_hhdm(physical, size)
}

/// Blendet ab `start` neuen, beschreibbaren Arbeitsspeicher ein.
pub fn map_memory(start: u64, size: u64) {
    with(|paging| {
        let mut virt = start & !(FRAME_SIZE - 1);
        while virt < start + size {
            let frame = frames::alloc().expect("Kein freier Arbeitsspeicher mehr");
            paging.map(virt, frame, DATA);
            virt += FRAME_SIZE;
        }
    });
}

/// Nimmt die Seiten ab `start` wieder heraus und gibt ihre Rahmen frei.
pub fn unmap_memory(start: u64, size: u64) {
    with(|paging| {
        let mut virt = start & !(FRAME_SIZE - 1);
        while virt < start + size {
            if let Some(entry) = paging.entry(virt, false) {
                let value = unsafe { entry.read_volatile() };
                if value & VALID != 0 {
                    unsafe { entry.write_volatile(0) };
                    flush(virt);
                    frames::free((value >> 10) * FRAME_SIZE);
                }
            }
            virt += FRAME_SIZE;
        }
    });
}
