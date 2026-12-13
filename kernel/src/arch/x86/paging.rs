//! Seitentabellen (Paging) auf x86_64.
//!
//! Limine hat die Seitentabellen schon eingerichtet: Der Kernel liegt ganz
//! oben im Adressraum, und über die Higher-Half Direct Map (HHDM) ist der
//! physische Arbeitsspeicher ab `hhdm_offset` eingeblendet. Geräte-Register
//! wie die des Local APIC und oft auch die ACPI-Tabellen sind dort aber nicht
//! dabei, die blenden wir mit [`map_mmio`] und [`map_physical`] selbst ein.
//! Die physischen Rahmen dafür kommen aus [`crate::frames`].

use spin::Mutex;
use x86_64::structures::paging::mapper::{MapToError, TranslateResult};
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags,
    PhysFrame, Size4KiB, Translate,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::frames;

struct Paging {
    hhdm_offset: u64,
    table: OffsetPageTable<'static>,
}

static PAGING: Mutex<Option<Paging>> = Mutex::new(None);

/// Holt die Rahmen für neue Seitentabellen aus dem Frame-Allocator.
struct Frames;

unsafe impl FrameAllocator<Size4KiB> for Frames {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        let address = frames::alloc()?;
        Some(PhysFrame::containing_address(PhysAddr::new(address)))
    }
}

impl FrameDeallocator<Size4KiB> for Frames {
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame) {
        frames::free(frame.start_address().as_u64());
    }
}

/// Muss einmal nach [`crate::frames::init`] aufgerufen werden.
pub fn init(hhdm_offset: u64) {
    let (level_4, _) = x86_64::registers::control::Cr3::read();
    let level_4 = (hhdm_offset + level_4.start_address().as_u64()) as *mut PageTable;
    let table = unsafe { OffsetPageTable::new(&mut *level_4, VirtAddr::new(hhdm_offset)) };
    *PAGING.lock() = Some(Paging { hhdm_offset, table });
}

fn with<R>(f: impl FnOnce(&mut Paging) -> R) -> R {
    // Ohne Interrupts: Ein Interrupt-Handler könnte sonst auf denselben
    // Lock warten, den wir gerade halten.
    crate::arch::without_interrupts(|| {
        let mut guard = PAGING.lock();
        f(guard.as_mut().expect("paging::init wurde nicht aufgerufen"))
    })
}

/// Blendet den physischen Bereich `physical..physical+size` an seiner
/// Adresse in der HHDM ein, falls er dort noch fehlt. `uncached` ist für
/// Geräte-Register gedacht. Gibt die virtuelle Adresse zurück.
fn map_in_hhdm(physical: u64, size: u64, uncached: bool) -> *mut u8 {
    with(|paging| {
        let first = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(physical));
        let last =
            PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(physical + size.max(1) - 1));
        let mut flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        if uncached {
            flags |= PageTableFlags::NO_CACHE;
        }
        for frame in PhysFrame::range_inclusive(first, last) {
            let virt = VirtAddr::new(paging.hhdm_offset + frame.start_address().as_u64());
            // Schon eingeblendet (z. B. weil Limine es getan hat)? Dann nichts tun.
            if !matches!(paging.table.translate(virt), TranslateResult::NotMapped) {
                continue;
            }
            match unsafe {
                paging
                    .table
                    .map_to(Page::containing_address(virt), frame, flags, &mut Frames)
            } {
                Ok(flush) => flush.flush(),
                Err(MapToError::PageAlreadyMapped(_)) => {}
                Err(error) => panic!("Seite {virt:?} konnte nicht eingeblendet werden: {error:?}"),
            }
        }
        (paging.hhdm_offset + physical) as *mut u8
    })
}

/// Blendet Geräte-Register (ohne Cache) ein und gibt einen Zeiger darauf zurück.
pub fn map_mmio(physical: u64, size: u64) -> *mut u8 {
    map_in_hhdm(physical, size, true)
}

/// Blendet normalen physischen Speicher (z. B. ACPI-Tabellen) ein.
pub fn map_physical(physical: u64, size: u64) -> *const u8 {
    map_in_hhdm(physical, size, false)
}

/// Blendet ab `start` neuen, beschreibbaren Arbeitsspeicher der Größe `size`
/// ein. Jede Seite bekommt einen freien Rahmen aus [`crate::frames`].
pub fn map_memory(start: u64, size: u64) {
    with(|paging| {
        let start = VirtAddr::new(start);
        let pages = Page::<Size4KiB>::range_inclusive(
            Page::containing_address(start),
            Page::containing_address(start + (size - 1)),
        );
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        for page in pages {
            let frame = Frames
                .allocate_frame()
                .expect("Kein freier Arbeitsspeicher mehr");
            unsafe {
                paging
                    .table
                    .map_to(page, frame, flags, &mut Frames)
                    .expect("Seite konnte nicht eingeblendet werden")
                    .flush();
            }
        }
    });
}

/// Nimmt die Seiten ab `start` wieder heraus und gibt ihre Rahmen frei.
pub fn unmap_memory(start: u64, size: u64) {
    with(|paging| {
        let start = VirtAddr::new(start);
        let pages = Page::<Size4KiB>::range_inclusive(
            Page::containing_address(start),
            Page::containing_address(start + (size - 1)),
        );
        for page in pages {
            if let Ok((frame, flush)) = paging.table.unmap(page) {
                flush.flush();
                unsafe { Frames.deallocate_frame(frame) };
            }
        }
    });
}
