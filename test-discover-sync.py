import importlib.util
import io
import json
import runpy
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

client = runpy.run_path('scripts/sync-discover.py')
spec = importlib.util.spec_from_file_location('catalog', 'server/catalog.py')
server = importlib.util.module_from_spec(spec)
spec.loader.exec_module(server)


def row(url, title='Site', image='https://images.test/cover.jpg'):
    return {'url': url, 'title': title, 'image': image, 'sources': [{'name': 'GSAP'}]}


class SyncTests(unittest.TestCase):
    def test_disk_sync_is_incremental_and_failure_keeps_last_good_catalog(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'discover-sites.json'
            remote = [row('https://one.test')]
            requests = []

            def response(request, **kwargs):
                known = json.loads(request.data)['known']
                requests.append(known)
                return io.BytesIO(json.dumps(server.delta(remote, known)).encode())

            with patch('urllib.request.urlopen', side_effect=response):
                self.assertEqual(client['sync'](path)['added'], 1)
                self.assertEqual(client['sync'](path)['updated'], 0)
            self.assertEqual(requests[0], {})
            self.assertEqual(len(requests[1]), 1)
            before = path.read_bytes()
            with patch('urllib.request.urlopen', return_value=io.BytesIO(b'{"schema":99}')):
                with self.assertRaises(ValueError):
                    client['sync'](path)
            self.assertEqual(before, path.read_bytes())

    def test_user_added_sites_are_kept_in_their_own_file(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'discover-sites.json'
            mine = {'url': 'https://mine.test/', 'title': 'Mine', 'image': '', 'sources': [{'name': 'Manual'}]}
            path.write_text(json.dumps([mine]))
            remote = [row('https://one.test')]

            def response(request, **kwargs):
                return io.BytesIO(json.dumps(server.delta(remote, json.loads(request.data)['known'])).encode())

            with patch('urllib.request.urlopen', side_effect=response):
                client['sync'](path)
                client['sync'](path)
            self.assertEqual([r['url'] for r in json.loads(path.read_text())], ['https://one.test'])
            saved = json.loads((Path(folder) / 'discover-user-sites.json').read_text())
            self.assertEqual([r['url'] for r in saved], ['https://mine.test/'])
    def test_add_update_delete_and_noop_preserve_only_matching_cached_images(self):
        old, removed = row('https://one.test'), row('https://removed.test')
        initial = server.delta([old, removed], {})
        local = client['apply_delta']({}, initial)
        identity = client['digest'](old['url'])
        cached = local[0]
        cached.update(imageUrl=cached['image'], image='local:cover.jpg')
        rows = {client['digest'](r['url']): r for r in local}
        updated = row(old['url'], 'New title')
        added = row('https://new.test')
        delta = server.delta([updated, added], {k: v['_catalogHash'] for k, v in rows.items()})
        result = client['apply_delta'](rows, delta)
        self.assertEqual([r['url'] for r in result], [updated['url'], added['url']])
        self.assertEqual(result[0]['image'], 'local:cover.jpg')
        rows = {client['digest'](r['url']): r for r in result}
        noop = server.delta([updated, added], {k: v['_catalogHash'] for k, v in rows.items()})
        self.assertEqual(noop['rows'], {})
        self.assertEqual(client['apply_delta'](rows, noop), result)
        updated['image'] = 'https://images.test/new.jpg'
        changed = client['apply_delta'](rows, server.delta([updated], {}))
        self.assertEqual(changed[0]['image'], updated['image'])
        with self.assertRaises(ValueError):
            client['apply_delta']({}, {'schema': 1, 'rows': {}, 'order': [identity]})

    def test_admin_removals_remain_retired_for_source_refresh(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            path = data / 'discover-sites.json'
            old, kept = row('https://gone.test'), row('https://kept.test')
            path.write_text(json.dumps([old, kept]))
            with patch.object(server, 'DATA', data), patch.object(server, 'CATALOG', path):
                server.replace_catalog([kept])
                state = json.loads((data / 'discover-bundled-keys.json').read_text())
                self.assertIn(server.source_key(old['url']), set(state['known']) - set(state['current']))
                with self.assertRaises(ValueError):
                    server.replace_catalog([kept, kept])
                self.assertEqual(json.loads(path.read_text()), [kept])

    def test_replace_catalog_preserves_local_image_when_tracking_query_is_cleaned(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            path = data / 'discover-sites.json'
            old_row = {
                'url': 'https://two26.studio/?ref=lapaninja',
                'title': 'Two26 Studio',
                'image': 'local:abc123.jpg',
                'imageUrl': 'https://images.test/two26.jpg',
                'sources': [{'name': 'Awwwards'}],
            }
            path.write_text(json.dumps([old_row]))
            cleaned_row = {
                'url': 'https://two26.studio/',
                'title': 'Two26 Studio',
                'image': server.PUBLIC + '/images/abc123.jpg',
                'sources': [{'name': 'Awwwards'}],
            }
            with patch.object(server, 'DATA', data), patch.object(server, 'CATALOG', path):
                server.replace_catalog([cleaned_row])
                saved = json.loads(path.read_text())
                self.assertEqual(saved[0]['image'], 'local:abc123.jpg')
                self.assertEqual(saved[0]['imageUrl'], 'https://images.test/two26.jpg')


if __name__ == '__main__':
    unittest.main()
