"""Measure one stationary window strip over a reversing, hard vertical edge.

Use local, unscaled compositor PNGs from the isolated QA display. This script
never captures the desktop. A signal is evidence about one region only; it
does not identify native APIs or establish visual or functional parity.
"""

import argparse
import json
from statistics import median

from PIL import Image


class Inconclusive(ValueError):
    """An unsuitable measurement must never be counted as a material pass."""


def strip(image, x, y, w, h):
    if x < 0 or y < 0 or x + w > image.width or y + h > image.height:
        raise Inconclusive("strip outside the captured display")
    region = image.crop((x, y, x + w, y + h)).convert("RGBA")
    if region.getchannel("A").getextrema() != (255, 255):
        raise Inconclusive("use a composited display capture, not an alpha layer")
    pixels = region.convert("L").load()
    return [median(pixels[i, j] for j in range(h)) for i in range(w)]


def ends(line):
    n = len(line) // 5
    return median(line[:n]), median(line[-n:])


def edge(line):
    """Validate a single edge and estimate its 10%-90% transition width."""
    left, right = ends(line)
    if abs(right - left) < 8:
        raise Inconclusive("insufficient edge contrast")
    profile = [(v - left) / (right - left) for v in line]
    # Reject displaced edges, alternating stripes and large foreground clutter.
    center = sum(v < 0.5 for v in profile)
    if not 0.35 * len(line) <= center <= 0.65 * len(line):
        raise Inconclusive("center one vertical boundary in both strips")
    if any(abs(p - q) > 0.22 for p, q in zip(profile, sorted(profile))):
        raise Inconclusive("non-monotone profile; avoid text, borders and multiple edges")
    return center, sum(0.1 < p < 0.9 for p in profile)


def measure(a, b, window, control_y):
    x, y, w, h = window
    if a.size != b.size or w < 128 or h < 4 or abs(control_y - y) < h:
        raise Inconclusive("use equal PNG sizes and disjoint strips >= 128 x 4")
    refs = [strip(im, x, control_y, w, h) for im in (a, b)]
    samples = [strip(im, x, y, w, h) for im in (a, b)]
    edges = [edge(r) for r in refs]
    if max(width for _, width in edges) > 3 or abs(edges[0][0] - edges[1][0]) > 2:
        raise Inconclusive("reference is blurred, resampled or moved")

    def response(pair):
        return ends([p - q for p, q in zip(*pair)])

    ref = response(refs)
    if min(map(abs, ref)) < 100 or ref[0] * ref[1] >= 0:
        raise Inconclusive("reference did not reverse with adequate contrast")
    raw = response(samples)
    gains = [v / u for v, u in zip(raw, ref)]
    result = {
        "capture_px": a.size, "window_xywh_px": window, "control_y_px": control_y,
        "edge_x_px": x + edges[0][0], "control_delta_luma": ref,
        "window_delta_luma": raw, "gain": [round(g, 4) for g in gains],
        "control_width_px": [width for _, width in edges],
    }
    if max(map(abs, raw)) < 4:
        return dict(result, signal="no-response")
    if min(gains) < 0.04 or min(map(abs, raw)) < 8:
        return dict(result, signal="inconclusive", reason="weak or reversed response")

    try:
        observed = [edge(sample) for sample in samples]
    except Inconclusive as err:
        return dict(result, signal="inconclusive", reason=str(err))
    widths = [width for _, width in observed]
    offsets = [p[0] - q[0] for p, q in zip(observed, edges)]
    result.update(window_width_px=widths, offsets_px=offsets)
    if max(map(abs, offsets)) > max(4, 0.25 * max(widths)):
        return dict(result, signal="inconclusive", reason="window edge displaced")
    if max(widths) <= 3:
        return dict(result, signal="sharp-response")
    # Require an actual ramp in BOTH phases, not a flat central overlay.
    for line, width in zip(samples, widths):
        left, right = ends(line)
        levels = {int(8 * (v - left) / (right - left)) for v in line}
        if width < 8 or not {2, 3, 4, 5}.issubset(levels):
            return dict(result, signal="inconclusive", reason="no reproducible ramp")
    return dict(result, signal="diffused-response")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("first")
    parser.add_argument("second")
    parser.add_argument("--window", nargs=4, type=int, required=True, metavar=("X", "Y", "W", "H"))
    parser.add_argument("--control-y", required=True, type=int)
    args = parser.parse_args()
    try:
        with Image.open(args.first, formats=["PNG"]) as a, Image.open(args.second, formats=["PNG"]) as b:
            result = measure(a, b, args.window, args.control_y)
    except (Inconclusive, OSError, Image.DecompressionBombError) as err:
        result = {"signal": "inconclusive", "reason": str(err)}
    print(json.dumps(result))
    return {"diffused-response": 0, "sharp-response": 1, "no-response": 1}.get(result["signal"], 2)


if __name__ == "__main__":
    raise SystemExit(main())
