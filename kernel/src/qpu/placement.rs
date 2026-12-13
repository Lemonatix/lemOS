//! Rauschbewusste Platzierung: Welche physischen Qubits bekommt ein Job?
//!
//! Das ist für ein QPU, was NUMA-Bewusstsein für einen Scheduler ist. Ein
//! Schaltkreis auf den falschen Qubits liefert schlechtere Ergebnisse, auf
//! den richtigen bessere, ohne dass das Programm etwas ändern muss.
//!
//! Das Verfahren:
//! 1. Von jedem freien Qubit aus wächst ein zusammenhängender Bereich mit so
//!    vielen Qubits, wie der Schaltkreis braucht. Dazu kommt jeweils der beste
//!    freie Nachbar.
//! 2. In jedem Bereich bekommt das logische Qubit mit den meisten
//!    Zwei-Qubit-Gattern das physische Qubit mit den meisten Nachbarn. Seine
//!    Partner kommen so nah wie möglich daneben.
//! 3. Jeder Kandidat wird kompiliert. Aus den aktuellen Fehlerraten folgt
//!    eine geschätzte Erfolgswahrscheinlichkeit: das Produkt aller
//!    (1 − Fehler) von Gattern und Auslese. Der beste Kandidat gewinnt.

use alloc::vec::Vec;

use super::calibration::ChipNoise;
use super::circuit::Circuit;
use super::compiler::{Compiled, Native, compile_placed};
use super::topology::{MAX_PHYSICAL, Topology};

pub struct Placement {
    pub compiled: Compiled,
    /// Der Bereich des Chips (Bit q = Qubit q).
    pub qubits: u16,
    /// Geschätzte Wahrscheinlichkeit, dass ein Shot ganz ohne Fehler läuft.
    pub estimate: f64,
}

/// Sucht die beste Platzierung für `circuit` auf den Qubits in `free`.
/// `None`, wenn dort kein zusammenhängender Bereich groß genug ist.
pub fn place(
    circuit: &Circuit,
    topology: &Topology,
    noise: &ChipNoise,
    free: u16,
) -> Option<Placement> {
    let n = circuit.qubits();
    if n == 0 || n > topology.qubits() {
        return None;
    }
    // Wie oft jedes Paar logischer Qubits ein Zwei-Qubit-Gatter teilt.
    let mut weight = [[0u32; MAX_PHYSICAL]; MAX_PHYSICAL];
    for op in &circuit.ops {
        if let (a, Some(b)) = op.qubits() {
            weight[a][b] += 1;
            weight[b][a] += 1;
        }
    }

    let mut best: Option<Placement> = None;
    let mut tried: Vec<u16> = Vec::new();
    for seed in 0..topology.qubits() {
        if free & (1 << seed) == 0 {
            continue;
        }
        let Some(region) = grow(seed, n, topology, noise, free) else {
            continue;
        };
        if tried.contains(&region) {
            continue;
        }
        tried.push(region);
        let layout = assign(&weight, n, region, topology, noise);
        let Ok(compiled) = compile_placed(circuit, topology, layout, region) else {
            continue;
        };
        let estimate = estimate(&compiled, noise);
        let better = match &best {
            None => true,
            Some(b) => {
                estimate > b.estimate + 1e-12
                    || (libm::fabs(estimate - b.estimate) <= 1e-12
                        && compiled.ops.len() < b.compiled.ops.len())
            }
        };
        if better {
            best = Some(Placement {
                compiled,
                qubits: region,
                estimate,
            });
        }
    }
    best
}

/// Wie schlecht ein einzelnes Qubit gerade ist.
fn cost(q: usize, noise: &ChipNoise) -> f64 {
    noise.single[q] + noise.readout[q] + noise.damping[q]
}

/// Lässt von `seed` aus einen zusammenhängenden Bereich mit `n` Qubits
/// wachsen, immer um den besten freien Nachbarn.
fn grow(seed: usize, n: usize, topology: &Topology, noise: &ChipNoise, free: u16) -> Option<u16> {
    let mut region: u16 = 1 << seed;
    for _ in 1..n {
        let mut pick: Option<(usize, f64)> = None;
        for q in 0..topology.qubits() {
            if free & (1 << q) == 0 || region & (1 << q) != 0 {
                continue;
            }
            // Bester Koppler zu einem Qubit, das schon im Bereich ist.
            let link = topology
                .neighbors(q)
                .filter(|&m| region & (1 << m) != 0)
                .map(|m| noise.two(q, m))
                .reduce(f64::min);
            let Some(link) = link else { continue };
            let c = cost(q, noise) + link;
            if pick.is_none_or(|(_, best)| c < best) {
                pick = Some((q, c));
            }
        }
        region |= 1 << pick?.0;
    }
    Some(region)
}

/// Verteilt die logischen Qubits auf den Bereich: zuerst die mit den meisten
/// Zwei-Qubit-Gattern, jedes so nah wie möglich an seine Partner.
fn assign(
    weight: &[[u32; MAX_PHYSICAL]; MAX_PHYSICAL],
    n: usize,
    region: u16,
    topology: &Topology,
    noise: &ChipNoise,
) -> Vec<usize> {
    let physical: Vec<usize> = (0..topology.qubits())
        .filter(|&q| region & (1 << q) != 0)
        .collect();
    let degree = |l: usize| -> u32 { weight[l].iter().sum() };
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| degree(b).cmp(&degree(a)).then(a.cmp(&b)));

    let distance = |a: usize, b: usize| topology.shortest_path_within(a, b, region).len() - 1;
    let mut layout = alloc::vec![usize::MAX; n];
    let mut used: u16 = 0;
    for &logical in &order {
        let mut pick: Option<(usize, (u64, f64))> = None;
        for &p in &physical {
            if used & (1 << p) != 0 {
                continue;
            }
            // Abstand zu den schon platzierten Partnern, gewichtet mit der
            // Zahl gemeinsamer Gatter. Beim ersten Qubit zählen die
            // Nachbarn im Bereich (mehr ist besser).
            let spread: u64 = (0..n)
                .filter(|&other| layout[other] != usize::MAX)
                .map(|other| u64::from(weight[logical][other]) * distance(p, layout[other]) as u64)
                .sum();
            let crowd = topology
                .neighbors(p)
                .filter(|&m| region & (1 << m) != 0)
                .count() as u64;
            let key = (spread * 8 + (8 - crowd), cost(p, noise));
            if pick.is_none_or(|(_, best)| key.0 < best.0 || (key.0 == best.0 && key.1 < best.1)) {
                pick = Some((p, key));
            }
        }
        let (p, _) = pick.expect("region has n qubits");
        layout[logical] = p;
        used |= 1 << p;
    }
    layout
}

/// Geschätzte Wahrscheinlichkeit für einen fehlerfreien Shot.
pub fn estimate(compiled: &Compiled, noise: &ChipNoise) -> f64 {
    let mut success = 1.0;
    for op in &compiled.ops {
        match *op {
            Native::Rz(..) => {}
            Native::Sx(q) | Native::X(q) => {
                success *= (1.0 - noise.single[q]) * (1.0 - noise.damping[q]);
            }
            Native::Cz(a, b) => {
                let p = noise.two(a, b);
                success *= (1.0 - p) * (1.0 - p) * (1.0 - noise.damping[a]) * (1.0 - noise.damping[b]);
            }
        }
    }
    for &p in &compiled.final_layout {
        success *= 1.0 - noise.readout[p];
    }
    success
}
