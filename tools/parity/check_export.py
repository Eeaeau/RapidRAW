"""Checks an HDR export (PQ) the way a player would see it: stream tags, HDR10 metadata, and measured light.

    python tools/parity/check_export.py clip.mp4 [--peak 2000]

Needs ffmpeg and ffprobe on PATH; pure Python otherwise. Frames are decoded to 16-bit RGB, converted with ST 2084 and
BT.2020 luma, and sampled (one per `--every` seconds, downscaled), so the figures are estimates, not full-resolution
MaxCLL. Compare MaxCLL/MaxFALL in the file with the measured numbers: the file's MaxCLL should be close to the measured
maximum and never below it by much, and neither should exceed the mastering peak.
"""
import argparse, json, struct, subprocess, sys

M1, M2 = 2610 / 16384, 2523 / 32
C1, C2, C3 = 3424 / 4096, 2413 / 128, 2392 / 128


def pq_to_nits(v):
    p = v ** (1 / M2)
    return 10000 * (max(p - C1, 0.0) / (C2 - C3 * p)) ** (1 / M1)


def probe(path):
    out = subprocess.run(['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_streams', '-show_frames',
                          '-read_intervals', '%+#1', '-of', 'json', path], capture_output=True, text=True, check=True).stdout
    data = json.loads(out)
    stream = data['streams'][0]
    side = {}
    for source in (stream.get('side_data_list', []), (data.get('frames') or [{}])[0].get('side_data_list', [])):
        for entry in source:
            side[entry.get('side_data_type')] = entry
    return stream, side


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('path')
    ap.add_argument('--peak', type=float, help='expected mastering peak in nits')
    ap.add_argument('--every', type=float, default=2.0, help='seconds between sampled frames')
    args = ap.parse_args()

    stream, side = probe(args.path)
    print('codec', stream.get('codec_name'), stream.get('pix_fmt'), 'range', stream.get('color_range'))
    print('primaries/transfer/matrix', stream.get('color_primaries'), stream.get('color_transfer'), stream.get('color_space'))
    ok = stream.get('color_transfer') == 'smpte2084' and stream.get('color_primaries') == 'bt2020'
    mastering = next((v for k, v in side.items() if 'Mastering' in (k or '')), None)
    light = next((v for k, v in side.items() if 'Content light' in (k or '')), None)
    print('mastering display', mastering or 'MISSING')
    print('content light level', light or 'MISSING (expected for MKV/WebM, not for MP4)')
    if args.peak and not mastering:
        ok = False
    if mastering and args.peak:
        num, _, den = mastering.get('max_luminance', '0/1').partition('/')
        peak = float(num) / float(den or 1)
        print('mastering peak', peak, 'expected', args.peak)
        ok &= abs(peak - args.peak) < 1

    w, h = 320, 180
    raw = subprocess.run(['ffmpeg', '-v', 'error', '-i', args.path, '-vf',
                          f'fps=1/{args.every},scale={w}:{h}:in_color_matrix=bt2020:out_color_matrix=bt2020',
                          '-pix_fmt', 'rgb48le', '-f', 'rawvideo', '-'], capture_output=True, check=True).stdout
    frame_bytes = w * h * 6
    frames = len(raw) // frame_bytes
    peak_seen, fall = 0.0, 0.0
    lut = [pq_to_nits(i / 65535) for i in range(65536)]
    for f in range(frames):
        samples = struct.unpack_from(f'<{w * h * 3}H', raw, f * frame_bytes)
        total = 0.0
        for i in range(0, len(samples), 3):
            r, g, b = lut[samples[i]], lut[samples[i + 1]], lut[samples[i + 2]]
            m = max(r, g, b)
            peak_seen = max(peak_seen, m)
            total += m
        fall = max(fall, total / (w * h))
    print(f'measured over {frames} sampled frames: max(R,G,B) {peak_seen:.0f} nits, largest frame mean {fall:.0f} nits')
    if light:
        cll, fl = float(light.get('max_content', 0)), float(light.get('max_average', 0))
        print(f'file MaxCLL {cll:.0f} MaxFALL {fl:.0f}')
        ok &= cll >= peak_seen * 0.8
    print('RESULT', 'ok' if ok else 'CHECK THE LINES ABOVE')
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
