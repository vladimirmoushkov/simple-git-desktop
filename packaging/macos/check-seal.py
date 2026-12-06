#!/usr/bin/env python3
"""Static check of a signed .app bundle's seal (no macOS needed).

1. The main executable's code directory (SHA-256) binds Info.plist (special slot 1) and
   _CodeSignature/CodeResources (special slot 3): their digests must match the files.
2. Every Mach-O file: all code-page hashes of its SHA-256 code directory recomputed, ad-hoc flag set.
3. CodeResources 'files2' must cover every file and symlink in the bundle except the main executable, Info.plist,
   PkgInfo and the seal itself; every 'hash2' must match the file's SHA-256; nested Mach-O files are listed with a 'cdhash'
   that must equal the SHA-256 code directory hash (truncated to 20 bytes) of that file's signature.
Exit code 1 on any mismatch.
"""
import hashlib
import os
import plistlib
import struct
import sys

CSMAGIC_EMBEDDED_SIGNATURE = 0xFADE0CC0
CSMAGIC_CODEDIRECTORY = 0xFADE0C02
LC_CODE_SIGNATURE = 0x1D


def code_directories(path):
    """Yields (hash_type, blob bytes) of every code directory in a thin Mach-O."""
    with open(path, 'rb') as f:
        data = f.read()
    magic = struct.unpack_from('<I', data, 0)[0]
    if magic != 0xFEEDFACF:
        raise ValueError(f'{path}: not a thin 64-bit little-endian Mach-O')
    ncmds = struct.unpack_from('<I', data, 16)[0]
    offset = 32
    sig = None
    for _ in range(ncmds):
        cmd, size = struct.unpack_from('<II', data, offset)
        if cmd == LC_CODE_SIGNATURE:
            sig = struct.unpack_from('<II', data, offset + 8)
        offset += size
    if sig is None:
        raise ValueError(f'{path}: no LC_CODE_SIGNATURE')
    dataoff, datasize = sig
    blob = data[dataoff:dataoff + datasize]
    magic, _length, count = struct.unpack_from('>III', blob, 0)
    if magic != CSMAGIC_EMBEDDED_SIGNATURE:
        raise ValueError(f'{path}: bad superblob magic {magic:#x}')
    for index in range(count):
        _type, off = struct.unpack_from('>II', blob, 12 + 8 * index)
        bmagic, blength = struct.unpack_from('>II', blob, off)
        if bmagic == CSMAGIC_CODEDIRECTORY:
            cd = blob[off:off + blength]
            hash_type = cd[37]
            yield hash_type, cd


def sha256_cd(path):
    for hash_type, cd in code_directories(path):
        if hash_type == 2:  # SHA-256
            return cd
    raise ValueError(f'{path}: no SHA-256 code directory')


def verify_code_pages(path):
    """Recomputes every code-page hash of the SHA-256 code directory; returns (identifier, flags, problems)."""
    with open(path, 'rb') as f:
        data = f.read()
    cd = sha256_cd(path)
    (_magic, _length, _version, flags, hash_offset, ident_offset, _n_special, n_code, code_limit,
     hash_size, _hash_type, _platform, page_shift) = struct.unpack_from('>IIIIIIIIIBBBB', cd, 0)
    identifier = cd[ident_offset:cd.index(b'\0', ident_offset)].decode()
    problems = []
    page = 1 << page_shift if page_shift else code_limit
    for slot in range(n_code):
        start = slot * page
        chunk = data[start:min(start + page, code_limit)]
        if hashlib.sha256(chunk).digest()[:hash_size] != cd[hash_offset + slot * hash_size:hash_offset + (slot + 1) * hash_size]:
            problems.append(f'code page {slot} hash differs')
            break
    if n_code != (code_limit + page - 1) // page:
        problems.append(f'{n_code} code slots for a {code_limit}-byte code limit')
    if not flags & 0x2:
        problems.append(f'not ad-hoc (flags {flags:#x})')
    return identifier, flags, problems


def is_macho(path):
    with open(path, 'rb') as f:
        return f.read(4) in (b'\xcf\xfa\xed\xfe', b'\xca\xfe\xba\xbe')


def special_slot(cd, slot):
    hash_offset, _ident, n_special, _n_code, _limit = struct.unpack_from('>IIIII', cd, 16)
    hash_size = cd[36]
    if slot > n_special:
        return None
    start = hash_offset - slot * hash_size
    return cd[start:start + hash_size]


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.digest()


def main(bundle):
    problems = []
    contents = os.path.join(bundle, 'Contents')
    with open(os.path.join(contents, 'Info.plist'), 'rb') as f:
        info = plistlib.load(f)
    exe_rel = 'MacOS/' + info['CFBundleExecutable']
    exe = os.path.join(contents, exe_rel)
    seal_path = os.path.join(contents, '_CodeSignature', 'CodeResources')
    cd = sha256_cd(exe)
    if special_slot(cd, 1) != sha256_file(os.path.join(contents, 'Info.plist')):
        problems.append('Info.plist digest does not match the main executable code directory (slot 1)')
    if special_slot(cd, 3) != sha256_file(seal_path):
        problems.append('CodeResources digest does not match the main executable code directory (slot 3)')

    machos = 0
    for root, _dirs, files in os.walk(contents):
        for name in sorted(files):
            full = os.path.join(root, name)
            if os.path.islink(full) or not is_macho(full):
                continue
            machos += 1
            rel = os.path.relpath(full, contents).replace(os.sep, '/')
            try:
                identifier, flags, page_problems = verify_code_pages(full)
            except ValueError as error:
                problems.append(f'{rel}: {error}')
                continue
            problems.extend(f'{rel}: {problem}' for problem in page_problems)
            print(f'  signed {rel}: identifier {identifier}, flags {flags:#x}, code pages verified')
    print(f'Mach-O signatures: {machos} files, every code page hash recomputed')

    with open(seal_path, 'rb') as f:
        seal = plistlib.load(f)
    files2 = seal.get('files2', {})
    hashed = nested = 0
    seen = set()
    links = 0
    for root, dirs, files in os.walk(contents):
        # Symlinked folders are listed in dirs (not followed); they are sealed as symlinks like files.
        for name in files + [d for d in dirs if os.path.islink(os.path.join(root, d))]:
            full = os.path.join(root, name)
            rel = os.path.relpath(full, contents).replace(os.sep, '/')
            if rel in (exe_rel, 'Info.plist', 'PkgInfo', '_CodeSignature/CodeResources'):
                continue   # bound by the code directory, or omitted by the sealing rules
            seen.add(rel)
            entry = files2.get(rel)
            if entry is None:
                problems.append(f'not sealed: {rel}')
                continue
            if isinstance(entry, bytes):
                entry = {'hash2': entry}
            if 'cdhash' in entry:
                nested += 1
                digest = hashlib.sha256(sha256_cd(full)).digest()[:20]
                if digest != entry['cdhash']:
                    problems.append(f'cdhash differs: {rel}')
            elif 'hash2' in entry:
                hashed += 1
                if entry['hash2'] != sha256_file(full):
                    problems.append(f'hash differs: {rel}')
            elif 'symlink' in entry:
                links += 1
                if os.readlink(full) != entry['symlink']:
                    problems.append(f'symlink differs: {rel}')
            else:
                problems.append(f'unexpected seal entry for {rel}: {sorted(entry)}')
    for rel, entry in files2.items():
        optional = isinstance(entry, dict) and entry.get('optional')
        if rel not in seen and not optional:
            problems.append(f'sealed but missing: {rel}')
    print(f'seal: main executable binds Info.plist and CodeResources; {hashed} resource files hashed, '
          f'{nested} nested Mach-O files bound by cdhash, '
          f'{links} symlinks sealed, {len(problems)} problems')
    for problem in problems:
        print('  ' + problem)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1]))
