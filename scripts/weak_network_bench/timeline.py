"""timeline.py <run dir> [view]: picture lag, frame rate and bitrate per half second."""
import json, sys
d = json.load(open(sys.argv[1] + '/raw.json'))
views = d.get('views') or [d]
s, m = views[int(sys.argv[2]) if len(sys.argv) > 2 else 0]['samples'], d['marks']
t0 = m[0]['at']
print([(x['mode'], round((x['at'] - t0) / 1000, 1)) for x in m])
bins = {}
for x in s:
    bins.setdefault((x['at'] - t0) // 500, []).append(x)
keys = sorted(bins)
row = []
for a, b in zip(keys, keys[1:]):
    p, q = bins[a], bins[b]
    dt = (q[0]['at'] - p[0]['at']) / 1000
    lag = [x['lag'] for x in p]
    jb = ' buf%s' % p[-1]['jb'] if p[-1].get('jb') is not None else ''
    row.append('%.1fs %d-%dms %.0ffps %.1fM%s' % (a / 2, min(lag), max(lag), (q[0]['frames'] - p[0]['frames']) / dt, (q[0]['bytes'] - p[0]['bytes']) * 8 / dt / 1e6, jb))
for i in range(0, len(row), 6):
    print(' | '.join(row[i:i + 6]))
