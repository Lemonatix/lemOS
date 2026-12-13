//! Physischer Speicher: der Seitenrahmen-Allocator (Frame Allocator).
//!
//! Der Arbeitsspeicher wird in Rahmen zu 4 KiB eingeteilt. Eine Bitmap merkt
//! sich für jeden Rahmen, ob er belegt ist (1) oder frei (0) – wie der
//! Boot-Allocator von Linux (memblock), bevor der Buddy-Allocator übernimmt.
//! Anders als der alte Boot-Allocator kann dieser Rahmen auch wieder
//! zurücknehmen ([`free`]) und weiß jederzeit, wie viel frei ist ([`stats`]).
//!
//! Die Bitmap selbst liegt im ersten freien Bereich, der groß genug ist, und
//! wird über die Higher-Half Direct Map (HHDM) beschrieben.
//!
//! Dieser Code kennt keine Seitentabellen und ist deshalb für alle
//! Architekturen gleich.

use limine::memmap::{
    Entry, MEMMAP_ACPI_NVS, MEMMAP_ACPI_RECLAIMABLE, MEMMAP_BOOTLOADER_RECLAIMABLE,
    MEMMAP_EXECUTABLE_AND_MODULES, MEMMAP_FRAMEBUFFER, MEMMAP_USABLE,
};
use spin::Mutex;

pub const FRAME_SIZE: u64 = 4096;

struct Bitmap {
    /// Ein Bit pro Rahmen, 1 = belegt.
    bits: &'static mut [u64],
    /// Anzahl der Rahmen, die die Bitmap abdeckt.
    frames: usize,
    /// Anzahl der freien Rahmen.
    free: usize,
    /// Anzahl der Rahmen, die beim Start als frei gemeldet wurden.
    usable: usize,
    /// Ab hier wird beim nächsten Mal gesucht.
    hint: usize,
}

impl Bitmap {
    fn is_used(&self, frame: usize) -> bool {
        self.bits[frame / 64] & (1 << (frame % 64)) != 0
    }

    fn set_used(&mut self, frame: usize) {
        if !self.is_used(frame) {
            self.bits[frame / 64] |= 1 << (frame % 64);
            self.free -= 1;
        }
    }

    fn set_free(&mut self, frame: usize) {
        if self.is_used(frame) {
            self.bits[frame / 64] &= !(1 << (frame % 64));
            self.free += 1;
        }
    }
}

static BITMAP: Mutex<Option<Bitmap>> = Mutex::new(None);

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

/// Baut die Bitmap aus der Speicherkarte des Bootloaders.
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

    let frames = (top / FRAME_SIZE) as usize;
    let words = frames.div_ceil(64);
    let bytes = (words * 8) as u64;

    // Einen freien Bereich suchen, in den die Bitmap passt.
    let home = memory_map
        .iter()
        .find(|e| e.type_ == MEMMAP_USABLE && e.length >= bytes)
        .expect("Kein Platz fuer die Bitmap des Frame-Allocators");
    let bits =
        unsafe { core::slice::from_raw_parts_mut((hhdm_offset + home.base) as *mut u64, words) };
    bits.fill(u64::MAX);

    let mut bitmap = Bitmap {
        bits,
        frames,
        free: 0,
        usable: 0,
        hint: 0,
    };
    for entry in memory_map.iter().filter(|e| e.type_ == MEMMAP_USABLE) {
        let first = entry.base.div_ceil(FRAME_SIZE) as usize;
        let last = ((entry.base + entry.length) / FRAME_SIZE) as usize;
        for frame in first..last {
            bitmap.set_free(frame);
        }
    }
    // Die Bitmap belegt ihre eigenen Rahmen, und Rahmen 0 geben wir nie her,
    // damit die physische Adresse 0 immer "ungültig" bedeuten kann.
    let own = home.base / FRAME_SIZE;
    for frame in own..own + bytes.div_ceil(FRAME_SIZE) {
        bitmap.set_used(frame as usize);
    }
    bitmap.set_used(0);
    bitmap.usable = bitmap.free;
    *BITMAP.lock() = Some(bitmap);
}

/// Holt einen freien Rahmen und gibt seine physische Adresse zurück.
pub fn alloc() -> Option<u64> {
    let mut guard = BITMAP.lock();
    let bitmap = guard.as_mut()?;
    let words = bitmap.bits.len();
    let start = bitmap.hint / 64;
    for i in 0..words {
        let word = (start + i) % words;
        let bits = bitmap.bits[word];
        if bits != u64::MAX {
            let frame = word * 64 + (!bits).trailing_zeros() as usize;
            if frame >= bitmap.frames {
                continue;
            }
            bitmap.set_used(frame);
            bitmap.hint = frame + 1;
            return Some(frame as u64 * FRAME_SIZE);
        }
    }
    None
}

/// Gibt einen Rahmen zurück, den [`alloc`] geliefert hat.
pub fn free(address: u64) {
    let mut guard = BITMAP.lock();
    let bitmap = guard.as_mut().expect("frames::init wurde nicht aufgerufen");
    let frame = (address / FRAME_SIZE) as usize;
    assert!(
        frame != 0 && frame < bitmap.frames && bitmap.is_used(frame),
        "frames::free: Rahmen {address:#x} war gar nicht belegt"
    );
    bitmap.set_free(frame);
    bitmap.hint = bitmap.hint.min(frame);
}

/// Belegung des physischen Speichers.
#[derive(Clone, Copy)]
pub struct Stats {
    /// Rahmen, die der Kernel insgesamt verteilen kann.
    pub usable: usize,
    /// Davon gerade frei.
    pub free: usize,
}

pub fn stats() -> Stats {
    let guard = BITMAP.lock();
    let bitmap = guard.as_ref().expect("frames::init wurde nicht aufgerufen");
    Stats {
        usable: bitmap.usable,
        free: bitmap.free,
    }
}

/// Wie der Bootloader den Speicher aufgeteilt hat.
pub fn layout() -> Layout {
    *LAYOUT.lock()
}
