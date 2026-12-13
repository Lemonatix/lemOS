//! Qubit-Bereiche: der Chip als teilbare Ressource.
//!
//! So wie ein Betriebssystem Speicherseiten an Prozesse verteilt, verteilt
//! lemOS die Qubits eines QPU an Jobs. Jeder laufende Job bekommt einen
//! zusammenhängenden Bereich. Mehrere Jobs rechnen dann gleichzeitig auf
//! demselben Chip.
//!
//! Auf echter Hardware stören sich benachbarte Qubits (Übersprechen,
//! „crosstalk“). Deshalb liegt zwischen zwei Bereichen immer mindestens ein
//! unbenutztes Qubit: Ein freies Qubit, das an einen belegten Bereich grenzt,
//! darf nicht an einen anderen Job gehen.
//!
//! Neben Jobs kann auch der Kalibrierdienst `qcald` Qubits belegen, während
//! er sie neu misst.

use spin::Mutex;

use super::TOPOLOGY;
use super::topology::MAX_PHYSICAL;

/// Wem ein Qubit gerade gehört.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Owner {
    Free,
    Job(usize),
    Calibration,
}

static OWNERS: Mutex<[Owner; MAX_PHYSICAL]> = Mutex::new([Owner::Free; MAX_PHYSICAL]);

/// Die Qubits, die ein neuer Bereich benutzen darf: frei und nicht neben
/// einem belegten Qubit.
pub fn available() -> u16 {
    let owners = OWNERS.lock();
    available_in(&owners)
}

fn available_in(owners: &[Owner; MAX_PHYSICAL]) -> u16 {
    let mut mask = 0;
    for q in 0..TOPOLOGY.qubits() {
        if owners[q] != Owner::Free {
            continue;
        }
        // Kalibrierung braucht keinen Abstand, sie läuft nicht gleichzeitig
        // mit Gattern auf demselben Qubit.
        let crowded = TOPOLOGY
            .neighbors(q)
            .any(|n| matches!(owners[n], Owner::Job(_)));
        if !crowded {
            mask |= 1 << q;
        }
    }
    mask
}

/// Belegt alle Qubits in `mask` für `owner`, wenn sie noch verfügbar sind.
/// Für Jobs gilt dabei der Abstand zu anderen Bereichen.
pub fn claim(mask: u16, owner: Owner) -> bool {
    let mut owners = OWNERS.lock();
    let ok = match owner {
        Owner::Job(_) => available_in(&owners) & mask == mask,
        _ => (0..TOPOLOGY.qubits())
            .filter(|&q| mask & (1 << q) != 0)
            .all(|q| owners[q] == Owner::Free),
    };
    if ok {
        for q in 0..TOPOLOGY.qubits() {
            if mask & (1 << q) != 0 {
                owners[q] = owner;
            }
        }
    }
    ok
}

/// Gibt die Qubits in `mask` wieder frei.
pub fn release(mask: u16) {
    let mut owners = OWNERS.lock();
    for q in 0..TOPOLOGY.qubits() {
        if mask & (1 << q) != 0 {
            owners[q] = Owner::Free;
        }
    }
}

/// Wem gehört Qubit `q`?
pub fn owner(q: usize) -> Owner {
    OWNERS.lock()[q]
}

/// Wie viele verschiedene Jobs gerade Qubits belegen.
pub fn jobs_running() -> usize {
    let owners = OWNERS.lock();
    let mut seen = [0usize; MAX_PHYSICAL];
    let mut count = 0;
    for owner in owners.iter() {
        if let Owner::Job(id) = *owner
            && !seen[..count].contains(&id)
        {
            seen[count] = id;
            count += 1;
        }
    }
    count
}
