#!/usr/bin/env python3
"""Check every record of a store against the schema in its index.md (design §8 check): it reports and changes nothing.

Usage: check_store.py <store-dir>
"""
import collections
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import schema  # noqa: E402

PLAIN = re.compile(r'^[0-9A-Za-z][0-9A-Za-z.\-]*$')
KEY = re.compile(r'^[A-Za-z0-9](?:[A-Za-z0-9.\-]*[A-Za-z0-9\-])?$')
RESERVED = {'index', 'con', 'prn', 'aux', 'nul'} | {f'{d}{i}' for d in ('com', 'lpt') for i in range(1, 10)}
RANK = re.compile(r'^[0-9a-z]*[1-9a-z]$')
TYPES = {
    'text': lambda v: True,
    'int': lambda v: re.fullmatch(r'-?(0|[1-9]\d*)', v),
    'real': lambda v: re.fullmatch(r'-?\d+(\.\d+)?(e-?\d+)?', v),
    'bool': lambda v: v in ('true', 'false'),
    'date': lambda v: re.fullmatch(r'\d{4}-\d\d-\d\d', v),
    'datetime': lambda v: re.fullmatch(r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ', v),
    'rank': lambda v: RANK.match(v),
}


def value(v):
    return v if PLAIN.match(v) else json.loads(v)


def read(text, e):
    """(frontmatter pairs in file order, {section title: text}, problems)"""
    problems, front, secs = [], [], {}
    body = text
    m = re.match(r'---\n(.*?)\n---\n(?:\n|$)', text, re.S)
    if m:
        for line in m.group(1).split('\n'):
            k, sep, v = line.partition(': ')
            if not sep:
                problems.append(f'frontmatter line "{line}"')
                continue
            try:
                front.append((k, [value(x) for x in v[1:-1].split(', ')] if v.startswith('[') else value(v)))
            except json.JSONDecodeError:
                problems.append(f'{k}: a value that is neither a word nor a JSON string')
        body = text[m.end():]
    titles = {f.place[1] for f in e.sections()}
    cur, buf, fence = None, [], False
    for line in body.split('\n'):
        if line.startswith('```'):
            fence = not fence
        if not fence and line.startswith('## '):
            if line[3:] not in titles:
                problems.append(f'undeclared section "{line[3:]}"')
                continue
            if cur is not None:
                secs[cur] = '\n'.join(buf).strip('\n')
            cur, buf = line[3:], []
            if cur in secs:
                problems.append(f'section "{cur}" twice')
            continue
        if cur is None and line.strip():
            problems.append('text before the first section')
            cur = None
        buf.append(line)
    if cur is not None:
        secs[cur] = '\n'.join(buf).strip('\n')
    return front, secs, problems


def main(store):
    store = Path(store)
    entities = schema.parse(*schema.fenced_schema((store / 'index.md').read_text(encoding='utf-8')))
    problems = collections.defaultdict(list)
    records = {}  # entity -> {key: front dict}
    owner = {}
    for name, e in entities.items():
        top = e.path.split('/')[0]
        owner[top] = name
        records[name] = {}
        lower = {}
        for p in sorted((store / top).rglob('*.md')):
            rel = p.relative_to(store).as_posix()
            if p.name == 'index.md':
                continue
            key = p.stem
            if not KEY.match(key) or key.split('.')[0].lower() in RESERVED:
                problems['key'].append(rel)
                continue
            if key.lower() in lower:
                problems['keys equal without regard to case'].append(f'{lower[key.lower()]} {key}')
            lower[key.lower()] = key
            if schema.path_of(e, key) != rel:
                problems['file not where the template puts it'].append(f'{rel} (expected {schema.path_of(e, key)})')
            front, secs, bad = read(p.read_text(encoding='utf-8'), e)
            for b in bad:
                problems['malformed'].append(f'{rel}: {b}')
            fields = {f.name: f for f in e.front()}
            order = [f.name for f in e.front()]
            names = [k for k, _ in front]
            for k in sorted({k for k in names if names.count(k) > 1}):
                problems['field written twice'].append(f'{rel}: {k}')
            for k in names:
                if k not in fields:
                    problems['undeclared field'].append(f'{rel}: {k}')
            known = [k for k in names if k in fields]
            if known != sorted(known, key=order.index):
                problems['fields out of schema order'].append(rel)
            vals = dict(front)
            for f in e.fields:
                v = vals.get(f.name) if f.place == ('front',) else secs.get(f.place[1])
                if v is None:
                    if not f.optional and not f.list:
                        problems['required field without a value'].append(f'{rel}: {f.name}')
                    continue
                for x in (v if isinstance(v, list) else [v]):
                    if f.list != isinstance(v, list):
                        problems['list and single value confused'].append(f'{rel}: {f.name}')
                    elif f.ref:
                        pass  # checked once every record is read
                    elif f.type == 'enum' and x not in f.values:
                        problems['value not of its enum'].append(f'{rel}: {f.name}={x}')
                    elif f.type in TYPES and not TYPES[f.type](x):
                        problems[f'value not a {f.type}'].append(f'{rel}: {f.name}={x}')
            records[name][key] = (rel, vals)
        folders = collections.Counter(Path(r).parent.as_posix() for r, _ in records[name].values())
        for d, n in folders.items():
            if n > 3000:
                problems['folder of more than 3,000 entries'].append(f'{d}: {n}')
    dangling = collections.Counter()
    for name, e in entities.items():
        for f in e.fields:
            if not f.ref:
                continue
            seen = {}
            for key, (rel, vals) in records[name].items():
                v = vals.get(f.name)
                for x in (v if isinstance(v, list) else [v] if v is not None else []):
                    if x not in records[f.type]:
                        dangling[f'{name}.{f.name} -> {f.type}'] += 1
                    if f.unique:
                        if x in seen:
                            problems['unique reference held twice'].append(f'{rel} {seen[x]}: {x}')
                        seen[x] = rel
    n = sum(len(r) for r in records.values())
    print(f'{store}: {len(entities)} entities, {n} records: ' +
          ', '.join(f'{k} {len(v)}' for k, v in records.items()))
    for k, v in dangling.items():
        print(f'  dangling {k}: {v}')
    for k, v in problems.items():
        print(f'  PROBLEM {k}: {len(v)}  e.g. {v[:3]}')
    if not problems:
        print('  no problem besides the dangling references')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1]))
