//! Embeds the application icon in the Windows executable.
//!
//! The build writes the compiled resource (`.res`) itself and passes it to the linker, so it
//! needs neither a resource compiler nor extra crates. Both `link.exe` and LLD accept `.res`
//! inputs.

use std::{env, fs, path::PathBuf};

const ICON: &str = "icon/JiraLight.ico";
/// Resource ID of the icon group. `app.rs` loads it with the same ID.
const GROUP_ID: u16 = 1;
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = fs::read(ICON).expect("read the application icon");
    let res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("jiralight.res");
    fs::write(&res, resources(&ico)).expect("write the icon resource");
    println!("cargo:rustc-link-arg-bin=jiralight={}", res.display());
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

/// Converts an `.ico` file into a `.res` file with one `RT_ICON` per image and an
/// `RT_GROUP_ICON` that lists them.
fn resources(ico: &[u8]) -> Vec<u8> {
    assert!(u16_at(ico, 2) == 1, "{ICON} is not an icon file");
    let count = u16_at(ico, 4);
    let mut out = Vec::new();
    // A .res file starts with an empty entry that marks it as 32-bit.
    entry(&mut out, 0, 0, 0, 0, &[]);
    let mut group = vec![0, 0, 1, 0];
    group.extend_from_slice(&count.to_le_bytes());
    for index in 0..count {
        let dir = &ico[6 + 16 * index as usize..][..16];
        let (size, offset) = (u32_at(dir, 8) as usize, u32_at(dir, 12) as usize);
        let id = index + 1;
        entry(
            &mut out,
            RT_ICON,
            id,
            0x1010,
            0,
            &ico[offset..offset + size],
        );
        // Same fields as the .ico directory entry, with a resource ID in place of the offset.
        group.extend_from_slice(&dir[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut out, RT_GROUP_ICON, GROUP_ID, 0x1030, 0, &group);
    out
}

/// Appends a resource with a numeric type and name.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // header size
    for value in [0xFFFF, kind, 0xFFFF, name] {
        out.extend_from_slice(&u16::to_le_bytes(value));
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&language.to_le_bytes());
    out.extend_from_slice(&[0; 8]); // version and characteristics
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
}
