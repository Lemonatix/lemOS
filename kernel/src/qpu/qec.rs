//! Fehlerkorrektur als Kerneldienst: logische Qubits aus physischen.
//!
//! Physische Qubits machen Fehler. Ein logisches Qubit verteilt seine
//! Information auf mehrere physische Qubits, misst regelmäßig *Syndrome*
//! (ob Nachbarn übereinstimmen, ohne den Wert selbst zu messen) und lässt
//! einen Decoder entscheiden, welches Qubit gekippt ist. Der Decoder muss in
//! jeder Runde antworten, bevor die nächsten Fehler passieren. Deshalb läuft
//! er bei lemOS im Kernel, direkt neben dem Gerät (siehe [`super::realtime`]).
//!
//! Heute gibt es den kleinsten Code, der das zeigt: den Repetition Code mit
//! Abstand 3. Drei Daten-Qubits halten `|000>` oder `|111>`, zwei
//! Hilfs-Qubits prüfen die Paare (0,1) und (1,2):
//!
//! ```text
//! d0 ─ a0 ─ d1 ─ a1 ─ d2      a0 = d0 ⊕ d1,  a1 = d1 ⊕ d2
//! ```
//!
//! Er korrigiert jeden einzelnen Bit-Flip pro Runde, etwa wenn ein Qubit in
//! `|1>` durch Dämpfung nach `|0>` fällt. Phasenfehler erkennt er nicht; dafür
//! braucht es den Surface Code mit mindestens 17 Qubits, mehr als der
//! Simulator heute hat.

use core::sync::atomic::{AtomicU64, Ordering};

use alloc::format;
use alloc::string::String;

use super::circuit::Circuit;
use super::realtime;

/// Der Kernel-Decoder des Repetition Codes, einer pro Shot. Er merkt sich
/// das Syndrom der letzten Runde: Ein Messfehler an einem Hilfs-Qubit taucht
/// nur in einer Runde auf, ein echter Bit-Flip bleibt stehen. Korrigiert wird
/// deshalb erst, wenn zwei Runden hintereinander dasselbe melden. Einen
/// Fehler in der letzten Runde fängt die Mehrheitsentscheidung beim Auslesen.
pub struct RepetitionDecoder {
    previous: (bool, bool),
}

impl RepetitionDecoder {
    pub const fn new() -> Self {
        RepetitionDecoder {
            previous: (false, false),
        }
    }

    /// Neues Syndrom: s1 prüft Daten-Qubit 0/1, s2 prüft 1/2. Gibt zurück,
    /// welches Daten-Qubit gekippt werden soll.
    pub fn step(&mut self, s1: bool, s2: bool) -> Option<usize> {
        let confirmed = (s1, s2) == self.previous;
        self.previous = (s1, s2);
        if !confirmed {
            return None;
        }
        let flip = match (s1, s2) {
            (true, false) => Some(0),
            (true, true) => Some(1),
            (false, true) => Some(2),
            (false, false) => None,
        };
        if flip.is_some() {
            // Nach der Korrektur zeigt die nächste Runde wieder 00.
            self.previous = (false, false);
        }
        flip
    }
}

/// Wie viele Korrekturen der Kernel-Decoder bisher angewendet hat.
static CORRECTIONS: AtomicU64 = AtomicU64::new(0);

pub fn count_correction() {
    CORRECTIONS.fetch_add(1, Ordering::Relaxed);
}

pub fn corrections() -> u64 {
    CORRECTIONS.load(Ordering::Relaxed)
}

/// So viele Runden passen ins klassische Register (zwei Bits je Runde).
pub const MAX_ROUNDS: usize = 30;

/// Logisches Qubit im Zustand `|1>`, `rounds` Runden Syndrom messen und
/// korrigieren. Qubits 0–2 sind die Daten, 3 und 4 die Hilfs-Qubits.
pub fn logical_memory(rounds: usize) -> Circuit {
    let mut text = String::from("x 0; x 1; x 2");
    for r in 0..rounds {
        let (s1, s2) = (2 * r, 2 * r + 1);
        text += &format!(
            "; reset 3; reset 4; cx 0 3; cx 1 3; cx 1 4; cx 2 4; \
             measure 3 {s1}; measure 4 {s2}; decode 0 1 2 {s1} {s2}"
        );
    }
    Circuit::parse(&text).expect("built-in QEC circuit")
}

/// Zum Vergleich: ein einzelnes physisches Qubit in `|1>`, das genauso
/// lange wartet wie die Runden des logischen Qubits dauern.
pub fn physical_memory(rounds: usize) -> Circuit {
    let mut text = String::from("x 0");
    for _ in 0..rounds {
        text += &format!("; delay 0 {}", round_ns());
    }
    Circuit::parse(&text).expect("built-in QEC circuit")
}

/// Dauer einer Runde: etwa zwölf Gatter-Schichten zu 50 ns, dazu die
/// Wartezeit auf den Decoder.
pub fn round_ns() -> u32 {
    12 * 50 + realtime::path().latency_ns()
}

/// Liest ein logisches Qubit aus: Mehrheit der Daten-Qubits 0–2.
pub fn majority(bits: usize) -> bool {
    (bits & 0b111).count_ones() >= 2
}
