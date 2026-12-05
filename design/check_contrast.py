import sys, json

def lum(h):
    h = h.lstrip('#')
    r, g, b = (int(h[i:i+2], 16) / 255 for i in (0, 2, 4))
    f = lambda c: c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4
    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)

def cr(a, b):
    la, lb = lum(a), lum(b)
    if la < lb: la, lb = lb, la
    return (la + 0.05) / (lb + 0.05)

def mix(fg, bg, alpha):
    fg = fg.lstrip('#'); bg = bg.lstrip('#')
    out = [round(int(fg[i:i+2], 16) * alpha + int(bg[i:i+2], 16) * (1 - alpha)) for i in (0, 2, 4)]
    return '#%02X%02X%02X' % tuple(out)

themes = json.load(open(sys.argv[1]))
checks = json.load(open(sys.argv[2]))
bad = 0
for name, t in themes.items():
    print('==', name)
    for fg, bg, need, what in checks:
        if fg not in t or bg not in t:
            print('  MISSING', fg, bg); bad += 1; continue
        c = cr(t[fg], t[bg])
        ok = c >= need
        bad += (not ok)
        print('  %-5s %5.2f (>=%.1f) %-22s on %-22s %s' % ('ok' if ok else 'FAIL', c, need, fg, bg, what))
print('failures:', bad)
