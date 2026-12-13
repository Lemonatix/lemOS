//! lemOS-Kernel
//!
//! Limine lädt diesen Kernel, schaltet in den 64-Bit-Modus und springt dann
//! nach [`kmain`]. Ab hier gibt es kein Betriebssystem mehr unter uns: keine
//! Standardbibliothek, kein `main`, kein `println!` – alles bauen wir selbst.

#![no_std]
#![no_main]
#![cfg_attr(target_arch = "x86_64", feature(abi_x86_interrupt))]

extern crate alloc;

mod allocator;
mod arch;
mod console;
mod frames;
mod input;
mod logo;
mod qpu;
mod quantum;
mod shell;
mod task;
mod time;

use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use limine::request::{FramebufferRequest, HhdmRequest, MemmapRequest, MpRequest, RsdpRequest};
use limine::{BaseRevision, RequestsEndMarker, RequestsStartMarker};
use spin::Mutex;

use arch::BootInfo;
use console::Console;

// --- Anfragen an den Bootloader ---------------------------------------------
// Limine sucht diese Strukturen im Kernel-Image und füllt die Antworten aus,
// bevor `kmain` aufgerufen wird.

#[used]
#[unsafe(link_section = ".limine_requests_start")]
static REQUESTS_START: RequestsStartMarker = RequestsStartMarker::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static BASE_REVISION: BaseRevision = BaseRevision::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static FRAMEBUFFER: FramebufferRequest = FramebufferRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static HHDM: HhdmRequest = HhdmRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static MEMMAP: MemmapRequest = MemmapRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static RSDP: RsdpRequest = RsdpRequest::new();

#[used]
#[unsafe(link_section = ".limine_requests")]
static MP: MpRequest = MpRequest::new(0);

#[used]
#[unsafe(link_section = ".limine_requests_end")]
static REQUESTS_END: RequestsEndMarker = RequestsEndMarker::new();

// --- Ausgabe ------------------------------------------------------------------

static CONSOLE: Mutex<Option<Console>> = Mutex::new(None);

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    // Ohne Interrupts, damit uns kein Interrupt-Handler unterbricht, der
    // selbst etwas ausgeben will und dann ewig auf den Lock warten würde.
    arch::without_interrupts(|| {
        let _ = SerialWriter.write_fmt(args);
        if let Some(console) = CONSOLE.lock().as_mut() {
            let _ = console.write_fmt(args);
        }
    });
}

/// Leitet formatierten Text an die serielle Schnittstelle der Architektur.
struct SerialWriter;

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        arch::serial_write(s);
        Ok(())
    }
}

/// Setzt die Schriftfarbe auf dem Bildschirm (0xRRGGBB).
pub fn set_color(color: u32) {
    arch::without_interrupts(|| {
        if let Some(console) = CONSOLE.lock().as_mut() {
            console.set_color(color);
        }
    });
}

/// Löscht den Bildschirm.
pub fn clear_screen() {
    arch::without_interrupts(|| {
        if let Some(console) = CONSOLE.lock().as_mut() {
            console.clear();
        }
    });
}

/// Schreibt auf den Bildschirm und die serielle Schnittstelle.
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => ($crate::_print(format_args!($($arg)*)));
}

/// Wie [`kprint!`], aber mit Zeilenumbruch.
#[macro_export]
macro_rules! kprintln {
    () => ($crate::kprint!("\n"));
    ($($arg:tt)*) => ($crate::kprint!("{}\n", format_args!($($arg)*)));
}

// --- Einstiegspunkt -----------------------------------------------------------

/// Der Kernel beginnt hier, nachdem `arch::kernel_entry` die CPU fertig
/// eingestellt hat.
extern "C" fn kmain() -> ! {
    arch::early_init();

    if !BASE_REVISION.is_supported() {
        kprintln!("Error: this Limine version does not support our boot protocol.");
        arch::halt();
    }

    if let Some(fb) = FRAMEBUFFER
        .response()
        .and_then(|r| r.framebuffers().first())
    {
        *CONSOLE.lock() = Console::new(fb);
    }

    logo::show();
    kprintln!(
        "Welcome to lemOS {} ({}, commit {})!",
        env!("CARGO_PKG_VERSION"),
        arch::NAME,
        env!("LEMOS_COMMIT")
    );
    kprintln!("From Lemaître to Lemon: the kernel is running.");

    let (Some(hhdm), Some(memmap)) = (HHDM.response(), MEMMAP.response()) else {
        kprintln!("Error: Limine did not provide memory information.");
        arch::halt();
    };
    // Je nach Boot-Protokoll-Revision ist die Adresse des RSDP physisch
    // oder schon in der HHDM. Wir wollen sie physisch.
    let rsdp = RSDP.response().map(|r| {
        let address = r.address as u64;
        address.checked_sub(hhdm.offset).unwrap_or(address)
    });
    let boot = BootInfo {
        hhdm_offset: hhdm.offset,
        rsdp,
    };

    // Speicher: erst die physischen Rahmen, dann die Seitentabellen, dann der Heap.
    frames::init(boot.hhdm_offset, memmap.entries());
    arch::paging::init(boot.hhdm_offset);
    allocator::init();
    let memory = frames::stats();
    kprintln!(
        "Memory: {} MiB usable, heap with {} KiB is ready.",
        memory.usable * 4 / 1024,
        allocator::HEAP_SIZE / 1024
    );

    arch::init(&boot);
    kprintln!(
        "Interrupts: {}, {} CPU(s) found.",
        arch::interrupt_controller(),
        arch::cpu_count()
    );

    // Testet die Ausnahmebehandlung mit einem absichtlichen Breakpoint.
    if arch::test_exceptions() {
        kprintln!("Exception handling works.");
    } else {
        kprintln!("Warning: the breakpoint handler did not run.");
    }

    arch::enable_interrupts();
    // Eine Zehntelsekunde warten, um zu sehen, dass der Timer tickt.
    while time::ticks() < u64::from(time::TIMER_HZ / 10) {
        arch::wait_for_interrupt();
    }
    kprintln!("Timer running with {} Hz.", time::TIMER_HZ);

    // Ab hier gibt es Multitasking: Der Boot-Code wird zum Task "lemsh",
    // daneben laufen die Leerlauf-Tasks und der QPU-Dienst "qpud".
    task::init("lemsh");
    // Die weiteren CPUs melden sich beim Scheduler an und rechnen mit.
    if let Some(mp) = MP.response() {
        arch::start_secondary_cpus(mp);
    }
    kprintln!(
        "SMP: {} of {} CPU(s) online.",
        arch::cpus_online(),
        arch::cpu_count()
    );
    qpu::start_service();
    kprintln!("Scheduler running, QPU service started.");

    // Die CI sucht nach dieser Zeile, um zu pruefen, dass das System bootet.
    kprintln!("lemOS: boot ok");

    shell::run()
}

static PANICKING: AtomicBool = AtomicBool::new(false);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    arch::disable_interrupts();
    // Panik in der Panik (z. B. weil die Ausgabe selbst kaputt ist): nur
    // noch über die serielle Schnittstelle melden und anhalten.
    if PANICKING.swap(true, Ordering::Relaxed) {
        arch::serial_write("\nKERNEL PANIC while panicking\n");
        arch::halt();
    }
    // Die Ausgabe könnte gerade gesperrt sein, wenn die Panik mitten im
    // Schreiben kam. Dann nicht warten, sondern die Sperre übergehen.
    unsafe { CONSOLE.force_unlock() };
    kprintln!("\nKERNEL PANIC: {info}");
    arch::halt();
}
