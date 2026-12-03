import importlib.util
import io
import json
import runpy
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('industries', 'server/industries.py')
tagger = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tagger)
write_json = runpy.run_path('scripts/sync-discover.py')['write_json']


def completion(industry):
    return io.BytesIO(json.dumps({'choices': [{'message': {
        'content': json.dumps({'industry': industry})}}]}).encode())


def limited(headers=None, status=429):
    return urllib.error.HTTPError('https://api.groq.com', status, 'Limited', headers or {},
                                  io.BytesIO(b'{"error":{"code":"insufficient_quota"}}'))


class IndustryTests(unittest.TestCase):
    def test_rotation_deduplicates_keys_obeys_cooldown_and_stays_on_successful_key(self):
        with patch.dict(tagger.os.environ, {'AI_API_KEY': 'one', 'AI_API_KEY_1': 'one',
                                           'AI_API_KEY_2': 'two'}, clear=True):
            self.assertEqual(tagger.key_pool(), ['one', 'two'])
        state = {}
        with patch.object(tagger.time, 'time', return_value=1000), patch(
            'urllib.request.urlopen', side_effect=[
                limited({'retry-after': '60', 'x-ratelimit-remaining-requests': '0',
                         'x-ratelimit-reset-requests': '2m'}),
                completion('Technology'), completion('Technology')]) as request:
            for _ in range(2):
                self.assertEqual(tagger.classify({'title': 'Software'}, tagger.taxonomy(), state,
                                                ['one', 'two']), 'Technology')
            self.assertEqual([call.args[0].get_header('Authorization') for call in request.call_args_list],
                             ['Bearer one', 'Bearer two', 'Bearer two'])
            self.assertEqual(request.call_args.args[0].get_header('User-agent'), 'Sightline/1.0')
            self.assertEqual(state['cooldowns'][tagger.fingerprint('one')], 1120)
        self.assertEqual(tagger.retry_time('1h2m3.5s', 0), 3723.5)
        self.assertEqual(tagger.retry_time('Thu, 01 Jan 1970 00:02:00 GMT', 0), 120)

    def test_exhausted_pool_and_invalid_response_never_assign_a_tag(self):
        with patch('urllib.request.urlopen', side_effect=[limited(), limited(status=403)]):
            with self.assertRaises(tagger.KeysCoolingDown):
                tagger.classify({}, tagger.taxonomy(), {}, ['one', 'two'])
        with patch('urllib.request.urlopen', return_value=completion('Made-up category')):
            with self.assertRaises(ValueError):
                tagger.classify({}, tagger.taxonomy(), {}, ['one'])

    def test_only_new_sites_are_tagged_and_failed_work_survives_restart(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(
            tagger.os.environ, {'AI_API_KEY': 'one'}, clear=True):
            path = Path(folder) / 'discover-sites.json'
            old = {'url': 'https://old.test', 'tags': []}
            new = {'url': 'https://new.test', 'tags': ['Animation']}
            write_json(path, [old])
            tagger.tag_catalog(path, write_json, initialize=True)
            write_json(path, [old, new])
            with patch('urllib.request.urlopen', side_effect=limited({'retry-after': '60'})):
                tagger.tag_catalog(path, write_json)
            state_path = path.with_name('industry-state.json')
            state = json.loads(state_path.read_text())
            self.assertEqual(state['pending'], [new['url']])
            self.assertNotIn('industry', json.loads(path.read_text())[1])
            # An expired persistent cooldown allows the pending item to retry.
            state['cooldowns'] = {}
            write_json(state_path, state)
            with patch('urllib.request.urlopen', return_value=completion('Technology')) as request:
                tagger.tag_catalog(path, write_json)
                tagger.tag_catalog(path, write_json)
                self.assertEqual(request.call_count, 1)
            rows = json.loads(path.read_text())
            self.assertEqual(rows[0], old)
            self.assertEqual(rows[1]['tags'], ['Animation', 'technology'])
            self.assertEqual(rows[1]['industry'], 'Technology')
            self.assertEqual(json.loads(state_path.read_text())['pending'], [])
            self.assertEqual(len(tagger.taxonomy()), 14)

    def test_one_invalid_completion_does_not_block_the_other_new_sites(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(
            tagger.os.environ, {'AI_API_KEY': 'one'}, clear=True):
            path = Path(folder) / 'discover-sites.json'
            write_json(path, [])
            tagger.tag_catalog(path, write_json, initialize=True)
            write_json(path, [{'url': 'https://bad.test'}, {'url': 'https://good.test'}])
            with patch('urllib.request.urlopen', side_effect=[
                completion('Invalid label'), completion('Technology')]):
                tagger.tag_catalog(path, write_json)
            state = json.loads(path.with_name('industry-state.json').read_text())
            self.assertEqual(state['pending'], ['https://bad.test'])
            self.assertEqual(json.loads(path.read_text())[1]['industry'], 'Technology')


if __name__ == '__main__':
    unittest.main()
