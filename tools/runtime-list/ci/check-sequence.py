#!/usr/bin/env python3
"""Refuse a runtime list that does not move the sequence forward.

The published list arrives in any recognised form: a plain body document,
an Ed25519-signed envelope ({key_id, payload, signature} with a retired
signing key id), or a keyless envelope ({key_id, payload, bundle}). The
sequence is read from the signed body of any recognised form; anything
else is refused with a clear line. Only the standard library runs here;
nothing is built or executed from any checkout.

With --dry-run nothing is published; the script prints the sequence it
would publish and exits 0.
"""

import argparse
import base64
import json
import sys

KEY_IDS = ('wefton-cli-list-1', 'wefton-cli-list-2')


def read_body(encoded, path):
    try:
        return json.loads(base64.b64decode(encoded))
    except (ValueError, TypeError):
        raise ValueError('unrecognized list file: ' + path)


def read_document(path):
    try:
        with open(path, 'rb') as handle:
            raw = handle.read()
        obj = json.loads(raw.decode('utf-8'))
    except (OSError, ValueError, UnicodeDecodeError):
        raise ValueError('unrecognized list file: ' + path)
    if not isinstance(obj, dict):
        raise ValueError('unrecognized list file: ' + path)
    if 'schema' in obj and 'clis' in obj:
        return obj
    if set(obj) == {'key_id', 'payload', 'signature'}:
        if obj.get('key_id') not in KEY_IDS:
            raise ValueError('unrecognized list file: ' + path)
        return read_body(obj['payload'], path)
    if set(obj) == {'key_id', 'payload', 'bundle'}:
        return read_body(obj['payload'], path)
    raise ValueError('unrecognized list file: ' + path)


def main(argv=None):
    parser = argparse.ArgumentParser(prog='check-sequence.py')
    parser.add_argument('--live', required=True)
    parser.add_argument('--incoming', required=True)
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    try:
        live = read_document(args.live)
        new = read_document(args.incoming)
        for name, doc in (('live', live), ('incoming', new)):
            seq = doc.get('sequence', 0)
            if type(seq) is not int or not 0 <= seq < 2 ** 64:
                raise ValueError('invalid sequence in ' + name)
        if not new['sequence'] > live['sequence']:
            raise ValueError('incoming sequence %d is not above live %d'
                             % (new['sequence'], live['sequence']))
    except ValueError as error:
        print('publish refused: ' + str(error), file=sys.stderr)
        return 1
    if args.dry_run:
        print('would publish sequence %d' % new['sequence'])
    else:
        print('sequence %d -> %d' % (live['sequence'], new['sequence']))
    return 0


if __name__ == '__main__':
    sys.exit(main())
