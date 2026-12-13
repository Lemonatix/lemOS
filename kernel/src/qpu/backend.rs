//! Die Treiber-Schnittstelle für Quantenprozessoren: [`QpuBackend`].
//!
//! Jedes QPU, das lemOS kennt, ist ein Gerät `qpu0`, `qpu1`, ... hinter
//! derselben Schnittstelle. Programme (und die Shell) reichen einen
//! Schaltkreis ein und bekommen eine Zählung der Messergebnisse zurück. Ob
//! dahinter der eingebaute Simulator, ein lokaler Chip oder ein Gerät in der
//! Cloud rechnet, sieht man nur an den [`Properties`]. Die Aufteilung folgt
//! QDMI (Munich Quantum Software Stack): Eigenschaften abfragen, Job starten,
//! Ergebnis holen.
//!
//! Heute gibt es zwei Backends:
//! - `qpu0` [`ChipSimulator`]: ein simulierter Chip mit 4×4-Gitter, nativen
//!   Gattern, Compiler und Rauschen. So verhält sich echte Hardware.
//! - `qpu1` [`IdealSimulator`]: rechnet den Schaltkreis exakt, ohne
//!   Topologie und ohne Rauschen. Die Referenz, gegen die man vergleicht.
//!
//! Ein Treiber für echte Hardware muss nur [`QpuBackend`] umsetzen und sich
//! mit [`register`] anmelden.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use spin::Mutex;

use super::circuit::Circuit;
use super::{JobResult, NOISE, TOPOLOGY};
use crate::quantum::{MAX_QUBITS, random};

/// Was ein Gerät über sich verrät.
pub struct Properties {
    /// Kurzer Name, z. B. "chip-sim".
    pub name: &'static str,
    pub description: &'static str,
    pub qubits: usize,
    /// Welche Qubit-Paare direkt ein Zwei-Qubit-Gatter haben (`None` = alle).
    pub coupling: Option<&'static str>,
    /// Die Gatter, die das Gerät selbst ausführt.
    pub native_gates: &'static str,
    /// Ob das Gerät Rauschen hat (echte Hardware: immer).
    pub noisy: bool,
}

/// Die Schnittstelle, die jeder QPU-Treiber umsetzt.
pub trait QpuBackend: Send + Sync {
    fn properties(&self) -> Properties;

    /// Führt `circuit` `shots`-mal aus und zählt die Messergebnisse. Darf
    /// lange dauern; es läuft im Kernel-Task `qpud`.
    fn run(&self, circuit: &Circuit, shots: u32) -> Result<JobResult, &'static str>;
}

/// Der simulierte Chip: 4×4-Gitter, nativ RZ, SX, X, CZ, mit Rauschen.
pub struct ChipSimulator;

impl QpuBackend for ChipSimulator {
    fn properties(&self) -> Properties {
        Properties {
            name: "chip-sim",
            description: "simulated 4x4 chip with compiler and noise",
            qubits: TOPOLOGY.qubits(),
            coupling: Some("4x4 grid, neighbors only"),
            native_gates: "RZ SX X CZ",
            noisy: !NOISE.lock().gates_are_ideal(),
        }
    }

    fn run(&self, circuit: &Circuit, shots: u32) -> Result<JobResult, &'static str> {
        let noise = *NOISE.lock();
        super::execute(circuit, shots, &noise)
    }
}

/// Exakte Simulation ohne Chip: alle Qubits verbunden, kein Rauschen.
pub struct IdealSimulator;

impl QpuBackend for IdealSimulator {
    fn properties(&self) -> Properties {
        Properties {
            name: "ideal-sim",
            description: "exact state vector, no topology, no noise",
            qubits: MAX_QUBITS,
            coupling: None,
            native_gates: "all lemOS gates",
            noisy: false,
        }
    }

    fn run(&self, circuit: &Circuit, shots: u32) -> Result<JobResult, &'static str> {
        let state = circuit
            .simulate_ideal()
            .ok_or("circuit is too large for the simulator")?;
        // Einmal rechnen, dann würfeln: Ohne Rauschen ist der Endzustand
        // bei jedem Shot derselbe.
        let mut cumulative = Vec::new();
        cumulative
            .try_reserve_exact(state.amplitudes().len())
            .map_err(|_| "not enough memory")?;
        let mut sum = 0.0;
        for a in state.amplitudes() {
            sum += a.norm_sqr();
            cumulative.push(sum);
        }
        let mut counts: BTreeMap<usize, u32> = BTreeMap::new();
        for _ in 0..shots {
            let r = random() * sum;
            let index = cumulative
                .partition_point(|&c| c <= r)
                .min(cumulative.len() - 1);
            *counts.entry(index).or_insert(0) += 1;
        }
        let mut counts: Vec<(usize, u32)> = counts.into_iter().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Ok(JobResult {
            counts,
            shots,
            logical_qubits: circuit.qubits(),
            native_gates: circuit.ops.len(),
            two_qubit_gates: circuit
                .ops
                .iter()
                .filter(|op| op.qubits().1.is_some())
                .count(),
            swaps: 0,
            depth: circuit.depth(),
        })
    }
}

/// Alle angemeldeten Geräte; die Nummer ist der Index (`qpu0`, `qpu1`, ...).
static DEVICES: Mutex<Vec<Arc<dyn QpuBackend>>> = Mutex::new(Vec::new());

/// Meldet ein Gerät an und gibt seine Nummer zurück.
pub fn register(backend: Arc<dyn QpuBackend>) -> usize {
    let mut devices = DEVICES.lock();
    devices.push(backend);
    devices.len() - 1
}

/// Das Gerät `qpuN`, falls es das gibt.
pub fn device(n: usize) -> Option<Arc<dyn QpuBackend>> {
    DEVICES.lock().get(n).cloned()
}

/// Wie viele Geräte angemeldet sind.
pub fn count() -> usize {
    DEVICES.lock().len()
}

/// Meldet die eingebauten Simulatoren an.
pub fn init() {
    register(Arc::new(ChipSimulator));
    register(Arc::new(IdealSimulator));
}
