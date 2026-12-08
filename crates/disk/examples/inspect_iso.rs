//! Prints what NoFlash sees inside an ISO image. Read-only.
//! Usage: cargo run -p noflash-disk --example inspect_iso -- <path.iso>

use noflash_core::iso::IsoExtractor;

fn main() {
    let path = std::env::args().nth(1).expect("usage: inspect_iso <path.iso>");
    let vol = noflash_disk::iso9660::read_file(path.as_ref()).expect("read");
    println!("label={:?} joliet={} udf={} entries={}", vol.label, vol.joliet, vol.has_udf, vol.entries.len());
    for e in vol.entries.iter().take(60) {
        println!("{:>12} {}{}", e.size, e.path, if e.is_dir { "/" } else { "" });
    }
    println!("{:#?}", noflash_disk::IsoUnpacker.inspect(path.as_ref()));
}
