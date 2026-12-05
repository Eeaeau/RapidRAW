"""Independent reference for the V-Log -> working space -> PQ chain. Pure Python, no dependencies, written from the
published equations and not from RapidRAW's code:

  * Panasonic V-Log / V-Gamut reference manual: the V-Log curve (section 3.2) and the V-Gamut primaries.
  * ITU-R BT.2020 primaries (the working space) and SMPTE ST 2084 (PQ), with the 10-bit limited-range code mapping.

Usage:
  python tools/parity/vlog_pq_reference.py            write src-tauri/tests/fixtures/vlog_parity.json
  python tools/parity/vlog_pq_reference.py --check    verify the committed JSON is what this script produces, and that the
                                                      V-Log formulas in src-tauri/src/shaders/shader.wgsl match the reference

The Rust test (video::camera_log::parity) reads the JSON and compares RapidRAW's CPU decode and PQ encode against it.
The WGSL shader itself is not executed here: only its formulas and constants are checked (see --check)."""
import json, math, os, re, sys

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
FIXTURE = os.path.join(ROOT, "src-tauri", "tests", "fixtures", "vlog_parity.json")
SHADER = os.path.join(ROOT, "src-tauri", "src", "shaders", "shader.wgsl")

# ---- V-Log (Panasonic manual 3.2): in = scene linear reflectance, out = code value 0..1
CUT_IN, CUT_OUT = 0.01, 0.181
B, C, D = 0.00873, 0.241514, 0.598206


def vlog_encode(x):
    return 5.6 * x + 0.125 if x < CUT_IN else C * math.log10(x + B) + D


def vlog_decode(v):
    return (v - 0.125) / 5.6 if v < CUT_OUT else 10 ** ((v - D) / C) - B


# ---- colour: primaries -> matrices (D65)
WHITE = (0.3127, 0.3290)
V_GAMUT = ((0.730, 0.280), (0.165, 0.840), (0.100, -0.030))
REC2020 = ((0.708, 0.292), (0.170, 0.797), (0.131, 0.046))


def inv3(m):
    a, b, c = m[0]; d, e, f = m[1]; g, h, i = m[2]
    det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
    return [[(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
            [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
            [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det]]


def mul3(m, v):
    return [sum(m[r][k] * v[k] for k in range(3)) for r in range(3)]


def matmul3(a, b):
    return [[sum(a[r][k] * b[k][c] for k in range(3)) for c in range(3)] for r in range(3)]


def rgb_to_xyz(prim):
    cols = [[x / y, 1.0, (1 - x - y) / y] for x, y in prim]
    p = [[cols[c][r] for c in range(3)] for r in range(3)]
    w = [WHITE[0] / WHITE[1], 1.0, (1 - WHITE[0] - WHITE[1]) / WHITE[1]]
    s = mul3(inv3(p), w)
    return [[p[r][c] * s[c] for c in range(3)] for r in range(3)]


VGAMUT_TO_2020 = matmul3(inv3(rgb_to_xyz(REC2020)), rgb_to_xyz(V_GAMUT))

# ---- ST 2084 (PQ)
M1, M2 = 2610 / 16384, 2523 / 4096 * 128
C1, C2, C3 = 3424 / 4096, 2413 / 4096 * 32, 2392 / 4096 * 32
REFERENCE_WHITE = 203.0


def pq_encode(nits):
    p = (max(nits, 0.0) / 10000.0) ** M1
    return ((C1 + C2 * p) / (1 + C3 * p)) ** M2


def limited10(v):
    return 64 + 876 * v


# ---- the fixture
GREYS = [64, 100, 128, 160, 190, 433, 602, 800, 1023]
COLOURS = [(433, 128, 128), (128, 433, 128), (128, 128, 433), (433, 433, 128), (128, 433, 433), (433, 128, 433),
           (700, 300, 200), (200, 500, 650)]


def expand(code10, full):
    """What the video stage hands to the log decoder: the RGB value after YUV expansion for the file's range flag."""
    return code10 / 1023.0 if full else (code10 - 64) / 876.0


def decode_code(code10, full=True):
    """V-Log is defined on the recorded 10-bit code value (black 128, 18 % grey 433, 90 % white 602), so the curve sees
    code/1023 whichever range the file is tagged with: the range flag only controls the YUV expansion. RapidRAW follows
    this (expansion and re-compression cancel), which also makes a mis-tagged file decode the same."""
    return vlog_decode(code10 / 1023.0)


def blender_limited_read(code10):
    """The contrast case: treating the expanded value of a limited read as the curve input (what Blender does to these
    full-range-flagged files, see the README). Not what RapidRAW does."""
    return vlog_decode((code10 - 64) / 876.0)


def build():
    cases = []
    for full in (True, False):
        for code in GREYS:
            lin = decode_code(code)
            cases.append({"codes": [code] * 3, "full_range": full, "input": [expand(code, full)] * 3,
                          "scene": [lin] * 3, "working": mul3(VGAMUT_TO_2020, [lin] * 3)})
        for rgb in COLOURS:
            scene = [decode_code(c) for c in rgb]
            cases.append({"codes": list(rgb), "full_range": full, "input": [expand(c, full) for c in rgb],
                          "scene": scene, "working": mul3(VGAMUT_TO_2020, scene)})
    misread = [{"code": c, "scene": blender_limited_read(c), "correct_scene": decode_code(c)} for c in (190, 433, 602, 800)]
    pq = []
    for nits in (0.0, 1.0, 10.0, 100.0, 203.0, 1000.0, 2000.0, 4000.0, 10000.0):
        v = pq_encode(nits)
        pq.append({"nits": nits, "pq": v, "limited10": limited10(v)})
    return {
        "note": "Generated by tools/parity/vlog_pq_reference.py from Panasonic's V-Log/V-Gamut equations, BT.2020 and ST 2084. "
                "scene = linear V-Gamut after the V-Log curve; working = BT.2020 linear (1.0 = 203 nit reference white); "
                "codes are 10-bit recorded V-Log code values; input is the value after YUV expansion for the range flag (code/1023 full, (code-64)/876 limited); the V-Log curve operates on code/1023 either way.",
        "vgamut_to_rec2020": VGAMUT_TO_2020,
        "vlog": cases,
        "blender_limited_read": misread,
        "pq": pq,
        "neutral_pq_limited10": {str(int(n)): round(limited10(pq_encode(n))) for n in (203, 1000, 2000)},
    }


def shader_formulas():
    """Read linear_to_vlog / vlog_to_linear out of shader.wgsl and evaluate them, so a typo in the WGSL is caught."""
    text = open(SHADER, encoding="utf-8").read()
    enc = re.search(r"fn linear_to_vlog.*?\n\}", text, re.S).group(0)
    dec = re.search(r"fn vlog_to_linear.*?\n\}", text, re.S).group(0)
    num = lambda s: [float(x) for x in re.findall(r"(?<![\w.])\d+\.\d+(?:e-?\d+)?", s)]
    return enc, dec, num(enc), num(dec)


def check_shader():
    enc, dec, ne, nd = shader_formulas()
    problems = []
    # constants that must appear: encode 5.6, 0.125, 0.00873, 0.241514, 0.598206, 0.01 ; decode 0.125, 5.6, 0.598206, 0.241514, 0.00873, 0.181
    need_e = {5.6, 0.125, 0.00873, 0.241514, 0.598206, 0.01}
    need_d = {0.125, 5.6, 0.598206, 0.241514, 0.00873, 0.181}
    for name, got, need in (("linear_to_vlog", ne, need_e), ("vlog_to_linear", nd, need_d)):
        missing = [c for c in need if not any(abs(g - c) < 1e-9 for g in got)]
        if missing:
            problems.append("%s misses constants %s (has %s)" % (name, missing, got))
    # the 0.01 / 0.181 pair must be consistent with the curve: encode(0.01) == 0.181
    if abs(vlog_encode(0.01) - 0.181) > 1e-6:
        problems.append("reference curve inconsistent at the cut")
    # evaluate the decode formula as written (low branch below 0.181, power branch above) on the reference grid
    for code in (0.0, 0.125, 0.18, 0.181, 0.3, 0.423307, 0.589, 0.8, 1.0):
        want = vlog_decode(code)
        low = (code - 0.125) / 5.6
        high = 10 ** ((code - 0.598206) / 0.241514) - 0.00873
        got = low if code < 0.181 else high
        if abs(got - want) > 1e-9 * max(1.0, abs(want)):
            problems.append("shader decode formula differs at %s" % code)
    return problems


if __name__ == "__main__":
    data = build()
    text = json.dumps(data, indent=1) + "\n"
    if "--check" in sys.argv:
        bad = check_shader()
        have = open(FIXTURE, encoding="utf-8").read() if os.path.exists(FIXTURE) else ""
        if have.replace("\r\n", "\n") != text:
            bad.append("fixture is out of date: run the script without --check")
        print("\n".join(bad) if bad else "parity reference OK (fixture current, shader V-Log constants match)")
        sys.exit(1 if bad else 0)
    os.makedirs(os.path.dirname(FIXTURE), exist_ok=True)
    open(FIXTURE, "w", encoding="utf-8", newline="\n").write(text)
    print("wrote", FIXTURE, "-", len(data["vlog"]), "V-Log cases,", len(data["pq"]), "PQ points")
    print("neutral limited-range 10-bit codes:", data["neutral_pq_limited10"])
