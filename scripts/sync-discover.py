"""Download the authoritative catalog delta; never scrape sources on a client."""
import hashlib
import json
import os
import sys
import tempfile
import urllib.request
from pathlib import Path

API = 'https://sightline.eclipticcreative.com'


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=False).encode()).hexdigest()


def write_json(path, value):
    fd, temp = tempfile.mkstemp(dir=path.parent, suffix='.tmp')
    try:
        with os.fdopen(fd, 'w', encoding='utf8') as out:
            json.dump(value, out, ensure_ascii=False, separators=(',', ':'))
            out.flush()
            os.fsync(out.fileno())
        os.replace(temp, path)
    finally:
        if os.path.exists(temp):
            os.unlink(temp)


def apply_delta(local, delta):
    if delta.get('schema') != 1 or not isinstance(delta.get('rows'), dict) or not isinstance(delta.get('order'), list):
        raise ValueError('Invalid catalog response')
    result = []
    if not delta['order'] or len(set(delta['order'])) != len(delta['order']):
        raise ValueError('Duplicate catalog identifiers')
    for identity in delta['order']:
        row = delta['rows'].get(identity)
        old = local.get(identity)
        if row is None:
            if old is None:
                raise ValueError('Incomplete catalog response')
            row = old
        else:
            if not isinstance(row, dict) or not isinstance(row.get('url'), str) or not isinstance(row.get('sources'), list):
                raise ValueError('Invalid catalog entry')
            if digest(row['url']) != identity:
                raise ValueError('Catalog identifier mismatch')
            row = dict(row)
            row['_catalogHash'] = digest(row)
            if old and str(old.get('image', '')).startswith('local:') and old.get('imageUrl') == row.get('image'):
                row['imageUrl'] = row['image']
                row['image'] = old['image']
        result.append(row)
    return result


def sync(path, api=API):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path.with_suffix('.lock'), 'a+b') as lock:
        lock.write(b'0')
        lock.flush()
        lock.seek(0)
        if os.name == 'nt':
            import msvcrt
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        rows = json.loads(path.read_text(encoding='utf8')) if path.exists() else []
        # This sidecar stores server rows, never local image paths or derived palettes.
        state_path = path.with_name('discover-server-state.json')
        local = {digest(row['url']): row for row in rows}
        known = {identity: row['_catalogHash'] for identity, row in local.items()
                 if isinstance(row.get('_catalogHash'), str)}
        request = urllib.request.Request(api + '/v1/sync', data=json.dumps({'known': known}).encode(),
                                         headers={'Content-Type': 'application/json'}, method='POST')
        with urllib.request.urlopen(request, timeout=60) as response:
            body = response.read(32_000_001)
        if len(body) > 32_000_000:
            raise ValueError('Catalog response exceeds size limit')
        delta = json.loads(body)
        result = apply_delta(local, delta)
        versions = {identity: row['_catalogHash'] for identity, row in zip(delta['order'], result)}
        if any(not version for version in versions.values()):
            raise ValueError('Missing catalog version')
        # Websites the user added themselves belong to them: keep them in their own file
        # so a catalog sync can never drop them.
        legacy = [r for r in rows if digest(r['url']) not in versions and
                  any(s.get('name') == 'Manual' for s in r.get('sources', []))]
        user_path = path.with_name('discover-user-sites.json')
        if legacy:
            mine = json.loads(user_path.read_text(encoding='utf8')) if user_path.exists() else []
            known = {digest(r['url']) for r in mine}
            extra = [r for r in legacy if digest(r['url']) not in known]
            if extra:
                write_json(user_path, mine + extra)
        write_json(state_path, {'schema': 1})
        write_json(path, result)
        return {'added': len(set(versions) - set(local)), 'removed': len(set(local) - set(versions)),
                'updated': len(delta['rows']), 'total': len(result), 'centralized': True}


if __name__ == '__main__':
    print(json.dumps(sync(Path(sys.argv[1]))))
