//! Eingabe: Tastendrücke puffern, bis jemand sie abholt.
//!
//! Der Tastaturtreiber der Architektur (auf x86_64 PS/2) ruft im Interrupt
//! [`push_key`] auf, die Shell holt die Zeichen mit [`read_key`] ab.

use spin::Mutex;

use crate::task::{self, Event};

/// Pfeiltasten haben kein Zeichen. Wir geben ihnen Zeichen aus dem
/// Unicode-Bereich für private Nutzung, die sonst nie getippt werden.
pub const KEY_UP: char = '\u{F700}';
pub const KEY_DOWN: char = '\u{F701}';

/// Ein Ringpuffer mit fester Größe, denn im Interrupt-Handler dürfen wir
/// keinen Heap benutzen.
struct KeyBuffer {
    keys: [char; 64],
    start: usize,
    len: usize,
}

impl KeyBuffer {
    fn push(&mut self, c: char) {
        // Ist der Puffer voll, geht der Tastendruck verloren.
        if self.len < self.keys.len() {
            self.keys[(self.start + self.len) % self.keys.len()] = c;
            self.len += 1;
        }
    }

    fn pop(&mut self) -> Option<char> {
        if self.len == 0 {
            return None;
        }
        let c = self.keys[self.start];
        self.start = (self.start + 1) % self.keys.len();
        self.len -= 1;
        Some(c)
    }
}

static KEYS: Mutex<KeyBuffer> = Mutex::new(KeyBuffer {
    keys: ['\0'; 64],
    start: 0,
    len: 0,
});

/// Nur aus dem Tastatur-Interrupt aufrufen.
pub fn push_key(c: char) {
    KEYS.lock().push(c);
    crate::task::wake(Event::Input);
}

/// Wartet auf den nächsten Tastendruck und gibt ihn zurück. Solange keine
/// Taste kommt, ist der Task blockiert und andere Tasks dürfen rechnen.
pub fn read_key() -> char {
    loop {
        if let Some(c) = crate::arch::without_interrupts(|| KEYS.lock().pop()) {
            return c;
        }
        // KEYS wird nur mit ausgeschalteten Interrupts gesperrt, darf also
        // in der Bedingung benutzt werden.
        task::wait_for(Event::Input, || KEYS.lock().len > 0);
    }
}
