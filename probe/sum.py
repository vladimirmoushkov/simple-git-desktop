# medians per step of an undo, from the logs of one side: python sum.py <label> <log>...
import re, sys, statistics as st

label = sys.argv[1]
cells = {}
for path in sys.argv[2:]:
    steps, proof, sums, cur = {}, {}, [], None
    for line in open(path, encoding='utf-8', errors='replace').read().split('\n'):
        m = re.search(r'MARK (u:\S+) ([\d.]+)', line)
        if m:
            name, took = m.group(1), float(m.group(2))
            if name == 'u:enter':
                cur = 0.0
            elif cur is not None:
                steps.setdefault(name, []).append(took)
                cur += took
                if name == 'u:return':
                    sums.append(cur)
                    cur = None
            continue
        m = re.search(r'PROOF (.+)', line)
        if m:
            before = 0.0
            for part in m.group(1).split(', '):
                name, upto = part.rsplit(' ', 1)
                proof.setdefault(name, []).append(float(upto) - before)
                before = float(upto)
            continue
        m = re.search(r'speed (discard-\S+?)(?: ends=crlf)?\|(files=\S+ \S+).* git_ms=(\S+) ours_ms=(\S+) ratio=(\S+)', line)
        if m and steps:
            cell = cells.setdefault((m.group(1), m.group(2)), {'git': [], 'ours': [], 'sum': [], 'steps': {}, 'proof': {}})
            cell['git'].append(float(m.group(3)))
            cell['ours'].append(float(m.group(4)))
            cell['sum'] += sums
            for into, of in (('steps', steps), ('proof', proof)):
                for name, values in of.items():
                    cell[into].setdefault(name, []).extend(values)
            steps, proof, sums = {}, {}, []
for (row, size), cell in cells.items():
    figures = [st.median(cell[k]) for k in ('git', 'ours', 'sum') if cell[k]]
    print('EVIDENCE|undosteps %s %s %s git=%.1f ours=%.1f sum=%.1f' % (label, row, size, *figures))
    for into in ('steps', 'proof'):
        parts = ' '.join('%s=%.1f' % (n.replace('u:', '').replace('proof: ', ''), st.median(v)) for n, v in cell[into].items())
        print('EVIDENCE|undosteps %s %s %s %s: %s' % (label, row, size, into, parts))
