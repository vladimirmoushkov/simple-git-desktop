# A relative submodule address, as Git 2.56.1 resolves it

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.
Text in backticks is bytes: `\n` a line end, `\t` a tab, `\r` a carriage return, `\xNN` any other byte, `\x7c` a vertical
bar, `\\` one backslash.

Tests: `crates/sgd_core/tests/native_sheet_submodule_url.rs`; the id of a line is the id of its case.
The superproject's remote `origin` has the address of the second column. `.gitmodules` has the address of the third column
for the submodule at the path of the fourth, which is checked out and has a remote of its own. The command is
`git submodule sync -- <path>`. In the last column: its exit code, then `submodule.<name>.url` of the superproject, then the
address of the submodule's remote `origin`. `placeholder` is what both held before. `<top>` is the superproject's folder,
`<1 above>` the folder it is in, and so on.

## Cases



| id | superproject's remote | address in `.gitmodules` | path | Git |
| --- | --- | --- | --- | --- |
| a01 | `https://example.com/a/b.git` | `./x` | `sub` | exit 0, `https://example.com/a/b.git/x`, `https://example.com/a/b.git/x` |
| a01deep | `https://example.com/a/b.git` | `./x` | `deep/er/sub` | exit 0, `https://example.com/a/b.git/x`, `https://example.com/a/b.git/x` |
| a02 | `https://example.com/a/b.git` | `../x` | `sub` | exit 0, `https://example.com/a/x`, `https://example.com/a/x` |
| a02deep | `https://example.com/a/b.git` | `../x` | `deep/er/sub` | exit 0, `https://example.com/a/x`, `https://example.com/a/x` |
| a03 | `https://example.com/a/b.git` | `../../x` | `sub` | exit 0, `https://example.com/x`, `https://example.com/x` |
| a04 | `https://example.com/a/b.git` | `../../../x` | `sub` | exit 0, `https://x`, `https://x` |
| a04deep | `https://example.com/a/b.git` | `../../../x` | `deep/er/sub` | exit 0, `https://x`, `https://x` |
| a05 | `https://example.com/a/b.git` | `../../../../x` | `sub` | exit 0, `https:/x`, `https:/x` |
| a06 | `https://example.com/a/b.git` | `./../x` | `sub` | exit 0, `https://example.com/a/x`, `https://example.com/a/x` |
| a07 | `https://example.com/a/b.git` | `.././x` | `sub` | exit 0, `https://example.com/a/x`, `https://example.com/a/x` |
| a08 | `https://example.com/a/b.git` | `../x/` | `sub` | exit 0, `https://example.com/a/x`, `https://example.com/a/x` |
| a09 | `https://example.com/a/b.git` | `./x/` | `sub` | exit 0, `https://example.com/a/b.git/x`, `https://example.com/a/b.git/x` |
| a10 | `https://example.com/a/b.git` | `../` | `sub` | exit 0, `https://example.com/a/`, `https://example.com/a/` |
| a11 | `https://example.com/a/b.git` | `./` | `sub` | exit 0, `https://example.com/a/b.git/`, `https://example.com/a/b.git/` |
| a12 | `https://example.com/a/b.git` | `../x/../y` | `sub` | exit 0, `https://example.com/a/x/../y`, `https://example.com/a/x/../y` |
| a13 | `https://example.com/a/b.git` | `..//x` | `sub` | exit 0, `https://example.com/a//x`, `https://example.com/a//x` |
| a14 | `https://example.com/a/b.git` | `./x.git` | `sub` | exit 0, `https://example.com/a/b.git/x.git`, `https://example.com/a/b.git/x.git` |
| a15 | `https://example.com/a/b.git` | `../../../../../../x` | `sub` | exit 0, `.:x`, `.:x` |
| b01 | `https://example.com/a/b/` | `./x` | `sub` | exit 0, `https://example.com/a/b/x`, `https://example.com/a/b/x` |
| b02 | `https://example.com/a/b/` | `../x` | `sub` | exit 0, `https://example.com/a/x`, `https://example.com/a/x` |
| b03 | `https://example.com/a/b/` | `../../x` | `sub` | exit 0, `https://example.com/x`, `https://example.com/x` |
| b05 | `https://example.com/a/b/` | `../../../../x` | `sub` | exit 0, `https:/x`, `https:/x` |
| c01 | `https://example.com` | `./x` | `sub` | exit 0, `https://example.com/x`, `https://example.com/x` |
| c02 | `https://example.com` | `../x` | `sub` | exit 0, `https://x`, `https://x` |
| c03 | `https://example.com` | `../../x` | `sub` | exit 0, `https:/x`, `https:/x` |
| c05 | `https://example.com` | `../../../../x` | `sub` | exit 0, `.:x`, `.:x` |
| d01 | `https://example.com/` | `./x` | `sub` | exit 0, `https://example.com/x`, `https://example.com/x` |
| d02 | `https://example.com/` | `../x` | `sub` | exit 0, `https://x`, `https://x` |
| d03 | `https://example.com/` | `../../x` | `sub` | exit 0, `https:/x`, `https:/x` |
| d05 | `https://example.com/` | `../../../../x` | `sub` | exit 0, `.:x`, `.:x` |
| e01 | `https://user@example.com:8080/x/y` | `./x` | `sub` | exit 0, `https://user@example.com:8080/x/y/x`, `https://user@example.com:8080/x/y/x` |
| e02 | `https://user@example.com:8080/x/y` | `../x` | `sub` | exit 0, `https://user@example.com:8080/x/x`, `https://user@example.com:8080/x/x` |
| e03 | `https://user@example.com:8080/x/y` | `../../x` | `sub` | exit 0, `https://user@example.com:8080/x`, `https://user@example.com:8080/x` |
| e05 | `https://user@example.com:8080/x/y` | `../../../../x` | `sub` | exit 0, `https:/x`, `https:/x` |
| f01 | `ssh://git@example.com/srv/r.git` | `./x` | `sub` | exit 0, `ssh://git@example.com/srv/r.git/x`, `ssh://git@example.com/srv/r.git/x` |
| f02 | `ssh://git@example.com/srv/r.git` | `../x` | `sub` | exit 0, `ssh://git@example.com/srv/x`, `ssh://git@example.com/srv/x` |
| f03 | `ssh://git@example.com/srv/r.git` | `../../x` | `sub` | exit 0, `ssh://git@example.com/x`, `ssh://git@example.com/x` |
| f05 | `ssh://git@example.com/srv/r.git` | `../../../../x` | `sub` | exit 0, `ssh:/x`, `ssh:/x` |
| g01 | `git@example.com:org/repo.git` | `./x` | `sub` | exit 0, `git@example.com:org/repo.git/x`, `git@example.com:org/repo.git/x` |
| g01deep | `git@example.com:org/repo.git` | `./x` | `deep/er/sub` | exit 0, `git@example.com:org/repo.git/x`, `git@example.com:org/repo.git/x` |
| g02 | `git@example.com:org/repo.git` | `../x` | `sub` | exit 0, `git@example.com:org/x`, `git@example.com:org/x` |
| g02deep | `git@example.com:org/repo.git` | `../x` | `deep/er/sub` | exit 0, `git@example.com:org/x`, `git@example.com:org/x` |
| g03 | `git@example.com:org/repo.git` | `../../x` | `sub` | exit 0, `git@example.com:x`, `git@example.com:x` |
| g04 | `git@example.com:org/repo.git` | `../../../x` | `sub` | exit 0, `.:x`, `.:x` |
| g04deep | `git@example.com:org/repo.git` | `../../../x` | `deep/er/sub` | exit 0, `.:x`, `.:x` |
| g05 | `git@example.com:org/repo.git` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| g06 | `git@example.com:org/repo.git` | `./../x` | `sub` | exit 0, `git@example.com:org/x`, `git@example.com:org/x` |
| g07 | `git@example.com:org/repo.git` | `.././x` | `sub` | exit 0, `git@example.com:org/x`, `git@example.com:org/x` |
| g08 | `git@example.com:org/repo.git` | `../x/` | `sub` | exit 0, `git@example.com:org/x`, `git@example.com:org/x` |
| g09 | `git@example.com:org/repo.git` | `./x/` | `sub` | exit 0, `git@example.com:org/repo.git/x`, `git@example.com:org/repo.git/x` |
| g10 | `git@example.com:org/repo.git` | `../` | `sub` | exit 0, `git@example.com:org/`, `git@example.com:org/` |
| g11 | `git@example.com:org/repo.git` | `./` | `sub` | exit 0, `git@example.com:org/repo.git/`, `git@example.com:org/repo.git/` |
| g12 | `git@example.com:org/repo.git` | `../x/../y` | `sub` | exit 0, `git@example.com:org/x/../y`, `git@example.com:org/x/../y` |
| g13 | `git@example.com:org/repo.git` | `..//x` | `sub` | exit 0, `git@example.com:org//x`, `git@example.com:org//x` |
| g14 | `git@example.com:org/repo.git` | `./x.git` | `sub` | exit 0, `git@example.com:org/repo.git/x.git`, `git@example.com:org/repo.git/x.git` |
| g15 | `git@example.com:org/repo.git` | `../../../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| h01 | `git@example.com:repo.git` | `./x` | `sub` | exit 0, `git@example.com:repo.git/x`, `git@example.com:repo.git/x` |
| h02 | `git@example.com:repo.git` | `../x` | `sub` | exit 0, `git@example.com:x`, `git@example.com:x` |
| h03 | `git@example.com:repo.git` | `../../x` | `sub` | exit 0, `.:x`, `.:x` |
| h05 | `git@example.com:repo.git` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| i01 | `example.com:/abs/repo` | `./x` | `sub` | exit 0, `example.com:/abs/repo/x`, `example.com:/abs/repo/x` |
| i02 | `example.com:/abs/repo` | `../x` | `sub` | exit 0, `example.com:/abs/x`, `example.com:/abs/x` |
| i03 | `example.com:/abs/repo` | `../../x` | `sub` | exit 0, `example.com:/x`, `example.com:/x` |
| i05 | `example.com:/abs/repo` | `../../../../x` | `sub` | exit 0, `.:x`, `.:x` |
| j01 | `/srv/git/super.git` | `./x` | `sub` | exit 0, `/srv/git/super.git/x`, `/srv/git/super.git/x` |
| j02 | `/srv/git/super.git` | `../x` | `sub` | exit 0, `/srv/git/x`, `/srv/git/x` |
| j03 | `/srv/git/super.git` | `../../x` | `sub` | exit 0, `/srv/x`, `/srv/x` |
| j04 | `/srv/git/super.git` | `../../../x` | `sub` | exit 0, `/x`, `/x` |
| j05 | `/srv/git/super.git` | `../../../../x` | `sub` | exit 0, `x`, `x` |
| j06 | `/srv/git/super.git` | `./../x` | `sub` | exit 0, `/srv/git/x`, `/srv/git/x` |
| j07 | `/srv/git/super.git` | `.././x` | `sub` | exit 0, `/srv/git/x`, `/srv/git/x` |
| j08 | `/srv/git/super.git` | `../x/` | `sub` | exit 0, `/srv/git/x`, `/srv/git/x` |
| j09 | `/srv/git/super.git` | `./x/` | `sub` | exit 0, `/srv/git/super.git/x`, `/srv/git/super.git/x` |
| j10 | `/srv/git/super.git` | `../` | `sub` | exit 0, `/srv/git/`, `/srv/git/` |
| j11 | `/srv/git/super.git` | `./` | `sub` | exit 0, `/srv/git/super.git/`, `/srv/git/super.git/` |
| j12 | `/srv/git/super.git` | `../x/../y` | `sub` | exit 0, `/srv/git/x/../y`, `/srv/git/x/../y` |
| j13 | `/srv/git/super.git` | `..//x` | `sub` | exit 0, `/srv/git//x`, `/srv/git//x` |
| j14 | `/srv/git/super.git` | `./x.git` | `sub` | exit 0, `/srv/git/super.git/x.git`, `/srv/git/super.git/x.git` |
| j15 | `/srv/git/super.git` | `../../../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| k01 | `/srv/git/super//` | `./x` | `sub` | exit 0, `/srv/git/super//x`, `/srv/git/super//x` |
| k02 | `/srv/git/super//` | `../x` | `sub` | exit 0, `/srv/git/super/x`, `/srv/git/super/x` |
| k03 | `/srv/git/super//` | `../../x` | `sub` | exit 0, `/srv/git/x`, `/srv/git/x` |
| k05 | `/srv/git/super//` | `../../../../x` | `sub` | exit 0, `/x`, `/x` |
| l01 | `../super.git` | `./x` | `sub` | exit 0, `../super.git/x`, `../../super.git/x` |
| l01deep | `../super.git` | `./x` | `deep/er/sub` | exit 0, `../super.git/x`, `../../../../super.git/x` |
| l02 | `../super.git` | `../x` | `sub` | exit 0, `../x`, `../../x` |
| l02deep | `../super.git` | `../x` | `deep/er/sub` | exit 0, `../x`, `../../../../x` |
| l03 | `../super.git` | `../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| l04deep | `../super.git` | `../../../x` | `deep/er/sub` | exit 128, `placeholder`, `placeholder` |
| l05 | `../super.git` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| m01 | `./super` | `./x` | `sub` | exit 0, `super/x`, `../super/x` |
| m02 | `./super` | `../x` | `sub` | exit 0, `x`, `../x` |
| m03 | `./super` | `../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| m04 | `./super` | `../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| m05 | `./super` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| m06 | `./super` | `./../x` | `sub` | exit 0, `x`, `../x` |
| m07 | `./super` | `.././x` | `sub` | exit 0, `x`, `../x` |
| m08 | `./super` | `../x/` | `sub` | exit 0, `x`, `../x` |
| m09 | `./super` | `./x/` | `sub` | exit 0, `super/x`, `../super/x` |
| m10 | `./super` | `../` | `sub` | exit 0, (empty), `../` |
| m11 | `./super` | `./` | `sub` | exit 0, `super/`, `../super/` |
| m12 | `./super` | `../x/../y` | `sub` | exit 0, `x/../y`, `../x/../y` |
| m13 | `./super` | `..//x` | `sub` | exit 0, `/x`, `..//x` |
| m14 | `./super` | `./x.git` | `sub` | exit 0, `super/x.git`, `../super/x.git` |
| m15 | `./super` | `../../../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| n01 | `super` | `./x` | `sub` | exit 0, `super/x`, `../super/x` |
| n01deep | `super` | `./x` | `deep/er/sub` | exit 0, `super/x`, `../../../super/x` |
| n02 | `super` | `../x` | `sub` | exit 0, `x`, `../x` |
| n02deep | `super` | `../x` | `deep/er/sub` | exit 0, `x`, `../../../x` |
| n03 | `super` | `../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| n04 | `super` | `../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| n04deep | `super` | `../../../x` | `deep/er/sub` | exit 128, `placeholder`, `placeholder` |
| n05 | `super` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| n06 | `super` | `./../x` | `sub` | exit 0, `x`, `../x` |
| n07 | `super` | `.././x` | `sub` | exit 0, `x`, `../x` |
| n08 | `super` | `../x/` | `sub` | exit 0, `x`, `../x` |
| n09 | `super` | `./x/` | `sub` | exit 0, `super/x`, `../super/x` |
| n10 | `super` | `../` | `sub` | exit 0, (empty), `../` |
| n11 | `super` | `./` | `sub` | exit 0, `super/`, `../super/` |
| n12 | `super` | `../x/../y` | `sub` | exit 0, `x/../y`, `../x/../y` |
| n13 | `super` | `..//x` | `sub` | exit 0, `/x`, `..//x` |
| n14 | `super` | `./x.git` | `sub` | exit 0, `super/x.git`, `../super/x.git` |
| n15 | `super` | `../../../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| o01 | `up/super` | `./x` | `sub` | exit 0, `up/super/x`, `../up/super/x` |
| o02 | `up/super` | `../x` | `sub` | exit 0, `up/x`, `../up/x` |
| o03 | `up/super` | `../../x` | `sub` | exit 0, `x`, `../x` |
| o05 | `up/super` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| p01 | `file:///srv/super.git` | `./x` | `sub` | exit 0, `file:///srv/super.git/x`, `file:///srv/super.git/x` |
| p02 | `file:///srv/super.git` | `../x` | `sub` | exit 0, `file:///srv/x`, `file:///srv/x` |
| p03 | `file:///srv/super.git` | `../../x` | `sub` | exit 0, `file:///x`, `file:///x` |
| p05 | `file:///srv/super.git` | `../../../../x` | `sub` | exit 0, `file:/x`, `file:/x` |
| q01 | `host:a/b/` | `./x` | `sub` | exit 0, `host:a/b/x`, `host:a/b/x` |
| q02 | `host:a/b/` | `../x` | `sub` | exit 0, `host:a/x`, `host:a/x` |
| q03 | `host:a/b/` | `../../x` | `sub` | exit 0, `host:x`, `host:x` |
| q05 | `host:a/b/` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| r01 | `[::1]:path/r` | `./x` | `sub` | exit 0, `[::1]:path/r/x`, `[::1]:path/r/x` |
| r02 | `[::1]:path/r` | `../x` | `sub` | exit 0, `[::1]:path/x`, `[::1]:path/x` |
| r03 | `[::1]:path/r` | `../../x` | `sub` | exit 0, `[::1]:x`, `[::1]:x` |
| r05 | `[::1]:path/r` | `../../../../x` | `sub` | exit 0, `[:x`, `[:x` |
| s01 | `../../super` | `./x` | `sub` | exit 0, `../../super/x`, `../../../super/x` |
| s02 | `../../super` | `../x` | `sub` | exit 0, `../../x`, `../../../x` |
| s03 | `../../super` | `../../x` | `sub` | exit 0, `../x`, `../../x` |
| s05 | `../../super` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| t01 | `./a/b` | `./x` | `sub` | exit 0, `a/b/x`, `../a/b/x` |
| t02 | `./a/b` | `../x` | `sub` | exit 0, `a/x`, `../a/x` |
| t03 | `./a/b` | `../../x` | `sub` | exit 0, `x`, `../x` |
| t05 | `./a/b` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| u01 | `/` | `./x` | `sub` | exit 0, `/x`, `..//x` |
| u02 | `/` | `../x` | `sub` | exit 0, `x`, `../x` |
| u03 | `/` | `../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| u05 | `/` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| v01 | (no remote) | `./x` | `sub` | exit 0, `<top>/x`, `<top>/x` |
| v02 | (no remote) | `../x` | `sub` | exit 0, `<1 above>/x`, `<1 above>/x` |
| v03 | (no remote) | `../../x` | `sub` | exit 0, `<2 above>/x`, `<2 above>/x` |
| v05 | (no remote) | `../../../../x` | `sub` | exit 0, `<4 above>/x`, `<4 above>/x` |
| w01 | `..` | `./x` | `sub` | exit 0, `../x`, `../../x` |
| w02 | `..` | `../x` | `sub` | exit 0, `x`, `../x` |
| w03 | `..` | `../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| w05 | `..` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| x01 | `./../a` | `./x` | `sub` | exit 0, `../a/x`, `../../a/x` |
| x02 | `./../a` | `../x` | `sub` | exit 0, `../x`, `../../x` |
| x03 | `./../a` | `../../x` | `sub` | exit 0, `x`, `../x` |
| x05 | `./../a` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| y01 | `./c:d` | `./x` | `sub` | exit 0, `c:d/x`, `../c:d/x` |
| y02 | `./c:d` | `../x` | `sub` | exit 0, `x`, `../x` |
| y03 | `./c:d` | `../../x` | `sub` | exit 128, `placeholder`, `placeholder` |
| y05 | `./c:d` | `../../../../x` | `sub` | exit 128, `placeholder`, `placeholder` |

## Where the engine differs today

No line differs.
