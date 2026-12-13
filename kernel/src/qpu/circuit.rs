//! Quantenschaltkreise: die Sprache, in der Programme mit dem QPU reden.
//!
//! Ein Schaltkreis ist eine Liste von Gattern auf *logischen* Qubits. Welche
//! physischen Qubits des Chips am Ende benutzt werden, entscheidet der
//! Compiler. Als Textformat gibt es eine kleine Teilmenge von OpenQASM, ein
//! Gatter pro Anweisung, getrennt durch `;` oder Zeilenumbrüche:
//!
//! ```text
//! h 0; cx 0 1; rz 1 45; measure
//! ```
//!
//! Winkel sind in Grad. Gemessen werden am Ende immer alle logischen Qubits.
//!
//! Dazu kommen dynamische Anweisungen, bei denen klassische Rechnung mitten
//! im Schaltkreis passiert. Auf echter Hardware muss die Entscheidung fallen,
//! bevor die Qubits ihren Zustand verlieren:
//!
//! ```text
//! measure 0 1      Qubit 0 messen, Ergebnis ins klassische Bit 1
//! reset 0          Qubit 0 zurück auf |0>
//! if 1 x 2         X auf Qubit 2, falls Bit 1 gesetzt ist (auch: if 1 z 2)
//! delay 0 500      Qubit 0 wartet 500 ns (und verliert dabei Kohärenz)
//! decode 0 1 2 3 4 Fehlerkorrektur: Der Kernel-Decoder liest die Syndrom-Bits
//!                  3 und 4 und korrigiert Qubit 0, 1 oder 2 (Repetition Code)
//! ```

use alloc::vec::Vec;

use super::qec::RepetitionDecoder;
use crate::quantum::{MAX_QUBITS, State, gates};

/// So viele klassische Bits hat ein Schaltkreis.
pub const CLASSICAL_BITS: usize = 64;

/// Ein Gatter auf logischen Qubits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    H(usize),
    X(usize),
    Y(usize),
    Z(usize),
    S(usize),
    T(usize),
    /// Drehungen, Winkel im Bogenmaß.
    Rx(usize, f64),
    Ry(usize, f64),
    Rz(usize, f64),
    Cx(usize, usize),
    Cz(usize, usize),
    Swap(usize, usize),
    /// Qubit messen, Ergebnis in ein klassisches Bit.
    Measure(usize, usize),
    /// Qubit auf |0> zurücksetzen.
    Reset(usize),
    /// X auf dem Qubit, falls das klassische Bit gesetzt ist: (Bit, Qubit).
    CondX(usize, usize),
    /// Z auf dem Qubit, falls das klassische Bit gesetzt ist: (Bit, Qubit).
    CondZ(usize, usize),
    /// Qubit wartet so viele Nanosekunden.
    Delay(usize, u32),
    /// Decoder des Repetition Codes mit drei Daten-Qubits und zwei
    /// Syndrom-Bits: (a, b, c, s1, s2). s1 prüft a/b, s2 prüft b/c.
    Decode(usize, usize, usize, usize, usize),
}

impl Op {
    /// Die Qubits, auf die das Gatter wirkt.
    pub fn qubits(&self) -> (usize, Option<usize>) {
        match *self {
            Op::H(q)
            | Op::X(q)
            | Op::Y(q)
            | Op::Z(q)
            | Op::S(q)
            | Op::T(q)
            | Op::Rx(q, _)
            | Op::Ry(q, _)
            | Op::Rz(q, _)
            | Op::Measure(q, _)
            | Op::Reset(q)
            | Op::CondX(_, q)
            | Op::CondZ(_, q)
            | Op::Delay(q, _)
            | Op::Decode(q, ..) => (q, None),
            Op::Cx(a, b) | Op::Cz(a, b) | Op::Swap(a, b) => (a, Some(b)),
        }
    }

    /// Das höchste Qubit, das die Anweisung berührt.
    fn highest_qubit(&self) -> usize {
        match *self {
            Op::Decode(a, b, c, ..) => a.max(b).max(c),
            _ => match self.qubits() {
                (a, Some(b)) => a.max(b),
                (a, None) => a,
            },
        }
    }

    /// Braucht die Anweisung Messung oder klassische Entscheidung im Lauf?
    pub fn is_dynamic(&self) -> bool {
        matches!(
            self,
            Op::Measure(..) | Op::Reset(_) | Op::CondX(..) | Op::CondZ(..) | Op::Decode(..)
        )
    }
}

#[derive(Debug, PartialEq)]
pub enum ParseError {
    UnknownGate,
    MissingQubit,
    MissingAngle,
    BadNumber,
    TooManyQubits,
    SameQubit,
    Empty,
    BadBit,
}

impl ParseError {
    pub fn describe(&self) -> &'static str {
        match self {
            ParseError::UnknownGate => "unknown gate",
            ParseError::MissingQubit => "missing qubit number",
            ParseError::MissingAngle => "missing angle in degrees",
            ParseError::BadNumber => "expected a number",
            ParseError::TooManyQubits => "only logical qubits 0-15 exist",
            ParseError::SameQubit => "the two qubits must be different",
            ParseError::Empty => "the circuit is empty",
            ParseError::BadBit => "classical bits are 0-63",
        }
    }
}

/// Ein Schaltkreis auf logischen Qubits.
#[derive(Clone, Debug, Default)]
pub struct Circuit {
    pub ops: Vec<Op>,
}

impl Circuit {
    pub const fn new() -> Self {
        Circuit { ops: Vec::new() }
    }

    /// Liest einen Schaltkreis aus Text, z. B. `h 0; cx 0 1`.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let mut circuit = Circuit::new();
        circuit.append(text)?;
        if circuit.ops.is_empty() {
            return Err(ParseError::Empty);
        }
        Ok(circuit)
    }

    /// Hängt weitere Anweisungen an. Bei einem Fehler bleibt der Schaltkreis
    /// unverändert.
    pub fn append(&mut self, text: &str) -> Result<(), ParseError> {
        let mut new_ops = Vec::new();
        for statement in text.split([';', '\n']) {
            if let Some(op) = parse_statement(statement)? {
                new_ops.push(op);
            }
        }
        self.ops.extend(new_ops);
        Ok(())
    }

    /// Anzahl der logischen Qubits: höchste benutzte Nummer plus eins.
    pub fn qubits(&self) -> usize {
        self.ops
            .iter()
            .map(|op| op.highest_qubit() + 1)
            .max()
            .unwrap_or(0)
    }

    /// Enthält der Schaltkreis Messungen oder Entscheidungen im Lauf? Dann
    /// sieht jeder Shot anders aus und muss einzeln simuliert werden.
    pub fn is_dynamic(&self) -> bool {
        self.ops.iter().any(Op::is_dynamic)
    }

    /// Tiefe: die Zahl der Schritte, wenn alles parallel läuft, was parallel
    /// laufen kann.
    pub fn depth(&self) -> usize {
        let mut level = [0usize; MAX_QUBITS];
        for op in &self.ops {
            match op.qubits() {
                (a, Some(b)) => {
                    let next = level[a].max(level[b]) + 1;
                    level[a] = next;
                    level[b] = next;
                }
                (a, None) => level[a] += 1,
            }
        }
        level.into_iter().max().unwrap_or(0)
    }

    /// Führt den Schaltkreis ideal, also ohne Chip und ohne Rauschen, auf dem
    /// Simulator aus. Dient als Referenz für den Compiler. Dynamische
    /// Schaltkreise haben keinen festen Endzustand, dafür gibt es `None`.
    pub fn simulate_ideal(&self) -> Option<State> {
        if self.is_dynamic() {
            return None;
        }
        let mut state = State::new(self.qubits()).ok()?;
        for op in &self.ops {
            apply_ideal(&mut state, op, &mut 0, &mut RepetitionDecoder::new()).ok()?;
        }
        Some(state)
    }

    /// Ein idealer Shot, auch für dynamische Schaltkreise: Gibt die
    /// gemessene Bitfolge aller Qubits am Ende zurück.
    pub fn simulate_shot(&self) -> Option<usize> {
        let mut state = State::new(self.qubits()).ok()?;
        let mut bits = 0u64;
        let mut decoder = RepetitionDecoder::new();
        for op in &self.ops {
            apply_ideal(&mut state, op, &mut bits, &mut decoder).ok()?;
        }
        Some(state.measure_all())
    }
}

fn apply_ideal(
    state: &mut State,
    op: &Op,
    bits: &mut u64,
    decoder: &mut RepetitionDecoder,
) -> Result<(), crate::quantum::Error> {
    let bit = |bits: &u64, c: usize| *bits & (1 << c) != 0;
    match *op {
        Op::H(q) => state.apply(&gates::H, q),
        Op::X(q) => state.apply(&gates::X, q),
        Op::Y(q) => state.apply(&gates::Y, q),
        Op::Z(q) => state.apply(&gates::Z, q),
        Op::S(q) => state.apply(&gates::S, q),
        Op::T(q) => state.apply(&gates::T, q),
        Op::Rx(q, theta) => state.apply(&gates::rx(theta), q),
        Op::Ry(q, theta) => state.apply(&gates::ry(theta), q),
        Op::Rz(q, theta) => state.apply(&gates::rz(theta), q),
        Op::Cx(c, t) => state.apply_controlled(&gates::X, c, t),
        Op::Cz(a, b) => state.apply_controlled(&gates::Z, a, b),
        Op::Swap(a, b) => state.swap(a, b),
        Op::Measure(q, c) => {
            let one = state.measure(q)?;
            *bits = (*bits & !(1 << c)) | (u64::from(one) << c);
            Ok(())
        }
        Op::Reset(q) => {
            if state.measure(q)? {
                state.apply(&gates::X, q)?;
            }
            Ok(())
        }
        Op::CondX(c, q) if bit(bits, c) => state.apply(&gates::X, q),
        Op::CondZ(c, q) if bit(bits, c) => state.apply(&gates::Z, q),
        Op::CondX(..) | Op::CondZ(..) | Op::Delay(..) => Ok(()),
        Op::Decode(a, b, c, s1, s2) => match decoder.step(bit(bits, s1), bit(bits, s2)) {
            Some(i) => state.apply(&gates::X, [a, b, c][i]),
            None => Ok(()),
        },
    }
}

fn parse_statement(statement: &str) -> Result<Option<Op>, ParseError> {
    let mut words = statement.split_whitespace();
    let Some(name) = words.next() else {
        return Ok(None);
    };
    let args: Vec<&str> = words.collect();
    let qubit = |i: usize| -> Result<usize, ParseError> {
        let q: usize = args
            .get(i)
            .ok_or(ParseError::MissingQubit)?
            .parse()
            .map_err(|_| ParseError::BadNumber)?;
        if q >= MAX_QUBITS {
            return Err(ParseError::TooManyQubits);
        }
        Ok(q)
    };
    let angle = |i: usize| -> Result<f64, ParseError> {
        let degrees: f64 = args
            .get(i)
            .ok_or(ParseError::MissingAngle)?
            .parse()
            .map_err(|_| ParseError::BadNumber)?;
        Ok(degrees.to_radians())
    };
    let cbit = |i: usize| -> Result<usize, ParseError> {
        let c: usize = args
            .get(i)
            .ok_or(ParseError::MissingQubit)?
            .parse()
            .map_err(|_| ParseError::BadNumber)?;
        if c >= CLASSICAL_BITS {
            return Err(ParseError::BadBit);
        }
        Ok(c)
    };
    let pair = || -> Result<(usize, usize), ParseError> {
        let (a, b) = (qubit(0)?, qubit(1)?);
        if a == b {
            return Err(ParseError::SameQubit);
        }
        Ok((a, b))
    };
    let op = match name {
        // Am Ende wird ohnehin alles gemessen; ein `measure` ohne Qubit ist
        // nur zur Lesbarkeit da.
        "measure" if args.is_empty() => return Ok(None),
        "barrier" => return Ok(None),
        "measure" => Op::Measure(qubit(0)?, cbit(1)?),
        "reset" => Op::Reset(qubit(0)?),
        "if" => match args.get(1).copied() {
            Some("x") => Op::CondX(cbit(0)?, qubit(2)?),
            Some("z") => Op::CondZ(cbit(0)?, qubit(2)?),
            _ => return Err(ParseError::UnknownGate),
        },
        "delay" => Op::Delay(
            qubit(0)?,
            args.get(1)
                .ok_or(ParseError::BadNumber)?
                .parse()
                .map_err(|_| ParseError::BadNumber)?,
        ),
        "decode" => {
            let (a, b, c) = (qubit(0)?, qubit(1)?, qubit(2)?);
            if a == b || b == c || a == c {
                return Err(ParseError::SameQubit);
            }
            Op::Decode(a, b, c, cbit(3)?, cbit(4)?)
        }
        "h" => Op::H(qubit(0)?),
        "x" => Op::X(qubit(0)?),
        "y" => Op::Y(qubit(0)?),
        "z" => Op::Z(qubit(0)?),
        "s" => Op::S(qubit(0)?),
        "t" => Op::T(qubit(0)?),
        "rx" => Op::Rx(qubit(0)?, angle(1)?),
        "ry" => Op::Ry(qubit(0)?, angle(1)?),
        "rz" => Op::Rz(qubit(0)?, angle(1)?),
        "cx" | "cnot" => {
            let (a, b) = pair()?;
            Op::Cx(a, b)
        }
        "cz" => {
            let (a, b) = pair()?;
            Op::Cz(a, b)
        }
        "swap" => {
            let (a, b) = pair()?;
            Op::Swap(a, b)
        }
        _ => return Err(ParseError::UnknownGate),
    };
    Ok(Some(op))
}
