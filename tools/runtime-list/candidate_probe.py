#!/usr/bin/env python3
"""Run the product's candidate probe for one Linux signing row.

The pipeline invokes this as `<adapter> <setup_cmd...>` with RUNTIME_ID,
RUNTIME_BINARY, RUNTIME_LIST_FILE and VENDOR_EVIDENCE_DIR in the
environment. It appends the candidate-probe selection to the configured
setup command, so the product's own `wefton setup --candidate-probe` runs
without a coordinator update:

    <setup_cmd...> --candidate-probe --runtime <id> --runtime-binary <bin>
        [--data-dir <dir>] [--runtime-list-file <file>] [--vendor-evidence <dir>]

The candidate probe admits nothing; the pipeline signs the row only when the
verdict carries `candidate: true` with no `reason`,
`protocolCompatible: true`, the proposed `artifactSha256` and a verified
`listSource`.
"""
import os
import sys

ADAPTER_INVALID = ('candidate probe adapter arguments are invalid (candidate_adapter_invalid)'
                   ' / 候選探查配接器的參數無效 (candidate_adapter_invalid)')
LAUNCH_FAILED = ('candidate probe adapter cannot run the setup command (candidate_adapter_launch_failed)'
                 ' / 候選探查配接器無法執行設定命令 (candidate_adapter_launch_failed)')


def main(argv):
    if len(argv) < 2:
        print(ADAPTER_INVALID, file=sys.stderr)
        return 2
    try:
        runtime = os.environ['RUNTIME_ID']
        binary = os.environ['RUNTIME_BINARY']
    except KeyError:
        print(ADAPTER_INVALID, file=sys.stderr)
        return 2
    cmd = argv[1:] + ['--candidate-probe', '--runtime', runtime,
                     '--runtime-binary', binary]
    data_dir = os.environ.get('SETUP_DATA_DIR')
    if data_dir:
        cmd += ['--data-dir', data_dir]
    list_file = os.environ.get('RUNTIME_LIST_FILE')
    if list_file:
        cmd += ['--runtime-list-file', list_file]
    evidence = os.environ.get('VENDOR_EVIDENCE_DIR')
    if evidence:
        cmd += ['--vendor-evidence', evidence]
    try:
        os.execvp(cmd[0], cmd)
    except OSError:
        # The failing command and its OS error never reach diagnostics:
        # either may carry a credential-bearing path.
        print(LAUNCH_FAILED, file=sys.stderr)
        return 127


if __name__ == '__main__':
    sys.exit(main(sys.argv))
