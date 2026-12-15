#!/usr/bin/env python3
"""Create synthetic native preview QA inputs, not a VibeShell UI test.

Python >=3.9 + ffmpeg (libx264, AAC, lavfi) and ffprobe on PATH. Choose a
nonexistent output directory. Pin FFmpeg/encoder versions for byte comparisons.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import struct
import subprocess


MIB = 1 << 20
FFMPEG = ["ffmpeg", "-nostdin", "-v", "error", "-filter_threads", "1", "-threads", "1"]


def run(*args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, timeout=150).stdout


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as data:
        for chunk in iter(lambda: data.read(MIB), b""):
            h.update(chunk)
    return {"bytes": path.stat().st_size, "sha256": h.hexdigest()}


def pdf():
    # Fixed ReportLab page operations; inline the tiny classic xref so generation
    # needs neither a PDF package nor a native renderer on any host.
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [5 0 R 7 0 R] /Count 2 >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
    ]
    for number, color, label in [(1, "1 0 0", "ALPHA"), (2, "0 .5 1", "BETA")]:
        stream = (
            f"{color} rg\nn 32 80 448 160 re f*\n.04 .06 .1 rg\n"
            f"BT /F2 26 Tf 32 264 Td (PAGE {number}   /   {label}) Tj ET\n"
            "BT /F1 14 Tf 32 44 Td (VibeShell   /   PDF preview sample) Tj ET\n"
        )
        objects.extend([
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 512 320] "
            "/Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> "
            f"/Contents {len(objects) + 2} 0 R >>",
            f"<< /Length {len(stream)} >>\nstream\n{stream}endstream",
        ])
    data = "%PDF-1.4\n"
    rows = ["0000000000 65535 f \n"]
    for index, obj in enumerate(objects, 1):
        rows.append(f"{len(data):010d} 00000 n \n")
        data += f"{index} 0 obj\n{obj}\nendobj\n"
    trailer = f"trailer\n<< /Size {len(rows)} /Root 1 0 R >>\nstartxref\n{len(data)}\n%%EOF\n"
    return (data + f"xref\n0 {len(rows)}\n" + "".join(rows) + trailer).encode("ascii")


def marker(path, second, late):
    # Mean RGB of the 16x16 square starting at (16,16) in unscaled content.
    inputs = [*FFMPEG, "-ss", str(second), "-i", str(path)]
    rgb = run(*inputs, "-an", "-vf", "crop=16:16:16:16,format=rgb24",
              "-frames:v", "1", "-threads:v", "1", "-f", "rawvideo", "-")
    require(len(rgb) == 768, "incomplete video sample")
    r, g, b = [round(sum(rgb[i::3]) / 256) for i in range(3)]
    valid = (r < 40 and min(g, b) > 215) if late else (r > 215 and max(g, b) < 40)
    require(valid, f"wrong marker: {path.name} at {second}s: {r, g, b}")
    raw = run(*inputs, "-vn", "-t", "0.5", "-ar", "48000", "-ac", "1", "-f", "s16le", "-")
    samples = struct.unpack("<24000h", raw)

    # Peak Fourier amplitudes from half a second; require a real tone, not silence.
    def level(hz):
        step = 2 * math.pi * hz / 48000
        x = sum(s * math.cos(i * step) for i, s in enumerate(samples))
        y = sum(s * math.sin(i * step) for i, s in enumerate(samples))
        return round(2 * math.hypot(x, y) / len(samples) / 32768, 5)

    low, high = level(440), level(1320)
    wanted, other = (high, low) if late else (low, high)
    require(wanted > 0.04 and wanted > 10 * other, f"wrong audio at {second}s")
    return {"second": second, "mean_rgb": [r, g, b], "amplitude_440": low,
            "amplitude_1320": high}


def movie(path, *, large=False, control=False):
    width, height, seconds, rate = (640, 360, 20, 13300) if large else (320, 180, 8, 600)
    switch = seconds * 3 // 4
    # Motion, seeded texture (large only) and a top banner. No appended padding.
    video = f"testsrc2=size={width}x{height}:rate=24:duration={seconds}"
    if large:
        video += ",noise=alls=48:allf=t+u:all_seed=123"
    video += (",drawbox=x=0:y=0:w=iw:h=ih/3:c=red:t=fill"
              f",drawbox=x=0:y=0:w=iw:h=ih/3:c=cyan:t=fill:enable='gte(t,{switch})'")
    audio = (f"aevalsrc=0.08*sin(2*PI*t*(440+880*gte(t\\,{switch})))"
             f":s=48000:d={seconds}")
    codec = ["mpeg4"] if control else ["libx264", "-preset", "veryfast"]
    run(*FFMPEG, "-n", "-f", "lavfi", "-i", video, "-f", "lavfi", "-i", audio,
        "-map", "0:v", "-map", "1:a", "-map_metadata", "-1", "-c:v", *codec,
        "-threads:v", "1", "-g", "24", "-bf", "0", "-pix_fmt", "yuv420p",
        "-b:v", f"{rate}k", "-c:a", "aac", "-threads:a", "1", "-b:a", "96k",
        "-movflags", "+faststart", str(path))
    result = digest(path)
    n = result["bytes"]
    inside_limit = 32 * MIB <= n <= 38 * MIB if large else 0 < n < MIB
    require(inside_limit, f"unexpected size: {n}")
    info = json.loads(run(
        "ffprobe", "-v", "error", "-of", "json", "-show_entries",
        "stream=index,codec_name,width,height,nb_frames,pix_fmt,sample_rate,duration:"
        "packet=stream_index,pts_time,pos", str(path)))
    v, a = info["streams"]
    require(v["codec_name"] == ("mpeg4" if control else "h264")
            and (v["width"], v["height"], v["pix_fmt"]) == (width, height, "yuv420p")
            and int(v["nb_frames"]) == 24 * seconds and a["codec_name"] == "aac"
            and a["sample_rate"] == "48000"
            and all(abs(float(s["duration"]) - seconds) < 0.05 for s in (v, a)),
            "wrong streams, duration or frame count")
    offsets = [min(int(p["pos"]) for p in info["packets"]
                   if p["stream_index"] == s["index"] and float(p["pts_time"]) >= switch)
               for s in (v, a)]
    require(not large or min(offsets) > 16 * MIB, "late signal must be beyond both caps")
    result.update(streams=[v, a], switch_s=switch, late_video_audio_offsets=offsets,
                  samples=[marker(path, switch - 1, False), marker(path, switch + 1, True)])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new, nonexisting directory")
    parser.add_argument("--codec-control", action="store_true",
                        help="also test MPEG-4 Part 2 in MP4; not a guaranteed rejection")
    args = parser.parse_args()
    out = args.output.absolute()
    out.mkdir(mode=0o700)
    document = out / "two-pages.pdf"
    document.write_bytes(pdf())
    receipt = {
        "scope": "Synthetic inputs only; PDF markers expected, not UI evidence",
        "generator_sha256": digest(Path(__file__))["sha256"],
        "ffmpeg": run("ffmpeg", "-version").splitlines()[0].decode(),
        "ffprobe": run("ffprobe", "-version").splitlines()[0].decode(),
        document.name: dict(digest(document), pages=["1 ALPHA red", "2 BETA blue"]),
        "small.mp4": movie(out / "small.mp4"),
        "large.mp4": movie(out / "large.mp4", large=True),
    }
    if args.codec_control:
        receipt["codec-control.mp4"] = movie(out / "codec-control.mp4", control=True)
    (out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(out / "receipt.json")


if __name__ == "__main__":
    main()
