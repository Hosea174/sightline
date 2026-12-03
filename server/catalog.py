"""Shared catalog API and scheduled source refresh. Python standard library only."""
import hmac
import json
import os
import runpy
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit, parse_qsl

ROOT = Path(__file__).resolve().parents[1]
tag_catalog = runpy.run_path(str(ROOT / 'server/industries.py'))['tag_catalog']
helpers = runpy.run_path(str(ROOT / 'scripts/sync-discover.py'))
digest, write_json = helpers['digest'], helpers['write_json']
DATA = Path(os.environ.get('CATALOG_DATA', '/data'))
CATALOG = DATA / 'discover-sites.json'
MUTATION = threading.Lock()
TOKEN = os.environ.get('CATALOG_ADMIN_TOKEN', '')
PUBLIC = 'https://sightline.eclipticcreative.com'


def read_rows():
    return json.loads(CATALOG.read_text(encoding='utf8'))


def public_rows():
    rows = read_rows()
    for row in rows:
        image = row.get('image', '')
        if image.startswith('local:'):
            row['image'] = PUBLIC + '/images/' + image[6:]
        for field in ('imageUrl', 'imageDownloadFailed'):
            row.pop(field, None)
    return rows


def delta(rows, known):
    entries = {digest(row['url']): row for row in rows}
    return {'schema': 1, 'order': list(entries),
            'rows': {identity: row for identity, row in entries.items() if known.get(identity) != digest(row)}}


TRACKING_PARAMS = {
    'ref', 'ref_src', 'ref_url', 'referer', 'referrer', 'via', 'source', 'src',
    'fbclid', 'gclid', 'dclid', 'msclkid', 'yclid', 'mc_cid', 'mc_eid',
    'si', 'srsltid', 'igshid', '_hsenc', '_hsmi', 'trk',
    'awwwards', 'cssda', 'fwa', 'jury', 'lapa', 'lapaninja', 'godly', 'pixlpin', 'gsap', 'enter',
}


def is_tracking_param(host, key, value):
    k = key.lower()
    return (
        k.startswith('utm_')
        or k in TRACKING_PARAMS
        or (value == '' and (len(k) <= 1 or k == 'r'))
        or (host in {'youtube.com', 'youtu.be'} and k == 't')
    )


def source_key(url):
    u = urlsplit(url)
    host = (u.hostname or '').lower().removeprefix('www.')
    query = sorted([k, v] for k, v in parse_qsl(u.query, keep_blank_values=True)
                   if not is_tracking_param(host, k, v))
    return json.dumps([host, u.path.rstrip('/') or '/', query],
                      separators=(',', ':'), ensure_ascii=False)


def replace_catalog(rows):
    if not isinstance(rows, list) or not rows:
        raise ValueError('Catalog must be a nonempty array')
    previous = read_rows()
    previous_by_url = {r['url']: r for r in previous}
    previous_by_key = {source_key(r['url']): r for r in previous}
    seen = set()
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get('url'), str) or not isinstance(row.get('title'), str):
            raise ValueError('Each entry needs a URL and title')
        u = urlsplit(row['url'])
        if u.scheme not in ('http', 'https') or not u.hostname or u.username or u.password:
            raise ValueError('Invalid website URL')
        if not isinstance(row.get('sources'), list) or not row['sources']:
            raise ValueError('Each entry needs sources')
        image = row.get('image', '')
        if not isinstance(image, str) or (image and not image.startswith(('http://', 'https://', PUBLIC + '/images/'))):
            raise ValueError('Invalid preview URL')
        key = source_key(row['url'])
        if key in seen:
            raise ValueError('Duplicate website')
        seen.add(key)
        old = previous_by_url.get(row['url']) or previous_by_key.get(key) or {}
        old_image = old.get('image', '')
        if old_image.startswith('local:') and image == PUBLIC + '/images/' + old_image[6:]:
            row['image'] = old_image
            if old.get('imageUrl'):
                row['imageUrl'] = old['imageUrl']
    state_path = DATA / 'discover-bundled-keys.json'
    state = json.loads(state_path.read_text()) if state_path.exists() else {'known': []}
    known = set(state['known']) | {source_key(r['url']) for r in previous} | seen
    # Write retirements first so a failed publish cannot reintroduce removed rows.
    write_json(state_path, {'known': sorted(known), 'current': sorted(seen)})
    write_json(CATALOG, rows)


class Handler(BaseHTTPRequestHandler):
    def send_json(self, status, value):
        body = json.dumps(value, ensure_ascii=False, separators=(',', ':')).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == '/health':
            return self.send_json(200, {'ok': True, 'total': len(read_rows())})
        if self.path == '/v1/catalog':
            return self.send_json(200, public_rows())
        if self.path.startswith('/images/'):
            name = self.path[len('/images/'):]
            if not name or Path(name).name != name or not all(c in '0123456789abcdef.' or c.isalpha() for c in name):
                return self.send_json(404, {'error': 'Not found'})
            path = DATA / 'discover-images' / name
            if not path.is_file():
                return self.send_json(404, {'error': 'Not found'})
            import mimetypes
            self.send_response(200)
            self.send_header('Content-Type', mimetypes.guess_type(name)[0] or 'application/octet-stream')
            self.send_header('Content-Length', str(path.stat().st_size))
            self.send_header('Cache-Control', 'public, max-age=31536000, immutable')
            self.end_headers()
            with path.open('rb') as image:
                import shutil
                shutil.copyfileobj(image, self.wfile)
            return
        self.send_json(404, {'error': 'Not found'})

    def do_POST(self):
        if self.path != '/v1/sync':
            return self.send_json(404, {'error': 'Not found'})
        try:
            length = int(self.headers.get('Content-Length', '0'))
            if not 0 < length <= 4_000_000:
                return self.send_json(413, {'error': 'Invalid request size'})
            known = json.loads(self.rfile.read(length))['known']
            if not isinstance(known, dict) or len(known) > 30000 or any(not isinstance(k, str) or not isinstance(v, str) for k, v in known.items()):
                raise ValueError('Invalid known versions')
            self.send_json(200, delta(public_rows(), known))
        except (ValueError, KeyError, TypeError):
            self.send_json(400, {'error': 'Invalid sync request'})

    def do_PUT(self):
        if self.path != '/v1/catalog':
            return self.send_json(404, {'error': 'Not found'})
        if not TOKEN or not hmac.compare_digest(self.headers.get('Authorization', ''), 'Bearer ' + TOKEN):
            return self.send_json(401, {'error': 'Unauthorized'})
        try:
            length = int(self.headers.get('Content-Length', '0'))
            if not 0 < length <= 32_000_000:
                return self.send_json(413, {'error': 'Invalid request size'})
            rows = json.loads(self.rfile.read(length))
            with MUTATION:
                tag_catalog(CATALOG, write_json, initialize=True)
                replace_catalog(rows)
            self.send_json(200, {'total': len(rows)})
        except (ValueError, KeyError, TypeError) as error:
            self.send_json(400, {'error': str(error)})


def refresh_loop():
    while True:
        try:
            with MUTATION:
                tag_catalog(CATALOG, write_json, initialize=True)
                env = {**os.environ, 'SIGHTLINE_CSS_COLLECTOR': (ROOT / 'scripts/discover-css-awards.py').read_text()}
                result = subprocess.run([sys.executable, str(ROOT / 'scripts/refresh-discover.py'), str(CATALOG)],
                                        env=env, capture_output=True, text=True, timeout=1800)
                write_json(DATA / 'refresh-status.json', {'time': time.time(), 'exit': result.returncode,
                           'output': result.stdout[-8000:], 'errors': result.stderr[-8000:]})
                tag_catalog(CATALOG, write_json)
                subprocess.run([sys.executable, str(ROOT / 'scripts/cache-discover-images.py'), str(CATALOG), '--retry'],
                               timeout=7200, check=True)
        except Exception as error:
            print('Catalog refresh:', error, flush=True)
        time.sleep(3600)


if __name__ == '__main__':
    DATA.mkdir(parents=True, exist_ok=True)
    if not CATALOG.exists():
        write_json(CATALOG, json.loads((ROOT / 'public/study-sites.json').read_text(encoding='utf8')))
    threading.Thread(target=refresh_loop, daemon=True).start()
    ThreadingHTTPServer(('0.0.0.0', 8080), Handler).serve_forever()
