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
# stands in for Gradle, which leaves the APK and what it made in the same place; the APK is a real one without an app in it
GRADLEW = r"""@echo off
set OUT=%CHORUS_GRADLE_BUILD_DIR%\app\outputs\apk\release
mkdir "%OUT%" 2>nul
for /f %%c in ('git rev-list --count HEAD') do "%TEST_AAPT2%" link -I "%TEST_ANDROID_JAR%" --manifest AndroidManifest.xml --version-code %%c --version-name 0.1.%%c -o "%OUT%\app-release.apk" || exit /b 1
echo {"variantName":"release","elements":[{"versionCode":1,"outputFile":"app-release.apk"}]}> "%OUT%\output-metadata.json"
"""
MANIFEST = b'<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="garden.vayne.chorus"/>'


def newest(pattern):
    """In the Android SDK, which also has to hold what the scripts look for themselves."""
    sdks = (os.environ.get("ANDROID_HOME"), os.environ.get("ANDROID_SDK_ROOT"),
            os.path.join(os.environ.get("LOCALAPPDATA", ""), "Android", "Sdk"))
    return next((str(found[-1]) for sdk in sdks if sdk and (found := sorted(Path(sdk).glob(pattern)))), None)


AAPT2, ANDROID_JAR = newest("build-tools/*/aapt2.exe"), newest("platforms/*/android.jar")
SDK = Path(AAPT2).parents[2] if AAPT2 else ""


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
        self.write("android/AndroidManifest.xml", MANIFEST)
        self.write("web/package.json")
        shutil.copytree(SCRIPTS.parent / "deploy/linux", root / "deploy/linux")
        self.write(".gitignore", b"/out*/\n/local/\n/pc/\n/gradle/\n/jdk/\n/sent/\ndist/\n")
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
                            "CHORUS_GRADLE_BUILD_DIR": str(self.root / "gradle"),
                            # the lock of this PC lies there: not the real one
                            "LOCALAPPDATA": str(self.root / "local"), "ANDROID_HOME": str(SDK),
                            "TEST_AAPT2": str(AAPT2), "TEST_ANDROID_JAR": str(ANDROID_JAR)}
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
        self.git("config", "status.showUntrackedFiles", "no")  # a setting of the user's own
        self.assertIn("note.txt", self.pack(False, ""))
        self.commit()
        moves = "git -c user.name=T -c user.email=t@example.org -c commit.gpgsign=false commit --allow-empty -qm x"
        self.assertIn("moved from", self.pack(False, "-ServerOnly", setup=BUILDS.replace("DURING", moves)))
        self.assertFalse(self.stamp.exists())

    def test_a_kept_fallback_program_is_packed_by_name(self):
        fallback = self.commit()
        self.pack(True, "-ServerOnly")
        self.assertEqual([], self.bundles())
        kept = self.write("out/fall[back]/chorus-server", self.program.read_bytes())
        shutil.copy(self.stamp, f"{kept}.build-info.json")
        self.git("reset", "-q", "--hard", self.first)
        self.pack(True, "")
        named = "-NoBuild -Server 'out/fall[back]/chorus-server'"
        self.pack(False, named)
        self.pack(True, f"{named} -ServerCommit {fallback}")
        with tarfile.open(next(b for b in self.bundles() if "-server-" in b.name)) as bundle:
            self.assertEqual(kept.read_bytes(), bundle.extractfile("chorus/app/chorus-server").read())

    def publish(self, success, options=""):
        return self.run_script(success, "./scripts/deploy.ps1 -AndroidOnly -Target $PWD/pc " + options)

    @unittest.skipUnless(AAPT2 and ANDROID_JAR, "the Android SDK")
    def test_an_android_app_is_published_as_what_it_is(self):
        self.write("note.txt")
        self.assertIn("uncommitted changes", self.publish(False))
        built = self.commit()
        self.publish(True)
        staged, output = self.root / "pc/app/android", self.root / "gradle/app/outputs/apk/release"
        apk, told = sha256(staged / "chorus.apk"), (staged / "chorus.json").read_bytes()
        stamp = json.loads((staged / "build-info.json").read_text())
        self.assertEqual((built, apk, 2, "0.1.2"),
                         tuple(stamp[name] for name in ("commit", "sha256", "versionCode", "versionName")))

        # a later checkout may publish and pack the older app, as the older app
        self.commit()
        self.publish(True, "-NoBuild")
        self.assertEqual(told, (staged / "chorus.json").read_bytes())
        self.assertIn(f"Android 0.1.2, from {built} sha256 {apk}", self.pack(True, "-AndroidVersion 0.1.2"))
        self.assertIn("expected 0.1.3", self.pack(False, "-NoBuild -AndroidVersion 0.1.3"))

        # what can't be told apart or traced is not published, and nothing staged changes
        fine = (output / "build-info.json").read_text()
        for damage, name, text in (
            ("holds:", "left-over.apk", "x"),
            ("exactly one", "output-metadata.json", '{"variantName":"release","elements":[{"outputFile":"a.apk"},{"outputFile":"b.apk"}]}'),
            ("No stamp", "build-info.json", None),
            ("about another APK", "build-info.json", fine.replace(apk, "0" * 64)),
            ("is it in this checkout", "build-info.json", fine.replace(built, "ab" * 20)),
            ("but its commit", "build-info.json", fine.replace(built, self.first)),
        ):
            with self.subTest(damage):
                path = output / name
                before = path.read_bytes() if path.exists() else None
                path.write_text(text) if text else path.unlink()
                self.assertIn(damage, self.publish(False, "-NoBuild"))
                path.write_bytes(before) if before else path.unlink()
        self.assertEqual((apk, told), (sha256(staged / "chorus.apk"), (staged / "chorus.json").read_bytes()))

        # the version comes from the app, not from the file beside it
        strict = "-NoBuild -AndroidVersion 0.1."
        for field, value in (("version_name", "0.1.3"), ("version_code", 3), ("sha256", True), ("version_name", ["0.1.2"])):
            (staged / "chorus.json").write_text(json.dumps(json.loads(told) | {field: value}))
            self.assertIn(f"{field} in chorus.json", self.pack(False, strict + "2"))
        self.assertIn("expected 0.1.3", self.pack(False, strict + "3"))
        self.assertIn("version_name in chorus.json", self.pack(False))  # without a version too
        (staged / "chorus.json").write_bytes(told)
        (staged / "build-info.json").unlink()
        self.assertIn("no stamp", self.pack(False, strict + "2"))
        # an app from before stamps
        self.assertIn("WARNING: The staged Android app has no stamp", self.pack(True))
        self.pack(True, f"-NoBuild -ApkSha256 {apk.upper()}")
        # the same version, another build
        self.assertIn("expected sha256", self.pack(False, "-NoBuild -ApkSha256 " + "0" * 64))
        for name in ("chorus.json", "chorus.apk"):
            (staged / name).unlink()
            text = self.pack(False, "-NoBuild -ApkSha256 " + apk)
            self.assertIn("No Android update files" if name == "chorus.apk" else "has no chorus.json", text)

    @unittest.skipUnless(AAPT2 and ANDROID_JAR, "the Android SDK")
    def test_an_interrupted_publication_ships_nothing_mixed(self):
        staged = self.root / "pc/app/android"
        everything = lambda folder: {p.name: p.read_bytes() for p in folder.iterdir()}
        self.publish(True)
        (staged / "build-info.json").unlink()  # published before there were stamps
        self.commit()
        self.pack(True, "")
        before = everything(staged)
        self.write("note.txt")
        publish = "./scripts/deploy.ps1 -AndroidOnly -AllowDirty -Target $PWD/pc"
        stops = """function NAME {
          if ("$args" -match 'PATTERN') { throw 'interrupted' }; Microsoft.PowerShell.Management\\NAME @args }
        """
        for pattern in ("chorus.apk", "build-info.json"):
            stop = stops.replace("NAME", "Copy-Item").replace("PATTERN", pattern)
            self.assertIn("interrupted", self.run_script(False, stop + publish))
            self.assertEqual(before, everything(staged))
        self.assertIn("no stamp", self.pack(True))  # the app from before, whole
        # a mixture, as an older deploy.ps1 or a copy by hand could leave it
        mixture = self.root / "pc/app/android.new"
        shutil.copy(mixture / "chorus.apk", staged)
        self.assertIn("sha256 in chorus.json", self.pack(False))
        (staged / "chorus.apk").write_bytes(before["chorus.apk"])
        # between the two renames
        stop = stops.replace("NAME", "Rename-Item").replace("PATTERN", "android.new")
        self.assertIn("interrupted", self.run_script(False, stop + publish))
        self.assertEqual(before, everything(self.root / "pc/app/android.old"))
        self.assertIn("was interrupted", self.pack(False))
        self.run_script(True, publish)
        self.assertEqual(["android"], [p.name for p in (self.root / "pc/app").iterdir()])
        self.assertIn("uncommitted changes", self.pack(False))

    @unittest.skipUnless(AAPT2 and ANDROID_JAR, "the Android SDK")
    def test_a_dirty_android_app_stays_dirty_in_a_clean_checkout(self):
        note = self.write("note.txt")
        self.publish(True, "-AllowDirty")
        note.unlink()
        self.pack(False, "")  # builds a clean program and web app, and stops at the Android app
        for options in ("-NoBuild", "-NoBuild -AndroidVersion 0.1.1"):
            self.assertIn("Android app was built with uncommitted changes", self.pack(False, options))
        self.assertIn("uncommitted changes", self.publish(False, "-NoBuild"))
        self.pack(True, "-NoBuild -AllowDirty -AndroidVersion 0.1.1")

    def test_a_malformed_stamp_is_an_error(self):
        good = {"commit": self.first, "dirty": False, "builtAt": "2027-01-02T03:04:05.0000000Z", "sha256": "a" * 64,
                "versionCode": 3, "versionName": "0.1.3"}
        without = lambda name: {k: v for k, v in good.items() if k != name}
        cases = [(kind, good, True) for kind in ("web", "file", "apk")]
        cases += [("web", without("dirty"), True), ("web", without("sha256"), True), ("file", without("versionCode"), True)]
        cases += [(kind, without(name), False) for kind, name in (
            ("file", "dirty"), ("apk", "dirty"), ("file", "sha256"), ("apk", "versionCode"), ("apk", "versionName"),
            ("web", "commit"), ("web", "builtAt"))]
        cases += [("apk", good | {name: value}, False) for name, value in (
            ("sha256", True), ("sha256", []), ("sha256", ["a" * 64]), ("sha256", "a" * 63), ("sha256", "a" * 64 + "\n"),
            ("commit", True), ("commit", self.first[:8]), ("commit", [self.first]), ("dirty", "false"), ("dirty", 0),
            ("dirty", None), ("builtAt", True), ("versionCode", "3"), ("versionCode", True), ("versionName", ["0.1.3"]))]
        cases += [("web", good | {"dirty": None}, False), ("web", [good], False), ("web", None, False), ("web", "text", False)]
        for n, (_, stamp, _) in enumerate(cases):
            self.write(f"stamps/{n}.json", json.dumps(stamp).encode())
        self.write(f"stamps/{len(cases)}.json", b"{")
        cases.append(("web", "{", False))
        reads = "; ".join(f"try {{ $null = Read-BuildStamp $PWD/stamps/{n}.json {kind}; 'yes' }} catch {{ 'no' }}"
                          for n, (kind, _, _) in enumerate(cases))
        answers = self.run_script(True, ". ./scripts/build-stamp.ps1; " + reads).split()
        self.assertEqual([(c, "yes" if c[2] else "no") for c in cases], list(zip(cases, answers, strict=True)))

        # and through the packer: a stamp that used to equal anything
        self.pack(True, "-AllowDirty")
        self.stamp.write_text(json.dumps(json.loads(self.stamp.read_text()) | {"sha256": True}))
        self.assertIn("Invalid build stamp", self.pack(False, "-NoBuild -AllowDirty"))

    def test_a_stamp_that_cannot_be_removed_stops_the_build(self):
        self.pack(True, "")
        before = self.info.read_bytes(), self.program.read_bytes()
        held = "$h = [IO.File]::Open(\"$PWD/web/dist/build-info.json\", 'Open', 'Read', 'Read'); "
        self.assertNotIn("noise from npm", self.run_script(False, held + "./scripts/pack-linux.ps1 -Out $PWD/out -PcInstall $PWD/pc"))
        self.assertEqual(before, (self.info.read_bytes(), self.program.read_bytes()))

    def test_only_one_pack_or_deploy_at_a_time(self):
        other = ". ./scripts/build-stamp.ps1; $theirs = Lock-Packing; "
        pack = "./scripts/pack-linux.ps1 -Out $PWD/out -PcInstall $PWD/pc"
        for command in (pack, "./scripts/deploy-linux.ps1 -Out $PWD/out"):
            self.assertRegex(self.run_script(False, other + command), r"Another pack or deploy is running .*\(process \d+, 20")
        self.assertEqual([], self.bundles())
        # one that fails lets go, also within the same shell
        self.run_script(True, f"try {{ {pack} -NoBuild }} catch {{ 'refused' }}; {pack}")
        # a deploy that is talking to the server, and another one with a folder of its own
        second = "pwsh -NoProfile -Command \"./scripts/deploy-linux.ps1 -NoBuild -Out $PWD/out2 *>&1\""
        remote = ("function scp { $global:LASTEXITCODE = 0 }; function ssh { if (\"$args\" -match 'chorus-ask') { Write-Host (" + second +
                  ") }; 'up'; $global:LASTEXITCODE = 0 }; ")
        text = self.run_script(True, remote + "./scripts/deploy-linux.ps1 -NoBuild -Out $PWD/out")
        self.assertIn("Another pack or deploy is running", text)
        self.assertIn("== running: up", text)
        self.assertFalse((self.root / "out2").exists())

    @unittest.skipUnless(AAPT2 and ANDROID_JAR, "the Android SDK")
    def test_deploy_with_android_sends_the_app_it_built(self):
        for name, folder in (("pack-linux", "-PcInstall"), ("deploy", "-Target")):  # here, not in the PC install
            (self.root / f"scripts/{name}.ps1").rename(self.root / f"scripts/real-{name}.ps1")
            self.write(f"scripts/{name}.ps1", f"& $PSScriptRoot/real-{name}.ps1 @args {folder} $PWD/pc".encode())
        built = self.commit()
        remote = "function scp { $global:LASTEXITCODE = 0 }; function ssh { 'up'; $global:LASTEXITCODE = 0 }; "
        deploy = remote + "./scripts/deploy-linux.ps1 -Out $PWD/out "
        self.assertIn(f"Android 0.1.2, from {built}", self.run_script(True, deploy + "-Android"))
        # the app somebody else staged meanwhile
        self.assertIn("expected 0.1.1", self.run_script(False, deploy + "-NoBuild -AndroidVersion 0.1.1"))

    def test_deploy_sends_the_bundle_it_packed(self):
        newer = self.write("out/chorus-linux-zzz.tar.gz", b"another checkout's")
        os.utime(newer, (4_000_000_000, 4_000_000_000))
        # the real packer, in this folder
        (self.root / "scripts/pack-linux.ps1").rename(self.root / "scripts/real-pack.ps1")
        self.write("scripts/pack-linux.ps1", b"& $PSScriptRoot/real-pack.ps1 @args -PcInstall $PWD/pc")
        self.write("sent/.keep")
        self.commit()
        remote = ("function scp { Copy-Item $args[1] $PWD/sent; $global:LASTEXITCODE = 0 }\n"
                  "function ssh { \"ssh $args\"; $global:LASTEXITCODE = 0 }\n")
        deploy = "./scripts/deploy-linux.ps1 -Out $PWD/out"
        text = self.run_script(True, remote + deploy + " -Remote nowhere")
        self.assertIn("noise from npm", text)
        sent = [p.name for p in (self.root / "sent").glob("*.tar.gz")]
        self.assertEqual([p.name for p in self.bundles() if p != newer], sent)
        # installed, but nobody answers there
        silent = remote.replace("$global:LASTEXITCODE = 0 }\n", "$global:LASTEXITCODE = [int](\"$args\" -match 'curl') }\n")
        text = self.run_script(False, silent + deploy + " -NoBuild")
        self.assertIn("does not answer", text)
        self.assertNotIn("== running", text)
        self.commit()
        self.assertNotIn("ssh", self.run_script(False, remote + deploy + " -NoBuild").split())


if __name__ == "__main__":
    unittest.main()
