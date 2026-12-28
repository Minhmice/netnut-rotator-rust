#!/usr/bin/env python3
"""Measure isolated fixture instances with native macOS accessibility verification.

Requires Accessibility permission for the process running osascript. No existing
application process or data directory is used. Aborts rather than record an
unverified view. Each binary gets its own fresh, loopback-only fixture.
"""
import argparse
import os
import pathlib
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent


def ax(pid, script):
    return subprocess.check_output(['/usr/bin/osascript', '-e', f'tell application "System Events" to tell first process whose unix id is {pid}\n{script}\nend tell'], text=True, stderr=subprocess.STDOUT).strip()


def wait_for(predicate, timeout=20):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        try:
            if predicate():
                return
        except subprocess.CalledProcessError:
            pass
        time.sleep(.2)
    raise RuntimeError('native accessibility condition not reached')


def click(pid, name, role):
    script = f'''set xs to entire contents of window 1
repeat with i from 1 to count xs
    set x to item i of xs
    try
        if role of x is "{role}" and name of x starts with "{name}" then
            click x
            return "clicked"
        end if
    end try
end repeat
error "native control not found: {name}"'''
    if ax(pid, script) != 'clicked':
        raise RuntimeError(f'could not click {name}')


def has(pid, text, exact=False):
    comparison = 'is' if exact else 'starts with'
    script = f'''set xs to entire contents of window 1
repeat with i from 1 to count xs
    set x to item i of xs
    try
        if name of x {comparison} "{text}" then return true
    end try
    try
        if description of x {comparison} "{text}" then return true
    end try
end repeat
return false'''
    return ax(pid, script) == 'true'


def measure(pid, scenario, output, args):
    for run in range(1, 6):
        result = subprocess.check_output([sys.executable, str(HERE / 'measure-macos.py'), '--pid', str(pid), '--scenario', scenario, '--confirm-view', '--warmup', str(args.warmup), '--duration', str(args.duration), '--interval', str(args.interval)], text=True)
        (output / f'{scenario.replace(" ", "-").lower()}-{run}.json').write_text(result)


def start(binary, data, background=False):
    env = os.environ.copy()
    env['NETNUT_ENV_FILE'] = str(data / 'fixture.env')
    env['NINEROUTER_URL'] = ''
    env['NINEROUTER_PASSWORD'] = ''
    env['NETNUT_DATA_DIR'] = str(data)
    return subprocess.Popen([str(binary)] + (['--background'] if background else []), env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=pathlib.Path, required=True)
    parser.add_argument('--output', type=pathlib.Path, required=True)
    parser.add_argument('--warmup', type=float, default=10)
    parser.add_argument('--duration', type=float, default=30)
    parser.add_argument('--interval', type=float, default=1)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='netnut-benchmark-') as tmp:
        data = pathlib.Path(tmp) / 'data'
        fixture = subprocess.Popen([sys.executable, str(HERE / 'benchmark-fixture.py'), str(data)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        app = None
        try:
            if not fixture.stdout.readline().startswith('fixture='):
                raise RuntimeError('fixture failed to start')
            (data / 'panel.json').write_text('{"pinned":true,"position":null}')
            app = start(args.binary.resolve(), data, background=True)
            wait_for(lambda: app.poll() is None and ax(app.pid, 'return count of windows') == '0')
            measure(app.pid, 'tray', args.output, args)
            app.terminate(); app.wait(timeout=10)
            app = start(args.binary.resolve(), data)
            wait_for(lambda: has(app.pid, 'Open Pulse'))
            click(app.pid, 'Pulse', 'AXButton')
            wait_for(lambda: has(app.pid, 'Codex activity'))
            click(app.pid, '24h', 'AXCheckBox')
            wait_for(lambda: ax(app.pid, '''set xs to entire contents of window 1
repeat with i from 1 to count xs
set x to item i of xs
try
if name of x is "24h" and role of x is "AXCheckBox" then return value of x as text
end try
end repeat
return "missing"''') == '1')
            wait_for(lambda: has(app.pid, 'Codex RPM over 24 hours', exact=True))
            wait_for(lambda: ax(app.pid, '''set xs to entire contents of window 1
repeat with i from 1 to count xs
set x to item i of xs
try
if name of x contains "Activated" then return true
end try
end repeat
return false''') == 'true')
            measure(app.pid, 'Pulse 24h', args.output, args)
            click(app.pid, 'Roster', 'AXButton')
            wait_for(lambda: has(app.pid, 'Roster'))
            # Roster and history controls are verified by their native accessibility names.
            wait_for(lambda: has(app.pid, 'Account 01'))
            ax(app.pid, '''set xs to entire contents of window 1
repeat with i from 1 to count xs
set x to item i of xs
try
if role of x is "AXDisclosureTriangle" and name of x starts with "Account 01 " then
set value of attribute "AXFocused" of x to true
return
end if
end try
end repeat
error "account disclosure unavailable"''')
            ax(app.pid, 'set frontmost to true')
            subprocess.run(['/usr/bin/osascript', '-e', 'tell application "System Events" to key code 49'], check=True)
            wait_for(lambda: has(app.pid, 'Quota history'))
            click(app.pid, 'Quota history', 'AXButton')
            click(app.pid, '30 days', 'AXCheckBox')
            wait_for(lambda: ax(app.pid, '''set xs to entire contents of window 1
repeat with i from 1 to count xs
set x to item i of xs
try
if name of x is "30 days" and role of x is "AXCheckBox" then return value of x as text
end try
end repeat
return "missing"''') == '1')
            wait_for(lambda: has(app.pid, '5h remaining, 0 to 100 percent; last recorded'))
            measure(app.pid, 'quota 30d', args.output, args)
            click(app.pid, 'Overview', 'AXButton')
            ax(app.pid, 'set frontmost to true')
            subprocess.run(['/usr/bin/osascript', '-e', 'tell application "System Events" to key code 53'], check=True)
            wait_for(lambda: ax(app.pid, 'return count of windows') == '0')
            measure(app.pid, 'after close', args.output, args)
        finally:
            if app and app.poll() is None:
                app.terminate(); app.wait(timeout=10)
            fixture.terminate(); fixture.wait(timeout=10)


if __name__ == '__main__':
    main()
