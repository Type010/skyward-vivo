//! What the phone calls itself: its serial number, which the bootloader
//! leaves in properties a recovery can read.

use anyhow::Result;

/// Properties that hold the serial number, in the order the phone's own
/// build names them.
const SERIAL: [&str; 3] = ["ro.serialno", "ro.boot.serialno", "ro.vivo.serialno"];

/// What one reading found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub serial: Option<String>,
}

/// Read the serial number the phone leaves in reach.
pub fn read() -> Result<Identity> {
    let serial = SERIAL.iter().find_map(|name| skyward_sys::prop(name)).filter(|value| !value.is_empty());
    Ok(Identity { serial })
}

/// Print what [`read`] finds.
pub fn print() -> Result<()> {
    let identity = read()?;
    println!("serial: {}", identity.serial.as_deref().unwrap_or("(none)"));
    Ok(())
}
