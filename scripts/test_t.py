"""Tests for t.py's choice of tests, buildenv.py's defaults and steps.py's summaries."""

import contextlib
import io
import os
import sys
import tempfile
import unittest
from unittest.mock import patch

import buildenv
import steps
import t

TRACKED = {
    'crates/chorus-server/src/lib.rs',
    'crates/chorus-server/src/search.rs',
    'crates/chorus-server/src/app/sync/tests.rs',
    'crates/chorus-server/tests/api/main.rs',
    'crates/chorus-server/tests/api/search.rs',
    'crates/chorus-server/tests/api/search_scale.rs',
    'crates/chorus-server/tests/api/polls.rs',
    'crates/chorus-server/tests/common/mod.rs',
    'crates/chorus-server/tests/rebuild_log.rs',
    'android/app/src/main/kotlin/x/Chat.kt',
    'android/app/src/test/kotlin/x/ChatEditTest.kt',
    'web/src/lib/a.ts',
}


class SelectTests(unittest.TestCase):
    def test_a_source_file_brings_its_module_and_the_integration_tests_of_its_name(self):
        rust, web, android, scripts, unmapped = t.select(['crates/chorus-server/src/search.rs'], TRACKED)
        self.assertEqual(rust, {('chorus-server', '--lib'): {'search::'},
                                ('chorus-server', 'api'): {'search::', 'search_scale::'}})
        self.assertEqual((web, android, scripts, unmapped), ([], None, False, []))

    def test_module_paths(self):
        for inner, module in (('app/sync/tests.rs', 'app::sync::'), ('seal/op.rs', 'seal::op::'),
                              ('db/mod.rs', 'db::'), ('lib.rs', '')):
            self.assertEqual(t.rust_module(inner), module)

    def test_integration_files(self):
        rust = t.select(['crates/chorus-server/tests/api/polls.rs', 'crates/chorus-server/tests/rebuild_log.rs'], TRACKED)[0]
        self.assertEqual(rust, {('chorus-server', 'api'): {'polls::'}, ('chorus-server', 'rebuild_log'): {''}})
        self.assertEqual(t.select(['crates/chorus-server/tests/api/main.rs'], TRACKED)[0], {('chorus-server', 'api'): {''}})

    def test_what_it_cannot_place_is_said(self):
        paths = ['crates/chorus-server/tests/common/mod.rs', 'Cargo.toml', 'docs/NOTES.md']
        self.assertEqual(t.select(paths, TRACKED)[4], paths[:2])

    def test_clients_and_scripts(self):
        _, web, android, scripts, _ = t.select(['web/src/lib/a.ts', 'android/app/src/main/kotlin/x/Chat.kt', 'scripts/t.py'], TRACKED)
        self.assertEqual((web, android, scripts), (['src/lib/a.ts'], ['ChatEditTest'], True))

    LIB = {'target': ('chorus-core', ('--lib',)), 'exe': 'core.exe'}
    SUITE = {'target': ('chorus-core', ('--test', 'suite')), 'exe': 'suite.exe'}
    MAIN = {'target': ('chorus-server', ('--bin', 'chorus-server')), 'exe': 'main.exe'}

    def test_whole_target_beats_a_filter_and_timing_tests_stay_out(self):
        (binary, args), = t.rust_runs({('chorus-core', 'suite'): {'', 'identity::'}}, [self.LIB, self.SUITE])
        self.assertIs(binary, self.SUITE)
        self.assertEqual(args[0], '--skip')
        self.assertIn('preview_conditional_budget', args)

    def test_a_timing_test_runs_when_named(self):
        (_, args), = t.rust_runs({('chorus-core', 'suite'): {'preview_conditional_budget'}}, [self.SUITE])
        self.assertEqual(args.count('preview_conditional_budget'), 1)

    def test_only_the_binaries_asked_for_run(self):
        rust = {('chorus-core', '--lib'): {'op::'}, ('chorus-server', '--bins'): {''}}
        self.assertEqual([b['exe'] for b, _ in t.rust_runs(rust, [self.LIB, self.SUITE, self.MAIN])], ['core.exe', 'main.exe'])

    def test_a_build_never_names_one_crate(self):
        # `-p` selects other features, and Cargo then compiles every dependency a second time for them
        cmd = t.rust_build({('chorus-server', '--lib'): {'search::'}, ('chorus-server', 'api'): {''}})
        self.assertNotIn('-p', cmd)
        self.assertEqual(cmd[-3:], ['--lib', '--test', 'api'])


class NameTests(unittest.TestCase):
    SOURCE = '#[test]\nfn finds_words() {}\nmod nested {\n    #[tokio::test(flavor = "x")]\n    async fn waits() {}\n}\nproptest! {\n    fn holds(\n        n in 0..4u8) {}\n}\n'

    def test_names(self):
        for name, found in (('finds', True), ('search::', True), ('search::finds_words', True), ('nested::waits', True),
                            ('holds', True), ('other::finds', False), ('absent', False), ('sear', True)):
            with self.subTest(name=name):
                self.assertEqual(t.names_a_test(name, 'search::', self.SOURCE), found)


class MainTests(unittest.TestCase):
    def test_client_sources_select_scans(self):
        for path in ('web/src/lib/a.ts', 'android/app/src/main/kotlin/x/Chat.kt', 'android/core-bridge/src/main/X.kt'):
            with self.subTest(path=path):
                self.assertEqual(t.select([path], TRACKED)[0], {
                    ('chorus-server', 'guards'): {''},
                    ('chorus-server', 'access_choke_point'): {''},
                    ('chorus-server', 'sync'): {'version_gate::relationship_warning_ownership::'},
                })

    def test_a_change_in_rust_and_android_lists_both(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = t.main(['--list', 'crates/chorus-core/src/perms.rs',
                           'android/app/src/main/kotlin/garden/vayne/chorus/data/ChannelPermissions.kt'])
        self.assertEqual(code, 0)
        self.assertIn('chorus-core --lib perms::', out.getvalue())
        self.assertIn('*.ChannelPermissionsTest', out.getvalue())


class StepTests(unittest.TestCase):
    def test_failures_are_kept_and_passes_are_not(self):
        out = 'test a ... ok\ntest a_failed_scrub ... ok\ntest b ... FAILED\n\nthread \'b\' panicked at x.rs:1:1:\nboom\n'
        lines = steps.failure_lines(out)
        self.assertIn('boom', lines)
        self.assertFalse([line for line in lines if line.endswith('ok')])

    def test_a_failure_without_a_known_shape_shows_the_tail(self):
        self.assertEqual(steps.failure_lines('one\ntwo'), ['one', 'two'])

    def test_counts(self):
        self.assertEqual(steps.passed_count('test result: ok. 3 passed; 0 failed\ntest result: ok. 4 passed; 0 failed'), 7)
        self.assertEqual(steps.passed_count('      Tests  2798 passed | 3 skipped (2801)'), 2798)
        self.assertEqual(steps.passed_count('      Tests  1 failed | 8 passed (9)'), 8)
        self.assertIsNone(steps.passed_count('Finished'))

    def test_execute_reports_the_code_and_keeps_the_log(self):
        with tempfile.TemporaryDirectory() as folder:
            log = os.path.join(folder, 'x.log')
            code, output, _ = steps.execute([sys.executable, '-c', 'print("▶ hi"); raise SystemExit(3)'], folder,
                                            env={'PYTHONIOENCODING': 'utf-8'}, log=log)
            self.assertEqual((code, output), (3, '▶ hi\n'))
            with open(log, encoding='utf-8') as f:
                self.assertIn('exit 3', f.read())


class BuildEnvTests(unittest.TestCase):
    def test_each_checkout_has_its_own_target_and_a_set_value_wins(self):
        with tempfile.TemporaryDirectory() as roomy, patch.object(buildenv.os, 'name', 'nt'):
            one = buildenv.defaults({}, root='/a/chorus', roomy=roomy)
            two = buildenv.defaults({}, root='/b/chorus', roomy=roomy)
            self.assertNotEqual(one['CARGO_TARGET_DIR'], two['CARGO_TARGET_DIR'])
            self.assertNotIn('CARGO_TARGET_DIR', buildenv.defaults({'CARGO_TARGET_DIR': 'mine'}, roomy=roomy))

    def test_nothing_is_set_on_another_machine(self):
        self.assertEqual(buildenv.defaults({}, roomy='/no/such/folder'), {})

    def test_only_old_test_databases_are_swept(self):
        with tempfile.TemporaryDirectory() as target:
            for name in ('purge-stores-0123456789abcdef', 'notes', 'held-0123456789abcdef'):
                os.makedirs(os.path.join(target, 'tmp', name, 'data'))
                os.utime(os.path.join(target, 'tmp', name), (0, 0))
            os.utime(os.path.join(target, 'tmp', 'held-0123456789abcdef'))  # a run may still use it
            self.assertEqual(buildenv.sweep_test_data(target), 1)
            self.assertEqual(sorted(os.listdir(os.path.join(target, 'tmp'))), ['held-0123456789abcdef', 'notes'])
            self.assertEqual(buildenv.sweep_test_data(os.path.join(target, 'none')), 0)

    def test_a_checkout_has_its_own_temp_folder_without_old_leftovers(self):
        with tempfile.TemporaryDirectory() as target:
            for name in ('old', 'new'):
                os.makedirs(os.path.join(target, 'temp', name))
            os.utime(os.path.join(target, 'temp', 'old'), (0, 0))
            self.assertEqual(buildenv.own_temp(target), os.path.join(target, 'temp'))
            self.assertEqual(os.listdir(os.path.join(target, 'temp')), ['new'])


if __name__ == '__main__':
    unittest.main()
