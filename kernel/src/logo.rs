//! Die Zitrone, die beim Start ganz oben erscheint.
//!
//! Das Bild ist Pixelkunst aus Blockzeichen (█ und den Viertelblöcken
//! ▘▝▖▗ usw.). Jede Bildschirmzelle besteht damit aus 2x2 Bildpunkten, und
//! weil die Zellen quadratisch sind, bleibt die Zitrone unverzerrt.

use crate::console::FOREGROUND;
use crate::{kprint, kprintln, set_color};

/// Form der Zitrone: ovaler Körper mit zwei spitzen Enden, oben Stiel und Blatt.
const SHAPE: &[&str] = &[
    "               ▗▄▄▄",
    "             ▗▟███▛",
    "           ▗▄████▛",
    "       ▗▄███████▙▖",
    "      ▟███████████▙",
    "    ▗██████████████▌",
    "    ▟████████████████▙",
    "   ▐█████████████████▛",
    "  ▄█████████████████▘",
    " ▐█████████████████▛",
    "  ▀▀███████████████",
    "    ▜████████████▛▘",
    "     ▀██████████▀",
    "       ▀▀▜██▀▀▘",
];

/// Farbe je Zelle, an derselben Stelle wie in `SHAPE`.
const COLORS: &[&str] = &[
    "               GGGG",
    "             GGGGgg",
    "           yyGGggg",
    "       yyyyysgggyy",
    "      yyyyyyyyyyyyy",
    "    yyhhhhhyyyyyyyyy",
    "    yyhhhhyyyyyyyyyyyy",
    "   yyyyyyyyyyyyyyyyddd",
    "  yyyyyyyyyyyyyyyyydd",
    " yyyyyyyyyyyyyyyyydd",
    "  dyyyyyyyyyyyyyydd",
    "    dyyyyyyyyyydddd",
    "     dddyyyyddddd",
    "       dddddddd",
];

/// Farbe zu einem Buchstaben aus `COLORS`.
fn color(c: char) -> u32 {
    match c {
        'h' => 0x00FF_F3A0, // Glanzlicht
        'y' => 0x00FF_D21F, // Schale
        'd' => 0x00E0_A000, // Schatten
        'G' => 0x005C_B83C, // Blatt, helle Seite
        'g' => 0x002E_7D32, // Blatt, dunkle Seite
        's' => 0x006B_4F2A, // Stiel
        _ => FOREGROUND,
    }
}

pub fn show() {
    for (shape, colors) in SHAPE.iter().zip(COLORS) {
        kprint!("  ");
        for (c, col) in shape.chars().zip(colors.chars()) {
            set_color(color(col));
            kprint!("{c}");
        }
        kprintln!();
    }
    set_color(FOREGROUND);
    kprintln!();
}
