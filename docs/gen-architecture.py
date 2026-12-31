#!/usr/bin/env python3
"""Refresh the generated architecture reference from the crate map."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BEGIN = '<!-- generated:begin -->'
END = '<!-- generated:end -->'


def cell(value):
    if isinstance(value, list):
        value = ', '.join(value) if value else '—'
    return str(value).replace('|', '\\|').replace('\n', ' ')


def row(values):
    return '| ' + ' | '.join(cell(value) for value in values) + ' |'


def generate(data):
    lines = ['## Crate graph', '', row(['Name', 'Path', 'Layer', 'Kind', 'Platforms', 'Areas', 'Deps', 'Job']),
             '| --- | --- | --- | --- | --- | --- | --- | --- |']
    for crate in data['crates']:
        lines.append(row([crate[k] for k in ('name', 'path', 'layer', 'kind', 'platforms', 'areas', 'deps', 'job')]))
    lines += ['', 'Crates by layer (foundation first):', '', '```text']
    for layer in data['layers']:
        names = [crate['name'] for crate in data['crates'] if crate['layer'] == layer['name']]
        lines.append(layer['name'] + ': ' + (', '.join(names) if names else '—'))
    lines += ['```', '', '## Interfaces', '']
    for item in data.get('interfaces', []):
        lines.append('- ' + ' | '.join(cell(item[k]) for k in ('id', 'name', 'owner_crate', 'consumers', 'implemented_by')))
    lines += ['', '## Isolation backends', '']
    for item in data.get('isolation_backends', []):
        lines.append('- ' + ' | '.join(cell(item[k]) for k in ('id', 'platform', 'role', 'crate', 'file')))
    lines += ['', '## Extension points', '']
    for item in data.get('extension_points', []):
        lines.append('- ' + ' | '.join(cell(item[k]) for k in ('id', 'name', 'crate', 'files')) + ' | [' + cell(item['doc']) + '](../' + item['doc'] + ')')
    return '\n'.join(lines) + '\n'


def main():
    data = json.loads((ROOT / 'architecture/crate-map.json').read_text(encoding='utf-8'))
    path = ROOT / 'docs/architecture.md'
    original = path.read_text(encoding='utf-8')
    before, rest = original.split(BEGIN, 1)
    _, after = rest.split(END, 1)
    path.write_text(before + BEGIN + '\n' + generate(data) + END + after, encoding='utf-8', newline='\n')


if __name__ == '__main__':
    main()
