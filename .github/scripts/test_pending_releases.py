import unittest
from datetime import datetime
from pending_releases import pending


def release(tag, date, *, draft=False, prerelease=False, assets=()):
    return {'tag_name': tag, 'published_at': date, 'draft': draft, 'prerelease': prerelease,
            'assets': [{'name': name} for name in assets]}


class ReleaseSelectionTest(unittest.TestCase):
    def test_every_new_published_release_is_selected_once(self):
        cutoff = datetime.fromisoformat('2026-12-10T00:00:00+00:00')
        upstream = [release('v8.39.0-beta.1', '2026-12-10T22:17:00Z', prerelease=True),
                    release('v8.38.0', '2026-12-10T22:15:00Z'),
                    release('v8.37.0', '2026-12-03T02:00:00Z'),
                    release('v8.40.0', None, draft=True),
                    release('not-a-version', '2026-12-10T22:17:00Z')]
        downstream = [release('v8.38.0', '2026-12-10T22:19:00Z', assets=['SignalJibo.zip'])]
        result = pending(upstream, downstream, cutoff)
        self.assertEqual([row['tag'] for row in result], ['v8.39.0-beta.1'])
        self.assertTrue(result[0]['prerelease'])
        preview = [release('signaljibo-preview-v8.38.0', '2026-12-10T22:19:00Z', prerelease=True, assets=['SignalJibo-dev.zip'])]
        self.assertEqual([row['tag'] for row in pending(upstream, preview, cutoff, preview=True)], ['v8.39.0-beta.1'])
        self.assertEqual([row['tag'] for row in pending(upstream, [], cutoff)],
                         ['v8.38.0', 'v8.39.0-beta.1'])
        self.assertEqual([row['tag'] for row in pending(upstream, downstream, cutoff, 'v8.37.0')],
                         ['v8.37.0'])


if __name__ == '__main__':
    unittest.main()
