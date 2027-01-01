//! Packs the list of Godot's classes, which makes it five times smaller.

use std::io::Write;
use std::path::Path;
use std::{env, fs};

use flate2::Compression;
use flate2::write::GzEncoder;

fn main() {
    println!("cargo::rerun-if-changed=classes.txt");
    let list = fs::read("classes.txt").expect("the list is next to this file");
    let mut packer = GzEncoder::new(Vec::new(), Compression::best());
    packer.write_all(&list).expect("this only needs memory");
    let packed = packer.finish().expect("this only needs memory");
    let folder = env::var_os("OUT_DIR").expect("Cargo says where this goes");
    fs::write(Path::new(&folder).join("classes.gz"), packed).expect("Cargo has made the folder");
}
