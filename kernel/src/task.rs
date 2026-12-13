//! Aufgaben (Tasks) und der Scheduler.
//!
//! Ein Task ist ein Faden der Ausführung mit eigenem Stack: die Shell, der
//! QPU-Dienst `qpud`, die Leerlauf-Tasks `idle/N`. Der Scheduler verteilt die
//! CPUs reihum (Round Robin): Jeder Task darf eine Zeitscheibe lang rechnen,
//! dann unterbricht ihn der Timer-Interrupt seiner CPU und der nächste ist
//! dran (präemptives Multitasking, wie in Linux). Alle CPUs teilen sich eine
//! Tabelle; ein bereiter Task läuft auf der CPU, die ihn zuerst findet. Ein
//! Task, der auf etwas wartet (eine Taste, einen QPU-Job, das Ende einer
//! Pause), ist blockiert und bekommt so lange keine Rechenzeit.
//!
//! Jede CPU hat ihren eigenen Leerlauf-Task. Er läuft nur, wenn sonst nichts
//! zu tun ist, und legt die CPU bis zum nächsten Interrupt schlafen.
//!
//! Jeder Stack liegt in einem eigenen Bereich des Adressraums. Darunter liegt
//! eine Schutzseite (Guard Page), die nie eingeblendet wird: Läuft ein Stack
//! über, gibt es einen Page Fault mit klarer Meldung statt stiller
//! Speicherverwüstung.
//!
//! Regeln, damit nichts hängen bleibt:
//! - Die Tabelle wird nur mit ausgeschalteten Interrupts gesperrt.
//! - Unter dieser Sperre wird nie Heap-Speicher angefordert oder freigegeben.
//!   Darum gibt es eine feste Zahl von Plätzen ([`MAX_TASKS`]).
//! - Ein Task, dessen Register gerade noch gesichert werden (`saving`), darf
//!   auf keiner anderen CPU starten. Der Kontextwechsel löscht die Markierung
//!   erst, wenn der alte Stack fertig gesichert ist.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, Ordering};

use spin::Mutex;

use crate::arch;
use crate::time;

/// So viele Tasks kann es gleichzeitig geben.
pub const MAX_TASKS: usize = 64;
/// So viele CPUs kann der Scheduler verwalten.
pub const MAX_CPUS: usize = 16;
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
    /// 1, solange ein Kontextwechsel die Register dieses Tasks noch sichert.
    saving: u8,
    /// Ob der Task einen eigenen Stack in seinem Platz hat (Boot- und
    /// Leerlauf-Tasks weiterer CPUs benutzen den Stack von Limine).
    own_stack: bool,
    /// Leerlauf-Task dieser CPU: läuft nur dort und nur, wenn nichts anderes geht.
    idle_of: Option<usize>,
    /// Auf welcher CPU der Task zuletzt lief.
    cpu: usize,
    entry: Option<Box<dyn FnOnce() + Send>>,
    /// Verbrauchte Rechenzeit in Ticks.
    cpu_ticks: u64,
}

impl Task {
    fn new(name: &'static str, state: State) -> Self {
        Task {
            pid: 0,
            name,
            state,
            rsp: 0,
            saving: 0,
            own_stack: false,
            idle_of: None,
            cpu: 0,
            entry: None,
            cpu_ticks: 0,
        }
    }
}

struct Cpu {
    /// Platz des Tasks, der gerade auf dieser CPU läuft.
    current: usize,
    /// Platz des Leerlauf-Tasks dieser CPU.
    idle: usize,
    slice_left: u32,
}

struct Scheduler {
    tasks: [Option<Box<Task>>; MAX_TASKS],
    cpus: [Option<Cpu>; MAX_CPUS],
    next_pid: Pid,
    /// Wo die Suche nach dem nächsten Task beginnt (reihum für alle CPUs).
    cursor: usize,
}

static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler {
    tasks: [const { None }; MAX_TASKS],
    cpus: [const { None }; MAX_CPUS],
    next_pid: 0,
    cursor: 0,
});

/// Erst wenn das gesetzt ist, unterbricht der Timer die Tasks.
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn stack_bottom(slot: usize) -> u64 {
    STACK_REGION + slot as u64 * (STACK_SIZE + GUARD_SIZE) + GUARD_SIZE
}

impl Scheduler {
    fn cpu(&mut self) -> &mut Cpu {
        self.cpus[arch::cpu_index()]
            .as_mut()
            .expect("diese CPU ist beim Scheduler nicht angemeldet")
    }

    fn current(&mut self) -> &mut Task {
        let slot = self.cpu().current;
        self.tasks[slot].as_mut().unwrap()
    }

    fn add_cpu(&mut self, cpu: usize, current: usize, idle: usize) {
        self.cpus[cpu] = Some(Cpu {
            current,
            idle,
            slice_left: TIME_SLICE,
        });
    }

    fn insert(&mut self, mut task: Box<Task>) -> Option<usize> {
        let slot = self.tasks.iter().position(Option::is_none)?;
        task.pid = self.next_pid;
        self.next_pid += 1;
        self.tasks[slot] = Some(task);
        Some(slot)
    }
}

/// Startet den Scheduler auf der ersten CPU: Der laufende Code wird zum
/// Task `name` (PID 1, wie `init` in Unix), dazu kommt der Leerlauf-Task
/// `idle/0` (PID 0) mit eigenem Stack.
pub fn init(name: &'static str) {
    let mut idle = Box::new(Task::new("idle/0", State::Ready));
    idle.own_stack = true;
    idle.idle_of = Some(0);
    idle.entry = Some(Box::new(|| idle_loop()));
    let boot = Box::new(Task::new(name, State::Running));
    // Platz 0 bekommt der Leerlauf-Task, also auch der Stack von Platz 0.
    arch::paging::map_memory(stack_bottom(0), STACK_SIZE);
    idle.rsp = arch::context::prepare(stack_bottom(0) + STACK_SIZE, 0);
    arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let idle = s.insert(idle).unwrap();
        let boot = s.insert(boot).unwrap();
        s.add_cpu(arch::cpu_index(), boot, idle);
    });
    ACTIVE.store(true, Ordering::Release);
}

/// Meldet eine weitere CPU an. Ihr Boot-Code wird zu ihrem Leerlauf-Task
/// `name`. Danach muss die CPU nur noch ihren Timer starten und
/// [`idle_loop`] laufen lassen.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn init_ap(cpu: usize, name: &'static str) {
    let mut idle = Box::new(Task::new(name, State::Running));
    idle.idle_of = Some(cpu);
    idle.cpu = cpu;
    arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let slot = s.insert(idle).expect("kein Platz fuer den Leerlauf-Task");
        s.add_cpu(cpu, slot, slot);
    });
}

/// Was eine CPU tut, wenn es nichts zu tun gibt: schlafen bis zum nächsten
/// Interrupt. Der Timer weckt sie und schaut, ob Arbeit da ist.
pub fn idle_loop() -> ! {
    loop {
        arch::enable_interrupts_and_wait();
    }
}

/// Startet `f` als neuen Task und gibt seine PID zurück.
pub fn spawn(name: &'static str, f: impl FnOnce() + Send + 'static) -> Option<Pid> {
    reap();
    let mut task = Box::new(Task::new(name, State::Sleeping(u64::MAX)));
    task.own_stack = true;
    task.entry = Some(Box::new(f));
    // Einen freien Platz belegen. Bis der Stack fertig ist, "schläft" der
    // Task für immer, damit der Scheduler ihn nicht zu früh startet.
    let (slot, pid) = arch::without_interrupts(|| {
        let mut s = SCHEDULER.lock();
        let slot = s.insert(task)?;
        Some((slot, s.tasks[slot].as_ref().unwrap().pid))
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
            let slot = s.tasks.iter().position(|t| {
                t.as_ref()
                    .is_some_and(|t| t.state == State::Dead && t.saving == 0)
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
    SCHEDULER.lock().current().state = State::Dead;
    schedule();
    unreachable!("ein beendeter Task wurde wieder eingeplant");
}

/// Wählt den nächsten Task für diese CPU und wechselt zu ihm. Nur mit
/// ausgeschalteten Interrupts aufrufen.
fn schedule() {
    let (old_rsp, old_saving, new_rsp) = {
        let mut s = SCHEDULER.lock();
        let now = time::ticks();
        let cpu = arch::cpu_index();
        let (current, idle) = {
            let c = s.cpu();
            c.slice_left = TIME_SLICE;
            (c.current, c.idle)
        };
        if s.tasks[current].as_ref().unwrap().state == State::Running {
            s.tasks[current].as_mut().unwrap().state = State::Ready;
        }
        // Reihum den nächsten bereiten Task suchen. Leerlauf-Tasks zählen
        // nicht, und ein Task, der gerade noch gesichert wird, auch nicht.
        let start = s.cursor;
        let next = (1..=MAX_TASKS)
            .map(|i| (start + i) % MAX_TASKS)
            .find(|&i| {
                s.tasks[i].as_mut().is_some_and(|t| {
                    if let State::Sleeping(until) = t.state
                        && now >= until
                    {
                        t.state = State::Ready;
                    }
                    t.state == State::Ready && t.idle_of.is_none() && t.saving == 0
                })
            })
            .unwrap_or_else(|| {
                // Nichts zu tun: der alte Task weiter, wenn er noch will,
                // sonst der Leerlauf-Task dieser CPU.
                if s.tasks[current].as_ref().unwrap().state == State::Ready {
                    current
                } else {
                    idle
                }
            });
        s.cursor = next;
        let task = s.tasks[next].as_mut().unwrap();
        task.state = State::Running;
        task.cpu = cpu;
        if next == current {
            return;
        }
        s.cpu().current = next;
        let new_rsp = s.tasks[next].as_ref().unwrap().rsp;
        let old = s.tasks[current].as_mut().unwrap();
        old.saving = 1;
        (&raw mut old.rsp, &raw mut old.saving, new_rsp)
    };
    // Die Sperre ist hier schon wieder frei. Die Box des alten Tasks bewegt
    // sich nicht: Aufgeräumt wird ein toter Task erst, wenn `saving` wieder
    // 0 ist, und das setzt erst der Kontextwechsel selbst.
    unsafe { arch::context::switch(old_rsp, new_rsp, old_saving) };
}

/// Vom Timer-Interrupt: Rechenzeit zählen und nach Ablauf der Zeitscheibe
/// den nächsten Task einplanen.
pub fn preempt() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let switch = {
        let mut s = SCHEDULER.lock();
        let Some(c) = s.cpus[arch::cpu_index()].as_mut() else {
            return;
        };
        c.slice_left = c.slice_left.saturating_sub(1);
        let (current, idle, expired) = (c.current, c.idle, c.slice_left == 0);
        s.tasks[current].as_mut().unwrap().cpu_ticks += 1;
        // Der Leerlauf-Task gibt bei jedem Tick ab, falls Arbeit da ist.
        expired || current == idle
    };
    if switch {
        schedule();
    }
}

/// Blockiert den laufenden Task, bis `event` gemeldet wird und `ready()`
/// stimmt. `ready` wird unter der Sperre des Schedulers geprüft, so geht
/// kein Wecken verloren, auch nicht von einer anderen CPU. Es darf deshalb
/// keine Sperre nehmen, die jemand mit eingeschalteten Interrupts hält.
pub fn wait_for(event: Event, ready: impl Fn() -> bool) {
    loop {
        let done = arch::without_interrupts(|| {
            if !ACTIVE.load(Ordering::Acquire) {
                return ready();
            }
            let mut s = SCHEDULER.lock();
            if ready() {
                return true;
            }
            s.current().state = State::Blocked(event);
            drop(s);
            schedule();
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
        SCHEDULER.lock().current().state = State::Sleeping(until);
        schedule();
    });
}

/// Eine Zeile für `ps`.
pub struct Info {
    pub pid: Pid,
    pub name: &'static str,
    pub state: State,
    pub cpu: usize,
    pub cpu_ticks: u64,
}

/// Ruft `f` für jeden Task auf, nach PID sortiert. Beendete Tasks werden
/// vorher aufgeräumt.
pub fn for_each(mut f: impl FnMut(Info)) {
    reap();
    // Erst kopieren, dann ausgeben: Ausgeben darf nicht unter der Sperre passieren.
    let mut infos: [Option<(Pid, &'static str, State, usize, u64)>; MAX_TASKS] = [None; MAX_TASKS];
    arch::without_interrupts(|| {
        let s = SCHEDULER.lock();
        for (info, task) in infos.iter_mut().zip(s.tasks.iter()) {
            *info = task
                .as_ref()
                .map(|t| (t.pid, t.name, t.state, t.cpu, t.cpu_ticks));
        }
    });
    let mut list: alloc::vec::Vec<_> = infos.into_iter().flatten().collect();
    list.sort_by_key(|i| i.0);
    for (pid, name, state, cpu, cpu_ticks) in list {
        f(Info {
            pid,
            name,
            state,
            cpu,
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
