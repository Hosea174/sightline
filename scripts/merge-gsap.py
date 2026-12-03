"""Merge the full GSAP showcase seed into a catalog without duplicate cards."""
import json, os, sys, tempfile, urllib.parse
from pathlib import Path


def key(url):
    parsed = urllib.parse.urlsplit(url)
    query = tuple(sorted((k, v) for k, v in urllib.parse.parse_qsl(parsed.query, keep_blank_values=True)
                         if not (k.lower().startswith('utm_') or k.lower() in ('ref', 'fbclid', 'gclid', 'mc_cid', 'mc_eid'))))
    return ((parsed.hostname or '').lower().removeprefix('www.'), parsed.path.rstrip('/') or '/', query)


path = Path(sys.argv[1]) if len(sys.argv) > 1 else Path('public/study-sites.json')
# Share the refresh lock so a running refresh cannot overwrite this import.
lock = open(path.with_suffix('.lock'), 'a+b')
lock.seek(0); lock.write(b'0'); lock.flush(); lock.seek(0)
if os.name == 'nt':
    import msvcrt
    msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
else:
    import fcntl
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
rows = json.loads(path.read_text(encoding='utf8'))
known = {key(row['url']):row for row in rows}
merged = 0
new = []
for row in json.loads(Path('scripts/gsap-showcase-seed.json').read_text(encoding='utf8')):
    destination = key(row['url'])
    if destination in known:
        current = known[destination]
        for source in row['sources']:
            if not any(s.get('name') == source['name'] and s.get('url', '').rstrip('/') == source['url'].rstrip('/') for s in current.get('sources', [])):
                current.setdefault('sources', []).append(source); merged += 1
        current['tags'] = list(dict.fromkeys(current.get('tags', []) + row.get('tags', [])))
        continue
    known[destination] = row
    new.append(row)
fd, temporary = tempfile.mkstemp(dir=path.parent, prefix='gsap-', suffix='.tmp')
try:
    with os.fdopen(fd, 'w', encoding='utf8') as output:
        json.dump(new + rows, output, ensure_ascii=False, separators=(',', ':'))
        output.flush(); os.fsync(output.fileno())
    os.replace(temporary, path)
finally:
    if os.path.exists(temporary): os.unlink(temporary)
print(json.dumps({'catalog': str(path), 'added': len(new), 'credited': merged, 'total': len(rows) + len(new)}))
