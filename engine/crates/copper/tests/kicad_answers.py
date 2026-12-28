#!/usr/bin/env python3
"""Asks KiCad's design rule check what is connected and stores the answers.

usage: kicad_answers.py out.json copies board.kicad_pcb...

Every board is judged whole and then in copies with 1, 2, 3... percent of its
tracks and vias taken out. One answer per copy:
  removed      [x1, y1, x2, y2, is a via, first layer] in mm
  nets         missing connections per net, nets that are whole are left out
  shorts       pairs of nets that touch, directly or over an item without a net
The boards are only read; the copies live in a temporary folder.
Set KICAD_CLI if kicad-cli is not on the path.
"""
import collections, itertools, json, os, random, re, subprocess, sys, tempfile

TOKEN = re.compile(r'"(?:[^"\\]|\\.)*"|[()]')
COPPER = re.compile(r'\((segment|arc|via)\s')
# KiCad writes these names for characters that file names cannot hold.
ESCAPES = {'{slash}': '/', '{backslash}': '\\', '{lt}': '<', '{gt}': '>', '{colon}': ':', '{dblquote}': '"'}


def tracks(text):
    """Start and end of every track, arc and via at the top level."""
    depth, start = 0, 0
    for m in TOKEN.finditer(text):
        if m[0] == '(':
            depth += 1
            if depth == 2:
                start = m.start()
        elif m[0] == ')':
            depth -= 1
            if depth == 1 and COPPER.match(text, start):
                yield start, m.end()


def describe(expression):
    def point(name):
        return [float(v) for v in re.search(r'\(%s (\S+) ([^\s)]+)' % name, expression).groups()]
    layer = re.search(r'\(layers? "([^"]+)"', expression)[1]
    if expression.startswith('(via'):
        return point('at') * 2 + [True, layer]
    return point('start') + point('end') + [False, layer]


def drc(text, names):
    with tempfile.TemporaryDirectory() as folder:
        board, report = os.path.join(folder, 'b.kicad_pcb'), os.path.join(folder, 'r.json')
        with open(board, 'w', encoding='utf-8', newline='\n') as f:
            f.write(text)
        subprocess.run([os.environ.get('KICAD_CLI', 'kicad-cli'), 'pcb', 'drc', '--format', 'json', '--severity-all',
                        '--all-track-errors', '-o', report, board], check=True, stdout=subprocess.DEVNULL)
        with open(report, encoding='utf-8') as f:
            found = json.load(f)

    def net(item):
        name = re.search(r'\[(.*?)\] ?(of|on|\(|$)', item['description'])
        return names.get(name[1], name[1]) if name else ''
    missing = collections.Counter(net(u['items'][0]) for u in found['unconnected_items'])
    touching = collections.defaultdict(set)
    for v in found['violations']:
        # A fill or a pad that touches another net is reported as a gap of nothing.
        if v['type'] in ('shorting_items', 'tracks_crossing') or v['type'] == 'clearance' and 'actual 0.0000 mm' in v['description']:
            nets = {net(item) for item in v['items']}
            bare = [item['uuid'] for item in v['items'] if net(item) == '<no net>']
            touching[bare[0] if bare else tuple(sorted(nets))] |= nets - {'<no net>'}
    shorts = {pair for nets in touching.values() for pair in itertools.combinations(sorted(nets), 2)}
    return dict(sorted(missing.items())), sorted(shorts)


def main(out, copies, boards):
    answers = []
    for path in boards:
        with open(path, encoding='utf-8') as f:
            text = f.read()
        names = {}
        for raw in set(re.findall(r'\(net (?:\d+ )?"([^"]*)"\)', text)):
            shown = raw
            for code, char in ESCAPES.items():
                shown = shown.replace(code, char)
            names[shown] = raw
        spans = list(tracks(text))
        for percent in range(copies + 1):
            count = len(spans) * percent // 100 + 1 if spans and percent else 0
            gone = sorted(random.Random(percent).sample(spans, count))
            kept, at = [], 0
            for start, end in gone:
                kept.append(text[at:start])
                at = end
            nets, shorts = drc(''.join(kept) + text[at:], names)
            answers.append(dict(board=os.path.basename(path), removed=[describe(text[a:b]) for a, b in gone],
                                unconnected=sum(nets.values()), nets=nets, shorts=shorts))
            print(answers[-1]['board'], len(gone), 'removed,', sum(nets.values()), 'missing,', len(shorts), 'shorts', flush=True)
    with open(out, 'w', encoding='utf-8', newline='\n') as f:
        f.write('[\n' + ',\n'.join(json.dumps(a) for a in answers) + '\n]\n')


if __name__ == '__main__':
    main(sys.argv[1], int(sys.argv[2]), sys.argv[3:])
