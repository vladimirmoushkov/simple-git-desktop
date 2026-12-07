#!/usr/bin/env python3
"""Two in-place edits of a finished HFS+ volume file, before it is compressed (packaging/macos/make-dmg.sh):

  hfs-finish.py <volume.hfs> --volume-uuid <16 hex digits> --symlink-mode <octal>

--volume-uuid   mkfs.hfsplus writes a random volume identifier (finderInfo[6..7] of the volume header); this sets it
                in both volume headers to a value derived from the version and commit, so rebuilds are identical.
--symlink-mode  libdmg-hfsplus writes every symlink with mode 0644 and has no command to change it (its chmod follows
                the link); this sets the permission bits of every symlink's catalog record (the zip has 0777).
Only fixed-size fields change: no record moves, no key changes. Exit code 1 if the volume is not as expected.
"""
import argparse
import struct
import sys

S_IFMT, S_IFLNK = 0o170000, 0o120000


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('volume')
    parser.add_argument('--volume-uuid', required=True)
    parser.add_argument('--symlink-mode', required=True)
    args = parser.parse_args()
    uuid = bytes.fromhex(args.volume_uuid)
    if len(uuid) != 8 or not any(uuid[:4]) or not any(uuid[4:]):
        sys.exit('--volume-uuid: 16 hex digits, both halves non-zero')
    link_mode = int(args.symlink_mode, 8)
    if link_mode & ~0o7777:
        sys.exit('--symlink-mode: permission bits only')

    with open(args.volume, 'r+b') as f:
        image = f.read()
        size = len(image)
        header = image[1024:1536]
        if header[0:2] != b'H+' or image[size - 1024:size - 512] != header:
            sys.exit('not an HFS+ volume, or its two volume headers differ')
        patches = []                                                 # (image offset, bytes)
        block_size, = struct.unpack_from('>I', header, 40)
        catalog = header[272:352]                                  # catalogFile fork data
        logical, _clump, total_blocks = struct.unpack_from('>QII', catalog, 0)
        extents = [struct.unpack_from('>II', catalog, 16 + 8 * i) for i in range(8)]
        if sum(count for _start, count in extents) != total_blocks:
            sys.exit('the catalog file has overflow extents (not handled)')
        # Byte offset in the image of every catalog byte, in file order.
        spans = [(start * block_size, count * block_size) for start, count in extents if count]
        data = b''.join(image[off:off + length] for off, length in spans)[:logical]

        def image_offset(file_offset):
            for off, length in spans:
                if file_offset < length:
                    return off + file_offset
                file_offset -= length
            raise ValueError(file_offset)

        node_size, = struct.unpack_from('>H', data, 14 + 18)
        first_leaf, = struct.unpack_from('>I', data, 14 + 10)
        changed = 0
        node = first_leaf
        while node:
            base = node * node_size
            flink, _blink, kind, _height, count = struct.unpack_from('>IIbBH', data, base)
            if kind != -1:
                sys.exit(f'catalog node {node} in the leaf chain is not a leaf')
            for i in range(count):
                rec_off, = struct.unpack_from('>H', data, base + node_size - 2 * (i + 1))
                key_len, = struct.unpack_from('>H', data, base + rec_off)
                rec = base + rec_off + 2 + key_len + (key_len & 1)
                rtype, = struct.unpack_from('>h', data, rec)
                if rtype != 2:                                       # file records only
                    continue
                mode_at = rec + 42                                   # permissions.fileMode
                mode, = struct.unpack_from('>H', data, mode_at)
                if mode & S_IFMT == S_IFLNK:
                    patches.append((image_offset(mode_at), struct.pack('>H', S_IFLNK | link_mode)))
                    changed += 1
            node = flink

        for at in (1024, size - 1024):
            patches.append((at + 104, uuid))                         # finderInfo[6..7]
        for offset, value in patches:
            f.seek(offset)
            f.write(value)
    print(f'hfs-finish: volume UUID {uuid.hex()}, {changed} symlinks set to mode {link_mode:04o}')


if __name__ == '__main__':
    main()
