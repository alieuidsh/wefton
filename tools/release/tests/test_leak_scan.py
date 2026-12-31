import pathlib
import re
import unittest

from release_fixture import Repository, invoke, leak_scan

TOOL = pathlib.Path(__file__).resolve().parents[1] / 'leak_scan.py'


class ScanTests(Repository):
    def test_clean_and_untracked(self):
        self.track('clean.txt', b'hello\n')
        (self.root / 'untracked').write_text('seat-word-' + '42')
        self.assertEqual(self.scan().returncode, 0)

    def test_findings_are_locations_not_values(self):
        self.track('seed.txt', b'clean\nseat-word-' + b'42\n')
        result = self.scan()
        self.assertEqual(result.returncode, 1)
        self.assertIn('seed.txt:2', result.stdout)
        self.assertNotIn('seat-word-' + '42', result.stdout)

    def test_binary_and_multiple_families(self):
        self.track('sample.bin', b'\x00/home/' + b'alice/private\n')
        self.track('credential.txt', b'password = "' + b'aB9x' * 6 + b'"\n')
        result = self.scan()
        self.assertEqual(result.returncode, 1)
        self.assertIn('sample.bin:1', result.stdout)
        self.assertIn('credential.txt:1', result.stdout)

    def test_packaged_binary_allow_is_exact_and_real_hit_remains(self):
        import re
        allowed = b'unavailablerunner.' + b'local'
        real = b'actual-office.' + b'local'
        patterns = {'private-host': re.compile(rb'\b[a-z-]+\.local\b')}
        known = leak_scan.load_allow()
        self.assertEqual(list(leak_scan.content_matches(patterns, allowed, 'wefton', known)), [])
        self.assertEqual(list(leak_scan.content_matches(patterns, real, 'wefton', known)), [(1, 'private-host')])

    def test_credential_shapes(self):
        value = b'aB9x' * 8
        seeds = {
            'json': b'{"to' + b'ken": "' + value + b'"}',
            'unquoted': b'api_' + b'key=' + value,
            'github_pat': b'github_' + b'pat_' + value,
            'github_ghp': b'gh' + b'p_' + value,
            'github_gho': b'gh' + b'o_' + value,
            'aws_akia': b'AK' + b'IA' + b'1234567890ABCDEF',
            'aws_asia': b'AS' + b'IA' + b'1234567890ABCDEF',
            'slack': b'xo' + b'xb-' + value,
            'openai': b's' + b'k-' + value,
            'anthropic': b's' + b'k-ant-' + value,
            'pem': b'-----BEGIN ' + b'PRIVATE KEY-----',
            'bearer': b'Author' + b'ization: Bearer ' + value,
        }
        # One independent tracked file and one location assertion per shape.
        for name, seed in seeds.items():
            (self.root / name).write_bytes(seed + b'\n')
        self.git('add', '--', *seeds)
        result = self.scan()
        self.assertEqual(result.returncode, 1)
        for name, seed in seeds.items():
            with self.subTest(shape=name):
                self.assertIn(f'{name}:1:', result.stdout)
                self.assertNotIn(seed.decode(), result.stdout + result.stderr)
                self.assertNotIn(value.decode(), result.stdout + result.stderr)

    def test_scan_from_subdirectory(self):
        self.track('elsewhere.txt', b'seat-word-' + b'42')
        (self.root / 'sub').mkdir()
        result = invoke(leak_scan, '--root', self.root / 'sub')
        self.assertEqual(result.returncode, 1)
        self.assertIn('elsewhere.txt:1:', result.stdout)

    def test_sensitive_filename_is_redacted(self):
        name = 'seat-word-' + '42-notes.txt'
        self.track(name, b'clean')
        result = self.scan()
        self.assertEqual(result.returncode, 1)
        self.assertIn(':path: seat', result.stdout)
        self.assertNotIn(name, result.stdout + result.stderr)

    def test_field_access_and_real_host(self):
        self.track('code.rs', b's.local; self.local; !item.local\nlocal: item.local,\nsettings.local.md\n')
        self.assertEqual(self.scan().returncode, 0)
        self.track('code.rs', b'connect to server.' + b'local\n')
        self.assertEqual(self.scan().returncode, 1)

    def check_hosts(self, name, data, lines):
        self.track(name, data)
        result = self.scan()
        self.assertEqual(result.returncode, int(bool(lines)), result.stdout + result.stderr)
        self.assertEqual(result.stderr, '')
        self.assertEqual(result.stdout.splitlines(), [
            *(f'{name}:{line}: private-host' for line in lines),
            f'掃描完成 / Scan complete: {len(lines)} findings',
        ])

    def test_pmg37_source(self):
        name = 'tools/release/tests/test_leak_scan.py'
        self.check_hosts(name, pathlib.Path(__file__).read_bytes(), [])
        self.check_hosts(name, b'ssh build.' + b'corp, then\n', [1])

    def test_pmg37_dotted_names(self):
        suffix = b'lab.' + b'local'
        self.check_hosts('prose.txt', b'\r\n'.join([
            b'ssh build-1.' + suffix + b', then',
            b'ssh build.' + suffix + b', then',
            b'build-1.' + suffix + b'; then',
            b'host is build.' + suffix + b'.',
            b'ssh build.' + suffix,
            b'ssh build-1.' + suffix + b'.example.org, then',
        ]), [1, 2, 3, 4, 5])

    def test_pmg37_fields(self):
        field = b'.' + b'local,'
        self.check_hosts('code.rs', b'\n'.join([
            b'local: input' + field,
            b'item' + field,
        ]), [])
        self.check_hosts('code.rs', b'\n'.join([
            b'ssh input2' + field + b' then',
            b'build-1' + field + b' then',
            b'local: build-1' + field + b' then',
        ]), [1, 2, 3])

    def test_pmg37_whitespace(self):
        samples = [b'ssh build.' + suffix + b',' + tail
                   for suffix in (b'corp', b'internal', b'local')
                   for tail in (b' then', b'\tthen', b'', b'\xc2\xa0then')]
        self.check_hosts('prose.txt', b'\n'.join(samples + [b'build.corp.example.org']),
                         range(1, len(samples) + 1))

    def test_private_host_prose_punctuation_is_finding(self):
        samples = [
            b'ssh build.' + b'corp, then',
            b'host is db.' + b'internal.',
            b'note db.' + b'internal; then',
            b'ssh build.' + b'local, then',
            b'host is db.' + b'local.',
            b'at server.' + b'local; then',
            b'build-1.' + b'local, then',
        ]
        self.check_hosts('prose.txt', b'\n'.join(samples) + b'\n', range(1, len(samples) + 1))

    def test_private_host_guards_stay_clean(self):
        self.track('guards.txt', b's.local\nself.local\nsettings.local.md\ndb.internal.example.org\n')
        self.assertEqual(self.scan().returncode, 0)

    def test_denylist_does_not_match_itself(self):
        self.track('denylist.json', (TOOL.parent / 'denylist.json').read_bytes())
        self.assertEqual(self.scan().returncode, 0)

    def test_missing_tracked_file_fails_closed(self):
        self.track('gone', b'ok')
        (self.root / 'gone').unlink()
        self.assertNotEqual(self.scan().returncode, 0)


class PackagedBinaryTests(Repository):
    """scan-paths mode: the same line-local rules as the tracked tree, so
    a real leak beside other text still counts; our own known whole
    texts are listed exactly in allow.json instead."""

    monster = (b'antigravitycopilotcodexbin.' + b'local'
               + b'/bin.npm-global/bin')
    host = b'stagehost.' + b'internal'
    address = b'10.20.' + b'30.40'
    home = b'/home/' + b'planteduser'

    # Ten real leaks in the surroundings real code has: URLs, a shell
    # command, an address, JSON, an error string, a path, home folders,
    # and a credential. Every sample is built from parts, so this file
    # itself stays clean (see test_pmg37_source).
    planted = [
        ('private-host', b'https://secret-box.' + b'internal/api'),
        ('private-host', b'http://db.' + b'corp:8443/v1'),
        ('private-host', b'ssh build-1.' + b'local, then'),
        ('private-host', b'alice@mail.' + b'internal'),
        ('private-host', b'{"host":"office.' + b'corp"}'),
        ('private-host', b'cannot reach db.' + b'internal; retrying'),
        ('private-host', b'build.' + b'internal/release'),
        ('linux-user-path', b'backup in /home/' + b'realuser/docs'),
        ('linux-user-path', b'key file /home/' + b'agent2/secret'),
        ('credential', b'password = "' + b'aB9x' * 6 + b'"'),
    ]
    # Words of ours glued onto the first binary sample without a gap:
    # neighbouring literals never blind the scanner.
    our_prefix = b'session-run-contexts'

    def stage(self, files):
        folder = self.base / 'stage'
        folder.mkdir()
        for name, data in files.items():
            (folder / name).write_bytes(data)
        return folder

    def scan_stage(self, folder, *names, strings_lists=()):
        args = ['--root', self.root, '--scan-paths',
                *(str(folder / name) for name in names)]
        if strings_lists:
            args += ['--strings-lists', *strings_lists]
        return invoke(leak_scan, *args)

    # Our own known whole texts, exactly as captured from the release
    # binaries (no-browser and browser): neighbouring literals that read
    # as one run. Built from parts, so this file itself stays clean.
    our_host_joint = (b'ready_failedcopyingleases--project.' + b'local'
                      + b'/share/weftonretention_time_out_of_range')
    our_host_joint_browser = (b'startup-model-gateway failed projectleases.'
                              + b'local' + b'/share/weftonhand-over')
    our_internal_joint = (b'No reviewed download is available.'
                          + b'internal error: entered unreachable code')
    our_leases_joint = (b'startup leases.' + b'local'
                        + b'/share/weftonhand-over')
    our_path_joint = (b'copilot/var/lib/wefton-statelinux/home/'
                      + b'agentcommunitypicodexagent-state'
                      + b'turn_prompt_no_readable_foldernotesprompt'
                      + b'turn_prompt_pack_unavailableturn_prompt_body_unavailable'
                      + b'agentIdisolationreply-deliverycleanupowned-process-tree'
                      + b'runnot_closedsessionIdruntimeIdpackLayer1Bytes'
                      + b'packLayer2BytespackLayer3InlinedBytes'
                      + b'packLayer3AvailableBytesrootPidrun_not_foundrun')

    def test_our_joined_literals_are_known_and_clean(self):
        known = leak_scan.load_allow()
        for text in ('project.' + 'local', 'projectleases.' + 'local',
                     'available.' + 'internal', 'leases.' + 'local'):
            self.assertIn(text, known[('wefton', 'private-host-whole')])
            self.assertIn(text, known[('scan-strings.txt', 'private-host-whole')])
            self.assertNotIn(text, known[('wefton', 'private-host')])
            self.assertNotIn(text, known[('scan-strings.txt', 'private-host')])
        for joint in (self.our_host_joint, self.our_host_joint_browser,
                      self.our_internal_joint, self.our_leases_joint):
            self.assertIn(joint.decode(), known[('wefton', 'private-host-whole')])
        folder = self.stage({'wefton': b'\x7fELFfake\x00\n'
                                        + b'\x00' + self.our_host_joint + b'\x00\n'
                                        + b'\x00' + self.our_host_joint_browser + b'\x00\n'
                                        + b'\x00' + self.our_internal_joint + b'\x00\n'
                                        + b'\x00' + self.our_leases_joint + b'\x00\n'
                                        + b'\x00' + self.our_path_joint + b'\x00\n'})
        result = self.scan_stage(folder, 'wefton')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('0 findings', result.stdout)

    # A captured browser run: our fixed guest home with glued
    # neighbours. Built from parts, so this file itself stays clean.
    our_agent_run = (b'copilot/var/lib/wefton-statelinux/home/'
                     + b'agentcommunitypicodexagent-state'
                     + b'turn_prompt_no_readable_foldernotesprompt'
                     + b'turn_prompt_pack_unavailableturn_prompt_body_unavailable'
                     + b'session-run-contextssession_identity_missingsession'
                     + b' not found')
    # A neighbour tail no allow lists: only the whole-name rule cleans it.
    our_agent_novel = b'prefixwords/home/' + b'agentzzzorro'
    real_agent2 = b'key /home/' + b'agent2/x'
    real_glued = b'seen xx/home/' + b'alice'
    real_docs = b'at /home/' + b'bob/docs'
    our_agent_exact = b'sandbox /home/' + b'agent'

    def test_our_data_path_is_clean_behind_any_neighbour(self):
        # Every link of the program glues other literals together.
        import re as _re
        import json as _json
        patterns = {'private-host': _re.compile(_json.loads(
            (leak_scan.HERE / 'denylist.json').read_text(encoding='utf-8'))['private-host'].encode())}
        dot = b'.' + b'local'
        def hits(data):
            return list(leak_scan.content_matches(patterns, data, 'wefton', {}, glued_literals=True))
        for word in (b'project', b'leases--project', b'ended', b'x'):
            for tail in (b'ended', b'retention', b'\x00', b''):
                self.assertEqual(hits(word + dot + b'/share/wefton' + tail), [], (word, tail))
        self.assertEqual(hits(b'runs worktrees' + dot + b'/share/XDG_DATA_HOME' + dot + b'/state/XDG_STATE_HOME'), [])
        for bad in (b'http://printer' + dot + b'/share/wefton', b'me@printer' + dot + b'/share/wefton',
                    b'//printer' + dot + b'/share/XDG_DATA_HOME', b'printer' + dot + b'/share/XDG_CACHE',
                    b'printer' + dot + b'/share/other', b'printer' + dot, b'printer' + dot + b':8080/'):
            self.assertEqual(hits(bad), [(1, 'private-host')], bad)

    def test_data_path_does_not_hide_network_names_or_xdg_children(self):
        dot = b'.' + b'local'
        paths = (b'/share/XDG_DATA_HOME', b'/state/XDG_STATE_HOME')
        leaks = [prefix + b'build.lab' + dot + path
                 for prefix in (b'https://', b'//', b'\\\\', b'me@')
                 for path in (*paths, b'/share/wefton', b':8443/share/XDG_DATA_HOME')]
        leaks.extend(b'printer' + dot + path + b'/logs' for path in paths)
        sample = b'\n'.join(leaks)
        folder = self.stage({'wefton': b'\x7fELF\x00' + sample,
                             'scan-strings.txt': sample})
        for name in ('wefton', 'scan-strings.txt'):
            result = self.scan_stage(folder, name, strings_lists=['scan-strings.txt'])
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout.splitlines()[:-1],
                             [f'{name}:{i}: private-host' for i in range(1, len(leaks) + 1)])

    def test_rust_panic_text_is_clean_behind_any_sentence(self):
        import json as _json
        import re as _re
        patterns = {'private-host': _re.compile(_json.loads(
            (leak_scan.HERE / 'denylist.json').read_text(encoding='utf-8'))['private-host'].encode())}
        end = b'.' + b'internal'
        def hits(data):
            return list(leak_scan.content_matches(patterns, data, 'wefton', {}, glued_literals=True))
        for word in (b'untrusted data', b'available', b'x'):
            self.assertEqual(hits(word + end + b' error: entered unreachable code: bad'), [], word)
        for bad in (b'http://build' + end + b'/x', b'build' + end, b'build' + end + b' error: no route'):
            self.assertEqual(hits(bad), [(1, 'private-host')], bad)

    def test_agent_home_with_neighbours_is_a_whole_name(self):
        folder = self.stage({'testprog': b'\x7fELFfake\x00\n'
                                           + b'\x00' + self.our_agent_run + b'\x00\n'
                                           + b'\x00' + self.our_agent_novel + b'\x00\n'
                                           + b'\x00' + self.real_agent2 + b'\x00\n'
                                           + b'\x00' + self.real_glued + b'\x00\n'
                                           + b'\x00' + self.real_docs + b'\x00\n'
                                           + b'\x00' + self.our_agent_exact + b'\x00\n'})
        result = self.scan_stage(folder, 'testprog')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            'testprog:4: linux-user-path',
            'testprog:5: linux-user-path',
            'testprog:6: linux-user-path',
            '掃描完成 / Scan complete: 3 findings',
        ])

    def test_agent_home_cut_in_machine_code_is_ours(self):
        patterns = {'linux-user-path': re.compile(rb'(?i)/home/[a-z][a-z0-9_.-]*')}

        def found(data, glued=True):
            return list(leak_scan.content_matches(patterns, data, 'wefton', {}, glued_literals=glued))

        home = b'/home/'
        for tail in (b'H3\x08H\xba', b'H1\xc8', b'H\xba', b'I9\x04', b'L3P\x03'):
            self.assertEqual(found(b'\x00H\xb9' + home + b'ag' + tail + b'\x00'), [], tail)
        for real in (b'agH3/work', b'agnes', b'agh3', b'agHolder', b'alice', b'xagH3', b'builder'):
            self.assertEqual(len(found(b'\x00H\xb9' + home + real + b'\x00')), 1, real)
        self.assertEqual(len(found(home + b'agH3', glued=False)), 1)

    def test_agent_home_rule_in_strings_list_needs_the_flag(self):
        folder = self.stage({'scan-strings.txt': b'\n'.join([
            self.our_agent_run,
            self.our_agent_novel,
            self.real_agent2,
            self.real_glued,
            self.real_docs,
            self.our_agent_exact,
        ]) + b'\n'})
        flagged = self.scan_stage(folder, 'scan-strings.txt',
                                  strings_lists=['scan-strings.txt'])
        self.assertEqual(flagged.returncode, 1)
        self.assertEqual(flagged.stdout.splitlines(), [
            'scan-strings.txt:3: linux-user-path',
            'scan-strings.txt:4: linux-user-path',
            'scan-strings.txt:5: linux-user-path',
            '掃描完成 / Scan complete: 3 findings',
        ])
        # Without the flag the novel tail is not ours to know: it flags.
        plain = self.scan_stage(folder, 'scan-strings.txt')
        self.assertEqual(plain.stdout.splitlines(), [
            'scan-strings.txt:2: linux-user-path',
            'scan-strings.txt:3: linux-user-path',
            'scan-strings.txt:4: linux-user-path',
            'scan-strings.txt:5: linux-user-path',
            '掃描完成 / Scan complete: 4 findings',
        ])

    def test_agent_bare_suffix_is_accepted_and_exact_words_still_flag(self):
        # Bare names starting with the guest name are accepted as our own
        # glue and stay clean; a real subpath behind one still flags, and
        # exact-word deny values are still found glued or not, in a binary
        # and in a strings list. Built from parts, so this file stays clean.
        accepted = [b'key /home/' + b'agent2',
                    b'/home/' + b'agent-extra',
                    b'/home/' + b'agentname']
        seat = b'seat-word-' + b'42'
        folder = self.stage({'wefton': b'\x7fELFfake\x00\n'
                                       + b''.join(b'\x00' + seed + b'\x00\n' for seed in accepted)
                                       + b'\x00' + self.real_agent2 + b'\x00\n'
                                       + b'\x00run--' + seat + b'--' + self.our_host_joint + b'\x00\n'
                                       + b'\x00' + self.our_path_joint + b'--' + seat + b'\x00\n',
                             'scan-strings.txt': b'\n'.join([
                                 *accepted,
                                 self.real_agent2,
                                 b'run--' + seat + b'--' + self.our_host_joint,
                                 self.our_path_joint + b'--' + seat,
                             ]) + b'\n'})
        result = self.scan_stage(folder, 'wefton')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            'wefton:5: linux-user-path',
            'wefton:6: seat',
            'wefton:7: seat',
            '掃描完成 / Scan complete: 3 findings',
        ])
        flagged = self.scan_stage(folder, 'scan-strings.txt',
                                  strings_lists=['scan-strings.txt'])
        self.assertEqual(flagged.returncode, 1)
        self.assertEqual(flagged.stdout.splitlines(), [
            'scan-strings.txt:4: linux-user-path',
            'scan-strings.txt:5: seat',
            'scan-strings.txt:6: seat',
            '掃描完成 / Scan complete: 3 findings',
        ])

    def test_allowed_host_flags_inside_a_url_or_a_longer_name(self):
        # Our allowed hosts count only as the exact whole text: the same
        # host inside a URL or a longer name still flags, in a binary and
        # in a strings list, even on one run beside our own joint.
        # Built from parts, so this file itself stays clean.
        leaks = [b'https://available.' + b'internal/private',
                 b'https://leases.' + b'local/private',
                 b'https://project.' + b'local/x',
                 b'https://projectleases.' + b'local/x',
                 b'myproject.' + b'local',
                 b'xavailable.' + b'internal',
                 b'project.' + b'local:8080']
        bare = [b'project.' + b'local',
                b'projectleases.' + b'local',
                b'available.' + b'internal',
                b'leases.' + b'local']
        mega = self.our_host_joint + b' link https://project.' + b'local/x done'
        folder = self.stage({'wefton': b'\x7fELFfake\x00\n'
                                       + b''.join(b'\x00' + seed + b'\x00\n' for seed in leaks)
                                       + b''.join(b'\x00' + seed + b'\x00\n' for seed in bare)
                                       + b'\x00' + mega + b'\x00\n',
                             'scan-strings.txt': b'\n'.join([*leaks, *bare, mega]) + b'\n'})
        result = self.scan_stage(folder, 'wefton')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            *(f'wefton:{number}: private-host' for number in (2, 3, 4, 5, 6, 7, 8, 13)),
            '掃描完成 / Scan complete: 8 findings',
        ])
        flagged = self.scan_stage(folder, 'scan-strings.txt',
                                  strings_lists=['scan-strings.txt'])
        self.assertEqual(flagged.returncode, 1)
        self.assertEqual(flagged.stdout.splitlines(), [
            *(f'scan-strings.txt:{number}: private-host' for number in (1, 2, 3, 4, 5, 6, 7, 12)),
            '掃描完成 / Scan complete: 8 findings',
        ])

    def test_unknown_joined_host_still_flags(self):
        # An invented joint that is not ours: neighbouring words blind
        # nothing, so it flags like any other host beside other text.
        folder = self.stage({'testprog': b'\x7fELFfake\x00'
                                           + b'prefix-' + self.monster + b'-suffix\x00\n'})
        result = self.scan_stage(folder, 'testprog')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            'testprog:1: private-host',
            '掃描完成 / Scan complete: 1 findings',
        ])

    def test_planted_host_address_and_home_are_found(self):
        folder = self.stage({'testprog': b'\x7fELFfake\x00\n'
                                           + b'\x00' + self.host + b'\x00\n'
                                           + b'\x00reached ' + self.address + b' ok\x00\n'
                                           + b'\x00' + self.home + b'/docs\x00\n'})
        result = self.scan_stage(folder, 'testprog')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            'testprog:2: private-host',
            'testprog:3: private-ip',
            'testprog:4: linux-user-path',
            '掃描完成 / Scan complete: 3 findings',
        ])

    def test_ten_planted_leaks_in_surroundings_are_all_found(self):
        first = self.our_prefix + self.planted[0][1]
        folder = self.stage({'testprog': b'\x7fELFfake\x00\n'
                                           + b'\x00' + first + b'\x00\n'
                                           + b''.join(b'\x00' + seed + b'\x00\n'
                                                      for _, seed in self.planted[1:])})
        result = self.scan_stage(folder, 'testprog')
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            *(f'testprog:{number}: {label}'
              for number, (label, _) in enumerate(self.planted, start=2)),
            '掃描完成 / Scan complete: 10 findings',
        ])

    def test_guide_home_only_in_program_and_strings(self):
        prefix = b'/home/' + b'you'
        lines = b'\n'.join(prefix + suffix for suffix in (
            b'/snapshot', b'/backup.key', b'/recovered', b'2/file', b'r/file', b'',
            b'/snapshot ' + prefix + b'r/file'))
        folder = self.stage({'testprog': b'\x00' + lines, 'strings.txt': lines})
        for name in ('testprog', 'strings.txt'):
            result = self.scan_stage(folder, name, strings_lists=['strings.txt'])
            self.assertEqual(result.stdout.splitlines(), [
                *(f'{name}:{n}: linux-user-path' for n in range(4, 8)),
                '掃描完成 / Scan complete: 4 findings',
            ])
        plain = self.scan_stage(folder, 'strings.txt')
        self.assertIn('strings.txt:1: linux-user-path', plain.stdout)

    def test_ten_planted_leaks_in_strings_list_are_all_found(self):
        folder = self.stage({'scan-strings.txt': b''.join(
            seed + b'\n' for _, seed in self.planted)})
        flagged = self.scan_stage(folder, 'scan-strings.txt',
                                  strings_lists=['scan-strings.txt'])
        self.assertEqual(flagged.returncode, 1)
        self.assertEqual(flagged.stdout.splitlines(), [
            *(f'scan-strings.txt:{number}: {label}'
              for number, (label, _) in enumerate(self.planted, start=1)),
            '掃描完成 / Scan complete: 10 findings',
        ])
        # The flag changes nothing: the same lines flag without it.
        plain = self.scan_stage(folder, 'scan-strings.txt')
        self.assertEqual(plain.stdout, flagged.stdout)

    def test_allowed_match_stays_allowed(self):
        allowed = b'wefton.' + b'local'
        self.assertIn('wefton.' + 'local', leak_scan.load_allow()[('wefton', 'private-host')])
        folder = self.stage({'wefton': b'\x7fELFfake\x00' + allowed + b'\x00\n'})
        result = self.scan_stage(folder, 'wefton')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_strings_list_uses_line_rules_and_our_joints_are_clean(self):
        folder = self.stage({'scan-strings.txt': b'\n'.join([
            self.our_host_joint,
            self.our_host_joint_browser,
            self.our_internal_joint,
            self.our_leases_joint,
            self.our_path_joint,
            self.monster,
            self.host,
        ]) + b'\n'})
        flagged = self.scan_stage(folder, 'scan-strings.txt',
                                  strings_lists=['scan-strings.txt'])
        self.assertEqual(flagged.returncode, 1)
        # Our five known joints stay clean; the invented joint and the
        # planted host flag, each on its own line.
        self.assertEqual(flagged.stdout.splitlines(), [
            'scan-strings.txt:6: private-host',
            'scan-strings.txt:7: private-host',
            '掃描完成 / Scan complete: 2 findings',
        ])

    def test_packaged_text_keeps_line_rules(self):
        folder = self.stage({'install.sh': b'ssh build.' + b'corp, then\n'})
        result = self.scan_stage(folder, 'install.sh')
        self.assertEqual(result.returncode, 1)
        self.assertIn('install.sh:1: private-host', result.stdout)

if __name__ == '__main__':
    unittest.main()
