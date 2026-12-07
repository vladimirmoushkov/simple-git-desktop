#!/usr/bin/env python3
"""Independent reader for a UDIF disk image (.dmg) holding one HFS+ volume. Standard library only; it shares no code
with the tools that write the image (libdmg-hfsplus, hfsprogs), so it can check their output.

  read-dmg.py <image.dmg> [--json FILE] [--extract DIR] [--volume-out FILE]

UDIF: the koly trailer (signature, version, sizes, offsets), the data fork CRC-32, the master checksum, every blkx
table (mish), the CRC-32 of each one's decompressed data, that the blkx tables cover every sector once, the Apple
partition map, and that the HFS+ partition and its blkx agree.
HFS+: both volume headers, the extents overflow, catalog and attributes B-trees (record offsets, leaf chain, key
order, header counts), every catalog record (folders, files, threads, valences), every fork's extents against the
allocation bitmap (no block used twice, every used block marked, nothing else marked but the header blocks, the free
count), and the volume header's file and folder counts.
Prints a summary; --json writes every entry (path, kind, mode, owner, size, sha256 or symlink target, dates, Finder
flags), the volume facts and the .DS_Store records if there is one; --extract writes the tree (folders, files,
symlinks, modes, mtimes); --volume-out writes the raw HFS+ partition. Exit code 1 on any problem.
"""
import argparse
import bz2
import hashlib
import json
import lzma
import os
import plistlib
import struct
import sys
import zlib

SECTOR = 512
HFS_EPOCH_OFFSET = 2082844800      # seconds from 1904-01-01 to 1970-01-01
S_IFMT, S_IFDIR, S_IFREG, S_IFLNK = 0o170000, 0o040000, 0o100000, 0o120000
PRIVATE_FOLDERS = ('\0\0\0\0HFS+ Private Data', '.HFS+ Private Directory Data\r')

problems = []


def problem(text):
    problems.append(text)


# ---------------------------------------------------------------------------------------------------------------- UDIF
RUN_METHODS = {0x00000000: 'zero', 0x00000001: 'raw', 0x00000002: 'ignore', 0x80000005: 'zlib',
               0x80000006: 'bzip2', 0x80000008: 'lzma'}


def decompress_run(rtype, src):
    if rtype == 0x80000005:
        return zlib.decompress(src)
    if rtype == 0x80000006:
        return bz2.decompress(src)
    if rtype == 0x80000008:
        return lzma.decompress(src)
    return bytes(src)


def read_udif(data):
    """Returns (disk bytes, facts) for a flattened UDIF image."""
    if len(data) < 512 or data[-512:-508] != b'koly':
        raise SystemExit('not a UDIF image: no koly trailer')
    koly = data[-512:]
    (version, header_size, flags, _running, data_off, data_len, _rsrc_off, rsrc_len, seg_num, seg_count) = \
        struct.unpack_from('>IIIQQQQQII', koly, 4)
    data_ck_type, data_ck_bits, data_ck = struct.unpack_from('>III', koly, 80)
    xml_off, xml_len = struct.unpack_from('>QQ', koly, 216)
    master_ck_type, master_ck_bits, master_ck = struct.unpack_from('>III', koly, 352)
    variant, sector_count = struct.unpack_from('>IQ', koly, 488)
    facts = {'kolyVersion': version, 'flags': flags, 'dataForkLength': data_len, 'xmlLength': xml_len,
             'sectorCount': sector_count, 'imageVariant': variant, 'segmentId': koly[64:80].hex()}
    if version != 4 or header_size != 512:
        problem(f'koly: version {version}, header size {header_size} (expected 4, 512)')
    if seg_num != 1 or seg_count != 1 or rsrc_len != 0:
        problem(f'koly: segment {seg_num} of {seg_count}, resource fork {rsrc_len} bytes (expected one flat segment)')
    if data_off != 0 or xml_off != data_len or xml_off + xml_len != len(data) - 512:
        problem(f'koly: layout data {data_off}+{data_len}, XML {xml_off}+{xml_len}, file {len(data)} bytes')
    if (data_ck_type, data_ck_bits) != (2, 32):
        problem(f'koly: data fork checksum type {data_ck_type}/{data_ck_bits} (expected CRC-32)')
    elif zlib.crc32(data[data_off:data_off + data_len]) != data_ck:
        problem('koly: data fork CRC-32 does not match')
    else:
        facts['dataForkCrc32'] = f'{data_ck:08x} verified'

    resources = plistlib.loads(data[xml_off:xml_off + xml_len]).get('resource-fork', {})
    facts['resources'] = sorted(resources)
    if not resources.get('blkx'):
        raise SystemExit('UDIF: no blkx resources')
    disk = bytearray(sector_count * SECTOR)
    covered = bytearray(sector_count)
    master = b''
    tables, methods = [], set()
    for entry in resources['blkx']:
        label = entry.get('Name') or entry.get('CFName')
        blob = entry['Data']
        msig, mver, first, sectors, data_start, _buffers, _descriptor = struct.unpack_from('>4sIQQQII', blob, 0)
        ck_type, ck_bits, ck = struct.unpack_from('>III', blob, 64)
        run_count, = struct.unpack_from('>I', blob, 200)
        if msig != b'mish' or mver != 1 or len(blob) != 204 + 40 * run_count:
            problem(f'blkx {label}: bad mish table')
            continue
        if first + sectors > sector_count:
            problem(f'blkx {label}: beyond the disk')
            continue
        part = bytearray(sectors * SECTOR)
        ended = False
        data_runs = 0
        for i in range(run_count):
            rtype, _reserved, sstart, scount, coff, clen = struct.unpack_from('>IIQQQQ', blob, 204 + 40 * i)
            if rtype == 0xFFFFFFFF:
                ended = i == run_count - 1
                break
            if rtype == 0x7FFFFFFE:
                continue
            if rtype not in RUN_METHODS:
                problem(f'blkx {label}: run type {rtype:#x} is not supported by this reader')
                continue
            if sstart + scount > sectors:
                problem(f'blkx {label}: run {i} beyond its partition')
                continue
            methods.add(RUN_METHODS[rtype])
            data_runs += rtype != 2
            want = scount * SECTOR
            if rtype in (0, 2):
                out = bytes(want)
            else:
                start = data_off + data_start + coff
                if start + clen > data_off + data_len:
                    problem(f'blkx {label}: run {i} data beyond the data fork')
                    continue
                try:
                    out = decompress_run(rtype, data[start:start + clen])
                except (zlib.error, OSError, ValueError, lzma.LZMAError) as error:
                    problem(f'blkx {label}: run {i} does not decompress: {error}')
                    continue
            if len(out) != want:
                problem(f'blkx {label}: run {i} gives {len(out)} bytes, expected {want}')
                continue
            part[sstart * SECTOR:sstart * SECTOR + want] = out
        if not ended:
            problem(f'blkx {label}: no terminator run at the end')
        if (ck_type, ck_bits) == (2, 32):
            # A table of only "ignore" runs (free space) holds no data; its checksum is written as 0.
            if data_runs and zlib.crc32(part) != ck:
                problem(f'blkx {label}: CRC-32 of the decompressed data does not match')
            elif not data_runs and ck != 0:
                problem(f'blkx {label}: free-space table with a non-zero checksum')
            master += struct.pack('>I', ck)
        elif ck_type != 0:
            problem(f'blkx {label}: checksum type {ck_type} not checked')
        if any(covered[first:first + sectors]):
            problem(f'blkx {label}: overlaps another blkx')
        covered[first:first + sectors] = b'\x01' * sectors
        disk[first * SECTOR:(first + sectors) * SECTOR] = part
        tables.append({'name': label, 'id': entry.get('ID'), 'firstSector': first, 'sectors': sectors,
                       'crc32': f'{ck:08x}', 'runs': run_count})
    if (master_ck_type, master_ck_bits) != (2, 32):
        problem(f'koly: master checksum type {master_ck_type}/{master_ck_bits} (expected CRC-32)')
    elif zlib.crc32(master) != master_ck:
        problem('koly: master checksum does not match the blkx checksums')
    else:
        facts['masterCrc32'] = f'{master_ck:08x} verified'
    if covered.count(0):
        problem(f'UDIF: {covered.count(0)} sectors are not covered by any blkx')
    facts['blkx'] = tables
    facts['runMethods'] = sorted(methods)
    return bytes(disk), facts


def read_partition_map(disk):
    """Apple partition map: [(type, name, first sector, sectors)] in 512-byte sectors."""
    sig, block_size = struct.unpack_from('>2sH', disk, 0)
    if sig != b'ER':
        problem('disk: no driver descriptor map (ER) in sector 0')
        block_size = SECTOR
    scale = block_size // SECTOR
    entries, count, index = [], None, 1
    while count is None or index <= count:
        off = index * block_size
        sig, _pad, map_count, start, length = struct.unpack_from('>2sHIII', disk, off)
        if sig != b'PM':
            problem(f'partition map entry {index}: no PM signature')
            break
        count = map_count if count is None else count
        name = disk[off + 16:off + 48].split(b'\0')[0].decode('ascii', 'replace')
        ptype = disk[off + 48:off + 80].split(b'\0')[0].decode('ascii', 'replace')
        entries.append((ptype, name, start * scale, length * scale))
        index += 1
    return entries


# ---------------------------------------------------------------------------------------------------------------- HFS+
def fork_data(buf, off):
    logical, _clump, total = struct.unpack_from('>QII', buf, off)
    extents = [struct.unpack_from('>II', buf, off + 16 + 8 * i) for i in range(8)]
    return {'logicalSize': logical, 'totalBlocks': total, 'extents': [e for e in extents if e[1]]}


class BTree:
    def __init__(self, name, data):
        self.name = name
        self.data = data
        if len(data) < 512:
            raise SystemExit(f'HFS+: the {name} B-tree file is empty')
        kind, = struct.unpack_from('>b', data, 8)
        (self.depth, self.root, self.leaf_count, self.first_leaf, self.last_leaf, self.node_size, _max_key,
         self.total_nodes, self.free_nodes) = struct.unpack_from('>HIIIIHHII', data, 14)
        self.key_compare = data[14 + 37]
        if kind != 1 or self.node_size * self.total_nodes != len(data):
            problem(f'{name} B-tree: header node kind {kind}, {self.total_nodes} nodes of {self.node_size} bytes '
                    f'for a {len(data)}-byte file')

    def node(self, index):
        base = index * self.node_size
        flink, blink, kind, height, count = struct.unpack_from('>IIbBH', self.data, base)
        offsets = [struct.unpack_from('>H', self.data, base + self.node_size - 2 * (i + 1))[0] for i in range(count + 1)]
        if offsets[0] != 14 or any(b <= a for a, b in zip(offsets, offsets[1:])) or \
                offsets[-1] > self.node_size - 2 * (count + 1):
            problem(f'{self.name} B-tree node {index}: record offsets out of order')
        records = [self.data[base + offsets[i]:base + offsets[i + 1]] for i in range(count)]
        return flink, blink, kind, height, records

    def leaf_records(self):
        """Yields (key including its length field, record data) for every leaf record, in leaf-chain order."""
        index, seen, previous, total = self.first_leaf, set(), 0, 0
        while index:
            if index in seen or index >= self.total_nodes:
                problem(f'{self.name} B-tree: broken leaf chain at node {index}')
                return
            seen.add(index)
            flink, blink, kind, height, records = self.node(index)
            if kind != -1 or height != 1 or blink != previous:
                problem(f'{self.name} B-tree node {index}: kind {kind}, height {height}, back link {blink} '
                        f'(expected a leaf after node {previous})')
            for record in records:
                key_len, = struct.unpack_from('>H', record, 0)
                total += 1
                yield record[:2 + key_len], record[2 + key_len + (key_len & 1):]
            previous, index = index, flink
        if previous != self.last_leaf or total != self.leaf_count:
            problem(f'{self.name} B-tree: {total} leaf records ending at node {previous}; header says '
                    f'{self.leaf_count} ending at {self.last_leaf}')


class Volume:
    SPECIAL = {'extents': 3, 'catalog': 4, 'allocation': 6, 'startup': 7, 'attributes': 8}

    def __init__(self, image):
        self.image = image
        header = image[1024:1536]
        sig, self.version = struct.unpack_from('>2sH', header, 0)
        if sig not in (b'H+', b'HX'):
            raise SystemExit(f'HFS+: signature {sig!r} at offset 1024')
        self.signature = sig.decode()
        (self.attributes, last_mounted, self.journal_info, self.create_date, self.modify_date, _backup, _checked,
         self.file_count, self.folder_count, self.block_size, self.total_blocks, self.free_blocks, _next_alloc,
         _rclump, _dclump, self.next_catalog_id, _write_count) = struct.unpack_from('>I4s15I', header, 4)
        self.last_mounted = last_mounted.decode('ascii', 'replace')
        self.finder_info = struct.unpack_from('>8I', header, 80)
        self.forks = {name: fork_data(header, 112 + 80 * i)
                      for i, name in enumerate(('allocation', 'extents', 'catalog', 'attributes', 'startup'))}
        if self.block_size * self.total_blocks > len(image):
            problem(f'HFS+: {self.total_blocks} blocks of {self.block_size} bytes exceed the partition')
        if image[len(image) - 1024:len(image) - 512] != header:
            problem('HFS+: the alternate volume header differs from the primary')
        self.used = {}
        self.extents_tree = None

    def extents_of(self, file_id, fork_type, fork, owner):
        extents = list(fork['extents'])
        have = sum(count for _start, count in extents)
        if have < fork['totalBlocks'] and self.extents_tree is not None:
            for key, record in self.extents_tree.leaf_records():
                _klen, ftype, _pad, fid, start_block = struct.unpack_from('>HBBII', key, 0)
                if fid == file_id and ftype == fork_type:
                    if start_block != have:
                        problem(f'{owner}: overflow extents start at block {start_block}, expected {have}')
                    more = [e for e in (struct.unpack_from('>II', record, 8 * i) for i in range(8)) if e[1]]
                    extents += more
                    have += sum(count for _start, count in more)
        if have != fork['totalBlocks']:
            problem(f'{owner}: extents give {have} blocks, the fork says {fork["totalBlocks"]}')
        if fork['logicalSize'] > have * self.block_size:
            problem(f'{owner}: logical size {fork["logicalSize"]} beyond its {have} blocks')
        return extents

    def read_fork(self, file_id, fork_type, fork, owner):
        out = bytearray()
        for start, count in self.extents_of(file_id, fork_type, fork, owner):
            if start + count > self.total_blocks:
                problem(f'{owner}: extent {start}+{count} beyond the volume')
                continue
            for block in range(start, start + count):
                if block in self.used:
                    problem(f'{owner}: block {block} is also used by {self.used[block]}')
                self.used[block] = owner
            out += self.image[start * self.block_size:(start + count) * self.block_size]
        return bytes(out[:fork['logicalSize']])

    def special(self, name):
        return self.read_fork(self.SPECIAL[name], 0, self.forks[name], f'[{name} file]')


def hfs_date(value):
    return value - HFS_EPOCH_OFFSET if value else 0


def name_order(name):
    """HFS+ case-insensitive name order (FastUnicodeCompare) for the characters this image may hold: ASCII letters
    fold to lower case and NUL sorts after everything (as in Apple's case-folding table)."""
    return [0xFFFF if c == '\0' else ord(c.lower()) if c.isascii() else ord(c) for c in name]


def read_hfs(image):
    vol = Volume(image)
    facts = {'signature': vol.signature, 'version': vol.version, 'blockSize': vol.block_size,
             'totalBlocks': vol.total_blocks, 'freeBlocks': vol.free_blocks, 'fileCount': vol.file_count,
             'folderCount': vol.folder_count, 'attributes': f'{vol.attributes:#010x}',
             'lastMountedVersion': vol.last_mounted, 'journaled': bool(vol.attributes & 1 << 13),
             'createDate': hfs_date(vol.create_date), 'modifyDate': hfs_date(vol.modify_date),
             'finderInfo': [f'{v:08x}' for v in vol.finder_info],
             'volumeUuid': f'{vol.finder_info[6]:08x}{vol.finder_info[7]:08x}'}
    if facts['journaled'] or vol.journal_info:
        problem('HFS+: the volume is journaled (not expected)')
    if not vol.attributes & 1 << 8 or vol.attributes & (1 << 11 | 1 << 14):
        problem(f'HFS+: attributes {vol.attributes:#x}: not marked as cleanly unmounted and consistent')

    vol.extents_tree = BTree('extents', vol.special('extents'))
    bitmap = vol.special('allocation')
    catalog = BTree('catalog', vol.special('catalog'))
    attributes = BTree('attributes', vol.special('attributes')) if vol.forks['attributes']['totalBlocks'] else None
    if vol.forks['startup']['totalBlocks']:
        problem('HFS+: has a startup file')
    facts['caseSensitive'] = vol.signature == 'HX' and catalog.key_compare == 0xBC

    threads, folders, files = {}, {}, {}
    last = None
    for key, rec in catalog.leaf_records():
        _klen, parent, length = struct.unpack_from('>HIH', key, 0)
        name = key[8:8 + 2 * length].decode('utf-16-be')
        order = (parent, name_order(name))
        if last is not None and order <= last:
            problem(f'catalog: key ({parent}, {name!r}) out of order')
        last = order
        rtype, = struct.unpack_from('>h', rec, 0)
        if rtype in (3, 4):
            tparent, tlen = struct.unpack_from('>IH', rec, 4)
            if name:
                problem(f'catalog: thread record keyed with a name ({name!r})')
            threads[parent] = (rtype, tparent, rec[10:10 + 2 * tlen].decode('utf-16-be'))
        elif rtype in (1, 2):
            (flags, valence, cnid, cdate, mdate, amdate, adate, bdate, owner, group, admin_flags, owner_flags, mode,
             _special) = struct.unpack_from('>HIIIIIIIIIBBHI', rec, 2)
            entry = {'parent': parent, 'name': name, 'cnid': cnid, 'mode': mode, 'uid': owner, 'gid': group,
                     'bsdFlags': (admin_flags, owner_flags), 'finderFlags': struct.unpack_from('>H', rec, 56)[0],
                     'dates': [hfs_date(d) for d in (cdate, mdate, amdate, adate, bdate)]}
            if rtype == 1:
                entry['valence'] = valence
                folders[cnid] = entry
            else:
                entry['type'] = rec[48:56].decode('latin-1')
                entry['data'] = fork_data(rec, 88)
                entry['resource'] = fork_data(rec, 168)
                files[cnid] = entry
        else:
            problem(f'catalog: record type {rtype} for ({parent}, {name!r})')

    children = {}
    for cnid, entry in list(folders.items()) + list(files.items()):
        thread = threads.get(cnid)
        if thread != ((3 if cnid in folders else 4), entry['parent'], entry['name']):
            problem(f'catalog: thread of {cnid} ({entry["name"]!r}) missing or different: {thread}')
        children.setdefault(entry['parent'], []).append(cnid)
    for cnid in threads:
        if cnid not in folders and cnid not in files:
            problem(f'catalog: thread for {cnid} without a record')
    for cnid, entry in folders.items():
        if entry['valence'] != len(children.get(cnid, [])):
            problem(f'catalog: folder {entry["name"]!r} valence {entry["valence"]}, holds {len(children.get(cnid, []))}')
    if 2 not in folders or folders[2]['parent'] != 1:
        raise SystemExit('catalog: no root folder')
    if len(folders) - 1 != vol.folder_count or len(files) != vol.file_count:
        problem(f'HFS+: header counts {vol.file_count} files, {vol.folder_count} folders; the catalog holds '
                f'{len(files)} files, {len(folders) - 1} folders besides the root')
    if vol.next_catalog_id <= max(list(folders) + list(files)):
        problem(f'HFS+: next catalog ID {vol.next_catalog_id} is in use')
    facts['volumeName'] = folders[2]['name']

    def path_of(cnid):
        parts = []
        while cnid != 2:
            entry = folders.get(cnid) or files.get(cnid)
            if entry is None or len(parts) > 100:
                raise SystemExit(f'catalog: broken parent chain at {cnid}')
            parts.append(entry['name'])
            cnid = entry['parent']
        return '/'.join(reversed(parts))

    entries = []
    for cnid in sorted((c for c in list(folders) + list(files) if c != 2), key=path_of):
        rel = path_of(cnid)
        is_folder = cnid in folders
        entry = folders[cnid] if is_folder else files[cnid]
        item = {'path': rel, 'mode': f'{entry["mode"] & 0o7777:04o}', 'uid': entry['uid'], 'gid': entry['gid'],
                'dates': entry['dates'], 'finderFlags': entry['finderFlags']}
        if rel.split('/')[0] in PRIVATE_FOLDERS:
            item['kind'] = 'private'
            if not is_folder or entry['valence']:
                problem(f'HFS+: private metadata entry {rel!r} is not an empty folder')
            entries.append(item)
            continue
        if entry['bsdFlags'] != (0, 0):
            problem(f'{rel}: BSD flags {entry["bsdFlags"]} set')
        kind = entry['mode'] & S_IFMT
        if is_folder:
            item['kind'] = 'dir'
            if kind != S_IFDIR:
                problem(f'{rel}: folder with mode {entry["mode"]:o}')
        else:
            if entry['resource']['logicalSize'] or entry['resource']['totalBlocks']:
                problem(f'{rel}: has a resource fork')
            content = vol.read_fork(cnid, 0, entry['data'], rel)
            item['size'] = len(content)
            if kind == S_IFLNK:
                item['kind'] = 'symlink'
                item['target'] = content.decode('utf-8')
                if entry['type'] != 'slnkrhap':
                    problem(f'{rel}: symlink with Finder type/creator {entry["type"]!r}')
            elif kind == S_IFREG:
                item['kind'] = 'file'
                item['sha256'] = hashlib.sha256(content).hexdigest()
                item['content'] = content
                if entry['type'][:4] in ('hlnk', 'slnk'):
                    problem(f'{rel}: regular file with Finder type {entry["type"]!r}')
            else:
                item['kind'] = 'other'
                problem(f'{rel}: unsupported mode {entry["mode"]:o}')
        entries.append(item)
    root = folders[2]
    facts['root'] = {'mode': f'{root["mode"]:o}', 'uid': root['uid'], 'gid': root['gid'],
                     'finderFlags': root['finderFlags'], 'dates': root['dates']}
    facts['extendedAttributes'] = sum(1 for _ in attributes.leaf_records()) if attributes else 0

    # Allocation bitmap: every block a fork uses is marked; besides those only the blocks holding the boot blocks
    # and volume header (first 1536 bytes) and the alternate header (last 1024 bytes) may be marked.
    marked = 0
    for block in range(vol.total_blocks):
        bit = bitmap[block >> 3] >> (7 - (block & 7)) & 1
        marked += bit
        if block in vol.used and not bit:
            problem(f'HFS+: block {block} ({vol.used[block]}) is not marked in the allocation bitmap')
    header_blocks = -(-1536 // vol.block_size) + -(-1024 // vol.block_size)
    if marked != vol.total_blocks - vol.free_blocks:
        problem(f'HFS+: {marked} blocks marked, the header says {vol.total_blocks - vol.free_blocks} are used')
    if marked != len(vol.used) + header_blocks:
        problem(f'HFS+: {marked} blocks marked, forks use {len(vol.used)}, header blocks {header_blocks}')
    facts['blocksUsed'] = marked
    return facts, entries


# ----------------------------------------------------------------------------------------------------------- .DS_Store
def read_ds_store(data):
    """Minimal .DS_Store reader (buddy allocator, DSDB B-tree): [(filename, code, type, value)] in key order."""
    if data[0:8] != b'\x00\x00\x00\x01Bud1':
        raise ValueError('no Bud1 header')
    root_off, _root_size, root_off2 = struct.unpack_from('>III', data, 8)
    if root_off != root_off2:
        raise ValueError('header offsets differ')
    pos = 4 + root_off
    count, = struct.unpack_from('>I', data, pos)
    addresses = struct.unpack_from(f'>{count}I', data, pos + 8)
    pos += 8 + 4 * ((count + 255) // 256 * 256)
    toc_count, = struct.unpack_from('>I', data, pos)
    pos += 4
    toc = {}
    for _ in range(toc_count):
        length = data[pos]
        toc[data[pos + 1:pos + 1 + length].decode('ascii')], = struct.unpack_from('>I', data, pos + 1 + length)
        pos += 1 + length + 4

    def block(number):
        address = addresses[number]
        return data[4 + (address & ~0x1F):4 + (address & ~0x1F) + (1 << (address & 0x1F))]

    root_node, _levels, total, _nodes, _page = struct.unpack_from('>IIIII', block(toc['DSDB']), 0)
    records = []

    def walk(number):
        node = block(number)
        right, count = struct.unpack_from('>II', node, 0)
        pos = 8
        for _ in range(count):
            if right:
                walk(struct.unpack_from('>I', node, pos)[0])
                pos += 4
            length, = struct.unpack_from('>I', node, pos)
            name = node[pos + 4:pos + 4 + 2 * length].decode('utf-16-be')
            pos += 4 + 2 * length
            code, dtype = node[pos:pos + 4].decode('latin-1'), node[pos + 4:pos + 8].decode('latin-1')
            pos += 8
            if dtype in ('long', 'shor'):
                value, = struct.unpack_from('>I', node, pos)
                pos += 4
            elif dtype == 'bool':
                value = bool(node[pos])
                pos += 1
            elif dtype == 'type':
                value = node[pos:pos + 4].decode('latin-1')
                pos += 4
            elif dtype in ('comp', 'dutc'):
                value, = struct.unpack_from('>Q', node, pos)
                pos += 8
            elif dtype in ('blob', 'ustr'):
                length, = struct.unpack_from('>I', node, pos)
                size = length * (2 if dtype == 'ustr' else 1)
                value = bytes(node[pos + 4:pos + 4 + size])
                value = value.decode('utf-16-be') if dtype == 'ustr' else value
                pos += 4 + size
            else:
                raise ValueError(f'unknown data type {dtype!r}')
            records.append((name, code, dtype, value))
        if right:
            walk(right)

    walk(root_node)
    if len(records) != total:
        raise ValueError(f'{len(records)} records, the header says {total}')
    return records


def describe_ds_store(records):
    out = []
    for name, code, dtype, value in records:
        if dtype == 'blob' and value[:8] == b'bplist00':
            value = plistlib.loads(value)
        elif dtype == 'blob' and code == 'Iloc':
            value = {'x': struct.unpack_from('>I', value, 0)[0], 'y': struct.unpack_from('>I', value, 4)[0],
                     'rest': value[8:].hex()}
        elif isinstance(value, bytes):
            value = value.hex()
        out.append({'name': name, 'code': code, 'type': dtype, 'value': value})
    return out


# ---------------------------------------------------------------------------------------------------------------- main
def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('image')
    parser.add_argument('--json')
    parser.add_argument('--extract')
    parser.add_argument('--volume-out')
    args = parser.parse_args()
    with open(args.image, 'rb') as f:
        data = f.read()
    disk, udif = read_udif(data)
    pmap = read_partition_map(disk)
    hfs_parts = [p for p in pmap if p[0] in ('Apple_HFS', 'Apple_HFSX')]
    if len(hfs_parts) != 1:
        raise SystemExit(f'partition map: {len(hfs_parts)} HFS partitions: {pmap}')
    _ptype, _pname, start, length = hfs_parts[0]
    if not any(b['firstSector'] == start and b['sectors'] == length for b in udif['blkx']):
        problem(f'UDIF: no blkx covers exactly the HFS partition (sectors {start}+{length})')
    image = disk[start * SECTOR:(start + length) * SECTOR]
    hfs, entries = read_hfs(image)
    image_sha = hashlib.sha256(image).hexdigest()
    if args.volume_out:
        with open(args.volume_out, 'wb') as f:
            f.write(image)

    ds_store = None
    for item in entries:
        if item['path'] == '.DS_Store' and item['kind'] == 'file':
            try:
                ds_store = describe_ds_store(read_ds_store(item['content']))
            except (ValueError, KeyError, struct.error, IndexError, UnicodeDecodeError) as error:
                problem(f'.DS_Store: {error}')

    if args.extract:
        os.makedirs(args.extract, exist_ok=True)
        for item in entries:
            target = os.path.join(args.extract, item['path'])
            if item['kind'] == 'dir':
                os.makedirs(target, exist_ok=True)
            elif item['kind'] == 'file':
                with open(target, 'wb') as f:
                    f.write(item['content'])
            elif item['kind'] == 'symlink':
                os.symlink(item['target'], target)
        for item in sorted(entries, key=lambda i: -i['path'].count('/')):
            target = os.path.join(args.extract, item['path'])
            if item['kind'] in ('file', 'dir'):
                os.chmod(target, int(item['mode'], 8))
            if item['kind'] in ('file', 'dir', 'symlink'):
                os.utime(target, (item['dates'][1], item['dates'][1]), follow_symlinks=False)

    counts = {}
    for item in entries:
        counts[item['kind']] = counts.get(item['kind'], 0) + 1
    print(f'UDIF: koly v{udif["kolyVersion"]}, {udif["sectorCount"]} sectors, data fork {udif["dataForkLength"]} bytes, '
          f'XML {udif["xmlLength"]} bytes; data fork CRC-32 {udif.get("dataForkCrc32", "NOT verified")}, '
          f'master CRC-32 {udif.get("masterCrc32", "NOT verified")}')
    print(f'UDIF: {len(udif["blkx"])} blkx tables (each CRC-32 checked), run methods {", ".join(udif["runMethods"])}; '
          f'resources {", ".join(udif["resources"])}')
    for ptype, pname, pstart, plength in pmap:
        print(f'  partition {ptype:<20} {pname!r:<30} sectors {pstart}+{plength}')
    print(f'HFS+: {hfs["signature"]} v{hfs["version"]} {hfs["volumeName"]!r}, {hfs["blockSize"]}-byte blocks, '
          f'{hfs["totalBlocks"]} total, {hfs["freeBlocks"]} free; case-sensitive {hfs["caseSensitive"]}, '
          f'journaled {hfs["journaled"]}, attributes {hfs["attributes"]}, volume UUID {hfs["volumeUuid"]}')
    print(f'HFS+: partition sha256 {image_sha}')
    print('HFS+: ' + ', '.join(f'{v} {k}' for k, v in sorted(counts.items())) +
          f'; {hfs["extendedAttributes"]} extended attributes; root mode {hfs["root"]["mode"]} '
          f'uid {hfs["root"]["uid"]} gid {hfs["root"]["gid"]}, Finder flags {hfs["root"]["finderFlags"]:#06x}')
    if ds_store is not None:
        print(f'.DS_Store: {len(ds_store)} records: ' + ', '.join(f'{r["name"]}:{r["code"]}' for r in ds_store))
    if args.json:
        listing = [{k: v for k, v in item.items() if k != 'content'} for item in entries]
        with open(args.json, 'w', encoding='utf-8') as f:
            json.dump({'udif': udif, 'partitionMap': pmap, 'hfs': hfs, 'partitionSha256': image_sha,
                       'entries': listing, 'dsStore': ds_store, 'problems': problems}, f, indent=1, default=str)
    print(f'read-dmg: {len(problems)} problems')
    for text in problems:
        print('  ' + text)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
