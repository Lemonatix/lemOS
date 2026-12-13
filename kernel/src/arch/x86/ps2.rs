//! PS/2-Tastatur: Scancodes vom Tastatur-Controller in Zeichen übersetzen.
//!
//! Der Interrupt-Handler liest den Scancode, übersetzt ihn mit dem deutschen
//! Layout und reicht das Zeichen an [`crate::input`] weiter. Den Rest (Puffer,
//! Warten auf Tasten) erledigt der architekturunabhängige Teil des Kernels.

use pc_keyboard::{DecodedKey, HandleControl, PS2Keyboard, ScancodeSet1, layouts};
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
    if let Ok(Some(event)) = keyboard.add_byte(scancode)
        && let Some(DecodedKey::Unicode(c)) = keyboard.process_keyevent(event)
    {
        crate::input::push_key(c);
    }
}
