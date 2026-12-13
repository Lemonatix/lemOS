//! Seitentabellen auf ARM64 (4-KiB-Seiten, 4 Ebenen, 48-Bit-Adressen).
//!
//! ARM hat zwei Wurzeln: `TTBR1_EL1` für die obere Hälfte des Adressraums
//! (Kernel, HHDM) und `TTBR0_EL1` für die untere (bei uns Heap und
//! Task-Stacks). Limine hat beide eingerichtet. Ein Eintrag mit den Bits
//! `0b11` auf Ebene 0–2 zeigt auf die nächste Tabelle, `0b01` ist ein großer
//! Block, `0b11` auf Ebene 3 eine 4-KiB-Seite. Welche Speicherart (normal
//! oder Gerät) eine Seite hat, steht als Index in das Register `MAIR_EL1`.

use core::arch::asm;

use spin::Mutex;

use crate::frames::{self, FRAME_SIZE};

const VALID: u64 = 1 << 0;
const TABLE_OR_PAGE: u64 = 1 << 1;
/// Inner Shareable: alle CPUs sehen dieselben Daten.
const INNER_SHAREABLE: u64 = 0b11 << 8;
/// Access Flag, sonst gibt es beim ersten Zugriff einen Fehler.
const ACCESSED: u64 = 1 << 10;
/// Weder im Kernel (PXN) noch im Userspace (UXN) ausführbar.
const NO_EXECUTE: u64 = (1 << 53) | (1 << 54);
const ADDRESS_MASK: u64 = 0x0000_FFFF_FFFF_F000;

struct Paging {
    hhdm_offset: u64,
    low_root: u64,
    high_root: u64,
    /// Index in MAIR_EL1 für normalen Speicher und für Geräte-Register.
    normal: u64,
    device: u64,
}

static PAGING: Mutex<Option<Paging>> = Mutex::new(None);

pub fn init(hhdm_offset: u64) {
    let (ttbr0, ttbr1, mair): (u64, u64, u64);
    unsafe {
        asm!("mrs {}, ttbr0_el1", out(reg) ttbr0);
        asm!("mrs {}, ttbr1_el1", out(reg) ttbr1);
        asm!("mrs {}, mair_el1", out(reg) mair);
    }
    // Die Einträge in MAIR suchen, die Limine angelegt hat: 0xFF ist
    // normaler Speicher mit Cache, 0x00 ein Gerät (nGnRnE).
    let find = |wanted: u64| (0..8).find(|i| (mair >> (i * 8)) & 0xFF == wanted);
    // Die untere Hälfte (TTBR0) braucht eine eigene Wurzel, falls Limine
    // sie nicht benutzt oder abgeschaltet hat (TCR_EL1.EPD0).
    let mut ttbr0 = ttbr0;
    let tcr: u64;
    unsafe { asm!("mrs {}, tcr_el1", out(reg) tcr) };
    const EPD0: u64 = 1 << 7;
    if ttbr0 & ADDRESS_MASK == 0 || tcr & EPD0 != 0 {
        let root = frames::alloc().expect("Kein Speicher fuer Seitentabellen");
        unsafe {
            core::ptr::write_bytes((hhdm_offset + root) as *mut u8, 0, FRAME_SIZE as usize);
            asm!(
                "msr ttbr0_el1, {root}",
                "msr tcr_el1, {tcr}",
                "isb",
                "tlbi vmalle1is",
                "dsb ish",
                "isb",
                root = in(reg) root,
                tcr = in(reg) tcr & !EPD0,
            );
        }
        ttbr0 = root;
    }
    let normal = find(0xFF).expect("MAIR_EL1 hat keinen Eintrag fuer normalen Speicher");
    let device = find(0x00).unwrap_or(normal);
    *PAGING.lock() = Some(Paging {
        hhdm_offset,
        low_root: ttbr0 & ADDRESS_MASK,
        high_root: ttbr1 & ADDRESS_MASK,
        normal,
        device,
    });
    super::uart::init();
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

    fn root(&self, virt: u64) -> u64 {
        if virt >> 63 == 1 {
            self.high_root
        } else {
            self.low_root
        }
    }

    /// Der Eintrag auf Ebene 3 für `virt`, fehlende Tabellen werden mit
    /// `create` angelegt. `None` bei einem großen Block weiter oben.
    fn entry(&mut self, virt: u64, create: bool) -> Option<*mut u64> {
        let mut table = self.root(virt);
        for level in 0..3 {
            let index = (virt >> (39 - 9 * level)) & 0x1FF;
            let entry = unsafe { self.table(table).add(index as usize) };
            let value = unsafe { entry.read_volatile() };
            if value & VALID == 0 {
                if !create {
                    return None;
                }
                let frame = frames::alloc().expect("Kein Speicher fuer Seitentabellen");
                unsafe { core::ptr::write_bytes(self.table(frame), 0, 512) };
                unsafe { entry.write_volatile(frame | VALID | TABLE_OR_PAGE) };
                table = frame;
            } else if value & TABLE_OR_PAGE == 0 {
                return None;
            } else {
                table = value & ADDRESS_MASK;
            }
        }
        let index = (virt >> 12) & 0x1FF;
        Some(unsafe { self.table(table).add(index as usize) })
    }

    fn is_mapped(&self, virt: u64) -> bool {
        let mut table = self.root(virt);
        for level in 0..4 {
            let index = (virt >> (39 - 9 * level)) & 0x1FF;
            let value = unsafe { self.table(table).add(index as usize).read_volatile() };
            if value & VALID == 0 {
                return false;
            }
            if level == 3 || value & TABLE_OR_PAGE == 0 {
                return true;
            }
            table = value & ADDRESS_MASK;
        }
        false
    }

    fn map(&mut self, virt: u64, physical: u64, device: bool) {
        let attr = if device { self.device } else { self.normal };
        let flags =
            VALID | TABLE_OR_PAGE | (attr << 2) | INNER_SHAREABLE | ACCESSED | NO_EXECUTE;
        let entry = self
            .entry(virt, true)
            .expect("Adresse liegt schon in einem grossen Block");
        unsafe { entry.write_volatile((physical & ADDRESS_MASK) | flags) };
        flush(virt);
    }
}

fn flush(virt: u64) {
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vaae1is, {}",
            "dsb ish",
            "isb",
            in(reg) (virt >> 12) & ((1 << 44) - 1),
        );
    }
}

fn map_in_hhdm(physical: u64, size: u64, device: bool) -> *mut u8 {
    with(|paging| {
        let first = physical / FRAME_SIZE;
        let last = (physical + size.max(1) - 1) / FRAME_SIZE;
        for frame in first..=last {
            let virt = paging.hhdm_offset + frame * FRAME_SIZE;
            if !paging.is_mapped(virt) {
                paging.map(virt, frame * FRAME_SIZE, device);
            }
        }
        (paging.hhdm_offset + physical) as *mut u8
    })
}

/// Blendet Geräte-Register ein (Speicherart "Device", ohne Cache).
pub fn map_mmio(physical: u64, size: u64) -> *mut u8 {
    map_in_hhdm(physical, size, true)
}

/// Blendet normalen physischen Speicher ein.
#[allow(dead_code)]
pub fn map_physical(physical: u64, size: u64) -> *const u8 {
    map_in_hhdm(physical, size, false)
}

/// Blendet ab `start` neuen, beschreibbaren Arbeitsspeicher ein.
pub fn map_memory(start: u64, size: u64) {
    with(|paging| {
        let mut virt = start & !(FRAME_SIZE - 1);
        while virt < start + size {
            let frame = frames::alloc().expect("Kein freier Arbeitsspeicher mehr");
            paging.map(virt, frame, false);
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
                    frames::free(value & ADDRESS_MASK);
                }
            }
            virt += FRAME_SIZE;
        }
    });
}
