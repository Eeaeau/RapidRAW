"""Bakes the ACES 2.0 output transform into the lookup tables RapidRAW's ACES 2.0 tone mapper reads.

    python tools/aces/bake_aces2.py "<path to Blender 5.x>/datafiles/colormanagement/config.ocio"

Needs `PyOpenColorIO` (pip install opencolorio) and numpy. For each peak (SDR 100, HDR 500, 1000, 2000, 4000 nits) the
ACES 2.0 view of Blender's OCIO config is evaluated from scene-linear Rec.2020 to Rec.2100-PQ display light. Each table
stores display light divided by 100 nits (RapidRAW's 1.0 is 203 nits on screen and Blender shows ACES output at 2.03 times
the bare OCIO figure, so this is the same picture as Blender). The input axis is a log shaper:
    v = (log2(max(c, 2^LO)) - LO) / (HI - LO)
so the tables stay accurate in the shadows and over the 21 stops from 2^-14 to 2^7. Also writes the parity fixture
src-tauri/tests/fixtures/aces_parity.json (exact OCIO values at test colours) the Rust GPU test compares against.

File layout of src-tauri/src/render/aces/aces2.bin (little endian):
    magic "AC2L", u32 size N, u32 tables, f32 LO, f32 HI, tables x f32 peak nits, u32 compressed length, zlib stream.
The stream holds, for each table in order, N*N*N*3 half floats [blue][green][red][rgb], byte-shuffled (all low bytes of
the table, then all high bytes) so it compresses well.
"""
import json, struct, sys, zlib
import numpy as np
import PyOpenColorIO as ocio

N = 65
LO, HI = -14.0, 7.0
VIEWS = [(100.0, 'ACES 2.0 - SDR'), (500.0, 'ACES 2.0 - HDR 500 nits'), (1000.0, 'ACES 2.0 - HDR 1000 nits'),
         (2000.0, 'ACES 2.0 - HDR 2000 nits'), (4000.0, 'ACES 2.0 - HDR 4000 nits')]
M1, M2, C1, C2, C3 = 2610 / 16384, 2523 / 32, 3424 / 4096, 2413 / 128, 2392 / 128


def pq_nits(v):
    p = np.power(np.clip(v, 0, 1), 1 / M2)
    return 10000 * np.power(np.maximum(p - C1, 0) / (C2 - C3 * p), 1 / M1)


def processor(config, view):
    transform = ocio.DisplayViewTransform(src='Linear Rec.2020', display='Rec.2100-PQ', view=view)
    return config.getProcessor(transform).getDefaultCPUProcessor()


def evaluate(proc, colours):
    pixels = np.ascontiguousarray(colours, dtype=np.float32).reshape(-1, 3).copy()
    proc.applyRGB(pixels)
    return pq_nits(pixels) / 100.0


def main():
    config = ocio.Config.CreateFromFile(sys.argv[1])
    axis = np.linspace(0, 1, N)
    b, g, r = np.meshgrid(axis, axis, axis, indexing='ij')
    grid = np.stack([r, g, b], -1).reshape(-1, 3)
    colours = np.power(2.0, LO + grid * (HI - LO))
    colours[grid <= 0] = 0.0
    tables = [evaluate(processor(config, view), colours) for _, view in VIEWS]
    raw = bytearray()
    for table in tables:
        half = table.astype('<f2').view(np.uint8).reshape(-1, 2)
        raw += half[:, 0].tobytes() + half[:, 1].tobytes()
    packed = zlib.compress(bytes(raw), 9)
    header = b'AC2L' + struct.pack('<IIff', N, len(VIEWS), LO, HI) + struct.pack(f'<{len(VIEWS)}f', *[p for p, _ in VIEWS])
    out = 'src-tauri/src/render/aces/aces2.bin'
    with open(out, 'wb') as fh:
        fh.write(header + struct.pack('<I', len(packed)) + packed)
    print(out, len(packed) / 1e6, 'MB for', len(VIEWS), 'tables of', N, 'cubed')

    # parity fixture: grey ramp, a few saturated colours, in every view
    probes = [[s, s, s] for s in (0.0, 0.002, 0.01, 0.05, 0.18, 0.5, 1.0, 2.0, 6.0, 20.0, 46.0)]
    probes += [[0.5, 0.1, 0.05], [0.05, 0.4, 0.1], [0.05, 0.1, 0.6], [1.5, 0.8, 0.1], [0.2, 0.3, 0.5], [0.6, 0.55, 0.1],
               [3.0, 0.3, 0.3], [0.1, 2.0, 0.4]]
    fixture = {'note': 'ACES 2.0 views of Blender 5.x config, scene-linear Rec.2020 in, display light / 100 nits out',
               'inputs': probes, 'peaks': {}}
    for peak, view in VIEWS:
        fixture['peaks'][str(int(peak))] = evaluate(processor(config, view), np.array(probes)).tolist()
    with open('src-tauri/tests/fixtures/aces_parity.json', 'w') as fh:
        json.dump(fixture, fh)


if __name__ == '__main__':
    main()
