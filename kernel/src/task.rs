//! Aufgaben (Tasks) und der Scheduler.
//!
//! Ein Task ist ein Faden der Ausführung mit eigenem Stack: die Shell, der
//! QPU-Dienst `qpud`, der Leerlauf-Task `idle`. Der Scheduler verteilt die CPU
//! reihum (Round Robin): Jeder Task darf eine Zeitscheibe lang rechnen, dann
//! unterbricht ihn der Timer-Interrupt und der nächste ist dran (präemptives
//! Multitasking, wie in Linux). Ein Task, der auf etwas wartet (eine Taste,
//! einen QPU-Job, das Ende einer Pause), ist blockiert und bekommt so lange
//! keine Rechenzeit.
//!
//! Jeder Stack liegt in einem eigenen Bereich des Adressraums. Darunter liegt
//! eine Schutzseite (Guard Page), die nie eingeblendet wird: Läuft ein Stack
//! über, gibt es einen Page Fault mit klarer Meldung statt stiller
//! Speicherverwüstung.
//!
//! Regeln, damit nichts hängen bleibt (wir haben nur eine CPU, und eine
//! Spinlock-Warteschleife mit ausgeschalteten Interrupts wäre für immer):
//! - Die Tabelle wird nur mit ausgeschalteten Interrupts gesperrt.
//! - Mit ausgeschalteten Interrupts wird nie Heap-Speicher angefordert oder
//!   freigegeben. Darum gibt es eine feste Zahl von Plätzen ([`MAX_TASKS`]).

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, Ordering};

use spin::Mutex;

use crate::arch;
use crate::time;

/// So viele Tasks kann es gleichzeitig geben.
pub const MAX_TASKS: usize = 32;
/// Größe eines Task-Stacks.
const STACK_SIZE: u64 = 64 * 1024;
/// Die Schutzseite unter jedem Stack.
const GUARD_SIZE: u64 = 4096;
/// Hier beginnen die Stacks, gut wiederzuerkennen wie der Heap.
const STACK_REGION: u64 = 0x_5555_0000_0000;
/// Eine Zeitscheibe: so viele Timer-Ticks darf ein Task am Stück rechnen.
const TIME_SLICE: u32 = 2;

pub type Pid = usize;

/// Worauf ein blockierter Task wartet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Eine Taste wurde gedrückt.
    Input,
    /// Ein QPU-Job wurde eingereicht.
    QpuJob,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    Running,
    Blocked(Event),
    /// Schläft bis zu diesem Tick.
    Sleeping(u64),
    Dead,
}

struct Task {
    pid: Pid,
    name: &'static str,
    state: State,
    /// Gespeicherter Stackzeiger, solange der Task nicht läuft.
    rsp: u64,
    /// Ob der Task einen eigenen Stack in seinem Platz hat (der Boot-Task
    /// benutzt den Stack von Limine).
    own_stack: bool,
    entry: Option<Box<dyn FnOnce() + Send>>,
    /// Verbrauchte Rechenzeit in Ticks.
    cpu_ticks: u64,
}

struct Scheduler {
    tasks: [Option<Box<Task>>; MAX_TASKS],
    current: usize,
    next_pid: Pid,
    slice_left: u32,
}

static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler {
    tasks: [const { None }; MAX_TASKS],
    current: 0,
    next_pid: 0,
    slice_left: TIME_SLICE,
});

/// Erst wenn das gesetzt ist, unterbricht der Timer die Tasks.
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn stack_bottom(slot: usize) -> u64 {
    STACK_REGION + slot as u64 * (STACK_SIZE + GUARD_SIZE) + GUARD_SIZE
}

/// Macht den laufenden Code zum Task `name` (Platz 1, PID 1, wie `init`
/// in Unix) und legt den Leerlauf-Task `idle` an (PID 0).
pub fn init(name: &'static str) {
    let idle = Box::new(Task {
        pid: 0,
        name: "idle",
        state: State::Ready,
        rsp: 0,
        own_stack: true,
        entry: Some(Box::new(idle_loop)),
        cpu_ticks: 0,
    });
    let boot = Box::new(Task {
        pid: 1,
        name,
        state: State::Running,
        rsp: 0,
        own_stack: false,
        entry: None,
        cpu_ticks: 0,
    });
    arch::paging::map_memory(stack_bottom(0), STACK_SIZE);
    arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let mut idle = idle;
        idle.rsp = arch::context::prepare(stack_bottom(0) + STACK_SIZE, 0);
        s.tasks[0] = Some(idle);
        s.tasks[1] = Some(boot);
        s.current = 1;
        s.next_pid = 2;
    });
    ACTIVE.store(true, Ordering::Release);
}

fn idle_loop() {
    loop {
        arch::enable_interrupts_and_wait();
    }
}

/// Startet `f` als neuen Task und gibt seine PID zurück.
pub fn spawn(name: &'static str, f: impl FnOnce() + Send + 'static) -> Option<Pid> {
    reap();
    let entry: Box<dyn FnOnce() + Send> = Box::new(f);
    let mut task = Box::new(Task {
        pid: 0,
        name,
        state: State::Ready,
        rsp: 0,
        own_stack: true,
        entry: Some(entry),
        cpu_ticks: 0,
    });
    // Einen freien Platz belegen. Bis der Stack fertig ist, "schläft" der
    // Task für immer, damit der Scheduler ihn nicht zu früh startet.
    task.state = State::Sleeping(u64::MAX);
    let (slot, pid) = arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let slot = s.tasks.iter().position(Option::is_none)?;
        let pid = s.next_pid;
        s.next_pid += 1;
        task.pid = pid;
        s.tasks[slot] = Some(task);
        Some((slot, pid))
    })?;
    arch::paging::map_memory(stack_bottom(slot), STACK_SIZE);
    let rsp = arch::context::prepare(stack_bottom(slot) + STACK_SIZE, slot as u64);
    arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let task = s.tasks[slot].as_mut().unwrap();
        task.rsp = rsp;
        task.state = State::Ready;
    });
    Some(pid)
}

/// Gibt Stack und Speicher beendeter Tasks frei. Läuft mit eingeschalteten
/// Interrupts, weil dabei Heap und Frame-Allocator gebraucht werden.
fn reap() {
    loop {
        let dead = arch::without_interrupts(|| {
            let mut s = SCHEDULER.lock();
            let current = s.current;
            let slot = s.tasks.iter().enumerate().position(|(i, t)| {
                i != current && t.as_ref().is_some_and(|t| t.state == State::Dead)
            })?;
            s.tasks[slot].take().map(|task| (slot, task))
        });
        let Some((slot, task)) = dead else { return };
        if task.own_stack {
            arch::paging::unmap_memory(stack_bottom(slot), STACK_SIZE);
        }
        drop(task);
    }
}

/// Hier beginnt jeder neue Task (aufgerufen vom Kontextwechsel-Code).
pub extern "C" fn entry(slot: u64) -> ! {
    let f = SCHEDULER.lock().tasks[slot as usize]
        .as_mut()
        .and_then(|t| t.entry.take());
    // Der Kontextwechsel passiert mit ausgeschalteten Interrupts.
    arch::enable_interrupts();
    if let Some(f) = f {
        f();
    }
    exit();
}

/// Beendet den laufenden Task.
pub fn exit() -> ! {
    arch::disable_interrupts();
    {
        let mut s = SCHEDULER.lock();
        let current = s.current;
        if let Some(task) = s.tasks[current].as_mut() {
            task.state = State::Dead;
        }
    }
    schedule();
    unreachable!("ein beendeter Task wurde wieder eingeplant");
}

/// Wählt den nächsten Task und wechselt zu ihm. Nur mit ausgeschalteten
/// Interrupts aufrufen.
fn schedule() {
    let (old, new) = {
        let mut s = SCHEDULER.lock();
        let now = time::ticks();
        let current = s.current;
        if let Some(task) = s.tasks[current].as_mut()
            && task.state == State::Running
        {
            task.state = State::Ready;
        }
        // Reihum den nächsten bereiten Task suchen, idle (Platz 0) zuletzt.
        let next = (1..=MAX_TASKS)
            .map(|i| (current + i) % MAX_TASKS)
            .filter(|&i| i != 0)
            .find(|&i| {
                s.tasks[i].as_mut().is_some_and(|t| {
                    if let State::Sleeping(until) = t.state
                        && now >= until
                    {
                        t.state = State::Ready;
                    }
                    t.state == State::Ready
                })
            })
            .unwrap_or(0);
        s.slice_left = TIME_SLICE;
        s.tasks[next].as_mut().unwrap().state = State::Running;
        if next == current {
            return;
        }
        s.current = next;
        let old = &raw mut s.tasks[current].as_mut().unwrap().rsp;
        let new = s.tasks[next].as_ref().unwrap().rsp;
        (old, new)
    };
    // Die Sperre ist hier schon wieder frei. Die Box hinter `old` bewegt
    // sich nicht, auch wenn der Task tot ist: Aufgeräumt wird er erst, wenn
    // ein anderer Task läuft.
    unsafe { arch::context::switch(old, new) };
}

/// Vom Timer-Interrupt: Rechenzeit zählen und nach Ablauf der Zeitscheibe
/// den nächsten Task einplanen.
pub fn preempt() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let switch = {
        let mut s = SCHEDULER.lock();
        let current = s.current;
        if let Some(task) = s.tasks[current].as_mut() {
            task.cpu_ticks += 1;
        }
        s.slice_left = s.slice_left.saturating_sub(1);
        // Der Leerlauf-Task gibt sofort ab, wenn jemand aufgewacht ist.
        s.slice_left == 0 || current == 0
    };
    if switch {
        schedule();
    }
}

/// Blockiert den laufenden Task, bis `event` gemeldet wird und `ready()`
/// stimmt. `ready` wird mit ausgeschalteten Interrupts geprüft, so geht kein
/// Wecken zwischen Prüfen und Schlafen verloren. Es darf deshalb keine
/// Sperre nehmen, die ein Task mit eingeschalteten Interrupts hält.
pub fn wait_for(event: Event, ready: impl Fn() -> bool) {
    loop {
        let done = arch::without_interrupts(|| {
            if ready() {
                return true;
            }
            if ACTIVE.load(Ordering::Acquire) {
                let mut s = SCHEDULER.lock();
                let current = s.current;
                s.tasks[current].as_mut().unwrap().state = State::Blocked(event);
                drop(s);
                schedule();
            }
            false
        });
        if done {
            return;
        }
        if !ACTIVE.load(Ordering::Acquire) {
            arch::enable_interrupts_and_wait();
        }
    }
}

/// Weckt alle Tasks, die auf `event` warten. Auch aus Interrupts erlaubt.
pub fn wake(event: Event) {
    arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        for task in s.tasks.iter_mut().flatten() {
            if task.state == State::Blocked(event) {
                task.state = State::Ready;
            }
        }
    });
}

/// Lässt den laufenden Task `ms` Millisekunden schlafen.
pub fn sleep_ms(ms: u64) {
    let until = time::ticks() + (ms * u64::from(time::TIMER_HZ)).div_ceil(1000);
    if !ACTIVE.load(Ordering::Acquire) {
        while time::ticks() < until {
            arch::wait_for_interrupt();
        }
        return;
    }
    arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let current = s.current;
        s.tasks[current].as_mut().unwrap().state = State::Sleeping(until);
        drop(s);
        schedule();
    });
}

/// Eine Zeile für `ps`.
pub struct Info {
    pub pid: Pid,
    pub name: &'static str,
    pub state: State,
    pub cpu_ticks: u64,
}

/// Ruft `f` für jeden Task auf.
pub fn for_each(mut f: impl FnMut(Info)) {
    // Erst kopieren, dann ausgeben: Ausgeben darf nicht unter der Sperre passieren.
    let mut infos: [Option<(Pid, &'static str, State, u64)>; MAX_TASKS] = [None; MAX_TASKS];
    arch::without_interrupts(|| {
        let s = SCHEDULER.lock();
        for (info, task) in infos.iter_mut().zip(s.tasks.iter()) {
            *info = task.as_ref().map(|t| (t.pid, t.name, t.state, t.cpu_ticks));
        }
    });
    let mut list: alloc::vec::Vec<_> = infos.into_iter().flatten().collect();
    list.sort_by_key(|i| i.0);
    for (pid, name, state, cpu_ticks) in list {
        f(Info {
            pid,
            name,
            state,
            cpu_ticks,
        });
    }
}

/// Falls `address` in der Schutzseite unter einem Task-Stack liegt: der
/// Name dieses Tasks. Für den Page-Fault-Handler, deshalb ohne zu warten.
pub fn guard_page_owner(address: u64) -> Option<&'static str> {
    let span = STACK_SIZE + GUARD_SIZE;
    let offset = address.checked_sub(STACK_REGION)?;
    let slot = (offset / span) as usize;
    if slot >= MAX_TASKS || offset % span >= GUARD_SIZE {
        return None;
    }
    let s = SCHEDULER.try_lock()?;
    s.tasks[slot].as_ref().map(|t| t.name)
}
