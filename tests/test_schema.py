"""Every rule of tools/schema.py: one accepting and the rejecting cases (design §4)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent.parent / 'tools'))
import schema  # noqa: E402

BASE = '''erDiagram
    item {
        %% file items/{id}.md
        key id PK
        enum state "one of open | done"
        text note "optional"
        text[] tags
        rank rank
        text task "section Task"
    }
    item |o--o{ item : parent
    item }o--o{ item : follows
'''


def body(fields, rels=''):
    return 'erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK\n' + fields + '    }\n' + rels


REJECT = {
    'no erDiagram': 'graph TD\n',
    'unknown type': body('        string name\n'),
    'reference as attribute': body('        item parent\n'),
    'two PK': body('        key other PK\n'),
    'PK with clauses': 'erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK "optional"\n    }\n',
    'no PK': 'erDiagram\n    item {\n        %% file items/{id}.md\n        text a\n    }\n',
    'no file line': 'erDiagram\n    item {\n        key id PK\n    }\n',
    'two file lines': body('        %% file items/{id}.md\n'),
    'other %% inside': body('        %% a remark\n'),
    'index clause (every frontmatter field is indexed)': body('        text a "index"\n'),
    'unknown clause': body('        text a "optinal"\n'),
    'clause twice': body('        text a "optional, optional"\n'),
    'enum without values': body('        enum a\n'),
    'values without enum': body('        text a "one of x | y"\n'),
    'enum values repeat': body('        enum a "one of x | x"\n'),
    'section on int': body('        int a "section A"\n'),
    'section on list': body('        text[] a "section A"\n'),
    'optional list': body('        text[] a "optional"\n'),
    'two rank': body('        rank a\n        rank b\n'),
    'two sections one title': body('        text a "section A"\n        text b "section A"\n'),
    'two heading': body('        text a "heading"\n        text b "heading"\n'),
    'field twice': body('        text a\n        text a\n'),
    'ref name of a field': body('        text parent\n', '    item |o--o{ item : parent\n'),
    'unknown entity in rel': body('', '    release |o--o{ item : release\n'),
    'unsupported marker': body('', '    item }|--o{ item : parent\n'),
    'dotted line': body('', '    item |o..o{ item : parent\n'),
    'list unique': body('', '    item }o--o| item : follows\n'),
    'rel clause not allowed': body('', '    item |o--o{ item : "parent, optional"\n'),
    'template not ending with key': 'erDiagram\n    item {\n        %% file items/{id}/x.md\n        key id PK\n    }\n',
    'template with a field': 'erDiagram\n    item {\n        %% file items/{state}/{id}.md\n        key id PK\n    }\n',
    'template at the root': 'erDiagram\n    item {\n        %% file {id}.md\n        key id PK\n    }\n',
    'unclosed entity': 'erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK\n',
    'trailing remark': body('        text a %% x\n'),
    'two entities one folder': body('') + '    other {\n        %% file items/{id}.md\n        key id PK\n    }\n',
    'entity twice': body('') + '    item {\n        %% file x/{id}.md\n        key id PK\n    }\n',
}


def test():
    es = schema.parse(BASE)
    item = es['item']
    assert [f.name for f in item.front()] == ['state', 'note', 'tags', 'rank', 'parent', 'follows'], item.front()
    assert [(f.name, f.place) for f in item.sections()] == [('task', ('section', 'Task'))]
    p = {f.name: f for f in item.fields}['parent']
    assert p.ref and p.optional and not p.list and p.type == 'item'
    assert {f.name: f for f in item.fields}['follows'].list
    assert schema.path_of(schema.parse(body('').replace('items/{id}.md', 'i/{id:bucket}/{id}.md'))['item'], 'F1234') \
        == 'i/F12xx/F1234.md'
    assert schema.path_of(schema.parse(body('').replace('items/{id}.md', 'c/{id:0..4}/{id:9..11}/{id}.md'))['item'],
                          '20260102-4237') == 'c/2026/42/20260102-4237.md'
    failed = []
    for name, text in REJECT.items():
        try:
            schema.parse(text)
            failed.append(name)
        except schema.SchemaError:
            pass
    assert not failed, f'accepted: {failed}'
    print(f'schema: 1 accepting case, {len(REJECT)} rejecting cases pass')


if __name__ == '__main__':
    test()
