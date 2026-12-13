//! ACPI: die Tabellen, mit denen die Firmware die Hardware beschreibt.
//!
//! Wir lesen nur die MADT ("Multiple APIC Description Table"). Sie verrät,
//! wie viele CPUs es gibt, wo der I/O APIC liegt und ob ISA-Interrupts wie
//! die Tastatur auf einen anderen Eingang umgeleitet sind.
//!
//! Der Weg dorthin: RSDP (vom Bootloader) -> XSDT bzw. RSDT -> Tabelle "APIC".

use super::paging::map_physical;

/// Das Wichtigste aus der MADT.
pub struct Madt {
    pub local_apic: u64,
    pub cpus: usize,
    pub io_apic: Option<IoApicInfo>,
    /// Umleitungen von ISA-IRQs (Index = ISA-IRQ).
    pub overrides: [Option<Override>; 16],
}

#[derive(Clone, Copy)]
pub struct IoApicInfo {
    pub address: u64,
    /// Erster globaler Interrupt (GSI), den dieser I/O APIC bedient.
    pub gsi_base: u32,
}

#[derive(Clone, Copy)]
pub struct Override {
    pub gsi: u32,
    pub active_low: bool,
    pub level_triggered: bool,
}

/// Liest `size` Bytes physischen Speicher als Slice.
fn physical(address: u64, size: usize) -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(map_physical(address, size as u64), size) }
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

/// Eine Tabelle samt Prüfsumme lesen. Alle Bytes zusammen müssen 0 ergeben.
fn table(address: u64) -> Option<&'static [u8]> {
    let header = physical(address, 36);
    let length = u32_at(header, 4) as usize;
    let bytes = physical(address, length);
    let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    (sum == 0).then_some(bytes)
}

/// Sucht die MADT über den RSDP an der physischen Adresse `rsdp`.
pub fn read_madt(rsdp: u64) -> Option<Madt> {
    let header = physical(rsdp, 36);
    if &header[0..8] != b"RSD PTR " {
        return None;
    }
    let revision = header[15];
    // Ab ACPI 2.0 gibt es die XSDT mit 64-Bit-Zeigern.
    let (root, entry_size) = if revision >= 2 {
        (u64_at(header, 24), 8)
    } else {
        (u64::from(u32_at(header, 16)), 4)
    };
    let root = table(root)?;
    let madt = root[36..]
        .chunks_exact(entry_size)
        .map(|entry| match entry_size {
            8 => u64_at(entry, 0),
            _ => u64::from(u32_at(entry, 0)),
        })
        .filter_map(table)
        .find(|t| &t[0..4] == b"APIC")?;
    Some(parse_madt(madt))
}

fn parse_madt(madt: &[u8]) -> Madt {
    let mut result = Madt {
        local_apic: u64::from(u32_at(madt, 36)),
        cpus: 0,
        io_apic: None,
        overrides: [None; 16],
    };
    let mut offset = 44;
    while offset + 2 <= madt.len() {
        let kind = madt[offset];
        let length = madt[offset + 1] as usize;
        if length < 2 || offset + length > madt.len() {
            break;
        }
        let entry = &madt[offset..offset + length];
        match kind {
            // Local APIC einer CPU. Bit 0: eingeschaltet, Bit 1: kann eingeschaltet werden.
            0 if u32_at(entry, 4) & 0b11 != 0 => result.cpus += 1,
            1 if result.io_apic.is_none() => {
                result.io_apic = Some(IoApicInfo {
                    address: u64::from(u32_at(entry, 4)),
                    gsi_base: u32_at(entry, 8),
                });
            }
            2 => {
                let source = entry[3] as usize;
                let flags = u16::from_le_bytes([entry[8], entry[9]]);
                if source < 16 {
                    result.overrides[source] = Some(Override {
                        gsi: u32_at(entry, 4),
                        active_low: flags & 0b11 == 0b11,
                        level_triggered: (flags >> 2) & 0b11 == 0b11,
                    });
                }
            }
            // Die Local APIC sitzt an einer 64-Bit-Adresse.
            5 => result.local_apic = u64_at(entry, 4),
            _ => {}
        }
        offset += length;
    }
    result
}
