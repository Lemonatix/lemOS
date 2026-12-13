//! Kalibrierung: wie gut jedes einzelne Qubit gerade ist.
//!
//! Auf einem echten Chip ist kein Qubit wie das andere. Fertigungsschwankungen
//! machen manche Qubits dauerhaft schlechter, und mit der Zeit driften alle:
//! Frequenzen verschieben sich, und ab und zu koppelt ein Defekt im Material
//! (ein „Zwei-Niveau-System“) an ein Qubit und macht es plötzlich viel
//! schlechter. Darum misst ein Rechenzentrum seine Chips mehrmals am Tag neu.
//!
//! lemOS behandelt das wie ein Betriebssystem eine Ressource:
//! - Der Kernel kennt für jedes Qubit und jeden Koppler die aktuelle Güte
//!   ([`Calibration`]) und legt Schaltungen auf die besten Qubits
//!   ([`super::placement`]).
//! - Der Dienst `qcald` lässt die Werte driften (das ist die Simulation des
//!   Chips) und kalibriert Qubits nach, die zu schlecht oder zu alt geworden
//!   sind. Qubits, auf denen gerade ein Job rechnet, fasst er nicht an.
//!
//! Gespeichert werden Faktoren relativ zum Rauschmodell aus
//! [`super::NOISE`]: Faktor 1 heißt „so gut wie im Modell“, 3 heißt „dreimal so
//! viele Fehler“. So schaltet `qpu noise off` weiterhin alles Rauschen ab.

use spin::Mutex;

use super::noise::NoiseModel;
use super::topology::{MAX_PHYSICAL, Topology};
use crate::quantum::random;

/// Wie lange ein Gatter dauert (Nanosekunden). Damit wird aus der Dämpfung
/// pro Gatter die Lebensdauer T1, die man von echten Chips kennt.
pub const GATE_NS: f64 = 50.0;

/// Nach so vielen Drift-Schritten (Sekunden) gilt eine Kalibrierung als alt.
pub const MAX_AGE: u32 = 120;

/// Ab diesem Vielfachen der Fertigungsgüte wird ein Qubit nachkalibriert.
pub const DRIFT_LIMIT: f64 = 2.0;

#[derive(Clone, Copy, Debug)]
pub struct QubitCal {
    /// Fehler-Faktor der Ein-Qubit-Gatter.
    pub gate: f64,
    /// Fehler-Faktor der Auslese.
    pub readout: f64,
    /// Faktor der Dämpfung (kleiner = längeres T1).
    pub damping: f64,
    /// Die Güte nach der Fertigung, zu der eine Kalibrierung zurückführt.
    pub baseline: f64,
    /// Drift-Schritte seit der letzten Kalibrierung.
    pub age: u32,
}

impl QubitCal {
    const fn new(baseline: f64) -> Self {
        QubitCal {
            gate: baseline,
            readout: baseline,
            damping: baseline,
            baseline,
            age: 0,
        }
    }

    /// Ein Wert für die Güte: der schlechteste der drei Faktoren.
    pub fn worst(&self) -> f64 {
        self.gate.max(self.readout).max(self.damping)
    }

    /// Muss das Qubit nachkalibriert werden?
    pub fn needs_calibration(&self) -> bool {
        self.worst() > DRIFT_LIMIT * self.baseline || self.age > MAX_AGE
    }
}

/// Die Güte des ganzen Chips.
pub struct Calibration {
    pub qubit: [QubitCal; MAX_PHYSICAL],
    /// Fehler-Faktor des CZ zwischen q und seinem rechten (Index 2q) bzw.
    /// unteren Nachbarn (Index 2q+1).
    coupler: [f64; 2 * MAX_PHYSICAL],
    coupler_baseline: [f64; 2 * MAX_PHYSICAL],
    /// Wie viele Drift-Schritte es schon gab.
    pub steps: u64,
    /// Wie viele Qubits `qcald` schon nachkalibriert hat.
    pub recalibrations: u64,
    /// Wie viele Defekte (plötzliche Sprünge) es gab.
    pub defects: u64,
}

/// Fertigungsgüte des Chips: jedes Boot gleich, wie bei echter Hardware.
/// Qubit 5 sitzt mitten im Gitter und ist ein schlechtes Exemplar, Qubit 10
/// ist besonders gut.
const BASELINE: [f64; MAX_PHYSICAL] = [
    1.0, 0.8, 1.2, 0.9, //
    1.1, 3.5, 0.9, 1.3, //
    0.7, 1.0, 0.5, 1.1, //
    1.4, 0.9, 0.8, 1.2,
];

pub static CALIBRATION: Mutex<Calibration> = Mutex::new(Calibration::new());

impl Calibration {
    const fn new() -> Self {
        let mut qubit = [QubitCal::new(1.0); MAX_PHYSICAL];
        let mut coupler = [1.0; 2 * MAX_PHYSICAL];
        let mut q = 0;
        while q < MAX_PHYSICAL {
            qubit[q] = QubitCal::new(BASELINE[q]);
            q += 1;
        }
        // Ein Koppler ist so gut wie seine beiden Qubits im Mittel. Dafür
        // brauchen wir den Nachbarn, also das Gitter (4 Spalten).
        let mut i = 0;
        while i < 2 * MAX_PHYSICAL {
            let a = i / 2;
            let b = if i % 2 == 0 { a + 1 } else { a + 4 };
            if b < MAX_PHYSICAL {
                coupler[i] = (BASELINE[a] + BASELINE[b]) / 2.0;
            }
            i += 1;
        }
        Calibration {
            qubit,
            coupler,
            coupler_baseline: coupler,
            steps: 0,
            recalibrations: 0,
            defects: 0,
        }
    }

    /// Index des Kopplers zwischen den Nachbarn `a` und `b`.
    fn coupler_index(topology: &Topology, a: usize, b: usize) -> usize {
        let (low, high) = (a.min(b), a.max(b));
        if high == low + 1 && low / topology.columns() == high / topology.columns() {
            2 * low
        } else {
            2 * low + 1
        }
    }

    /// Ein Drift-Schritt (etwa eine Sekunde Laborzeit): Jeder Wert wandert
    /// ein wenig, und selten trifft ein Defekt ein Qubit.
    pub fn drift(&mut self, topology: &Topology) {
        self.steps += 1;
        for q in 0..topology.qubits() {
            let cal = &mut self.qubit[q];
            cal.gate *= wander();
            cal.readout *= wander();
            cal.damping *= wander();
            cal.age += 1;
            // Etwa alle drei Minuten trifft es irgendein Qubit.
            if random() < 0.0005 {
                cal.gate *= 4.0;
                cal.damping *= 4.0;
                self.defects += 1;
            }
        }
        for c in self.coupler.iter_mut() {
            *c *= wander();
        }
    }

    /// Misst Qubit `q` neu: Seine Werte gehen auf die Fertigungsgüte zurück
    /// (mit etwas Messrauschen), ebenso die Koppler an ihm.
    pub fn recalibrate(&mut self, topology: &Topology, q: usize) {
        let cal = &mut self.qubit[q];
        cal.gate = cal.baseline * jitter();
        cal.readout = cal.baseline * jitter();
        cal.damping = cal.baseline * jitter();
        cal.age = 0;
        for n in topology.neighbors(q) {
            let i = Self::coupler_index(topology, q, n);
            self.coupler[i] = self.coupler_baseline[i] * jitter();
        }
        self.recalibrations += 1;
    }

    /// Die Fehlerraten, die gerade gelten: Rauschmodell mal Faktor.
    pub fn snapshot(&self, topology: &Topology, model: &NoiseModel) -> ChipNoise {
        let mut noise = ChipNoise::IDEAL;
        for q in 0..topology.qubits() {
            let cal = &self.qubit[q];
            noise.single[q] = (model.single * cal.gate).min(0.5);
            noise.readout[q] = (model.readout * cal.readout).min(0.5);
            noise.damping[q] = (model.damping * cal.damping).min(0.5);
        }
        for (i, c) in self.coupler.iter().enumerate() {
            noise.two[i] = (model.two * c).min(0.5);
        }
        noise.columns = topology.columns();
        noise
    }
}

/// Die Fehlerraten jedes Qubits und Kopplers zu einem Zeitpunkt. Ein Job
/// rechnet mit einer festen Kopie, auch wenn der Chip währenddessen driftet.
#[derive(Clone, Copy, Debug)]
pub struct ChipNoise {
    pub single: [f64; MAX_PHYSICAL],
    pub readout: [f64; MAX_PHYSICAL],
    pub damping: [f64; MAX_PHYSICAL],
    two: [f64; 2 * MAX_PHYSICAL],
    columns: usize,
}

impl ChipNoise {
    pub const IDEAL: ChipNoise = ChipNoise {
        single: [0.0; MAX_PHYSICAL],
        readout: [0.0; MAX_PHYSICAL],
        damping: [0.0; MAX_PHYSICAL],
        two: [0.0; 2 * MAX_PHYSICAL],
        columns: 1,
    };

    /// Fehlerrate des CZ zwischen den Nachbarn `a` und `b`.
    pub fn two(&self, a: usize, b: usize) -> f64 {
        let (low, high) = (a.min(b), a.max(b));
        if high == low + 1 && low / self.columns == high / self.columns {
            self.two[2 * low]
        } else {
            self.two[2 * low + 1]
        }
    }

    /// Wirken alle Gatter fehlerfrei? Dann reicht eine einzige Simulation.
    pub fn gates_are_ideal(&self) -> bool {
        self.single.iter().all(|&p| p == 0.0)
            && self.damping.iter().all(|&p| p == 0.0)
            && self.two.iter().all(|&p| p == 0.0)
    }

    /// T1 von Qubit `q` in Mikrosekunden (unendlich ohne Dämpfung).
    pub fn t1_us(&self, q: usize) -> f64 {
        if self.damping[q] <= 0.0 {
            f64::INFINITY
        } else {
            GATE_NS / self.damping[q] / 1000.0
        }
    }
}

/// Zufälliger Faktor nahe 1 für die Drift: ein Zufallsweg mit etwa 2 %
/// pro Schritt, leicht nach oben verschoben, denn ohne Kalibrierung wird ein
/// Chip eher schlechter (nach zehn Minuten im Mittel um ein Drittel).
fn wander() -> f64 {
    libm::exp(0.0005 + (random() - 0.5) * 0.07)
}

/// Messrauschen einer Kalibrierung: ±10 %.
fn jitter() -> f64 {
    0.9 + random() * 0.2
}
