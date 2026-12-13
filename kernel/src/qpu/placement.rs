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
    // Zwei Formen je Startpunkt: ein kompakter Klumpen (gut für Schaltkreise,
    // in denen viele Qubits miteinander reden) und eine Kette (gut für
    // Ketten wie den Repetition Code).
    let candidates = (0..topology.qubits())
        .filter(|&seed| free & (1 << seed) != 0)
        .flat_map(|seed| [(seed, false), (seed, true)]);
    for (seed, chain) in candidates {
        let Some(region) = grow(seed, n, topology, noise, free, chain) else {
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
/// wachsen, immer um den besten freien Nachbarn. Mit `chain` muss jedes neue
/// Qubit neben dem zuletzt hinzugekommenen liegen.
fn grow(
    seed: usize,
    n: usize,
    topology: &Topology,
    noise: &ChipNoise,
    free: u16,
    chain: bool,
) -> Option<u16> {
    let mut region: u16 = 1 << seed;
    let mut tail = seed;
    for _ in 1..n {
        let mut pick: Option<(usize, f64)> = None;
        for q in 0..topology.qubits() {
            if free & (1 << q) == 0 || region & (1 << q) != 0 {
                continue;
            }
            // Bester Koppler zu einem Qubit, das schon im Bereich ist.
            let link = topology
                .neighbors(q)
                .filter(|&m| region & (1 << m) != 0 && (!chain || m == tail))
                .map(|m| noise.two(q, m))
                .reduce(f64::min);
            let Some(link) = link else { continue };
            let c = cost(q, noise) + link;
            if pick.is_none_or(|(_, best)| c < best) {
                pick = Some((q, c));
            }
        }
        tail = pick?.0;
        region |= 1 << tail;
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

    // Abstände innerhalb des Bereichs, einmal ausgerechnet.
    let mut distance = [[0u64; MAX_PHYSICAL]; MAX_PHYSICAL];
    for &a in &physical {
        for &b in &physical {
            distance[a][b] = (topology.shortest_path_within(a, b, region).len() - 1) as u64;
        }
    }
    // Wie viele SWAPs eine Zuordnung ungefähr kostet: jedes Gatter zwischen
    // Qubits, die nicht nebeneinander liegen, zählt mit dem Abstand.
    let routing = |layout: &[usize]| -> u64 {
        let mut total = 0;
        for a in 0..n {
            for b in a + 1..n {
                total += u64::from(weight[a][b]) * (distance[layout[a]][layout[b]] - 1);
            }
        }
        total
    };

    // Das erste (meistbenutzte) logische Qubit probehalber auf jedes
    // physische Qubit setzen, die übrigen gierig daneben. Die Zuordnung mit
    // den wenigsten SWAPs gewinnt, bei Gleichstand die mit den besseren Qubits.
    let mut best: Option<(Vec<usize>, u64, f64)> = None;
    for &start in &physical {
        let mut layout = alloc::vec![usize::MAX; n];
        let mut used: u16 = 0;
        for (i, &logical) in order.iter().enumerate() {
            let mut pick: Option<(usize, (u64, f64))> = None;
            for &p in &physical {
                if used & (1 << p) != 0 || (i == 0 && p != start) {
                    continue;
                }
                // Abstand zu den schon platzierten Partnern, gewichtet mit
                // der Zahl gemeinsamer Gatter.
                let spread: u64 = (0..n)
                    .filter(|&other| layout[other] != usize::MAX)
                    .map(|other| u64::from(weight[logical][other]) * distance[p][layout[other]])
                    .sum();
                let key = (spread, cost(p, noise));
                if pick.is_none_or(|(_, b)| key.0 < b.0 || (key.0 == b.0 && key.1 < b.1)) {
                    pick = Some((p, key));
                }
            }
            let (p, _) = pick.expect("region has n qubits");
            layout[logical] = p;
            used |= 1 << p;
        }
        let swaps = routing(&layout);
        let quality: f64 = layout.iter().map(|&p| cost(p, noise)).sum();
        if best
            .as_ref()
            .is_none_or(|(_, s, q)| swaps < *s || (swaps == *s && quality < *q))
        {
            best = Some((layout, swaps, quality));
        }
    }
    best.expect("region is not empty").0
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
            Native::Measure(q, _) => success *= 1.0 - noise.readout[q],
            // Bedingte Gatter und der Decoder: wie ein Gatter gerechnet. Die
            // Wartezeit auf die Rückkopplung kommt hier nicht vor.
            Native::CondX(_, q) | Native::Reset(q) => {
                success *= (1.0 - noise.single[q]) * (1.0 - noise.damping[q]);
            }
            Native::Delay(q, ns) => {
                success *= libm::exp(-(f64::from(ns)) * noise.damping[q] / super::calibration::GATE_NS);
            }
            Native::CondZ(..) | Native::Decode(..) => {}
        }
    }
    for &p in &compiled.final_layout {
        success *= 1.0 - noise.readout[p];
    }
    success
}
