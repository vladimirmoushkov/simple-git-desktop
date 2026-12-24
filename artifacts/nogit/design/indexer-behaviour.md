# Storing a pack that arrives: `git index-pack --stdin` in Git 2.56.1, and libgit2 beside it

Every line was recorded by running Git 2.56.1 and the app's libgit2 on Linux in disposable repositories; nothing here comes from
Git's source. Git ran as `git index-pack --stdin --fix-thin`, libgit2 through its pack writer, as a fetch uses it, in pieces of
65,515 bytes and again byte by byte, with the same end. The packs of the tables were made byte by byte for the test.

A *change* is an object that is kept as its difference from another one, its *base*; the base is named by its place in the pack or
by its object name. A *thin* pack leaves out bases that the receiver has.

## What the lines have in common

1. Git leaves three files, all read-only (mode 0444 less the umask) and named by the pack's checksum: `.pack`, `.idx` and `.rev`. libgit2 leaves `.pack`
   and `.idx`. Where the two store the same pack, the `.idx` is the same byte for byte.
2. Thin packs: both append the missing bases and store the same objects, at the same places. Each appended base is compressed
   in another way (its first bytes are `78 01` from Git, `78 9c` from libgit2), so the pack's checksum differs, and with it the
   names of the files and the index (t01, t03, t04). `git fsck --full` finds nothing wrong in either, in each of the three.
3. A refused pack: Git leaves its temporary file, `tmp_pack_…`, behind; libgit2 leaves nothing.
4. An object that refers to something that is nowhere (g10), and a commit whose text is no commit (g11), are stored by both:
   neither looks at what an object says.
5. Git stores three packs that libgit2 refuses: version 3 (g09), bytes after the checksum (b07) and a thin chain whose last change
   comes first (t07; with the first change first, t04, both store it). For version 3 the person reads only "Write error".
   An error has to name the reason.
6. "Write error" is also all that libgit2 says for b02, b03, b04, b08 and b09.

## Good packs

| | the pack | Git | Git leaves | libgit2 | libgit2 leaves |
| --- | --- | --- | --- | --- | --- |
| g01 | no object at all | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g02 | a commit, a tree, a blob and a tag | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g03 | an empty blob | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g04 | a change against an earlier place | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g05 | a change against a name that came before | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g06 | a change against a name that comes later | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g07 | a chain of names, the last one first | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g08 | an object the repository has | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g09 | version 3 | stored | .idx new, .pack new, .rev new | refused: `Write error` | nothing |
| g10 | a tree whose blob is nowhere | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| g11 | a commit that is no commit | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |

## Thin packs

The repository has the base unless the line says otherwise.

| | the pack | Git | Git leaves | libgit2 | libgit2 leaves |
| --- | --- | --- | --- | --- | --- |
| t01 | thin, the base is there | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| t02 | thin, the base is nowhere | refused: `fatal: pack has 1 unresolved delta` | a temporary file new | refused: `missing delta bases; class=Indexer (15)` | nothing |
| t03 | thin, two changes on one base | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| t04 | thin, a chain, the first change first | stored | .idx new, .pack new, .rev new | stored | .idx new, .pack new |
| t05 | thin, one base is there and one is not | refused: `fatal: pack has 1 unresolved delta` | a temporary file new | refused: `missing delta bases; class=Indexer (15)` | nothing |
| t06 | two changes, each against the other's name | refused: `fatal: pack has 2 unresolved deltas` | a temporary file new | refused: `missing delta bases; class=Indexer (15)` | nothing |
| t07 | thin, a chain, the last change first | stored | .idx new, .pack new, .rev new | refused: `missing delta bases; class=Indexer (15)` | nothing |

## Packs that are cut short

| | the pack | Git | Git leaves | libgit2 | libgit2 leaves |
| --- | --- | --- | --- | --- | --- |
| c01 | nothing comes | refused: `fatal: early EOF` | a temporary file new | refused: `incomplete pack header; class=Indexer (15)` | nothing |
| c02 | cut in the header | refused: `fatal: early EOF` | a temporary file new | refused: `incomplete pack header; class=Indexer (15)` | nothing |
| c03 | cut after the header | refused: `fatal: early EOF` | a temporary file new | refused: `missing trailer at the end of the pack; class=Indexer (15)` | nothing |
| c04 | cut in the first object | refused: `fatal: early EOF` | a temporary file new | refused: `missing trailer at the end of the pack; class=Indexer (15)` | nothing |
| c05 | cut between two objects | refused: `fatal: early EOF` | a temporary file new | refused: `missing trailer at the end of the pack; class=Indexer (15)` | nothing |
| c06 | cut before the checksum | refused: `fatal: early EOF` | a temporary file new | refused: `missing trailer at the end of the pack; class=Indexer (15)` | nothing |
| c07 | cut in the checksum | refused: `fatal: early EOF` | a temporary file new | refused: `missing trailer at the end of the pack; class=Indexer (15)` | nothing |

## Broken packs

| | the pack | Git | Git leaves | libgit2 | libgit2 leaves |
| --- | --- | --- | --- | --- | --- |
| b01 | a wrong checksum | refused: `fatal: pack is corrupted (SHA1 mismatch)` | a temporary file new | refused: `packfile trailer mismatch; class=Indexer (15)` | nothing |
| b02 | a byte of an object changed, the checksum right | refused: `error: inflate: data stream error (incorrect data check) / fatal: pack has bad object at offset 12: inflate returned -3` | a temporary file new | refused: `Write error` | nothing |
| b03 | it does not begin with PACK | refused: `fatal: pack signature mismatch` | a temporary file new | refused: `Write error` | nothing |
| b04 | version 4 | refused: `fatal: pack version 4 unsupported` | a temporary file new | refused: `Write error` | nothing |
| b05 | more objects announced than there are | refused: `fatal: pack has bad object at offset 329: unknown object type 0` | a temporary file new | refused: `early EOF; class=Indexer (15)` | nothing |
| b06 | fewer objects announced than there are | refused: `fatal: pack is corrupted (SHA1 mismatch)` | a temporary file new | refused: `unexpected data at the end of the pack; class=Indexer (15)` | nothing |
| b07 | bytes after the checksum | stored | .idx new, .pack new, .rev new | refused: `unexpected data at the end of the pack; class=Indexer (15)` | nothing |
| b08 | a change against itself (distance 0) | refused: `fatal: pack has bad object at offset 85: delta base offset is out of bound` | a temporary file new | refused: `Write error` | nothing |
| b09 | a change against a place before the pack | refused: `fatal: pack has bad object at offset 85: delta base offset is out of bound` | a temporary file new | refused: `Write error` | nothing |
| b10 | a change against a place where no object begins | refused: `fatal: pack has 1 unresolved delta` | a temporary file new | refused: `invalid pack file - invalid packfile type in header; class=Odb (9)` | nothing |
| b11 | a change for a base of another size | refused: `fatal: pack has bad object at offset 85: failed to apply delta` | a temporary file new | refused: `failed to apply delta: base size does not match given data; class=Invalid (3)` | nothing |
| b12 | a change that copies from behind its base | refused: `error: delta replay has gone wild / fatal: pack has bad object at offset 85: failed to apply delta` | a temporary file new | refused: `failed to apply delta; class=Invalid (3)` | nothing |
| b13 | a change that makes less than it says | refused: `error: delta replay has gone wild / fatal: pack has bad object at offset 85: failed to apply delta` | a temporary file new | refused: `failed to apply delta; class=Invalid (3)` | nothing |
| b14 | a change with the reserved instruction 0 | refused: `fatal: pack has bad object at offset 85: failed to apply delta` | a temporary file new | refused: `failed to apply delta; class=Invalid (3)` | nothing |

## The name is taken

The pack of g02 was stored before, and then one of its files was changed.

| | the pack | Git | Git leaves | libgit2 | libgit2 leaves |
| --- | --- | --- | --- | --- | --- |
| n01 | the same pack is there | stored | nothing | stored | nothing |
| n02 | the .pack is there, the .idx is not | stored | .idx new | stored | .idx new |
| n03 | the .idx is there, the .pack is not | stored | .pack new | stored | .pack new |
| n04 | a .pack of this name with other content | refused: `error: file pack-….pack is not a GIT packfile / error: files 'tmp_pack_…' and 'pack-….pack' differ in contents / fatal: unable to rename temporary '*.pack' file to 'pack-….pack'` | a temporary file new | stored | .pack replaced |
| n05 | an .idx of this name with other content | refused: `error: index file pack-….idx is too small / error: files 'tmp_idx_…' and 'pack-….idx' differ in contents / fatal: unable to rename temporary '*.idx' file to 'pack-….idx'` | a temporary file new | stored | .idx replaced |
| n06 | a .rev of this name with other content | refused: `error: files 'tmp_rev_…' and 'pack-….rev' differ in contents / fatal: unable to rename temporary '*.rev' file to 'pack-….rev'` | a temporary file new | stored | nothing |
| n07 | a .keep of this name | stored | nothing | stored | nothing |

- Git compares the content with a file of the same name. The same content: it stores what is missing, and the file that is there
  stays. Other content: exit 128, the file that is there stays, and a temporary file is left.
- libgit2 puts the received `.pack` or its own `.idx` in the place of a file with other content (n04, n05): the repository is whole
  again. It does not look at a `.rev` (n06): the wrong one stays, and libgit2 says that all went well.

## Settings, and a folder that cannot be written (Git only)

| | what Git does |
| --- | --- |
| `pack.writeReverseIndex=false` | no `.rev` |
| `pack.indexVersion=1` | an index of version 1 |
| `objects/pack` is read-only | exit 128, `Unable to create temporary file ... Permission denied` |

## Time and memory

Three rounds in turns on a computer that had other work (load 10 to 14, 8 processors), so differences below a tenth mean little:
the shortest and the longest time, the least processor time, the most memory. "8 threads" and "1 thread" are `--threads`.
**libgit2's memory includes the whole pack**, which the measuring program reads before it begins: take the pack's size off.
Git reads the pack from a file, as its input.

- `chain500k`: as `chain5m`, but smaller: 450 objects and 146 changes, longest chain 40, the largest object 0.5 MB.
- `chain5m`: 450 objects, 146 of them changes, longest chain 38, the largest object 4.9 MB.
- `small400k`: 400,000 small objects, no changes, 13.8 MB.
- `blob200m`: one object of 209.7 MB.
- `s20`: 25,028 objects, 2 changes, 9.6 MB.
- `m20`: 25,028 objects, 2,872 changes, longest chain 6, 135.7 MB.
- `real`: this project's own history: 23,244 objects, 17,420 changes, longest chain 50, 18.9 MB.

| pack | who | seconds | processor seconds | peak memory, MB |
| --- | --- | --- | --- | --- |
| `chain500k` | Git, 1 thread | 0.32 to 0.32 | 0.32 | 25 |
| `chain500k` | Git, 8 threads | 0.13 to 0.15 | 0.35 | 70 |
| `chain500k` | Git, 1 thread, deltaBaseCacheLimit=1m | 0.29 to 0.30 | 0.29 | 8 |
| `chain500k` | libgit2 | 0.32 to 0.33 | 0.32 | 33 |
| `chain5m` | Git, 1 thread | 3.16 to 3.21 | 3.15 | 121 |
| `chain5m` | Git, 8 threads | 1.15 to 1.27 | 3.51 | 679 |
| `chain5m` | Git, 1 thread, deltaBaseCacheLimit=1m | 9.43 to 9.61 | 9.40 | 32 |
| `chain5m` | Git, 1 thread, bigFileThreshold=1m | 3.49 to 3.51 | 3.47 | 107 |
| `chain5m` | libgit2 | 8.67 to 8.72 | 8.63 | 41 |
| `small400k` | Git, 1 thread | 0.97 to 1.04 | 0.95 | 35 |
| `small400k` | Git, 8 threads | 0.96 to 0.99 | 0.94 | 35 |
| `small400k` | libgit2 | 1.51 to 1.57 | 1.48 | 80 |
| `blob200m` | Git, 1 thread | 2.09 to 2.23 | 2.04 | 204 |
| `blob200m` | Git, 8 threads | 2.04 to 2.13 | 2.04 | 204 |
| `blob200m` | Git, 1 thread, bigFileThreshold=1m | 1.89 to 2.13 | 1.87 | 7 |
| `blob200m` | libgit2 | 2.20 to 2.62 | 2.14 | 404 |
| `s20` | Git, 1 thread | 0.36 to 0.37 | 0.35 | 7 |
| `s20` | Git, 8 threads | 0.35 to 0.42 | 0.36 | 7 |
| `s20` | libgit2 | 0.35 to 0.36 | 0.35 | 19 |
| `m20` | Git, 1 thread | 5.84 to 5.86 | 5.74 | 9 |
| `m20` | Git, 8 threads | 4.24 to 4.72 | 5.76 | 23 |
| `m20` | libgit2 | 6.73 to 7.22 | 6.71 | 286 |
| `real` | Git, 1 thread | 1.59 to 1.60 | 1.57 | 16 |
| `real` | Git, 8 threads | 0.68 to 0.73 | 1.63 | 31 |
| `real` | libgit2 | 1.75 to 1.78 | 1.74 | 55 |

- Long chains of large objects are where libgit2 is slow: 2.7 times Git's time with one thread for `chain5m`, 7.5 times with
  eight. Git with `core.deltaBaseCacheLimit=1m` is as slow, with about as little memory (32 MB, and 41 less the pack's
  size): that points to the bases that Git keeps in memory as the reason.
- One large object: Git holds it once (204 MB), and libgit2 does, too (404 MB less the pack's 210). With `core.bigFileThreshold`
  below its size Git needs 7 MB and no more time.
- Many small objects: libgit2 takes 1.5 times as long, with about 66 MB instead of 35.
- `m20`: libgit2 takes 1.15 times as long, and about 150 MB (286 less the pack's 136) instead of 9.

## When it is stopped

| who | how | when | ends after | leaves |
| --- | --- | --- | --- | --- |
| Git | SIGINT, SIGTERM, SIGHUP, SIGKILL | while it receives, and while it applies changes | 1 to 17 ms | a temporary file |
| Git | the input ends early | while it receives | exit 128, `fatal: early EOF` | a temporary file |
| libgit2 | the progress function says stop | `chain5m`, after 0.05 s and 3 s | 0.4 and 1.5 ms | nothing |
| libgit2 | the same | `real`, after 0.2 s and 1.2 s | 1.4 and 11 ms | nothing |
| libgit2 | the same | `m20`, after 1 s and 6 s | 5 and 30 ms | nothing |
| libgit2 | the same | `small400k`, after 0.3 s | 73 ms | nothing |
| libgit2 | the same | `blob200m`, asked for after 0.5 s | asked only at 2.0 s, then 46 ms | nothing |

libgit2 can be stopped only where it calls the progress function. The longest time without a call was 10 to 100 ms for the
others, but about 2 s for `blob200m` (no call while one object arrives), and 0.47 s at the end of `small400k`, after the last call: a
stop that came at 1.2 s was not seen, and the pack was stored. One run each.

## Twins that cover this today

`crates/sgd_core/tests/native_indexer.rs`: every line of the five tables of packs. The six ends that differ (g09, t07, b07, n04 to
n06) are listed there; the test fails when one of them changes. The times come from `one_pack` in `native_clone_costs.rs`.

## Not looked at

SHA-256 repositories; `.keep` files that `index-pack` makes itself; `transfer.fsckObjects` and `--strict`; objects over 4 GB; a full
disk; two processes that store the same pack at once; Windows and macOS. The sheet covers the cases listed in it.
