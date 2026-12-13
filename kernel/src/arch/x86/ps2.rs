//! PS/2-Tastatur: Scancodes vom Tastatur-Controller in Zeichen übersetzen.
//!
//! Der Interrupt-Handler liest den Scancode, übersetzt ihn mit dem deutschen
//! Layout und reicht das Zeichen an [`crate::input`] weiter. Den Rest (Puffer,
//! Warten auf Tasten) erledigt der architekturunabhängige Teil des Kernels.

use pc_keyboard::{DecodedKey, HandleControl, KeyCode, PS2Keyboard, ScancodeSet1, layouts};
use spin::Mutex;
use x86_64::instructions::port::Port;

static KEYBOARD: Mutex<PS2Keyboard<layouts::De105Key, ScancodeSet1>> =
    Mutex::new(PS2Keyboard::new(
        ScancodeSet1::new(),
        layouts::De105Key,
        HandleControl::Ignore,
    ));

pub fn handle_interrupt() {
    // Der Scancode muss gelesen werden, sonst schickt der Controller nichts mehr.
    let scancode: u8 = unsafe { Port::new(0x60).read() };
    let mut keyboard = KEYBOARD.lock();
    let Ok(Some(event)) = keyboard.add_byte(scancode) else {
        return;
    };
    let key = match keyboard.process_keyevent(event) {
        Some(DecodedKey::Unicode(c)) => c,
        Some(DecodedKey::RawKey(KeyCode::ArrowUp)) => crate::input::KEY_UP,
        Some(DecodedKey::RawKey(KeyCode::ArrowDown)) => crate::input::KEY_DOWN,
        _ => return,
    };
    crate::input::push_key(key);
}
