#!/usr/bin/env python3
"""Sample a verified native process tree. Never includes unrelated WebKit processes.

Run once per verified scenario and repeat five times:
  python3 tools/measure-macos.py --pid PID --scenario 'Pulse 24h' --confirm-view
Use an isolated NETNUT_DATA_DIR and a loopback-only fixture; never use real credentials.
Renderer attribution is reported unavailable unless WebKit renderer children can be
identified unambiguously. Totals are withheld when attribution is unavailable.
"""
import argparse
import json
import os
import platform
import statistics
import subprocess
import time


def snapshot(root, tray=False):
    text = subprocess.check_output(['/bin/ps', '-axo', 'pid=,ppid=,rss=,%cpu=,comm='], text=True)
    rows = {}
    for line in text.splitlines():
        fields = line.strip().split(None, 4)
        if len(fields) != 5:
            continue
        pid, parent, rss, cpu, command = fields
        rows[int(pid)] = (int(parent), int(rss) * 1024, float(cpu), command)
    if root not in rows:
        raise RuntimeError('application process exited')
    descendants = {root}
    while True:
        found = descendants | {pid for pid, row in rows.items() if row[0] in descendants}
        if found == descendants:
            break
        descendants = found
    children = [(pid, rows[pid]) for pid in descendants if pid != root]
    renderers = [row for _, row in children if 'webkit' in row[3].lower() and ('webcontent' in row[3].lower() or 'web content' in row[3].lower())]
    # Other children could contribute to the application; do not silently drop them.
    ambiguous = bool(children) if tray else len(renderers) != len(children) or not renderers
    return rows[root], renderers, ambiguous


def summary(samples):
    return {'median_rss_bytes': statistics.median(x[0] for x in samples),
            'peak_rss_bytes': max(x[0] for x in samples),
            'median_cpu_pct_one_core': statistics.median(x[1] for x in samples)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pid', type=int, required=True)
    parser.add_argument('--scenario', required=True, choices=['tray', 'Pulse 24h', 'quota 30d', 'after close'])
    parser.add_argument('--confirm-view', action='store_true', help='confirm correct view and isolated fixture were visually verified')
    parser.add_argument('--warmup', type=float, default=2)
    parser.add_argument('--duration', type=float, default=10)
    parser.add_argument('--interval', type=float, default=1)
    args = parser.parse_args()
    if platform.system() != 'Darwin':
        parser.error('requires macOS')
    if not args.confirm_view:
        parser.error('visually verify the scenario and isolated fixture, then pass --confirm-view')
    if args.pid <= 0 or args.warmup < 0 or args.interval <= 0 or args.duration < args.interval:
        parser.error('invalid pid or timing')
    time.sleep(args.warmup)
    deadline = time.monotonic() + args.duration
    app, renderer, total = [], [], []
    ambiguous = False
    observed_renderer = False
    while time.monotonic() < deadline:
        root, children, bad = snapshot(args.pid, args.scenario == 'tray')
        ambiguous |= bad
        observed_renderer |= bool(children)
        app.append((root[1], root[2]))
        renderer.append((sum(r[1] for r in children), sum(r[2] for r in children)))
        total.append((app[-1][0] + renderer[-1][0], app[-1][1] + renderer[-1][1]))
        time.sleep(min(args.interval, max(0, deadline - time.monotonic())))
    print(json.dumps({'platform': platform.platform(), 'scenario': args.scenario,
                      'pid': args.pid, 'samples': len(app), 'app': summary(app),
                      'renderer': None if ambiguous or not observed_renderer else summary(renderer),
                      'total': None if ambiguous else summary(total),
                      'attribution': ('unavailable: renderer not unambiguously attributable' if ambiguous else
                                      'app-only; no descendant processes observed' if not observed_renderer else 'descendant WebKit renderers'),
                      'cpu_source': 'ps instantaneous percent, one core = 100%'}, indent=2))


if __name__ == '__main__':
    main()
