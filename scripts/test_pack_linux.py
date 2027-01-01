"""Exercise the Linux packer, the deploy script around it and the Android staging with disposable inputs: no Docker,
no Gradle, no network."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
PROGRAM = "out/target/x86_64-unknown-linux-musl/release/chorus-server"
# what stands in for npm, and for Docker under WSL: each build writes other bytes
BUILDS = """
function npm {
  New-Item -ItemType Directory -Force dist | Out-Null
  Set-Content dist/index.html '<script src="/assets/app-AbC_1-x.js"></script>'
  'noise from npm'; $global:LASTEXITCODE = 0
}
function wsl.exe { Set-Content $PWD/PROGRAM ([guid]::NewGuid()); DURING; $global:LASTEXITCODE = 0 }
""".replace("PROGRAM", PROGRAM)
# stands in for Gradle; the real one leaves the APK at the same place
GRADLEW = r"""@echo off
mkdir "%CHORUS_GRADLE_BUILD_DIR%\app\outputs\apk\release" 2>nul
echo %RANDOM%%RANDOM%> "%CHORUS_GRADLE_BUILD_DIR%\app\outputs\apk\release\app-release.apk"
"""


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


@unittest.skipUnless(shutil.which("pwsh") and shutil.which("tar.exe"), "Windows pack tools")
class PackLinux(unittest.TestCase):
    def setUp(self):
        self.root = root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        for name in ("pack-linux.ps1", "deploy-linux.ps1", "deploy.ps1", "build-stamp.ps1", "ask-linux-bundle.sh"):
            self.write("scripts/" + name, (SCRIPTS / name).read_bytes())
        self.write("scripts/build-web-core.ps1")
        self.write("scripts/build-android-core.ps1")
        self.write("android/gradlew.bat", GRADLEW.replace("\n", "\r\n").encode())
        self.write("web/package.json")
        shutil.copytree(SCRIPTS.parent / "deploy/linux", root / "deploy/linux")
        self.write(".gitignore", b"/out/\n/pc/\n/gradle/\n/jdk/\n/sent/\ndist/\n")
        self.write("jdk/bin/java.exe")
        self.program = self.write(PROGRAM, b"from before stamps")
        self.stamp = Path(f"{self.program}.build-info.json")
        self.info = root / "web/dist/build-info.json"
        self.git("init")
        self.first = self.commit()

    def write(self, name, data=b""):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True, stderr=subprocess.DEVNULL).strip()

    def commit(self):
        self.git("add", "-A")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.org", "-c", "commit.gpgsign=false",
                 "commit", "--allow-empty", "-m", "test")
        return self.git("rev-parse", "HEAD")

    def run_script(self, success, command, setup=BUILDS.replace("DURING", "")):
        env = os.environ | {"JAVA_HOME": str(self.root / "jdk"), "GRADLE_USER_HOME": str(self.root / "gradle/home"),
                            "CHORUS_GRADLE_BUILD_DIR": str(self.root / "gradle")}
        result = subprocess.run(["pwsh", "-NoProfile", "-Command", "$PSStyle.OutputRendering = 'PlainText'\n" + setup + command],
                                cwd=self.root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.assertEqual(success, result.returncode == 0, result.stdout)
        return " ".join(result.stdout.replace("|", " ").split())  # PowerShell wraps its errors

    def pack(self, success, options="-NoBuild", **kwargs):
        return self.run_script(success, "./scripts/pack-linux.ps1 -Out $PWD/out -PcInstall $PWD/pc " + options, **kwargs)

    def bundles(self):
        return sorted((self.root / "out").glob("*.tar.gz"))

    def test_a_build_is_stamped_and_only_its_own_commit_packs_it(self):
        self.assertIn("app-AbC_1-x.js", self.pack(True, ""))
        for path in (self.info, self.stamp):
            stamp = json.loads(path.read_text())
            self.assertEqual((self.first, False), (stamp["commit"], stamp["dirty"]))
            self.assertTrue(stamp["builtAt"])
        self.assertEqual(sha256(self.program), stamp["sha256"])
        self.assertIn(stamp["sha256"], self.pack(True))
        with tarfile.open(self.bundles()[0]) as bundle:
            packed = bundle.extractfile("chorus/app/chorus-server.build-info.json").read()
        self.assertEqual(self.stamp.read_bytes(), packed)

        second = self.commit()
        self.assertIn("web bundle is from the wrong commit", self.pack(False))
        both = f"-NoBuild -WebCommit {self.first[:8]} -ServerCommit "
        self.assertIn("Linux program is from the wrong commit", self.pack(False, both[: -len("-ServerCommit ")]))
        self.pack(False, both + second)
        self.pack(True, both + self.first[:8])
        self.assertTrue([b for b in self.bundles() if b.name.endswith(f"-server-{self.first[:8]}.tar.gz")])

        # another program where the stamped one was, whatever commit is named
        self.program.write_bytes(b"built by hand")
        self.assertIn("sha256 differs", self.pack(False, both + self.first))

    def test_without_a_stamp_the_commit_must_be_named(self):
        self.write("web/dist/index.html", b'<script src="/assets/app-Old1.js"></script>')
        self.assertIn("Missing", self.pack(False))
        web = "-NoBuild -WebCommit " + self.first[:8]
        self.assertIn("specify -ServerCommit", self.pack(False, web))
        text = self.pack(True, web + " -ServerCommit " + self.first[:8])
        for evidence in ("No stamp for the web bundle", "app-Old1.js", "No stamp for the Linux program", sha256(self.program)):
            self.assertIn(evidence, text)
        self.assertIn("use them with -NoBuild", self.pack(False, "-ServerCommit " + self.first))

    def test_a_dirty_or_moving_checkout_is_not_stamped(self):
        self.write("note.txt")
        self.assertIn("note.txt", self.pack(False, ""))
        self.assertFalse(self.stamp.exists() or self.info.exists())
        self.pack(True, "-AllowDirty")
        self.assertTrue(json.loads(self.stamp.read_text())["dirty"])
        self.assertIn("uncommitted changes", self.pack(False))
        self.pack(True, "-NoBuild -AllowDirty")
        self.commit()
        moves = "git -c user.name=T -c user.email=t@example.org -c commit.gpgsign=false commit --allow-empty -qm x"
        self.assertIn("moved from", self.pack(False, "-ServerOnly", setup=BUILDS.replace("DURING", moves)))
        self.assertFalse(self.stamp.exists())

    def test_a_kept_fallback_program_is_packed_by_name(self):
        fallback = self.commit()
        self.pack(True, "-ServerOnly")
        self.assertEqual([], self.bundles())
        kept = self.write("out/fallback/chorus-server", self.program.read_bytes())
        shutil.copy(self.stamp, f"{kept}.build-info.json")
        self.git("reset", "-q", "--hard", self.first)
        self.pack(True, "")
        named = "-NoBuild -Server out/fallback/chorus-server"
        self.pack(False, named)
        self.pack(True, f"{named} -ServerCommit {fallback}")
        with tarfile.open(next(b for b in self.bundles() if "-server-" in b.name)) as bundle:
            self.assertEqual(kept.read_bytes(), bundle.extractfile("chorus/app/chorus-server").read())

    def test_the_staged_android_app_is_named_and_checked(self):
        publish = "./scripts/deploy.ps1 -AndroidOnly -Target $PWD/pc"
        self.write("note.txt")
        self.assertIn("uncommitted changes", self.run_script(False, publish))
        built = self.commit()
        self.run_script(True, publish)
        staged = self.root / "pc/app/android"
        apk = sha256(staged / "chorus.apk")
        stamp = json.loads((staged / "build-info.json").read_text())
        self.assertEqual((built, apk), (stamp["commit"], stamp["sha256"]))
        # published again later, it is still the app it was
        self.commit()
        self.run_script(True, publish + " -NoBuild")
        self.assertEqual("0.1.2", json.loads((staged / "chorus.json").read_text())["version_name"])

        text = self.pack(True, "-AndroidVersion 0.1.2")
        self.assertIn(f"Android 0.1.2, from {built} sha256 {apk}", text)
        self.assertIn("expected 0.1.3", self.pack(False, "-NoBuild -AndroidVersion 0.1.3"))
        (staged / "chorus.apk").write_bytes(b"another app")
        self.assertIn("about another APK", self.pack(True))
        self.assertIn("about another APK", self.pack(False, "-NoBuild -AndroidVersion 0.1.2"))

    def test_deploy_sends_the_bundle_it_packed(self):
        newer = self.write("out/chorus-linux-zzz.tar.gz", b"another checkout's")
        os.utime(newer, (4_000_000_000, 4_000_000_000))
        # the real packer, in this folder
        (self.root / "scripts/pack-linux.ps1").rename(self.root / "scripts/real-pack.ps1")
        self.write("scripts/pack-linux.ps1", b"& $PSScriptRoot/real-pack.ps1 @args -Out $PWD/out -PcInstall $PWD/pc")
        self.write("sent/.keep")
        self.commit()
        remote = ("function scp { Copy-Item $args[1] $PWD/sent; $global:LASTEXITCODE = 0 }\n"
                  "function ssh { \"ssh $args\"; $global:LASTEXITCODE = 0 }\n")
        text = self.run_script(True, remote + "./scripts/deploy-linux.ps1 -Remote nowhere")
        self.assertIn("noise from npm", text)
        sent = [p.name for p in (self.root / "sent").glob("*.tar.gz")]
        self.assertEqual([p.name for p in self.bundles() if p != newer], sent)
        self.commit()
        self.assertNotIn("ssh", self.run_script(False, remote + "./scripts/deploy-linux.ps1 -NoBuild").split())


if __name__ == "__main__":
    unittest.main()
