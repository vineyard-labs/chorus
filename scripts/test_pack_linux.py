"""Exercise the Linux packer with disposable inputs and no Docker or network."""

import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


@unittest.skipUnless(shutil.which("pwsh") and shutil.which("tar.exe"), "Windows pack tools")
class PackLinux(unittest.TestCase):
    def test_web_provenance(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scripts = root / "scripts"
            scripts.mkdir()
            shutil.copy(Path(__file__).with_name("pack-linux.ps1"), scripts)
            (scripts / "build-web-core.ps1").touch()
            shutil.copytree(Path(__file__).resolve().parents[1] / "deploy/linux", root / "deploy/linux")
            dist = root / "web/dist"
            dist.mkdir(parents=True)
            (dist / "index.html").touch()
            binary = root / "out/target/x86_64-unknown-linux-musl/release/chorus-server"
            binary.parent.mkdir(parents=True)
            binary.touch()

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

            def pack(success, options="-NoBuild"):
                command = ("function npm { $global:LASTEXITCODE = 0 }; "
                           "function wsl.exe { $global:LASTEXITCODE = 0 }; "
                           "./scripts/pack-linux.ps1 -Out $PWD/out -PcInstall $PWD/pc " + options)
                result = subprocess.run(["pwsh", "-NoProfile", "-Command", command], cwd=root,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                self.assertEqual(success, result.returncode == 0, result.stdout)
                return result.stdout

            git("init")
            def commit():
                git("-c", "user.name=Test", "-c", "user.email=test@example.org",
                    "commit", "--allow-empty", "-m", "test")
                return git("rev-parse", "HEAD")

            first = commit()
            self.assertIn("Missing", pack(False))
            self.assertIn(first, pack(True, "-NoBuild -WebCommit " + first[:8]))
            self.assertIn(first, pack(True, ""))
            info = json.loads((dist / "build-info.json").read_text())
            self.assertEqual(first, info["commit"])
            self.assertTrue(info["builtAt"])
            pack(True)
            second = commit()
            self.assertIn(first, pack(False))
            pack(False, "-NoBuild -WebCommit " + second)
            pack(True, "-NoBuild -WebCommit " + first[:8])
