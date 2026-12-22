import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import urllib.request


spec = importlib.util.spec_from_file_location('updater', Path(__file__).parents[1] / 'update-electron.py')
updater = importlib.util.module_from_spec(spec)
spec.loader.exec_module(updater)


class ElectronUpdateTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / 'Atelier'
        self.state = Path(folder.name) / '.Atelier.update'
        self.root.mkdir()
        self.state.mkdir()
        self.bundle = self.state / 'bundle'
        self.bundle.mkdir()
        self.asset = dict(id=14, state='uploaded', name='Atelier-Electron-linux-x86_64.tar.zst',
                          size=6, digest='sha256:' + hashlib.sha256(b'abcdef').hexdigest())
        self.release = dict(tag_name='v0.1.14', assets=[self.asset], draft=False, prerelease=False)

    def test_selects_only_newer_stable_electron_package_for_host(self):
        select = updater.select
        self.assertEqual(select(self.release, '0.1.9', 'x86_64')[0]['kind'], 'available')
        self.assertEqual(select(self.release, '0.1.14', 'x86_64')[0]['kind'], 'upToDate')
        self.assertEqual(select(self.release, '0.1.15', 'x86_64')[0]['kind'], 'upToDate')
        self.assertEqual(select(self.release, '0.1.9', 'aarch64')[0]['kind'], 'noCompatiblePackage')
        for field in ['draft', 'prerelease']:
            self.assertIsNone(select({**self.release, field: True}, '0.1.9', 'x86_64')[1])
        self.asset['name'] = 'HoH-linux-x86_64.tar.zst'
        self.assertIsNone(select(self.release, '0.1.9', 'x86_64')[1])
        self.asset['name'] = 'Atelier-Electron-linux-aarch64.tar.zst'
        self.assertEqual(select(self.release, '0.1.9', 'aarch64')[1]['id'], 14)
        self.asset['digest'] = None
        with self.assertRaisesRegex(ValueError, 'SHA-256'):
            select(self.release, '0.1.9', 'aarch64')

    def test_private_asset_redirect_does_not_forward_authorization(self):
        req = urllib.request.Request('https://api.github.com/')
        req.add_unredirected_header('Authorization', 'Bearer fixture')
        redirect = updater.SecureRedirect().redirect_request
        self.assertFalse(redirect(req, None, 302, '', {}, 'https://example.org/').has_header('Authorization'))
        with self.assertRaises(ValueError):
            redirect(req, None, 302, '', {}, 'http://example.org/')

    def test_resumes_download_and_rejects_modified_cache(self):
        offer = updater.select(self.release, '0.1.13', 'x86_64')[1]
        (self.state / 'archive.sha256').write_text(offer['sha256'])
        part = self.state / 'archive.part'
        part.write_bytes(b'abc')
        response = io.BytesIO(b'def')
        response.status = 206
        response.headers = {'Content-Range': 'bytes 3-5/6'}
        with patch.object(updater, 'request', return_value=response), patch.object(updater, 'emit'):
            self.assertEqual(updater.download('api', None, offer, self.state).read_bytes(), b'abcdef')
            part.write_bytes(b'broken')
            with self.assertRaisesRegex(ValueError, 'SHA-256'):
                updater.download('api', None, offer, self.state)
            self.assertFalse(part.exists())

    def test_failed_candidate_restores_and_runs_original_launcher(self):
        old = self.root / 'hoh-desktop'
        new = self.bundle / 'hoh-desktop'
        old.write_text('#!/bin/sh\necho "$ATELIER_UPDATE_ROLLBACK" > "$1"\n')
        new.write_text('#!/bin/sh\nexit 1\n')
        old.chmod(0o700)
        new.chmod(0o700)
        receipt = self.state / 'started'
        launched = []
        start = updater.launch

        def track(*args, **kwargs):
            launched.append(start(*args, **kwargs))
            return launched[-1]

        with patch.object(updater, 'launch', track):
            updater.handoff(self.root, self.state, [str(receipt)])
        self.assertEqual([p.wait() for p in launched], [1, 0])
        self.assertEqual(receipt.read_text(), '1\n')
        self.assertFalse((self.state / 'pending').exists())

    def test_recovery_after_interruption_identifies_old_tree_by_inode(self):
        old = updater.identity(self.root)
        new = updater.identity(self.bundle)
        for swapped in [False, True]:
            (self.state / 'pending').write_text(json.dumps([old, new]))
            if swapped:
                updater.exchange(self.root, self.bundle)
            updater.recover(self.root, self.state)
            self.assertEqual(updater.identity(self.root), old)
            self.assertFalse((self.state / 'pending').exists())
        (self.state / 'pending').write_text(json.dumps([old, [0, 0]]))
        with self.assertRaises(ValueError):
            updater.recover(self.root, self.state)
        self.assertEqual(updater.identity(self.root), old)
        self.assertTrue((self.state / 'pending').exists())


if __name__ == '__main__':
    unittest.main()
