//! Packs made by hand, object by object.
#![allow(dead_code)]

use sha1::{Digest, Sha1};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMIT: u8 = 1;
pub const TREE: u8 = 2;
pub const BLOB: u8 = 3;
pub const BY_PLACE: u8 = 6;
pub const BY_NAME: u8 = 7;

pub fn id_of(kind: &str, data: &[u8]) -> [u8; 20] {
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", data.len()));
    hash.update(data);
    hash.finalize().into()
}

pub fn packed(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

pub fn head(kind: u8, size: usize) -> Vec<u8> {
    let (mut byte, mut rest, mut out) = (kind << 4 | (size & 15) as u8, size >> 4, Vec::new());
    while rest > 0 {
        out.push(byte | 0x80);
        byte = (rest & 0x7f) as u8;
        rest >>= 7;
    }
    out.push(byte);
    out
}

pub fn number(mut value: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 0x7f {
        out.push(0x80 | (value & 0x7f) as u8);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

pub fn whole(kind: u8, data: &[u8]) -> Vec<u8> {
    [head(kind, data.len()), packed(data)].concat()
}

/// What makes `result` (127 bytes at most) of something of the length of `base`: all of it is new.
pub fn change(base: &[u8], result: &[u8]) -> Vec<u8> {
    [number(base.len()), number(result.len()), vec![result.len() as u8], result.to_vec()].concat()
}

pub fn named(kind: &str, base: &[u8], change: &[u8]) -> Vec<u8> {
    [head(BY_NAME, change.len()), id_of(kind, base).to_vec(), packed(change)].concat()
}

pub fn pack(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut all = b"PACK\0\0\0\x02".to_vec();
    all.extend((objects.len() as u32).to_be_bytes());
    all.extend(objects.concat());
    let sum = Sha1::digest(&all);
    all.extend(sum);
    all
}

/// Puts a pack with the objects, each with the name it is to have, into the store as it is, with an index made here.
pub fn put_into_the_store(git_folder: &Path, objects: &[([u8; 20], Vec<u8>)]) -> PathBuf {
    let bytes = pack(&objects.iter().map(|(_, object)| object.clone()).collect::<Vec<_>>());
    let sum = &bytes[bytes.len() - 20..];
    let mut rows = Vec::new();
    let mut place = 12u32;
    for (id, object) in objects {
        let mut crc = flate2::Crc::new();
        crc.update(object);
        rows.push((id, place, crc.sum()));
        place += object.len() as u32;
    }
    rows.sort_unstable();
    let mut index = b"\xfftOc\0\0\0\x02".to_vec();
    index.extend(
        (0..=255u8).flat_map(|first| (rows.iter().filter(|row| row.0[0] <= first).count() as u32).to_be_bytes()),
    );
    index.extend(rows.iter().flat_map(|row| *row.0));
    index.extend(rows.iter().flat_map(|row| row.2.to_be_bytes()));
    index.extend(rows.iter().flat_map(|row| row.1.to_be_bytes()));
    index.extend(sum);
    let check = Sha1::digest(&index);
    index.extend(check);
    let name: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = git_folder.join("objects/pack").join(format!("pack-{name}.pack"));
    std::fs::write(&path, bytes).unwrap();
    std::fs::write(path.with_extension("idx"), index).unwrap();
    path
}
