//! Echtzeit-Rückkopplung: messen, klassisch entscheiden, weiterrechnen.
//!
//! In einem dynamischen Schaltkreis hängt das nächste Gatter von einer
//! Messung ab, die gerade erst passiert ist (Teleportation, Fehlerkorrektur,
//! adaptive Algorithmen). Während die klassische Seite entscheidet, warten
//! alle Qubits und verlieren dabei Kohärenz. Wie lange das dauert, hängt
//! davon ab, *wo* die Entscheidung fällt:
//!
//! | Weg      | Wartezeit | Beispiel                                          |
//! |----------|-----------|---------------------------------------------------|
//! | `kernel` | 1 µs      | lemOS: Entscheidung im Kernel, direkt am Gerät    |
//! | `user`   | 20 µs     | Programm im Userspace, Systemaufruf hin und zurück |
//! | `cloud`  | 1 ms      | heutige Cloud-QPUs: Netzwerk dazwischen           |
//!
//! Bei T1 ≈ 25 µs ist der Unterschied dramatisch. Genau deshalb gehört die
//! Rückkopplung in den Kernel: Er kann garantieren, dass die Entscheidung
//! rechtzeitig fällt. Der Simulator rechnet die Wartezeit als Dämpfung und
//! Dephasierung auf allen benutzten Qubits.

use core::sync::atomic::{AtomicU8, Ordering};

use super::calibration::GATE_NS;
use super::noise;
use crate::quantum::{State, gates, random};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FeedbackPath {
    Kernel,
    User,
    Cloud,
}

impl FeedbackPath {
    pub const ALL: [FeedbackPath; 3] = [FeedbackPath::Kernel, FeedbackPath::User, FeedbackPath::Cloud];

    /// Wie lange die Qubits auf eine Entscheidung warten (Nanosekunden).
    pub fn latency_ns(self) -> u32 {
        match self {
            FeedbackPath::Kernel => 1_000,
            FeedbackPath::User => 20_000,
            FeedbackPath::Cloud => 1_000_000,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            FeedbackPath::Kernel => "kernel",
            FeedbackPath::User => "user",
            FeedbackPath::Cloud => "cloud",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == text)
    }
}

static PATH: AtomicU8 = AtomicU8::new(0);

/// Der Weg, den die Rückkopplung gerade nimmt (Standard: `kernel`).
pub fn path() -> FeedbackPath {
    FeedbackPath::ALL[PATH.load(Ordering::Relaxed) as usize]
}

pub fn set_path(path: FeedbackPath) {
    let index = FeedbackPath::ALL.iter().position(|&p| p == path).unwrap_or(0);
    PATH.store(index as u8, Ordering::Relaxed);
}

/// Qubit `qubit` (Index im Simulator) wartet `ns` Nanosekunden. `damping`
/// ist seine Dämpfung pro Gatter (aus der Kalibrierung). Daraus folgen T1
/// und die Wahrscheinlichkeit, dass es in der Zeit Energie verliert oder
/// seine Phase durcheinanderkommt (T2 ≈ T1 angenommen).
pub fn idle(state: &mut State, qubit: usize, damping: f64, ns: u32) {
    if damping <= 0.0 || ns == 0 {
        return;
    }
    let gamma = 1.0 - libm::exp(-(f64::from(ns)) * damping / GATE_NS);
    noise::damp(state, qubit, gamma);
    if random() < gamma / 2.0 {
        let _ = state.apply(&gates::Z, qubit);
    }
}
