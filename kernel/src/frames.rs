//! Physischer Speicher: der Buddy-Allocator.
//!
//! Der Arbeitsspeicher ist in Rahmen zu 4 KiB eingeteilt. Wie in Linux
//! verwaltet ein Buddy-Allocator sie in Blöcken von 2^k Rahmen (k = 0 bis
//! [`MAX_ORDER`], also 4 KiB bis 4 MiB). Jeder Block liegt an einer Adresse,
//! die ein Vielfaches seiner Größe ist. Sein „Buddy“ ist der gleich große
//! Nachbar, mit dem zusammen er den nächstgrößeren Block bildet:
//!
//! ```text
//! Ordnung 2: [        16 KiB         ]
//! Ordnung 1: [  8 KiB  ][  8 KiB  ]    ← Buddies
//! Ordnung 0: [4K][4K][4K][4K]
//! ```
//!
//! - **Holen:** Aus der kleinsten Liste nehmen, die einen freien Block hat.
//!   Ist er zu groß, wird er halbiert, und die übrige Hälfte kommt in die
//!   Liste darunter.
//! - **Zurückgeben:** Ist der Buddy auch frei, verschmelzen beide zum
//!   nächstgrößeren Block, und das so lange wie möglich.
//!
//! So bekommt man zusammenhängende Speicherbereiche (für Geräte mit DMA,
//! große Seiten, später Puffer für QPU-Messdaten), und der Speicher zerfällt
//! nicht in Krümel. Beides geht in O(log n).
//!
//! Der Allocator braucht selbst keinen Heap (der Heap baut auf ihm auf): Die
//! freien Blöcke bilden doppelt verkettete Listen, deren Zeiger in den
//! Blöcken selbst stehen (über die Higher-Half Direct Map). Dazu gibt es ein
//! Byte pro Rahmen, das sagt, ob dort ein freier oder belegter Block beginnt
//! und welche Ordnung er hat, wie `struct page` in Linux.
//!
//! Dieser Code kennt keine Seitentabellen und ist deshalb für alle
//! Architekturen gleich.

use limine::memmap::{
    Entry, MEMMAP_ACPI_NVS, MEMMAP_ACPI_RECLAIMABLE, MEMMAP_BOOTLOADER_RECLAIMABLE,
    MEMMAP_EXECUTABLE_AND_MODULES, MEMMAP_FRAMEBUFFER, MEMMAP_USABLE,
};
use spin::Mutex;

pub const FRAME_SIZE: u64 = 4096;

/// Größte Ordnung: Blöcke von 2^10 Rahmen = 4 MiB.
pub const MAX_ORDER: usize = 10;

/// Inhalt des Bytes pro Rahmen.
const NOT_HEAD: u8 = 0;
const FREE_HEAD: u8 = 0x80;
const USED_HEAD: u8 = 0x40;

struct Buddy {
    hhdm: u64,
    /// Ein Byte pro Rahmen: Beginnt hier ein Block, und wenn ja, welcher?
    meta: &'static mut [u8],
    /// Erster freier Block jeder Ordnung (physische Adresse, 0 = keiner).
    heads: [u64; MAX_ORDER + 1],
    /// Freie Blöcke je Ordnung.
    counts: [usize; MAX_ORDER + 1],
    /// Freie Rahmen insgesamt.
    free: usize,
    /// Rahmen, die beim Start als frei gemeldet wurden.
    usable: usize,
}

/// Die Verkettung steht am Anfang jedes freien Blocks.
#[repr(C)]
struct Link {
    next: u64,
    prev: u64,
}

impl Buddy {
    fn link(&self, address: u64) -> &'static mut Link {
        unsafe { &mut *((self.hhdm + address) as *mut Link) }
    }

    fn push(&mut self, frame: usize, order: usize) {
        let address = frame as u64 * FRAME_SIZE;
        let head = self.heads[order];
        *self.link(address) = Link { next: head, prev: 0 };
        if head != 0 {
            self.link(head).prev = address;
        }
        self.heads[order] = address;
        self.meta[frame] = FREE_HEAD | order as u8;
        self.counts[order] += 1;
    }

    fn remove(&mut self, frame: usize, order: usize) {
        let address = frame as u64 * FRAME_SIZE;
        let Link { next, prev } = *self.link(address);
        if prev != 0 {
            self.link(prev).next = next;
        } else {
            self.heads[order] = next;
        }
        if next != 0 {
            self.link(next).prev = prev;
        }
        self.meta[frame] = NOT_HEAD;
        self.counts[order] -= 1;
    }

    fn alloc(&mut self, order: usize) -> Option<usize> {
        let mut k = (order..=MAX_ORDER).find(|&k| self.heads[k] != 0)?;
        let frame = (self.heads[k] / FRAME_SIZE) as usize;
        self.remove(frame, k);
        // Zu groß? Halbieren, die obere Hälfte bleibt frei.
        while k > order {
            k -= 1;
            self.push(frame + (1 << k), k);
        }
        self.meta[frame] = USED_HEAD | order as u8;
        self.free -= 1 << order;
        Some(frame)
    }

    /// Gibt einen Block frei und verschmilzt ihn mit seinen Buddies.
    fn release(&mut self, mut frame: usize, mut order: usize) {
        self.free += 1 << order;
        self.meta[frame] = NOT_HEAD;
        while order < MAX_ORDER {
            let buddy = frame ^ (1 << order);
            if buddy >= self.meta.len() || self.meta[buddy] != FREE_HEAD | order as u8 {
                break;
            }
            self.remove(buddy, order);
            frame = frame.min(buddy);
            order += 1;
        }
        self.push(frame, order);
    }
}

static BUDDY: Mutex<Option<Buddy>> = Mutex::new(None);

/// Wie der physische Speicher laut Bootloader aufgeteilt ist, in Bytes.
#[derive(Clone, Copy, Default)]
pub struct Layout {
    pub usable: u64,
    pub acpi: u64,
    pub bootloader: u64,
    pub kernel: u64,
    pub framebuffer: u64,
}

static LAYOUT: Mutex<Layout> = Mutex::new(Layout {
    usable: 0,
    acpi: 0,
    bootloader: 0,
    kernel: 0,
    framebuffer: 0,
});

/// Baut die Listen aus der Speicherkarte des Bootloaders.
pub fn init(hhdm_offset: u64, memory_map: &[&Entry]) {
    let mut layout = Layout::default();
    let mut top = 0;
    for entry in memory_map {
        // Reservierte Bereiche zählen wir nicht mit: Dazu gehören auch die
        // Adresslöcher für Geräte, die viele GiB groß sein können.
        let field = match entry.type_ {
            MEMMAP_USABLE => Some(&mut layout.usable),
            MEMMAP_ACPI_RECLAIMABLE | MEMMAP_ACPI_NVS => Some(&mut layout.acpi),
            MEMMAP_BOOTLOADER_RECLAIMABLE => Some(&mut layout.bootloader),
            MEMMAP_EXECUTABLE_AND_MODULES => Some(&mut layout.kernel),
            MEMMAP_FRAMEBUFFER => Some(&mut layout.framebuffer),
            _ => None,
        };
        if let Some(field) = field {
            *field += entry.length;
        }
        if entry.type_ == MEMMAP_USABLE {
            top = top.max(entry.base + entry.length);
        }
    }
    *LAYOUT.lock() = layout;

    // Ein Byte pro Rahmen, abgelegt im ersten freien Bereich, der reicht.
    let frames = (top / FRAME_SIZE) as usize;
    let bytes = frames as u64;
    let home = memory_map
        .iter()
        .find(|e| e.type_ == MEMMAP_USABLE && e.length >= bytes)
        .expect("Kein Platz fuer die Verwaltung des Buddy-Allocators");
    let meta = unsafe {
        core::slice::from_raw_parts_mut((hhdm_offset + home.base) as *mut u8, frames)
    };
    meta.fill(NOT_HEAD);
    let meta_first = (home.base / FRAME_SIZE) as usize;
    let meta_last = meta_first + bytes.div_ceil(FRAME_SIZE) as usize;

    let mut buddy = Buddy {
        hhdm: hhdm_offset,
        meta,
        heads: [0; MAX_ORDER + 1],
        counts: [0; MAX_ORDER + 1],
        free: 0,
        usable: 0,
    };
    for entry in memory_map.iter().filter(|e| e.type_ == MEMMAP_USABLE) {
        let first = entry.base.div_ceil(FRAME_SIZE) as usize;
        let last = ((entry.base + entry.length) / FRAME_SIZE) as usize;
        // Rahmen 0 geben wir nie her, damit die physische Adresse 0 immer
        // "ungültig" bedeuten kann; die Verwaltung belegt ihre eigenen Rahmen.
        let mut frame = first.max(1);
        while frame < last {
            if (meta_first..meta_last).contains(&frame) {
                frame = meta_last;
                continue;
            }
            // Der größte Block, der hier ausgerichtet beginnt und passt.
            let mut order = MAX_ORDER;
            while order > 0
                && (frame % (1 << order) != 0
                    || frame + (1 << order) > last
                    || (frame < meta_last && frame + (1 << order) > meta_first))
            {
                order -= 1;
            }
            buddy.release(frame, order);
            frame += 1 << order;
        }
    }
    buddy.usable = buddy.free;
    *BUDDY.lock() = Some(buddy);
}

/// Holt einen freien Rahmen (4 KiB) und gibt seine physische Adresse zurück.
pub fn alloc() -> Option<u64> {
    alloc_pages(0)
}

/// Holt 2^`order` zusammenhängende Rahmen. Die Adresse ist auf die
/// Blockgröße ausgerichtet.
pub fn alloc_pages(order: usize) -> Option<u64> {
    if order > MAX_ORDER {
        return None;
    }
    let mut guard = BUDDY.lock();
    let frame = guard.as_mut()?.alloc(order)?;
    Some(frame as u64 * FRAME_SIZE)
}

/// Gibt einen Rahmen zurück, den [`alloc`] geliefert hat.
pub fn free(address: u64) {
    free_pages(address, 0);
}

/// Gibt einen Block zurück, den [`alloc_pages`] mit derselben `order`
/// geliefert hat.
pub fn free_pages(address: u64, order: usize) {
    let mut guard = BUDDY.lock();
    let buddy = guard.as_mut().expect("frames::init wurde nicht aufgerufen");
    let frame = (address / FRAME_SIZE) as usize;
    assert!(
        address % (FRAME_SIZE << order) == 0
            && frame < buddy.meta.len()
            && buddy.meta[frame] == USED_HEAD | order as u8,
        "frames::free: Block {address:#x} (Ordnung {order}) war so nicht belegt"
    );
    buddy.release(frame, order);
}

/// Belegung des physischen Speichers.
#[derive(Clone, Copy)]
pub struct Stats {
    /// Rahmen, die der Kernel insgesamt verteilen kann.
    pub usable: usize,
    /// Davon gerade frei.
    pub free: usize,
    /// Freie Blöcke je Ordnung (Index k = Blöcke zu 2^k Rahmen).
    pub blocks: [usize; MAX_ORDER + 1],
}

pub fn stats() -> Stats {
    let guard = BUDDY.lock();
    let buddy = guard.as_ref().expect("frames::init wurde nicht aufgerufen");
    Stats {
        usable: buddy.usable,
        free: buddy.free,
        blocks: buddy.counts,
    }
}

/// Wie der Bootloader den Speicher aufgeteilt hat.
pub fn layout() -> Layout {
    *LAYOUT.lock()
}

/// Selbsttest: holt Blöcke aller Größen, prüft Ausrichtung und Überlappung,
/// gibt alles zurück und prüft, dass danach wieder genauso viel frei ist
/// und die großen Blöcke wieder verschmolzen sind.
pub fn self_test() -> Result<(), &'static str> {
    let before = stats();
    let mut taken = [(0u64, 0usize); 2 * (MAX_ORDER + 1)];
    let mut n = 0;
    for order in (0..=MAX_ORDER).chain(0..=MAX_ORDER) {
        let Some(address) = alloc_pages(order) else {
            break;
        };
        if address % (FRAME_SIZE << order) != 0 {
            return Err("block is not aligned to its size");
        }
        let end = address + (FRAME_SIZE << order);
        for &(a, o) in &taken[..n] {
            if address < a + (FRAME_SIZE << o) && a < end {
                return Err("two blocks overlap");
            }
        }
        taken[n] = (address, order);
        n += 1;
    }
    if n < 2 * (MAX_ORDER + 1) {
        return Err("not enough memory for the test");
    }
    for &(address, order) in taken[..n].iter().rev() {
        free_pages(address, order);
    }
    let after = stats();
    if after.free != before.free || after.blocks != before.blocks {
        return Err("memory was not merged back");
    }
    Ok(())
}
