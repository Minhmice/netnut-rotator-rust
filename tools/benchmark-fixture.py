#!/usr/bin/env python3
"""Start a loopback-only synthetic router and create isolated benchmark data.

Usage: python3 tools/benchmark-fixture.py /tmp/netnut-bench-empty-directory
Keep running, then launch the release binary with NETNUT_DATA_DIR set to that
path and NETNUT_ENV_FILE unset. Never reuse a real application data directory.
"""
import http.server
import json
import os
import pathlib
import sqlite3
import sys
import time

if len(sys.argv) != 2:
    raise SystemExit(__doc__)
data = pathlib.Path(sys.argv[1]).absolute()
# Refuse every existing directory: this tool must never touch user data.
data.mkdir(mode=0o700, parents=False, exist_ok=False)


class Router(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send_json(self, value):
        payload = json.dumps(value).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        self.send_header('Set-Cookie', 'auth_token=fixture; Path=/; HttpOnly')
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        if self.path != '/api/auth/login':
            self.send_error(404)
            return
        self.rfile.read(int(self.headers.get('Content-Length', '0')))
        self.send_json({'success': True})

    def do_GET(self):
        if self.path.startswith('/api/providers/client'):
            accounts = [{'id': f'fixture-{i:02}', 'provider': 'codex', 'isActive': i < 2} for i in range(32)]
            self.send_json({'connections': accounts, 'pagination': {'page': 1, 'total': len(accounts), 'totalPages': 1}})
        elif self.path.startswith('/api/usage/stats'):
            self.send_json({'pending': {'byAccount': {}}, 'byProvider': {'codex': {'requests': 100}}, 'totalPromptTokens': 100, 'totalCompletionTokens': 0})
        elif self.path.startswith('/api/usage/'):
            self.send_json({'quotas': {'session': {'total': 100, 'remaining': 75}, 'weekly': {'total': 100, 'remaining': 80}}})
        elif self.path == '/api/settings':
            self.send_json({'fallbackStrategy': 'round-robin'})
        else:
            self.send_error(404)

    def do_PUT(self):
        self.send_error(403, 'Benchmark fixture forbids writes')


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Router)
url = 'http://127.0.0.1:' + str(server.server_port)
(data / 'fixture.env').write_text(f'NINEROUTER_URL={url}\nNINEROUTER_PASSWORD=fixture-only\n')
(data / 'router.env.path').write_text(str(data / 'fixture.env'))
now = int(time.time())
with sqlite3.connect(data / 'state.sqlite3') as db:
    db.executescript('''
        CREATE TABLE settings (singleton INTEGER PRIMARY KEY, url TEXT NOT NULL, enabled INTEGER NOT NULL,
            interval INTEGER NOT NULL, target INTEGER NOT NULL, autostart INTEGER NOT NULL, boosted_id TEXT,
            auto INTEGER NOT NULL, min_slots INTEGER NOT NULL, max_slots INTEGER NOT NULL,
            rpm_per_slot INTEGER NOT NULL, standby_interval INTEGER NOT NULL);
        CREATE TABLE activity_rpm (minute INTEGER PRIMARY KEY, rpm INTEGER);
        CREATE TABLE rotation_events (id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL, account TEXT, reason TEXT NOT NULL, router TEXT);
        CREATE TABLE quota_history (router TEXT NOT NULL, account TEXT NOT NULL, minute INTEGER NOT NULL,
            at INTEGER NOT NULL, session REAL, session_reset INTEGER, weekly REAL, weekly_reset INTEGER,
            PRIMARY KEY(router, account, minute)) WITHOUT ROWID;
    ''')
    db.execute('INSERT INTO settings VALUES (1, ?, 0, 60, 2, 0, NULL, 0, 2, 8, 100, 300)', (url,))
    minute = now // 60
    db.executemany('INSERT INTO activity_rpm VALUES (?, ?)', (((minute-i)*60, 30+i % 70) for i in range(1440)))
    db.executemany('INSERT INTO rotation_events (at, kind, account, reason, router) VALUES (?, ?, ?, ?, ?)',
                   ((now-i*600, 'Activated', 'fixture-00', 'fixture', url) for i in range(100)))
    db.executemany('INSERT INTO quota_history VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
                   ((url, 'fixture-00', minute-i*60, (minute-i*60)*60, float(100-i%80), now+18000,
                     float(100-i%90), now+604800) for i in range(720)))
print(f'fixture={data} router={url}; writes forbidden; press Ctrl-C to stop', flush=True)
try:
    server.serve_forever()
except KeyboardInterrupt:
    pass
finally:
    server.server_close()
