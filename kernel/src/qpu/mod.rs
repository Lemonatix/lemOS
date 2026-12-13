//! Das virtuelle QPU: ein simulierter Quantenprozessor als Gerät.
//!
//! Echte Quantenchips sind Co-Prozessoren: Ein Programm schickt einen
//! Schaltkreis als Job, das System übersetzt ihn für den Chip, führt ihn
//! viele Male aus („Shots“) und liefert eine Statistik der Messergebnisse
//! zurück. Genau so funktioniert dieses Gerät, nur dass statt eines Chips im
//! Kryostaten der Simulator aus [`crate::quantum`] rechnet:
//!
//! ```text
//! Programm ──submit──> Job-Warteschlange ──process──> Compiler ──> Chip (simuliert, mit Rauschen)
//!    ^                                                                   │
//!    └──────────────────────────── result: Zählung je Bitfolge <─────────┘
//! ```
//!
//! Die Schnittstelle für Programme ist [`submit`], [`process`] und [`result`].
//! Jeder Job geht an ein Gerät (`qpu0`, `qpu1`, ...). Hinter jedem Gerät
//! steckt ein Treiber mit der Schnittstelle [`backend::QpuBackend`]: heute
//! zwei Simulatoren, später echte Hardware.
//!
//! Wie ein Gerätetreiber in Linux hat das QPU einen eigenen Kernel-Task,
//! `qpud`. Er schläft, bis ein Job eingereicht wird, und rechnet ihn dann im
//! Hintergrund, während die Shell weiter bedienbar bleibt. Der Scheduler
//! teilt die CPU zwischen beiden auf.

pub mod backend;
pub mod calibration;
pub mod circuit;
pub mod command;
pub mod compiler;
pub mod noise;
pub mod placement;
pub mod qec;
pub mod realtime;
pub mod regions;
pub mod topology;

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use spin::Mutex;

use crate::quantum::{Complex, Gate, State, gates, random};
use crate::task::{self, Event};
use circuit::Circuit;
use calibration::{CALIBRATION, ChipNoise};
use compiler::{Compiled, Native, compile};
use noise::NoiseModel;
use topology::{MAX_PHYSICAL, Topology};

/// So viele Shots darf ein Job höchstens haben.
pub const MAX_SHOTS: u32 = 10_000;

/// Der Chip: ein 4×4-Gitter.
pub static TOPOLOGY: Topology = Topology::grid(4, 4);

/// Das aktuelle Rauschmodell des Geräts.
pub static NOISE: Mutex<NoiseModel> = Mutex::new(NoiseModel::DEFAULT);

/// √X = ½·[[1+i, 1−i], [1−i, 1+i]]
const SX: Gate = [
    [Complex::new(0.5, 0.5), Complex::new(0.5, -0.5)],
    [Complex::new(0.5, -0.5), Complex::new(0.5, 0.5)],
];

// --- Jobs: die Schnittstelle für Programme ----------------------------------------

pub type JobId = usize;

#[derive(Clone, Debug)]
pub enum Status {
    Queued,
    /// Wird gerade gerechnet.
    Running,
    Done(JobResult),
    Failed(&'static str),
}

#[derive(Clone, Debug)]
pub struct JobResult {
    /// Gemessene Bitfolgen (logische Qubits, Qubit 0 rechts) und wie oft sie
    /// vorkamen, häufigste zuerst.
    pub counts: Vec<(usize, u32)>,
    pub shots: u32,
    pub logical_qubits: usize,
    pub native_gates: usize,
    pub two_qubit_gates: usize,
    pub swaps: usize,
    pub depth: usize,
    /// Die physischen Qubits, auf denen der Job lief (Bit q = Qubit q),
    /// 0 bei Geräten ohne Chip-Bereiche.
    pub qubits: u16,
    /// Geschätzte Wahrscheinlichkeit für einen fehlerfreien Shot, falls das
    /// Gerät das weiß.
    pub estimate: Option<f64>,
}

pub struct Job {
    pub id: JobId,
    /// Das Gerät, auf dem der Job läuft (`qpuN`).
    pub device: usize,
    pub circuit: Circuit,
    pub shots: u32,
    pub status: Status,
    /// Der Bereich des Chips, solange der Job läuft (Bit q = Qubit q).
    pub qubits: u16,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

/// Reiht einen Schaltkreis als Job für das Gerät `qpuN` ein und gibt
/// seine Nummer zurück.
pub fn submit(device: usize, circuit: Circuit, shots: u32) -> Result<JobId, &'static str> {
    let backend = backend::device(device).ok_or("no such QPU device")?;
    if circuit.qubits() > backend.properties().qubits {
        return Err("circuit needs more qubits than the device has");
    }
    let mut jobs = JOBS.lock();
    let id = jobs.len() + 1;
    jobs.push(Job {
        id,
        device,
        circuit,
        shots: shots.clamp(1, MAX_SHOTS),
        status: Status::Queued,
        qubits: 0,
    });
    drop(jobs);
    kick();
    Ok(id)
}

/// Zählt Ereignisse, nach denen ein wartender Job vielleicht starten kann:
/// ein neuer Job, ein fertiger Job (Qubits frei) oder eine fertige
/// Kalibrierung. `qpud` vergleicht damit, ob es Neues gibt, ohne dafür eine
/// Sperre zu brauchen.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Weckt `qpud`, weil sich etwas geändert hat.
pub fn kick() {
    CHANGES.fetch_add(1, Ordering::Release);
    task::wake(Event::QpuJob);
}

/// Meldet die eingebauten Geräte an und startet die QPU-Dienste: `qpud`
/// verteilt Jobs auf die Geräte, `qcald` hält die Kalibrierung aktuell.
pub fn start_service() {
    backend::init();
    task::spawn("qpud", || {
        loop {
            let seen = CHANGES.load(Ordering::Acquire);
            process();
            task::wait_for(Event::QpuJob, || CHANGES.load(Ordering::Acquire) != seen);
        }
    })
    .expect("qpud konnte nicht gestartet werden");
    task::spawn("qcald", qcald).expect("qcald konnte nicht gestartet werden");
}

/// Der Kalibrierdienst. Jede Sekunde driftet der simulierte Chip ein wenig;
/// Qubits, die zu schlecht oder zu alt sind, misst `qcald` neu. Ein Qubit,
/// auf dem ein Job rechnet, wartet, bis der Job fertig ist.
fn qcald() {
    loop {
        task::sleep_ms(1000);
        CALIBRATION.lock().drift(&TOPOLOGY);
        calibrate(false);
    }
}

/// Kalibriert alle freien Qubits, die es nötig haben (`all`: alle freien).
/// Gibt zurück, wie viele es waren.
pub fn calibrate(all: bool) -> usize {
    let mut done = 0;
    for q in 0..TOPOLOGY.qubits() {
        let due = all || CALIBRATION.lock().qubit[q].needs_calibration();
        if !due || !regions::claim(1 << q, regions::Owner::Calibration) {
            continue;
        }
        // Eine Messung dauert auf echter Hardware Sekunden bis Minuten.
        task::sleep_ms(20);
        CALIBRATION.lock().recalibrate(&TOPOLOGY, q);
        regions::release(1 << q);
        done += 1;
    }
    if done > 0 {
        kick();
    }
    done
}

/// Rechnet `shots` verrauschte Shots verteilt auf so viele Tasks, wie CPUs
/// laufen. Der Scheduler verteilt die Tasks auf die CPUs; jeder zählt seine
/// Ergebnisse in eine gemeinsame Tabelle.
fn noisy_shots_parallel(
    chip: Chip,
    compiled: Compiled,
    noise: ChipNoise,
    feedback_ns: u32,
    shots: u32,
) -> Result<BTreeMap<usize, u32>, &'static str> {
    struct Shared {
        chip: Chip,
        compiled: Compiled,
        noise: ChipNoise,
        counts: Mutex<BTreeMap<usize, u32>>,
        error: Mutex<Option<&'static str>>,
        running: AtomicUsize,
    }
    let workers = (crate::arch::cpus_online() as u32).clamp(1, shots.max(1));
    let shared = Arc::new(Shared {
        chip,
        compiled,
        noise,
        counts: Mutex::new(BTreeMap::new()),
        error: Mutex::new(None),
        running: AtomicUsize::new(workers as usize),
    });
    for w in 0..workers {
        // Die Shots möglichst gleichmäßig verteilen.
        let mine = shots / workers + u32::from(w < shots % workers);
        let shared = shared.clone();
        let work = move || {
            let mut local: BTreeMap<usize, u32> = BTreeMap::new();
            for _ in 0..mine {
                match shared.chip.run(&shared.compiled, &shared.noise, feedback_ns) {
                    Ok(mut state) => {
                        let index = state.measure_all();
                        let bits = shared.chip.readout(index, &shared.compiled, &shared.noise);
                        *local.entry(bits).or_insert(0) += 1;
                    }
                    Err(message) => {
                        *shared.error.lock() = Some(message);
                        break;
                    }
                }
            }
            let mut counts = shared.counts.lock();
            for (bits, count) in local {
                *counts.entry(bits).or_insert(0) += count;
            }
            drop(counts);
            shared.running.fetch_sub(1, Ordering::AcqRel);
        };
        if task::spawn("qpu-shots", work).is_none() {
            return Err("no free task slot for the shot workers");
        }
    }
    while shared.running.load(Ordering::Acquire) > 0 {
        task::sleep_ms(10);
    }
    if let Some(message) = *shared.error.lock() {
        return Err(message);
    }
    let counts = core::mem::take(&mut *shared.counts.lock());
    Ok(counts)
}

/// Wartet, bis Job `id` fertig ist, und hilft dabei mit, falls `qpud`
/// gerade mit anderem beschäftigt ist.
pub fn wait(id: JobId) -> Option<Status> {
    loop {
        process();
        match result(id)? {
            Status::Queued | Status::Running => task::sleep_ms(10),
            status => return Some(status),
        }
    }
}

/// Startet alle wartenden Jobs, für die ihr Gerät gerade Platz hat. Jeder
/// gestartete Job rechnet in einem eigenen Task `qpu-job`, so laufen
/// mehrere Jobs gleichzeitig auf verschiedenen Bereichen eines Chips. Ein
/// Job, der nicht mehr hineinpasst, wartet, bis ein anderer fertig ist; ein
/// kleinerer dahinter darf vorbei. Gibt zurück, wie viele Jobs starteten.
pub fn process() -> usize {
    let queued: Vec<JobId> = JOBS
        .lock()
        .iter()
        .filter(|job| matches!(job.status, Status::Queued))
        .map(|job| job.id)
        .collect();
    let mut started = 0;
    for id in queued {
        // Als "läuft" markieren, damit nicht `qpud` und die Shell denselben
        // Job starten.
        let picked = {
            let mut jobs = JOBS.lock();
            let job = &mut jobs[id - 1];
            if matches!(job.status, Status::Queued) {
                job.status = Status::Running;
                Some((job.device, job.circuit.clone(), job.shots))
            } else {
                None
            }
        };
        let Some((device, circuit, shots)) = picked else {
            continue;
        };
        let Some(backend) = backend::device(device) else {
            finish(id, Err("the QPU device is gone"));
            continue;
        };
        let claim = match backend.claim(id, &circuit) {
            Ok(Some(claim)) => claim,
            Ok(None) => {
                // Gerade kein Platz: zurück in die Warteschlange.
                JOBS.lock()[id - 1].status = Status::Queued;
                continue;
            }
            Err(message) => {
                finish(id, Err(message));
                continue;
            }
        };
        JOBS.lock()[id - 1].qubits = claim.qubits;
        let work = Arc::new(Mutex::new(Some((backend, circuit, shots, claim))));
        let run = {
            let work = work.clone();
            move || {
                if let Some((backend, circuit, shots, claim)) = work.lock().take() {
                    let result = backend.run(&circuit, shots, &claim);
                    backend.release(&claim);
                    finish(id, result);
                }
            }
        };
        if task::spawn("qpu-job", run).is_none() {
            // Kein freier Task-Platz: dann eben hier rechnen.
            if let Some((backend, circuit, shots, claim)) = work.lock().take() {
                let result = backend.run(&circuit, shots, &claim);
                backend.release(&claim);
                finish(id, result);
            }
        }
        started += 1;
    }
    started
}

/// Trägt das Ergebnis von Job `id` ein und weckt `qpud`, weil jetzt
/// vielleicht ein wartender Job Platz hat.
fn finish(id: JobId, result: Result<JobResult, &'static str>) {
    let status = match result {
        Ok(result) => Status::Done(result),
        Err(message) => Status::Failed(message),
    };
    {
        let mut jobs = JOBS.lock();
        jobs[id - 1].status = status;
        jobs[id - 1].qubits = 0;
    }
    kick();
}

/// Der Status eines Jobs, falls es ihn gibt.
pub fn result(id: JobId) -> Option<Status> {
    let jobs = JOBS.lock();
    id.checked_sub(1)
        .and_then(|i| jobs.get(i))
        .map(|job| job.status.clone())
}

/// Ruft `f` für jeden Job auf (für die Übersicht in der Shell).
pub fn for_each_job(mut f: impl FnMut(&Job)) {
    for job in JOBS.lock().iter() {
        f(job);
    }
}

// --- Ausführung auf dem simulierten Chip --------------------------------------------

/// Führt einen kompilierten Schaltkreis mit den Fehlerraten `noise` aus.
pub fn execute(
    compiled: &Compiled,
    shots: u32,
    noise: &ChipNoise,
    qubits: u16,
) -> Result<JobResult, &'static str> {
    let chip = Chip::new(compiled)?;
    let n = compiled.logical_qubits;
    let mut counts: BTreeMap<usize, u32> = BTreeMap::new();

    let feedback_ns = realtime::path().latency_ns();
    if noise.gates_are_ideal() && !compiled.is_dynamic() {
        // Ohne Gatterfehler ist der Endzustand immer gleich: einmal rechnen,
        // dann nur noch würfeln.
        let state = chip.run(compiled, &ChipNoise::IDEAL, 0)?;
        let mut cumulative = Vec::new();
        cumulative
            .try_reserve_exact(state.amplitudes().len())
            .map_err(|_| "not enough memory")?;
        let mut sum = 0.0;
        for a in state.amplitudes() {
            sum += a.norm_sqr();
            cumulative.push(sum);
        }
        for _ in 0..shots {
            let r = random() * sum;
            let index = cumulative
                .partition_point(|&c| c <= r)
                .min(cumulative.len() - 1);
            let bits = chip.readout(index, compiled, noise);
            *counts.entry(bits).or_insert(0) += 1;
        }
    } else {
        // Mit Rauschen sieht jeder Shot anders aus, und jeder kostet einen
        // ganzen Simulationslauf. Darum teilen wir die Shots auf alle CPUs auf.
        counts = noisy_shots_parallel(chip, compiled.clone(), *noise, feedback_ns, shots)?;
    }

    let mut counts: Vec<(usize, u32)> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(JobResult {
        counts,
        shots,
        logical_qubits: n,
        native_gates: compiled.ops.len(),
        two_qubit_gates: compiled.two_qubit_gates(),
        swaps: compiled.swaps,
        depth: compiled.depth(TOPOLOGY.qubits()),
        qubits,
        estimate: Some(placement::estimate(compiled, noise)),
    })
}

/// Wie gut stimmt der kompilierte Schaltkreis (ohne Rauschen) mit dem
/// idealen überein? 1.0 heißt: exakt derselbe Zustand, bis auf eine globale
/// Phase. Damit lässt sich der Compiler prüfen.
pub fn fidelity(circuit: &Circuit) -> Result<f64, &'static str> {
    if circuit.is_dynamic() {
        return Err("compare needs a circuit without measure, reset, if or decode");
    }
    let ideal = circuit
        .simulate_ideal()
        .ok_or("could not simulate the circuit")?;
    let compiled =
        compile(circuit, &TOPOLOGY).map_err(|_| "circuit needs more qubits than the chip has")?;
    let chip = Chip::new(&compiled)?;
    let state = chip.run(&compiled, &ChipNoise::IDEAL, 0)?;
    let (mut re, mut im) = (0.0, 0.0);
    for (index, c) in state.amplitudes().iter().enumerate() {
        if c.norm_sqr() < 1e-20 || !chip.ancillas_zero(index, &compiled) {
            continue;
        }
        let i = ideal.amplitudes()[chip.to_logical(index, &compiled)];
        // conj(i) · c
        re += i.re * c.re + i.im * c.im;
        im += i.re * c.im - i.im * c.re;
    }
    Ok(re * re + im * im)
}

/// Der Teil des Chips, den ein kompilierter Schaltkreis wirklich benutzt.
/// Nur diese Qubits werden simuliert, das spart Speicher und Zeit: Ein
/// Schaltkreis auf 3 Qubits braucht 8 Amplituden, nicht 65 536.
struct Chip {
    /// Physisches Qubit → Index im Simulator.
    compact: [usize; MAX_PHYSICAL],
    qubits: usize,
}

impl Chip {
    fn new(compiled: &Compiled) -> Result<Self, &'static str> {
        let mut used = [false; MAX_PHYSICAL];
        for &p in &compiled.final_layout {
            used[p] = true;
        }
        for op in &compiled.ops {
            let (touched, n) = op.touched();
            for &q in &touched[..n] {
                used[q] = true;
            }
        }
        let mut compact = [usize::MAX; MAX_PHYSICAL];
        let mut qubits = 0;
        for (p, &u) in used.iter().enumerate() {
            if u {
                compact[p] = qubits;
                qubits += 1;
            }
        }
        if qubits == 0 {
            return Err("the circuit is empty");
        }
        Ok(Chip { compact, qubits })
    }

    /// Ein Shot. `feedback_ns` ist die Wartezeit, bis eine klassische
    /// Entscheidung nach einer Messung fällt (siehe [`realtime`]).
    fn run(
        &self,
        compiled: &Compiled,
        noise: &ChipNoise,
        feedback_ns: u32,
    ) -> Result<State, &'static str> {
        let mut state = State::new(self.qubits).map_err(|_| "not enough memory for the qubits")?;
        let c = |p: usize| self.compact[p];
        // Klassisches Register und ob seit der letzten Entscheidung gemessen
        // wurde (dann muss der Chip auf die Rückkopplung warten).
        let mut bits = 0u64;
        let mut fresh_measurement = false;
        let mut decoder = qec::RepetitionDecoder::new();
        for op in &compiled.ops {
            match *op {
                Native::Rz(q, theta) => {
                    // Virtuell auf echter Hardware, also ohne Fehler.
                    let _ = state.apply(&gates::rz(theta), c(q));
                }
                Native::Sx(q) => {
                    let _ = state.apply(&SX, c(q));
                    self.gate_noise(&mut state, noise, q);
                }
                Native::X(q) => {
                    let _ = state.apply(&gates::X, c(q));
                    self.gate_noise(&mut state, noise, q);
                }
                Native::Cz(a, b) => {
                    let _ = state.apply_controlled(&gates::Z, c(a), c(b));
                    let p = noise.two(a, b);
                    for q in [a, b] {
                        noise::depolarize(&mut state, c(q), p);
                        noise::damp(&mut state, c(q), noise.damping[q]);
                    }
                }
                Native::Measure(q, bit) => {
                    let mut one = state.measure(c(q)).map_err(|_| "measurement failed")?;
                    if noise.readout[q] > 0.0 && random() < noise.readout[q] {
                        one = !one;
                    }
                    bits = (bits & !(1 << bit)) | (u64::from(one) << bit);
                    fresh_measurement = true;
                }
                Native::Reset(q) => {
                    if state.measure(c(q)).map_err(|_| "reset failed")? {
                        let _ = state.apply(&gates::X, c(q));
                    }
                }
                Native::CondX(bit, q) | Native::CondZ(bit, q) => {
                    self.wait_for_feedback(&mut state, noise, feedback_ns, &mut fresh_measurement);
                    if bits & (1 << bit) != 0 {
                        if matches!(op, Native::CondX(..)) {
                            let _ = state.apply(&gates::X, c(q));
                            self.gate_noise(&mut state, noise, q);
                        } else {
                            let _ = state.apply(&gates::Z, c(q));
                        }
                    }
                }
                Native::Delay(q, ns) => realtime::idle(&mut state, c(q), noise.damping[q], ns),
                Native::Decode(a, b, d, s1, s2) => {
                    self.wait_for_feedback(&mut state, noise, feedback_ns, &mut fresh_measurement);
                    let flip = decoder.step(bits & (1 << s1) != 0, bits & (1 << s2) != 0);
                    if let Some(i) = flip {
                        let q = [a, b, d][i];
                        let _ = state.apply(&gates::X, c(q));
                        self.gate_noise(&mut state, noise, q);
                        qec::count_correction();
                    }
                }
            }
        }
        Ok(state)
    }

    fn gate_noise(&self, state: &mut State, noise: &ChipNoise, q: usize) {
        noise::depolarize(state, self.compact[q], noise.single[q]);
        noise::damp(state, self.compact[q], noise.damping[q]);
    }

    /// Nach einer Messung warten alle benutzten Qubits, bis die klassische
    /// Entscheidung gefallen ist. Mehrere Entscheidungen nach derselben
    /// Messung kosten die Wartezeit nur einmal.
    fn wait_for_feedback(
        &self,
        state: &mut State,
        noise: &ChipNoise,
        feedback_ns: u32,
        fresh_measurement: &mut bool,
    ) {
        if !*fresh_measurement {
            return;
        }
        *fresh_measurement = false;
        for p in 0..MAX_PHYSICAL {
            if self.compact[p] != usize::MAX {
                realtime::idle(state, self.compact[p], noise.damping[p], feedback_ns);
            }
        }
    }

    /// Liest den Basiszustand `index` aus: Bitfolge der logischen Qubits,
    /// jedes Bit mit dem Auslesefehler seines physischen Qubits.
    fn readout(&self, index: usize, compiled: &Compiled, noise: &ChipNoise) -> usize {
        let mut bits = self.to_logical(index, compiled);
        for (logical, &p) in compiled.final_layout.iter().enumerate() {
            if noise.readout[p] > 0.0 && random() < noise.readout[p] {
                bits ^= 1 << logical;
            }
        }
        bits
    }

    /// Übersetzt einen Basiszustand des Simulators in die Bitfolge der
    /// logischen Qubits.
    fn to_logical(&self, index: usize, compiled: &Compiled) -> usize {
        compiled
            .final_layout
            .iter()
            .enumerate()
            .map(|(logical, &p)| ((index >> self.compact[p]) & 1) << logical)
            .sum()
    }

    /// Sind alle Hilfs-Qubits (benutzt, aber ohne logisches Qubit) im
    /// Basiszustand `index` auf 0?
    fn ancillas_zero(&self, index: usize, compiled: &Compiled) -> bool {
        let mut logical_mask = 0;
        for &p in &compiled.final_layout {
            logical_mask |= 1 << self.compact[p];
        }
        index & !logical_mask == 0
    }
}
