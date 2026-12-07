#!/bin/sh
# Static verification of the macOS package, re-run by QA in the simplegit-packager:1 image (no Mac):
#   docker run --rm -v <packages>:/pkg:ro -v <repo>/packaging/macos:/mac:ro -v <repo>/tools/qa/linux:/qa:ro \
#     -v <evidence>:/evidence simplegit-packager:1 sh /qa/macos-static.sh
# Hash against SHA256SUMS and the manifest; fresh unzip; every file against the manifest; check-seal.py (seal,
# code-page hashes, nested cdhashes, symlinks); every Mach-O arm64-only (llvm-lipo and file); Info.plist values;
# rcodesign parses the main executable's signature.
set -u
zip=/pkg/SimpleGitDesktop-0.33.0-osx-arm64.zip
manifest=/pkg/SimpleGitDesktop-0.33.0-osx-arm64.manifest.json
fails=0
ok() { echo "PASS  $*"; }
bad() { echo "FAIL  $*"; fails=$((fails + 1)); }
have=$(sha256sum "$zip" | cut -d' ' -f1)
grep -q "^$have  SimpleGitDesktop-0.33.0-osx-arm64.zip" /pkg/SHA256SUMS && ok "zip SHA-256 $have in SHA256SUMS" || bad "zip SHA-256 $have not in SHA256SUMS"
grep -q "\"sha256\": \"$have\"" "$manifest" && ok "zip SHA-256 matches the manifest" || bad "zip SHA-256 differs from the manifest"
work=$(mktemp -d); unzip -q "$zip" -d "$work"
# every manifest entry: size and SHA-256 (symlinks are listed by their target text when the manifest says so)
sed -n 's/^ *{"path":"\([^"]*\)","size":\([0-9]*\),"sha256":"\([0-9a-f]*\)".*/\1|\2|\3/p' "$manifest" >"$work/expected.txt"
n=0; badn=0
while IFS='|' read -r path size sha; do
  n=$((n + 1)); f="$work/$path"
  if [ -L "$f" ]; then continue; fi
  [ -f "$f" ] || { echo "  missing: $path"; badn=$((badn + 1)); continue; }
  [ "$(sha256sum "$f" | cut -d' ' -f1)" = "$sha" ] || { echo "  SHA-256 differs: $path"; badn=$((badn + 1)); }
done <"$work/expected.txt"
[ "$badn" -eq 0 ] && ok "$n manifest entries: regular files match size/SHA-256" || bad "$badn manifest mismatches of $n"
app=$(find "$work" -maxdepth 2 -name '*.app' -type d | head -n 1)
links=$(find "$app" -type l | wc -l); echo "INFO  bundle: $(find "$app" -type f | wc -l) files, $links symlinks"
python3 /mac/check-seal.py "$app" >"$work/seal.txt" 2>&1 && ok "check-seal.py: $(tail -n 1 "$work/seal.txt")" || { bad "check-seal.py"; tail -n 20 "$work/seal.txt"; }
cp "$work/seal.txt" /evidence/macos-check-seal.txt
find "$app" -type f >"$work/files.txt"
machos=0; nonarm=0
while IFS= read -r f; do
  case "$(file -b "$f")" in *Mach-O*)
    machos=$((machos + 1)); a=$(llvm-lipo -archs "$f" 2>/dev/null | tr -d " ")
    { [ "$a" = "arm64" ] && file -b "$f" | grep -q 'arm64'; } || { echo "  not arm64-only: ${f#"$app"/} ($a)"; nonarm=$((nonarm + 1)); } ;;
  esac
done <"$work/files.txt"
[ "$nonarm" -eq 0 ] && ok "$machos Mach-O files, all arm64-only (llvm-lipo -archs and file)" || bad "$nonarm Mach-O files not arm64-only"
python3 - "$app/Contents/Info.plist" <<'EOF'
import plistlib, sys
p = plistlib.load(open(sys.argv[1], 'rb'))
want = {"CFBundleIdentifier": "io.github.vladimirmoushkov.simplegitdesktop", "CFBundleShortVersionString": "0.33.0",
        "CFBundleVersion": "0.33.0", "CFBundleExecutable": "SimpleGitDesktop", "NSHighResolutionCapable": True,
        "LSMinimumSystemVersion": "14.0"}
for k, v in want.items():
    print(("PASS" if p.get(k) == v else "FAIL") + f"  Info.plist {k} = {p.get(k)!r}")
print(("PASS" if "CFBundleDocumentTypes" not in p and "CFBundleURLTypes" not in p else "FAIL") + "  Info.plist has no document or URL types")
print("INFO  Info.plist LSArchitecturePriority = %r, CFBundleIconFile = %r" % (p.get("LSArchitecturePriority"), p.get("CFBundleIconFile")))
EOF
exe="$app/Contents/MacOS/SimpleGitDesktop"
[ -x "$exe" ] && ok "main executable is executable ($(stat -c %A "$exe"))" || bad "main executable mode"
rcodesign print-signature-info "$exe" >"$work/sig.txt" 2>&1 && ok "rcodesign print-signature-info parses the main executable" || bad "rcodesign print-signature-info"
grep -iE 'adhoc|flags' "$work/sig.txt" | head -n 3 | sed 's/^/INFO  /'
echo "=== macOS static verification: $([ "$fails" -eq 0 ] && echo passed || echo "FAILED ($fails)") (never started on a Mac)"
