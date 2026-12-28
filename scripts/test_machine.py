"""Tests for machine.py's places and limits, and for passes.py's note of what verify.py last passed."""

import ctypes
import os
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import machine
import passes

HOLD = 'import sys, machine\nwith machine.place(**{sys.argv[2]: True} if sys.argv[2] else {}, folder=sys.argv[1]):\n    print("in", flush=True)\n    sys.stdin.read()\n'


@unittest.skipUnless(os.name == 'nt', 'places are held on the owner\'s Windows PC only')
class PlaceTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = os.path.join(folder.name, 'locks')
        self.children = []
        self.addCleanup(lambda: [self.leave(c) for c in self.children])

    def enter(self, kind=''):
        env = {k: v for k, v in os.environ.items() if k != machine.HELD}
        child = subprocess.Popen([sys.executable, '-c', HOLD, self.folder, kind], cwd=os.path.dirname(machine.__file__),
                                 env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.children.append(child)
        return child

    def leave(self, child, kill=False):
        if child.poll() is None:
            child.kill() if kill else child.stdin.close()
            child.wait(20)
        child.stdout.close()
        if not child.stdin.closed:
            child.stdin.close()
        self.children = [c for c in self.children if c is not child]

    def test_a_run_too_many_waits_and_a_killed_one_leaves_no_lock(self):
        inside = [self.enter() for _ in range(machine.SLOTS)]
        for child in inside:
            self.assertEqual(child.stdout.readline(), 'in\n')
        late = self.enter()
        self.assertIn('waiting for a place', late.stdout.readline())
        self.leave(inside[0], kill=True)
        self.assertIn('waited', late.stdout.readline())
        self.assertEqual(late.stdout.readline(), 'in\n')

    def test_what_a_killed_run_started_ends_with_it_and_a_finished_ones_daemon_stays(self):
        code = HOLD.replace('    print("in"', '    import subprocess\n    child = subprocess.Popen([sys.executable, "-c", '
                            '"import time; time.sleep(30)"], stdout=subprocess.DEVNULL)\n    print(child.pid, flush=True)\n    print("in"')
        for kill in (True, False):
            with self.subTest(kill=kill), patch(f'{__name__}.HOLD', code):
                run = self.enter()
                pid = int(run.stdout.readline())
                kernel = ctypes.WinDLL('kernel32')
                kernel.OpenProcess.restype = ctypes.c_void_p
                child = ctypes.c_void_p(kernel.OpenProcess(0x100001, False, pid))  # SYNCHRONIZE | PROCESS_TERMINATE
                self.assertEqual(run.stdout.readline(), 'in\n')
                self.leave(run, kill=kill)
                self.assertEqual(kernel.WaitForSingleObject(child, 5000 if kill else 500) == 0, kill)
                kernel.TerminateProcess(child, 0)
                kernel.CloseHandle(child)

    def test_a_second_gate_waits_while_an_edit_loop_does_not(self):
        gate = self.enter('gate')
        self.assertEqual(gate.stdout.readline(), 'in\n')
        second = self.enter('gate')
        self.assertIn('waiting for the other gate', second.stdout.readline())
        self.assertEqual(self.enter().stdout.readline(), 'in\n')

    def test_the_timed_run_has_the_machine_to_itself(self):
        loop = self.enter()
        self.assertEqual(loop.stdout.readline(), 'in\n')
        timed = self.enter('alone')
        self.assertIn('waiting for the whole machine', timed.stdout.readline())
        late = self.enter()  # comes after the timed run, so it does not overtake it
        self.assertIn('waiting for a place', late.stdout.readline())
        self.leave(loop)
        self.assertIn('waited', timed.stdout.readline())
        self.assertEqual(timed.stdout.readline(), 'in\n')
        time.sleep(1.5 * machine.POLL_SECONDS)
        self.leave(timed)
        self.assertIn('waited', late.stdout.readline())

    def test_a_run_counts_the_memory_that_one_just_begun_will_use(self):
        first = self.enter()
        self.assertEqual(first.stdout.readline(), 'in\n')
        with patch.dict(os.environ), patch.object(machine, 'free_commit_gb', return_value=100.0) as free:
            for name in (machine.HELD, *machine.limits(1, {})):  # this test may itself run in a gate's place
                os.environ.pop(name, None)
            slot = os.path.join(self.folder, 'slot-0.lock')
            (claimed, age), = machine._claims([slot])
            self.assertGreaterEqual(claimed, 1)
            self.assertLess(age, 60)
            free.return_value = (claimed + 2) * machine.GB_PER_JOB
            with machine.place(folder=self.folder) as threads:
                self.assertEqual(threads, 2)
                self.assertEqual(os.environ['CARGO_BUILD_JOBS'], '2')

    def test_a_long_run_takes_its_share_again_when_memory_comes_free(self):
        with patch.dict(os.environ), patch.object(machine, 'free_commit_gb', return_value=5.0) as free:
            for name in (machine.HELD, *machine.limits(1, {})):
                os.environ.pop(name, None)
            os.environ['RUST_TEST_THREADS'] = '3'  # set by the shell, so it stays
            with machine.place(folder=self.folder) as threads:
                self.assertEqual(threads, 2)
                free.return_value = 100.0
                self.assertEqual(machine.take_share(), machine.THREADS_ALONE)
                self.assertEqual(os.environ['CARGO_BUILD_JOBS'], str(machine.THREADS_ALONE))
                self.assertEqual(os.environ['RUST_TEST_THREADS'], '3')
                (claimed, _), = machine._claims([os.path.join(self.folder, 'slot-0.lock')])
                self.assertEqual(claimed, machine.THREADS_ALONE)
            self.assertIsNone(machine.take_share())

    def test_what_a_holder_starts_does_not_wait_for_it(self):
        with patch.dict(os.environ, {machine.HELD: '1'}), machine.place(alone=True, folder=self.folder) as threads:
            self.assertIsNone(threads)
        self.assertFalse(os.path.exists(self.folder))


class LimitTests(unittest.TestCase):
    def test_a_run_gives_way_to_others_and_to_a_full_memory(self):
        self.assertEqual(machine.threads_for(0, 40), machine.THREADS_ALONE)
        self.assertEqual(machine.threads_for(1, 40), machine.THREADS_SHARED)
        self.assertEqual(machine.threads_for(0, 6), 2)
        self.assertEqual(machine.threads_for(2, 0.1), 1)

    def test_a_limit_the_shell_set_wins(self):
        wanted = machine.limits(3, {'CARGO_BUILD_JOBS': '2'})
        self.assertNotIn('CARGO_BUILD_JOBS', wanted)
        self.assertEqual(wanted['RUST_TEST_THREADS'], '3')


class PassTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.root = folder.name
        root = patch.object(passes, 'ROOT', folder.name)
        root.start()
        self.addCleanup(root.stop)
        self.git('init', '-q')
        self.write('a.txt', 'one')
        self.commit()

    def git(self, *args):
        subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', *args], cwd=self.root,
                       check=True, capture_output=True)

    def write(self, name, text):
        with open(os.path.join(self.root, name), 'w', encoding='utf-8') as f:
            f.write(text)

    def commit(self):
        self.git('add', '-A')
        self.git('commit', '-qm', 'x')

    def test_only_what_came_after_the_pass_counts(self):
        self.assertIsNone(passes.changed_since(passes.snapshot()))
        self.write('new.txt', 'not committed yet')
        passes.record(passes.snapshot())
        self.commit()
        self.assertEqual(passes.changed_since(passes.snapshot()), [])
        self.write('a.txt', 'two')
        self.write('b.txt', 'untracked')
        os.remove(os.path.join(self.root, 'new.txt'))
        self.assertEqual(passes.changed_since(passes.snapshot()), ['a.txt', 'b.txt', 'new.txt'])

    def test_a_lost_pass_is_no_pass(self):
        passes.record('0' * 40)
        self.assertIsNone(passes.changed_since(passes.snapshot()))

    def test_the_reminder_counts_commits(self):
        self.assertIn('not passed', passes.reminder())
        passes.record(passes.snapshot())
        self.assertIn('0 of', passes.reminder())
        for n in range(passes.DUE_COMMITS):
            self.write('a.txt', str(n))
            self.commit()
        self.assertIn('now', passes.reminder())


if __name__ == '__main__':
    unittest.main()
