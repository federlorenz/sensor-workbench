from pathlib import Path
from datetime import datetime, timedelta
import random
import sys

if len(sys.argv) != 2:
    raise SystemExit("Usage: generate_query_bench.py EMPTY_FOLDER/logs")

root = Path(sys.argv[1])
schema_path = root.parent / "schema.toml"
if schema_path.exists() or (root.exists() and any(root.iterdir())):
    raise SystemExit("Choose a new directory or an empty logs folder without an existing schema.toml")
root.mkdir(parents=True, exist_ok=True)
width, files, rows = 100, 32, 50_000
names = [f"m{i:02}" for i in range(width)]
schema = ['tag_levels = ["site"]', '[[schemas]]', 'id = "synthetic"', 'version = 1', 'timestamp = "timestamp"', 'missing = ["NA"]']
for name in names:
    schema += ['[[schemas.fields]]', f'name = "{name}"', f'source = "{name}"', 'kind = "number"']
schema_path.write_text('\n'.join(schema))
rng = random.Random(42)
templates = [','.join(str(rng.randrange(1000)) for _ in range(width-1)) for _ in range(4096)]
times = [(datetime(2026,1,1) + timedelta(seconds=j)).isoformat() + "Z" for j in range(rows)]
for i in range(files):
    folder = root / f'site{i%4}'
    folder.mkdir(exist_ok=True)
    with (folder / f'monitor{i:02}.csv').open('w') as out:
        out.write('timestamp,'+','.join(names)+'\n')
        out.writelines(f'{stamp},{rng.randrange(101) if rng.randrange(40) else "NA"},{rng.choice(templates)}\n' for stamp in times)
