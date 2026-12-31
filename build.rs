fn main() {
    // Windows GNU defaults to a 1 MiB main thread stack, which overflows on deep shell recursion
    // (~250 frames) before the shell's function-nesting limit can report a clean error.
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "windows" && env == "gnu" {
        println!("cargo:rustc-link-arg=-Wl,--stack,8388608");
    } else if os == "windows" && env == "msvc" {
        println!("cargo:rustc-link-arg=/STACK:8388608");
    }
    if os == "windows" {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        // Let link.exe merge this with its default manifest. MinGW has no
        // built-in resource compiler, so provide the resource directly.
        if env == "msvc" {
            let manifest = out.join("long-path.manifest");
            std::fs::write(&manifest, MANIFEST).unwrap();
            println!("cargo:rustc-link-arg-bin=flash-sh=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bin=flash-sh=/MANIFESTINPUT:{}",
                manifest.display()
            );
        } else if env == "gnu" {
            let (machine, reloc) = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
                "x86_64" => (0x8664, 3), // IMAGE_REL_AMD64_ADDR32NB
                "x86" => (0x14c, 7),
                "aarch64" => (0xaa64, 2),
                _ => return,
            };
            let obj = out.join("long-path.o");
            std::fs::write(&obj, resource_object(machine, reloc)).unwrap();
            println!("cargo:rustc-link-arg-bin=flash-sh={}", obj.display());
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>"#;

// One deterministic COFF section, three single-entry resource directories
// (type RT_MANIFEST, process ID 1, neutral language) and an RVA relocation.
fn resource_object(machine: u16, reloc: u16) -> Vec<u8> {
    const DATA: usize = 20 + 40; // COFF header and section header
    const ENTRY: usize = 3 * 24;
    const XML: usize = ENTRY + 16;
    let size = (XML + MANIFEST.len()).next_multiple_of(4);
    let relocation = DATA + size;
    let symbol = relocation + 10;
    let mut obj = vec![0; symbol + 18 + 4];
    let put = |buf: &mut [u8], at: usize, value: u32| {
        buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    obj[..2].copy_from_slice(&machine.to_le_bytes());
    obj[2] = 1;
    put(&mut obj, 8, symbol as u32);
    put(&mut obj, 12, 1);
    obj[20..25].copy_from_slice(b".rsrc");
    put(&mut obj, 36, size as u32);
    put(&mut obj, 40, DATA as u32);
    put(&mut obj, 44, relocation as u32);
    obj[52] = 1;
    put(&mut obj, 56, 0x4030_0040); // initialized, 4-byte aligned, readable
    for (offset, id, child) in [
        (0, 24, 0x8000_0018),
        (24, 1, 0x8000_0030),
        (48, 0, ENTRY as u32),
    ] {
        obj[DATA + offset + 14] = 1;
        put(&mut obj, DATA + offset + 16, id);
        put(&mut obj, DATA + offset + 20, child);
    }
    put(&mut obj, DATA + ENTRY, XML as u32);
    put(&mut obj, DATA + ENTRY + 4, MANIFEST.len() as u32);
    obj[DATA + XML..DATA + XML + MANIFEST.len()].copy_from_slice(MANIFEST.as_bytes());
    put(&mut obj, relocation, ENTRY as u32);
    obj[relocation + 8..symbol].copy_from_slice(&reloc.to_le_bytes());
    obj[symbol..symbol + 5].copy_from_slice(b".rsrc");
    obj[symbol + 12] = 1;
    obj[symbol + 16] = 3; // static section symbol
    put(&mut obj, symbol + 18, 4); // empty string table
    obj
}
