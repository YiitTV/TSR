import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import world_backup


class BackupTests(unittest.TestCase):
    def test_unreadable_directory_aborts_backup(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            world = root / "world"
            world.mkdir()
            archive = root / "backup.zip"
            with patch("os.scandir", side_effect=PermissionError("unreadable")):
                with self.assertRaises(PermissionError):
                    world_backup.backup(world, archive)
            self.assertFalse(archive.exists())

    def test_roundtrip_and_no_overwrite(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            world = root / 'world'
            (world / 'region').mkdir(parents=True)
            (world / 'region' / 'data').write_bytes(b'world data')
            archive = root / 'backup.zip'
            world_backup.backup(world, archive)
            world_backup.verify(archive)
            world_backup.restore(archive, root / 'restored')
            self.assertEqual((root / 'restored' / 'region' / 'data').read_bytes(), b'world data')
            with self.assertRaises(ValueError):
                world_backup.restore(archive, world)
            with self.assertRaises(ValueError):
                world_backup.backup(world, archive)
            with self.assertRaises(ValueError):
                world_backup.backup(world, world / 'nested.zip')

    def test_rejects_tampering_and_traversal(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / 'bad.zip'
            with zipfile.ZipFile(archive, 'w') as z:
                z.writestr(world_backup.MANIFEST, json.dumps({'version': 1, 'files': {'../escape': 'bad'}}))
                z.writestr('world/../escape', b'bad')
            with self.assertRaises(ValueError):
                world_backup.restore(archive, root / 'restored')
            self.assertFalse((root / 'restored').exists())
            self.assertFalse((root / 'escape').exists())
            with zipfile.ZipFile(archive, 'w') as z:
                z.writestr(world_backup.MANIFEST, json.dumps({'version': 1, 'files': {'data': 'wrong'}}))
                z.writestr('world/data', b'changed')
            with self.assertRaises(ValueError):
                world_backup.restore(archive, root / 'restored')
            self.assertFalse((root / 'restored').exists())


if __name__ == '__main__':
    unittest.main()
