//! lemsh, die Zitronen-Shell.
//!
//! Liest eine Zeile von der Tastatur, zerlegt sie in Befehl und Argumente und
//! führt den Befehl aus. Mehr ist eine Shell im Kern nicht.

use alloc::collections::VecDeque;
use alloc::string::String;

use spin::Mutex;

use crate::{arch, clear_screen, frames, input, kprint, kprintln, task, time};

const PROMPT: &str = "lemsh> ";

/// Längere Eingaben werden abgeschnitten.
const MAX_LINE: usize = 256;

/// So viele Befehle merkt sich die Shell.
const HISTORY_SIZE: usize = 32;

/// Die letzten Befehle, der neueste zuletzt.
static HISTORY: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Ein Befehl der Shell: Name, kurze Beschreibung und die Funktion, die ihn
/// mit den Argumenten (dem Rest der Zeile) ausführt.
struct Command {
    name: &'static str,
    help: &'static str,
    run: fn(&str),
}

const COMMANDS: &[Command] = &[
    Command {
        name: "help",
        help: "shows you this help, alongside all the commands",
        run: help,
    },
    Command {
        name: "clear",
        help: "clears the terminal screen",
        run: clear,
    },
    Command {
        name: "echo",
        help: "prints the text after the echo",
        run: echo,
    },
    Command {
        name: "history",
        help: "lists the last commands (arrow keys up/down bring them back)",
        run: history,
    },
    Command {
        name: "mem",
        help: "shows how much memory is used and free ('mem test' checks the allocator)",
        run: mem,
    },
    Command {
        name: "ps",
        help: "lists the running tasks",
        run: ps,
    },
    Command {
        name: "uptime",
        help: "shows how long lemOS has been running",
        run: uptime,
    },
    Command {
        name: "version",
        help: "shows the lemOS version, the architecture and the commit",
        run: version,
    },
    Command {
        name: "sysinfo",
        help: "shows the CPU architecture, CPUs, interrupts and devices",
        run: sysinfo,
    },
    Command {
        name: "sleep",
        help: "waits for the given number of seconds (other tasks keep running)",
        run: sleep,
    },
    Command {
        name: "q",
        help: "quantum simulator with up to 16 qubits ('q' alone shows how)",
        run: crate::quantum::command,
    },
    Command {
        name: "qpu",
        help: "virtual quantum processor: compile and run circuits as jobs",
        run: crate::qpu::command::command,
    },
    Command {
        name: "reboot",
        help: "restarts the computer",
        run: reboot,
    },
];

/// Startet die Shell. Sie läuft, bis der Rechner ausgeht.
pub fn run() -> ! {
    kprintln!("\nlemsh ready. Type 'help' for all commands.");
    let mut line = String::new();
    loop {
        kprint!("{PROMPT}");
        read_line(&mut line);
        execute(line.trim());
    }
}

/// Liest Zeichen in `line`, bis Enter gedrückt wird.
fn read_line(line: &mut String) {
    line.clear();
    // Wie weit wir mit den Pfeiltasten in der History zurück sind (0 = neue Zeile).
    let mut back = 0;
    loop {
        match input::read_key() {
            '\n' => {
                kprintln!();
                remember(line.as_str());
                return;
            }
            key @ (input::KEY_UP | input::KEY_DOWN) => {
                let history = HISTORY.lock();
                back = match key {
                    input::KEY_UP => (back + 1).min(history.len()),
                    _ => back.saturating_sub(1),
                };
                let entry = match back {
                    0 => "",
                    n => history[history.len() - n].as_str(),
                };
                // Die alte Zeile löschen und die aus der History hinschreiben.
                for _ in line.chars() {
                    kprint!("\u{8}");
                }
                line.clear();
                line.push_str(entry);
                drop(history);
                kprint!("{line}");
            }
            '\u{8}' => {
                if line.pop().is_some() {
                    kprint!("\u{8}");
                }
            }
            c if c.is_control() => {}
            c => {
                if line.len() + c.len_utf8() <= MAX_LINE {
                    line.push(c);
                    kprint!("{c}");
                }
            }
        }
    }
}

/// Merkt sich eine Zeile, außer sie ist leer oder gleich der letzten.
fn remember(line: &str) {
    let line = line.trim();
    let mut history = HISTORY.lock();
    if line.is_empty() || history.back().is_some_and(|last| last == line) {
        return;
    }
    if history.len() == HISTORY_SIZE {
        history.pop_front();
    }
    let mut entry = String::with_capacity(line.len());
    entry.push_str(line);
    history.push_back(entry);
}

fn execute(line: &str) {
    if line.is_empty() {
        return;
    }
    let (name, args) = line.split_once(' ').unwrap_or((line, ""));
    match COMMANDS.iter().find(|command| command.name == name) {
        Some(command) => (command.run)(args.trim_start()),
        None => kprintln!("Unknown command: {name}. Type 'help' to see all available commands."),
    }
}

// --- Befehle --------------------------------------------------------------------

fn help(_args: &str) {
    kprintln!("Commands:");
    for command in COMMANDS {
        kprintln!("  {:<8}{}", command.name, command.help);
    }
}

fn clear(_args: &str) {
    clear_screen();
}

fn echo(args: &str) {
    kprintln!("{args}");
}

fn reboot(_args: &str) {
    kprintln!("Restarting ...");
    arch::reboot();
}

fn history(_args: &str) {
    for (i, line) in HISTORY.lock().iter().enumerate() {
        kprintln!("{:>4}  {line}", i + 1);
    }
}

fn mem(args: &str) {
    if args.trim() == "test" {
        match frames::self_test() {
            Ok(()) => kprintln!("Buddy allocator ok: blocks of 4 KiB to 4 MiB, aligned, merged back."),
            Err(message) => kprintln!("Buddy allocator FAILED: {message}"),
        }
        return;
    }
    let stats = frames::stats();
    let layout = frames::layout();
    let used = stats.usable - stats.free;
    kprintln!("Physical memory (4 KiB frames):");
    kprintln!(
        "  usable   {:>6} MiB  ({} frames)",
        stats.usable * 4 / 1024,
        stats.usable
    );
    kprintln!("  used     {:>6} KiB  ({} frames)", used * 4, used);
    kprintln!(
        "  free     {:>6} MiB  ({} frames)",
        stats.free * 4 / 1024,
        stats.free
    );
    kprint!("  free blocks (buddy allocator):");
    for (order, count) in stats.blocks.iter().enumerate() {
        let kib = 4usize << order;
        if kib >= 1024 {
            kprint!(" {}M:{count}", kib / 1024);
        } else {
            kprint!(" {kib}K:{count}");
        }
    }
    kprintln!();
    kprintln!("Reserved by firmware and boot:");
    kprintln!("  kernel   {:>6} KiB", layout.kernel / 1024);
    kprintln!(
        "  boot     {:>6} KiB  (Limine, page tables)",
        layout.bootloader / 1024
    );
    kprintln!("  acpi     {:>6} KiB", layout.acpi / 1024);
    kprintln!("  screen   {:>6} KiB", layout.framebuffer / 1024);
    kprintln!("Kernel heap: {} KiB", crate::allocator::HEAP_SIZE / 1024);
}

fn ps(_args: &str) {
    kprintln!("  PID  STATE      ON  CPU TIME   NAME");
    task::for_each(|t| {
        let state = match t.state {
            task::State::Running => "running",
            task::State::Ready => "ready",
            task::State::Blocked(task::Event::Input) => "wait:key",
            task::State::Blocked(task::Event::QpuJob) => "wait:job",
            task::State::Sleeping(_) => "sleeping",
            task::State::Dead => "dead",
        };
        let hz = u64::from(time::TIMER_HZ);
        kprintln!(
            "  {:>3}  {:<10} {:>2} {:>5}.{:02} s  {}",
            t.pid,
            state,
            t.cpu,
            t.cpu_ticks / hz,
            (t.cpu_ticks % hz) * 100 / hz,
            t.name
        );
    });
}

fn uptime(_args: &str) {
    let ms = time::uptime_ms();
    let s = ms / 1000;
    kprintln!(
        "up {}:{:02}:{:02}.{:03}",
        s / 3600,
        (s / 60) % 60,
        s % 60,
        ms % 1000
    );
}

fn version(_args: &str) {
    kprintln!(
        "lemOS {} ({}, commit {})",
        env!("CARGO_PKG_VERSION"),
        arch::NAME,
        env!("LEMOS_COMMIT")
    );
}

fn sysinfo(_args: &str) {
    kprintln!("lemOS {}", env!("CARGO_PKG_VERSION"));
    kprintln!("  architecture  {}", arch::NAME);
    kprintln!(
        "  CPUs          {} found, {} online, all run tasks",
        arch::cpu_count(),
        arch::cpus_online()
    );
    kprintln!("  interrupts    {}", arch::interrupt_controller());
    kprintln!("  timer         {} Hz", time::TIMER_HZ);
    kprintln!(
        "  QPU           virtual, {} qubits (4x4 grid), services qpud and qcald",
        crate::qpu::topology::MAX_PHYSICAL
    );
}

fn sleep(args: &str) {
    match args.parse::<u64>() {
        Ok(seconds) => task::sleep_ms(seconds * 1000),
        Err(_) => kprintln!("usage: sleep SECONDS"),
    }
}
