#!/usr/bin/env python3
"""Compares what independent readers saw in the disk image with the signed zip it was built from
(run by packaging/macos/verify-dmg.sh).

  check-dmg.py --zip ZIP --listing READ-DMG.json --sevenzip-listing 7Z-SLT.txt --tree NAME=DIR [--tree ...]
               --epoch SECONDS --volume-name NAME --app-name NAME --applications-target TEXT

Expected volume: every entry of the zip's "<app-name>" (folders, files, symlinks) with the zip's mode, size and
SHA-256 or link target; "Applications" -> /Applications (symlink); .VolumeIcon.icns (the app's icon, 0644);
.DS_Store (0644, the records dmg-layout.py writes); nothing else. Every date is the commit time, every owner 0:0.
Checked against: the read-dmg.py listing (every field), the 7-Zip listing (paths, kinds, modes, sizes, mtimes), and
each extracted tree (kinds, modes of folders and files, sizes, SHA-256, link targets). Exit code 1 on any mismatch.
"""
import argparse
import hashlib
import json
import os
import stat
import sys
import zipfile
from datetime import datetime, timezone

problems = []


def problem(text):
    problems.append(text)


def expected_entries(zip_path, app_name):
    """{path in the volume: {kind, mode, size, sha256 | target}} from the zip's app bundle."""
    entries = {}
    with zipfile.ZipFile(zip_path) as archive:
        infos = archive.infolist()
        roots = {info.filename.split('/')[0] for info in infos}
        if len(roots) != 1:
            raise SystemExit(f'zip: expected one top folder, found {sorted(roots)}')
        prefix = f'{roots.pop()}/'
        for info in infos:
            name = info.filename
            if not name.startswith(prefix + app_name + '/') and name.rstrip('/') != prefix + app_name:
                continue
            path = name[len(prefix):].rstrip('/')
            unix = info.external_attr >> 16
            if info.create_system != 3 or not unix:
                raise SystemExit(f'zip: {name} has no Unix mode')
            data = archive.read(info)
            item = {'mode': f'{unix & 0o7777:04o}'}
            if stat.S_ISDIR(unix) or name.endswith('/'):
                item['kind'] = 'dir'
            elif stat.S_ISLNK(unix):
                item.update(kind='symlink', target=data.decode('utf-8'), size=len(data))
            elif stat.S_ISREG(unix):
                item.update(kind='file', size=len(data), sha256=hashlib.sha256(data).hexdigest())
            else:
                raise SystemExit(f'zip: {name} has file type {unix:o}')
            entries[path] = item
    for path in list(entries):               # every parent folder must be in the zip too
        parent = os.path.dirname(path)
        while parent:
            if parent not in entries:
                problem(f'zip: folder {parent} has no entry')
                entries[parent] = {'kind': 'dir', 'mode': '0755'}
            parent = os.path.dirname(parent)
    return entries


def compare(source, seen, expected, fields, allow_missing=()):
    missing = [p for p in expected if p not in seen and p not in allow_missing]
    extra = [p for p in seen if p not in expected]
    for path in missing[:20]:
        problem(f'{source}: missing {path}')
    for path in extra[:20]:
        problem(f'{source}: not expected {path}')
    differ = 0
    for path, want in expected.items():
        got = seen.get(path)
        if got is None:
            continue
        for field in fields:
            if field in want and want[field] != got.get(field):
                if field == 'mode' and want['kind'] == 'symlink' and got.get(field) is None:
                    continue
                differ += 1
                if differ <= 20:
                    problem(f'{source}: {path}: {field} {got.get(field)!r}, expected {want[field]!r}')
    return len(seen), len(missing) + len(extra) + differ


def read_sevenzip_listing(path, volume_name):
    """Entries of `7z l -slt` below the volume folder: {path: {kind, mode, size, mtime}}."""
    with open(path, encoding='utf-8') as f:
        text = f.read()
    body = text.split('\n----------\n', 1)[1] if '\n----------\n' in text else ''
    seen, root = {}, None
    for block in body.split('\n\n'):
        fields = dict(line.split(' = ', 1) for line in block.splitlines() if ' = ' in line)
        if 'Path' not in fields:
            continue
        name = fields['Path']
        mode_text = fields.get('Mode', '')
        if name == volume_name:
            root = mode_text
            continue
        if not name.startswith(volume_name + '/'):
            problem(f'7-Zip: entry outside the volume folder: {name}')
            continue
        kind = {'d': 'dir', 'l': 'symlink', '-': 'file'}.get(mode_text[:1], 'other')
        if fields.get('Folder') == '+' and kind != 'dir':
            problem(f'7-Zip: {name} is a folder with mode {mode_text}')
        bits = 0
        for i, char in enumerate(mode_text[1:10]):
            if char != '-':
                bits |= 1 << (8 - i)
        item = {'kind': kind, 'mode': f'{bits:04o}', 'mtime': fields.get('Modified')}
        if kind != 'dir':
            item['size'] = int(fields['Size']) if fields.get('Size') else None
        seen[name[len(volume_name) + 1:]] = item
    return seen, root


def read_tree(root):
    seen = {}
    for folder, dirs, files in os.walk(root):
        for name in dirs + files:
            full = os.path.join(folder, name)
            rel = os.path.relpath(full, root).replace(os.sep, '/')
            info = os.lstat(full)
            if stat.S_ISLNK(info.st_mode):
                target = os.readlink(full)
                seen[rel] = {'kind': 'symlink', 'target': target, 'size': len(target.encode('utf-8'))}
            elif stat.S_ISDIR(info.st_mode):
                seen[rel] = {'kind': 'dir', 'mode': f'{info.st_mode & 0o7777:04o}'}
            elif stat.S_ISREG(info.st_mode):
                h = hashlib.sha256()
                with open(full, 'rb') as f:
                    for chunk in iter(lambda: f.read(1 << 20), b''):
                        h.update(chunk)
                seen[rel] = {'kind': 'file', 'mode': f'{info.st_mode & 0o7777:04o}', 'size': info.st_size,
                             'sha256': h.hexdigest()}
            else:
                seen[rel] = {'kind': 'other'}
    return seen


def check_ds_store(records, app_name):
    want = {
        ('.', 'vSrn'): ('long', 1),
        ('.', 'icvl'): ('type', 'icnv'),
        (app_name, 'Iloc'): ('blob', (140, 120)),
        ('Applications', 'Iloc'): ('blob', (500, 120)),
    }
    found = {}
    for record in records:
        key = (record['name'], record['code'])
        if key in found:
            problem(f'.DS_Store: {key} twice')
        found[key] = record
    if set(found) != set(want) | {('.', 'bwsp'), ('.', 'icvp')}:
        problem(f'.DS_Store: records {sorted(found)}')
        return
    for key, (dtype, value) in want.items():
        got = found[key]
        got_value = (got['value']['x'], got['value']['y']) if key[1] == 'Iloc' else got['value']
        if got['type'] != dtype or got_value != value:
            problem(f'.DS_Store: {key} is {got["type"]} {got_value!r}, expected {dtype} {value!r}')
    bwsp, icvp = found[('.', 'bwsp')]['value'], found[('.', 'icvp')]['value']
    if bwsp.get('WindowBounds') != '{{100, 100}, {640, 280}}' or bwsp.get('ShowToolbar') or bwsp.get('ShowSidebar'):
        problem(f'.DS_Store: window settings {bwsp}')
    if icvp.get('iconSize') != 128.0 or icvp.get('arrangeBy') != 'none' or icvp.get('backgroundType') != 0:
        problem(f'.DS_Store: icon view settings {icvp}')
    print(f'.DS_Store: icon view {icvp["iconSize"]:.0f} px, window {bwsp["WindowBounds"]}, '
          f'{app_name} at {want[(app_name, "Iloc")][1]}, Applications at {want[("Applications", "Iloc")][1]}')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--zip', required=True)
    parser.add_argument('--listing', required=True)
    parser.add_argument('--sevenzip-listing', required=True)
    parser.add_argument('--tree', action='append', default=[])
    parser.add_argument('--epoch', type=int, required=True)
    parser.add_argument('--volume-name', required=True)
    parser.add_argument('--app-name', required=True)
    parser.add_argument('--applications-target', required=True)
    args = parser.parse_args()

    expected = expected_entries(args.zip, args.app_name)
    app_count = len(expected)
    icon = expected.get(f'{args.app_name}/Contents/Resources/GitWorktreeClient.icns')
    if not icon:
        raise SystemExit('zip: the app has no Contents/Resources/GitWorktreeClient.icns')
    expected['Applications'] = {'kind': 'symlink', 'mode': '0777', 'target': '/Applications', 'size': 13}
    expected['.VolumeIcon.icns'] = {'kind': 'file', 'mode': '0644', 'size': icon['size'], 'sha256': icon['sha256']}
    expected['.DS_Store'] = {'kind': 'file', 'mode': '0644'}
    kinds = {}
    for item in expected.values():
        kinds[item['kind']] = kinds.get(item['kind'], 0) + 1
    print(f'zip: {app_count} entries in {args.app_name}; expected in the volume: '
          + ', '.join(f'{v} {k}' for k, v in sorted(kinds.items())))

    # read-dmg.py: every field, owners and dates.
    with open(args.listing, encoding='utf-8') as f:
        listing = json.load(f)
    if listing['problems']:
        problem(f'read-dmg reported {len(listing["problems"])} problems')
    seen = {e['path']: e for e in listing['entries']}
    count, bad = compare('read-dmg', seen, expected, ('kind', 'mode', 'size', 'sha256', 'target'))
    odd_dates = [p for p, e in seen.items() if set(e['dates']) != {args.epoch}]
    odd_owner = [p for p, e in seen.items() if (e['uid'], e['gid']) != (0, 0)]
    if odd_dates:
        problem(f'read-dmg: {len(odd_dates)} entries with dates other than {args.epoch}, e.g. {odd_dates[0]}')
    if odd_owner:
        problem(f'read-dmg: {len(odd_owner)} entries not owned by 0:0, e.g. {odd_owner[0]}')
    hfs = listing['hfs']
    if hfs['volumeName'] != args.volume_name:
        problem(f'volume name {hfs["volumeName"]!r}')
    if hfs['createDate'] != args.epoch or hfs['modifyDate'] != args.epoch:
        problem(f'volume dates {hfs["createDate"]}, {hfs["modifyDate"]}, expected {args.epoch}')
    if hfs['root']['dates'][:2] != [args.epoch, args.epoch]:
        problem(f'volume root created/modified {hfs["root"]["dates"][:2]}, expected {args.epoch}')
    if hfs['root']['mode'] != '40755' or (hfs['root']['uid'], hfs['root']['gid']) != (0, 0):
        problem(f'volume root mode {hfs["root"]["mode"]}, owner {hfs["root"]["uid"]}:{hfs["root"]["gid"]}')
    if not hfs['root']['finderFlags'] & 0x0400:
        problem('volume root: custom-icon flag not set')
    if hfs['extendedAttributes']:
        problem(f'{hfs["extendedAttributes"]} extended attributes (none expected)')
    print(f'read-dmg: {count} entries, {bad} differences (kind, mode, size, SHA-256, link target); every date '
          f'{datetime.fromtimestamp(args.epoch, timezone.utc):%Y-%m-%d %H:%M:%S} UTC: {not odd_dates}; owners 0:0: '
          f'{not odd_owner}; volume "{hfs["volumeName"]}", root {hfs["root"]["mode"]}, custom icon flag '
          f'{bool(hfs["root"]["finderFlags"] & 0x0400)}')
    if listing.get('dsStore') is None:
        problem('.DS_Store: not read')
    else:
        check_ds_store(listing['dsStore'], args.app_name)

    # 7-Zip listing: paths, kinds, modes, sizes, mtimes.
    seven, root_mode = read_sevenzip_listing(args.sevenzip_listing, args.volume_name)
    count, bad = compare('7-Zip listing', seven, expected, ('kind', 'mode', 'size'))
    stamp = datetime.fromtimestamp(args.epoch, timezone.utc).strftime('%Y-%m-%d %H:%M:%S')
    odd = [p for p, e in seven.items() if e['mtime'] != stamp]
    if odd:
        problem(f'7-Zip listing: {len(odd)} entries with another mtime, e.g. {odd[0]} {seven[odd[0]]["mtime"]}')
    if root_mode != 'drwxr-xr-x':
        problem(f'7-Zip listing: volume root mode {root_mode!r}')
    print(f'7-Zip listing: {count} entries, {bad} differences (kind, mode, size); mtimes {stamp}: {not odd}; '
          f'root {root_mode}')
    if args.applications_target != '/Applications':
        problem(f'7-Zip: Applications link target {args.applications_target!r}')

    # Extracted trees: kinds, modes (folders and files), sizes, SHA-256, link targets.
    for spec in args.tree:
        name, root = spec.split('=', 1)
        tree = read_tree(root)
        allow = ('Applications',) if name.startswith('7-Zip') else ()
        count, bad = compare(f'{name} tree', tree, expected, ('kind', 'mode', 'size', 'sha256', 'target'), allow)
        print(f'{name} tree: {count} entries, {bad} differences (kind, mode, size, SHA-256, link target)'
              + (' (Applications checked from the listing: 7-Zip will not write an absolute link)' if allow else ''))

    print(f'check-dmg: {len(problems)} problems')
    for text in problems:
        print('  ' + text)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
