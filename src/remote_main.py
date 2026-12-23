
# Entry point, appended after a page script that defines HANDLERS.
try:
    raw = sys.stdin.buffer.read(100000)
    lines = raw.decode('ascii').splitlines()
    kind = lines[0]
    fields = [bytes.fromhex(line).decode('utf-8') for line in lines[1:]]
    os.environ['LC_ALL'] = 'C'
    if kind not in HANDLERS:
        raise ValueError(tr('Unknown read type.', 'Jenis pembacaan tidak dikenal.'))
    HANDLERS[kind](fields)
    if len(rows) > 5000 or any(len(row) > 256 for row in rows):
        raise ValueError(tr('Result exceeds the table limit.', 'Hasil melebihi batas tabel.'))
    output = 'AWAN_LIVE_V1\n' + ''.join('\t'.join(str(cell).encode('utf-8', 'replace').hex() for cell in row) + '\n' for row in rows) + 'END\n'
    if len(output) > LIMIT:
        raise ValueError(tr('Result exceeds 2 MiB. Narrow down the data selection.', 'Hasil melebihi 2 MiB. Persempit pilihan data.'))
    sys.stdout.write(output)
except Exception as error:
    print('[Awan] ' + str(error), file=sys.stderr)
    sys.exit(1)
