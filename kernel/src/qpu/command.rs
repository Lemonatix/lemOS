//! Der lemsh-Befehl `qpu`: das virtuelle QPU von der Shell aus bedienen.
//!
//! Die Shell verhält sich dabei wie ein Programm: Sie baut einen Schaltkreis,
//! reicht ihn als Job ein und holt sich das Ergebnis ab.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use spin::Mutex;

use super::calibration::{CALIBRATION, MAX_AGE};
use super::circuit::{Circuit, Op};
use super::compiler::Native;
use super::noise::NoiseModel;
use super::placement::place;
use super::realtime::{self, FeedbackPath};
use super::regions::{self, Owner};
use super::{JobResult, qec as code};
use super::{NOISE, Status, TOPOLOGY};
use crate::{kprint, kprintln, time};

const DEFAULT_SHOTS: u32 = 100;

/// So viele verschiedene Ergebnisse zeigt das Histogramm höchstens.
const MAX_HISTOGRAM_LINES: usize = 16;

/// Der Schaltkreis, den die Shell gerade zusammenbaut.
static CIRCUIT: Mutex<Circuit> = Mutex::new(Circuit::new());

const USAGE: &str = "\
QPU devices: qpu0 = simulated 4x4 chip with noise (default), qpu1 = ideal simulator.
The circuit commands below work on the chip of qpu0:
  qpu info            chip layout and noise
  qpu devices         list QPU devices (* = where jobs go)
  qpu use N           send jobs to device qpuN
  qpu circuit GATES   new circuit, e.g. qpu circuit h 0; cx 0 5
  qpu add GATES       add gates to the circuit
  qpu demo bell|ghz   load a demo circuit
  qpu show            show the circuit
  qpu compile         show where the circuit goes and what the chip runs
  qpu compare         compare compiled and ideal result
  qpu noise off|on|P1 P2 READ DAMP   noise in percent
  qpu calib           quality of every qubit right now (qcald keeps it fresh)
  qpu calib now       recalibrate all free qubits
  qpu calib drift S   let the chip drift for S seconds at once
  qpu regions         which job uses which qubits
  qpu submit [SHOTS] [COPIES]  queue the circuit (COPIES times), qpud runs it
  qpu jobs            list jobs
  qpu exec            run all queued jobs
  qpu result ID       show the result of a job
  qpu wait ID         wait for a job, then show its result
  qpu run [SHOTS]     submit, exec and result in one go
  qpu feedback [kernel|user|cloud]  where decisions after a measurement run
  qpu teleport [SHOTS]  teleportation success for each feedback path
  qpu qec [ROUNDS] [SHOTS]  logical qubit with kernel decoder vs. physical qubit
Gates: h x y z s t K | rx ry rz K DEG | cx cz swap A B
Dynamic: measure K BIT | reset K | if BIT x|z K | delay K NS | decode A B C S1 S2";

const TELEPORT: &str = "ry 0 60; h 1; cx 1 2; cx 0 1; h 0; measure 0 0; measure 1 1; \
                        if 1 x 2; if 0 z 2; ry 2 -60";

/// Wird von lemsh mit allem nach `qpu` aufgerufen.
pub fn command(args: &str) {
    let args = args.trim();
    let (op, rest) = args.split_once(' ').unwrap_or((args, ""));
    if let Err(message) = run(op, rest.trim()) {
        kprintln!("qpu: {message}");
    }
}

fn run(op: &str, rest: &str) -> Result<(), &'static str> {
    match op {
        "" | "help" => kprintln!("{USAGE}"),
        "info" => info(),
        "devices" => devices(),
        "use" => {
            let n: usize = rest
                .trim_start_matches("qpu")
                .parse()
                .map_err(|_| "expected a device number, e.g. qpu use 1")?;
            let backend = super::backend::device(n).ok_or("no such QPU device")?;
            SELECTED.store(n, Ordering::Relaxed);
            kprintln!("Jobs now go to qpu{n} ({}).", backend.properties().name);
        }
        "circuit" => {
            let circuit = Circuit::parse(rest).map_err(|e| e.describe())?;
            kprintln!(
                "Circuit with {} gates on {} qubits.",
                circuit.ops.len(),
                circuit.qubits()
            );
            *CIRCUIT.lock() = circuit;
        }
        "add" => {
            let mut circuit = CIRCUIT.lock();
            circuit.append(rest).map_err(|e| e.describe())?;
            kprintln!(
                "Circuit with {} gates on {} qubits.",
                circuit.ops.len(),
                circuit.qubits()
            );
        }
        "demo" => {
            let text = match rest {
                "bell" => "h 0; cx 0 1",
                // Qubit 0 ist nur mit 1 und 4 verbunden, der Rest braucht SWAPs.
                "ghz" => "h 0; cx 0 1; cx 0 2; cx 0 3; cx 0 4; cx 0 5",
                // Qubit 0 (Zustand RY(60°)|0>) wird auf Qubit 2 teleportiert;
                // RY(-60°) am Ende dreht es zurück, also sollte Qubit 2 immer
                // 0 messen.
                "teleport" => TELEPORT,
                _ => return Err("demos: bell, ghz, teleport"),
            };
            *CIRCUIT.lock() = Circuit::parse(text).map_err(|e| e.describe())?;
            kprintln!("Loaded: {text}");
        }
        "show" => show(&current()?),
        "compile" => show_compiled(&current()?)?,
        "compare" => {
            let fidelity = super::fidelity(&current()?)?;
            kprintln!("Fidelity of compiled vs. ideal circuit: {fidelity:.6}");
        }
        "noise" => noise(rest)?,
        "calib" => calib(rest)?,
        "feedback" => {
            if !rest.is_empty() {
                let path = FeedbackPath::parse(rest).ok_or("paths: kernel, user, cloud")?;
                realtime::set_path(path);
            }
            let path = realtime::path();
            kprintln!(
                "Feedback after mid-circuit measurements: {} ({} ns wait)",
                path.name(),
                path.latency_ns()
            );
        }
        "teleport" => teleport(rest)?,
        "qec" => qec(rest)?,
        "regions" => show_regions(),
        "submit" => {
            // Optional mehrere Kopien auf einmal, wie bei einer Messreihe.
            let (shot_text, copies) = match rest.split_once(' ') {
                Some((s, c)) => (
                    s,
                    c.trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|c| (1..=8).contains(c))
                        .ok_or("copies must be between 1 and 8")?,
                ),
                None => (rest, 1),
            };
            let shots = shots(shot_text)?;
            let circuit = current()?;
            let first = super::submit(selected(), circuit.clone(), shots)?;
            for _ in 1..copies {
                super::submit(selected(), circuit.clone(), shots)?;
            }
            if copies == 1 {
                kprintln!("Job {first} queued, qpud runs it in the background ('qpu jobs').");
            } else {
                kprintln!(
                    "Jobs {first}-{} queued, qpud runs them side by side where they fit.",
                    first + copies - 1
                );
            }
        }
        "jobs" => jobs(),
        "exec" => {
            kprintln!("Running queued jobs ...");
            let start = time::ticks();
            super::process();
            let mut ids = Vec::new();
            super::for_each_job(|job| {
                if matches!(job.status, Status::Queued | Status::Running) {
                    ids.push(job.id);
                }
            });
            for &id in &ids {
                super::wait(id);
            }
            kprintln!(
                "{} job(s) done in {}.",
                ids.len(),
                Seconds(time::ticks() - start)
            );
        }
        "result" => {
            let id: usize = rest.parse().map_err(|_| "expected a job number")?;
            show_result(id)?;
        }
        "wait" => {
            let id: usize = rest.parse().map_err(|_| "expected a job number")?;
            super::wait(id).ok_or("no such job")?;
            show_result(id)?;
        }
        "run" => {
            let circuit = current()?;
            if circuit.qubits() > 10 && !NOISE.lock().gates_are_ideal() {
                kprintln!(
                    "Simulating noise on many qubits takes a while (try 'qpu noise off') ..."
                );
            }
            let id = super::submit(selected(), circuit, shots(rest)?)?;
            let start = time::ticks();
            super::wait(id);
            show_result(id)?;
            kprintln!("Took {}.", Seconds(time::ticks() - start));
        }
        _ => return Err("unknown operation. Type 'qpu' for help."),
    }
    Ok(())
}

fn current() -> Result<Circuit, &'static str> {
    let circuit = CIRCUIT.lock();
    if circuit.ops.is_empty() {
        return Err("no circuit yet. Try 'qpu demo ghz'.");
    }
    Ok(circuit.clone())
}

fn shots(text: &str) -> Result<u32, &'static str> {
    if text.is_empty() {
        return Ok(DEFAULT_SHOTS);
    }
    let shots: u32 = text.parse().map_err(|_| "expected a number of shots")?;
    if shots == 0 || shots > super::MAX_SHOTS {
        return Err("shots must be between 1 and 10000");
    }
    Ok(shots)
}

fn info() {
    kprintln!(
        "Chip: {}x{} grid, two-qubit gates only between neighbors:",
        TOPOLOGY.rows(),
        TOPOLOGY.columns()
    );
    for row in 0..TOPOLOGY.rows() {
        kprint!("  ");
        for column in 0..TOPOLOGY.columns() {
            let q = row * TOPOLOGY.columns() + column;
            if column > 0 {
                kprint!(" - ");
            }
            kprint!("{q:>2}");
        }
        kprintln!();
        if row + 1 < TOPOLOGY.rows() {
            kprint!("  ");
            for column in 0..TOPOLOGY.columns() {
                kprint!("{}", if column > 0 { "    |" } else { " |" });
            }
            kprintln!();
        }
    }
    kprintln!("Native gates: RZ (error-free), SX, X, CZ");
    print_noise(&NOISE.lock());
}

fn print_noise(n: &NoiseModel) {
    kprintln!(
        "Noise: 1q {:.2}%, 2q {:.2}%, readout {:.2}%, damping {:.2}%",
        n.single * 100.0,
        n.two * 100.0,
        n.readout * 100.0,
        n.damping * 100.0
    );
}

fn noise(rest: &str) -> Result<(), &'static str> {
    let model = match rest {
        "" => {
            print_noise(&NOISE.lock());
            return Ok(());
        }
        "off" => NoiseModel::IDEAL,
        "on" | "default" => NoiseModel::DEFAULT,
        _ => {
            let values: Vec<f64> = rest
                .split_whitespace()
                .map(|w| w.parse::<f64>().map(|p| p / 100.0))
                .collect::<Result<_, _>>()
                .map_err(|_| "expected four percentages")?;
            let [single, two, readout, damping] = values[..] else {
                return Err("expected four percentages: 1q 2q readout damping");
            };
            if values.iter().any(|&p| !(0.0..=1.0).contains(&p)) {
                return Err("percentages must be between 0 and 100");
            }
            NoiseModel {
                single,
                two,
                readout,
                damping,
            }
        }
    };
    *NOISE.lock() = model;
    print_noise(&model);
    Ok(())
}

fn show(circuit: &Circuit) {
    kprintln!("{} qubits, {} gates:", circuit.qubits(), circuit.ops.len());
    for op in &circuit.ops {
        match *op {
            Op::H(q) => kprintln!("  h {q}"),
            Op::X(q) => kprintln!("  x {q}"),
            Op::Y(q) => kprintln!("  y {q}"),
            Op::Z(q) => kprintln!("  z {q}"),
            Op::S(q) => kprintln!("  s {q}"),
            Op::T(q) => kprintln!("  t {q}"),
            Op::Rx(q, t) => kprintln!("  rx {q} {:.1}", t.to_degrees()),
            Op::Ry(q, t) => kprintln!("  ry {q} {:.1}", t.to_degrees()),
            Op::Rz(q, t) => kprintln!("  rz {q} {:.1}", t.to_degrees()),
            Op::Cx(a, b) => kprintln!("  cx {a} {b}"),
            Op::Cz(a, b) => kprintln!("  cz {a} {b}"),
            Op::Swap(a, b) => kprintln!("  swap {a} {b}"),
            Op::Measure(q, c) => kprintln!("  measure {q} {c}"),
            Op::Reset(q) => kprintln!("  reset {q}"),
            Op::CondX(c, q) => kprintln!("  if {c} x {q}"),
            Op::CondZ(c, q) => kprintln!("  if {c} z {q}"),
            Op::Delay(q, ns) => kprintln!("  delay {q} {ns}"),
            Op::Decode(a, b, c, s1, s2) => kprintln!("  decode {a} {b} {c} {s1} {s2}"),
        }
    }
}

fn show_compiled(circuit: &Circuit) -> Result<(), &'static str> {
    if circuit.qubits() > TOPOLOGY.qubits() {
        return Err("circuit needs more qubits than the chip has");
    }
    let noise = CALIBRATION.lock().snapshot(&TOPOLOGY, &NOISE.lock());
    let placement = place(circuit, &TOPOLOGY, &noise, regions::available())
        .ok_or("no free region on the chip right now, try again when jobs are done")?;
    kprint!("Placed on qubits");
    print_mask(placement.qubits);
    kprintln!(
        " (best free region now), estimated success {:.1}%",
        placement.estimate * 100.0
    );
    let compiled = placement.compiled;
    kprintln!(
        "{} native gates ({} CZ), {} SWAPs inserted, depth {}",
        compiled.ops.len(),
        compiled.two_qubit_gates(),
        compiled.swaps,
        compiled.depth(TOPOLOGY.qubits())
    );
    // Lange Programme kompakt in Zeilen zu je sechs Gattern.
    for chunk in compiled.ops.chunks(6) {
        kprint!(" ");
        for op in chunk {
            match *op {
                Native::Rz(q, t) => kprint!(" rz({:.0}) q{q};", t.to_degrees()),
                Native::Sx(q) => kprint!(" sx q{q};"),
                Native::X(q) => kprint!(" x q{q};"),
                Native::Cz(a, b) => kprint!(" cz q{a},q{b};"),
                Native::Measure(q, c) => kprint!(" measure q{q}->c{c};"),
                Native::Reset(q) => kprint!(" reset q{q};"),
                Native::CondX(c, q) => kprint!(" if(c{c}) x q{q};"),
                Native::CondZ(c, q) => kprint!(" if(c{c}) z q{q};"),
                Native::Delay(q, ns) => kprint!(" delay({ns}ns) q{q};"),
                Native::Decode(a, b, d, s1, s2) => {
                    kprint!(" decode(c{s1},c{s2}) q{a},q{b},q{d};")
                }
            }
        }
        kprintln!();
    }
    kprint!("Final layout (logical -> physical):");
    for (logical, physical) in compiled.final_layout.iter().enumerate() {
        kprint!(" {logical}->{physical}");
    }
    kprintln!();
    Ok(())
}

/// Das Gerät, an das die Shell Jobs schickt.
static SELECTED: AtomicUsize = AtomicUsize::new(0);

fn selected() -> usize {
    SELECTED.load(Ordering::Relaxed)
}

fn devices() {
    for n in 0..super::backend::count() {
        let Some(backend) = super::backend::device(n) else {
            continue;
        };
        let p = backend.properties();
        let mark = if n == selected() { "*" } else { " " };
        kprintln!(
            "{mark} qpu{n}  {:<10} {:>2} qubits  {}",
            p.name,
            p.qubits,
            p.description
        );
        kprintln!(
            "          coupling: {}, native gates: {}, noise: {}",
            p.coupling.unwrap_or("all-to-all"),
            p.native_gates,
            if p.noisy { "yes" } else { "no" }
        );
    }
}

fn jobs() {
    let mut any = false;
    super::for_each_job(|job| {
        any = true;
        let status = match &job.status {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Done(_) => "done",
            Status::Failed(_) => "failed",
        };
        kprint!(
            "  job {:>3} on qpu{}: {:>2} qubits, {:>3} gates, {:>5} shots, {status}",
            job.id,
            job.device,
            job.circuit.qubits(),
            job.circuit.ops.len(),
            job.shots
        );
        let qubits = match &job.status {
            Status::Done(result) => result.qubits,
            _ => job.qubits,
        };
        if qubits != 0 {
            kprint!(", qubits");
            print_mask(qubits);
        }
        kprintln!();
    });
    if !any {
        kprintln!("No jobs yet.");
    }
}

fn show_result(id: usize) -> Result<(), &'static str> {
    let result = match super::result(id).ok_or("no such job")? {
        Status::Queued | Status::Running => {
            return Err("job is not finished yet, qpud is working on it.");
        }
        Status::Failed(message) => return Err(message),
        Status::Done(result) => result,
    };
    kprintln!(
        "Job {id}: {} shots, {} native gates ({} CZ, {} SWAPs), depth {}",
        result.shots,
        result.native_gates,
        result.two_qubit_gates,
        result.swaps,
        result.depth
    );
    if result.qubits != 0 {
        kprint!("Ran on qubits");
        print_mask(result.qubits);
        if let Some(estimate) = result.estimate {
            kprint!(", estimated success {:.1}%", estimate * 100.0);
        }
        kprintln!();
    }
    let best = result.counts.first().map_or(1, |c| c.1).max(1);
    for &(bits, count) in result.counts.iter().take(MAX_HISTOGRAM_LINES) {
        kprint!("  |");
        for k in (0..result.logical_qubits).rev() {
            kprint!("{}", (bits >> k) & 1);
        }
        kprint!(">  {count:>5}  ");
        for _ in 0..(count as usize * 30).div_ceil(best as usize) {
            kprint!("#");
        }
        kprintln!();
    }
    if result.counts.len() > MAX_HISTOGRAM_LINES {
        kprintln!(
            "  ... and {} more outcomes",
            result.counts.len() - MAX_HISTOGRAM_LINES
        );
    }
    Ok(())
}

/// Reicht `circuit` beim ausgewählten Gerät ein und wartet auf das Ergebnis.
fn run_job(circuit: Circuit, shots: u32) -> Result<JobResult, &'static str> {
    let id = super::submit(selected(), circuit, shots)?;
    match super::wait(id).ok_or("no such job")? {
        Status::Done(result) => Ok(result),
        Status::Failed(message) => Err(message),
        Status::Queued | Status::Running => Err("job did not finish"),
    }
}

/// Anteil der Shots, für die `good` gilt.
fn share(result: &JobResult, good: impl Fn(usize) -> bool) -> f64 {
    let hits: u32 = result
        .counts
        .iter()
        .filter(|&&(bits, _)| good(bits))
        .map(|&(_, n)| n)
        .sum();
    f64::from(hits) / f64::from(result.shots.max(1))
}

/// Teleportation über jeden Rückkopplungs-Weg: Wie oft kommt der Zustand
/// richtig an?
fn teleport(rest: &str) -> Result<(), &'static str> {
    let shots = if rest.is_empty() { 1000 } else { shots(rest)? };
    let circuit = Circuit::parse(TELEPORT).map_err(|e| e.describe())?;
    let before = realtime::path();
    kprintln!("Teleporting RY(60) from qubit 0 to qubit 2, {shots} shots per path:");
    for path in FeedbackPath::ALL {
        realtime::set_path(path);
        let result = run_job(circuit.clone(), shots);
        realtime::set_path(before);
        let result = result?;
        kprintln!(
            "  {:<7} {:>8} ns wait   arrived correctly {:>5.1}%",
            path.name(),
            path.latency_ns(),
            share(&result, |bits| bits & 0b100 == 0) * 100.0
        );
    }
    kprintln!("Deciding in the kernel keeps the qubits alive; a round trip to the cloud does not.");
    Ok(())
}

/// Ein logisches Qubit (Repetition Code, Decoder im Kernel) gegen ein
/// einzelnes physisches Qubit, beide gleich lange in |1>.
fn qec(rest: &str) -> Result<(), &'static str> {
    let mut words = rest.split_whitespace();
    let rounds = match words.next() {
        Some(w) => w
            .parse::<usize>()
            .ok()
            .filter(|r| (1..=code::MAX_ROUNDS).contains(r))
            .ok_or("rounds must be between 1 and 30")?,
        None => 10,
    };
    let shots = match words.next() {
        Some(w) => shots(w)?,
        None => 500,
    };
    let path = realtime::path();
    kprintln!(
        "Keeping |1> for {rounds} rounds of {} ns ({} feedback), {shots} shots ...",
        code::round_ns(),
        path.name()
    );
    let start = time::ticks();
    let corrections = code::corrections();
    let physical = run_job(code::physical_memory(rounds), shots)?;
    let logical = run_job(code::logical_memory(rounds), shots)?;
    let p_error = share(&physical, |bits| bits & 1 == 0);
    let l_error = share(&logical, |bits| !code::majority(bits));
    kprint!("  physical qubit:             error {:>5.1}%", p_error * 100.0);
    if physical.qubits != 0 {
        kprint!("   (qubit");
        print_mask(physical.qubits);
        kprint!(")");
    }
    kprintln!();
    kprint!("  logical qubit (5 physical): error {:>5.1}%", l_error * 100.0);
    if logical.qubits != 0 {
        kprint!("   (qubits");
        print_mask(logical.qubits);
        kprint!(")");
    }
    kprintln!();
    kprintln!(
        "  kernel decoder applied {} corrections, took {}.",
        code::corrections() - corrections,
        Seconds(time::ticks() - start)
    );
    if l_error < p_error {
        kprintln!("Error correction wins: the logical qubit keeps its state better.");
    } else {
        kprintln!("The physical qubit wins here: noise or feedback is too slow for the code.");
    }
    Ok(())
}

/// Gibt die Qubits einer Bitmaske aus, z. B. " 9 10 13 14".
fn print_mask(mask: u16) {
    for q in 0..TOPOLOGY.qubits() {
        if mask & (1 << q) != 0 {
            kprint!(" {q}");
        }
    }
}

fn calib(rest: &str) -> Result<(), &'static str> {
    let (op, arg) = rest.split_once(' ').unwrap_or((rest, ""));
    match op {
        "" => {}
        "now" => {
            let n = super::calibrate(true);
            kprintln!("Recalibrated {n} qubit(s); qubits in use by jobs were skipped.");
        }
        "drift" => {
            let seconds: u32 = arg
                .trim()
                .parse()
                .map_err(|_| "expected seconds, e.g. qpu calib drift 600")?;
            let mut cal = CALIBRATION.lock();
            for _ in 0..seconds.min(100_000) {
                cal.drift(&TOPOLOGY);
            }
            drop(cal);
            kprintln!("The chip drifted for {seconds} s. qcald will recalibrate what got bad.");
        }
        _ => return Err("usage: qpu calib [now | drift SECONDS]"),
    }
    let cal = CALIBRATION.lock();
    let noise = cal.snapshot(&TOPOLOGY, &NOISE.lock());
    kprintln!(
        "Calibration of qpu0: {} s of drift, {} defects, {} recalibrations by qcald",
        cal.steps,
        cal.defects,
        cal.recalibrations
    );
    kprintln!("  qubit   1q err  readout   T1 (us)  age (s)  state");
    for q in 0..TOPOLOGY.qubits() {
        let c = &cal.qubit[q];
        let state = match regions::owner(q) {
            Owner::Job(_) => "in use",
            Owner::Calibration => "calibrating",
            Owner::Free if c.needs_calibration() => {
                if c.age > MAX_AGE {
                    "old"
                } else {
                    "drifted"
                }
            }
            Owner::Free => "ok",
        };
        kprintln!(
            "  {q:>5}  {:>6.2}%  {:>6.2}%  {:>8.1}  {:>7}  {state}",
            noise.single[q] * 100.0,
            noise.readout[q] * 100.0,
            noise.t1_us(q),
            c.age
        );
    }
    // Die Koppler kurz zusammengefasst: bester und schlechtester CZ.
    let mut best = (f64::MAX, 0, 0);
    let mut worst = (0.0, 0, 0);
    for a in 0..TOPOLOGY.qubits() {
        for b in TOPOLOGY.neighbors(a).filter(|&b| b > a) {
            let p = noise.two(a, b);
            if p < best.0 {
                best = (p, a, b);
            }
            if p > worst.0 {
                worst = (p, a, b);
            }
        }
    }
    kprintln!(
        "  CZ error: best {:.2}% ({}-{}), worst {:.2}% ({}-{})",
        best.0 * 100.0,
        best.1,
        best.2,
        worst.0 * 100.0,
        worst.1,
        worst.2
    );
    Ok(())
}

fn show_regions() {
    kprintln!("Qubits of qpu0 (number = job, c = calibrating, . = free):");
    for row in 0..TOPOLOGY.rows() {
        kprint!("  ");
        for column in 0..TOPOLOGY.columns() {
            match regions::owner(row * TOPOLOGY.columns() + column) {
                Owner::Free => kprint!("   ."),
                Owner::Calibration => kprint!("   c"),
                Owner::Job(id) => kprint!("{id:>4}"),
            }
        }
        kprintln!();
    }
    kprintln!(
        "{} job(s) running side by side, one free qubit between regions.",
        regions::jobs_running()
    );
}

/// Gibt Timer-Ticks als Sekunden aus.
struct Seconds(u64);

impl core::fmt::Display for Seconds {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let hz = u64::from(time::TIMER_HZ);
        write!(f, "{}.{:02} s", self.0 / hz, (self.0 % hz) * 100 / hz)
    }
}
