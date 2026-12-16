"""Synthetic calibration of the measurement, not a test of an OS material."""

import unittest

from PIL import Image, ImageFilter, ImageOps

from glass_probe import Inconclusive, measure


def frame(inverted=False, radius=0, shift=0):
    raw = Image.new("L", (320, 80), 32)
    raw.paste(224, (160, 0, 320, 80))
    if inverted:
        raw = ImageOps.invert(raw)
    layer = Image.blend(Image.new("L", raw.size, 64), raw, 0.3)
    layer = layer.filter(ImageFilter.GaussianBlur(radius))
    raw.paste(layer.crop((0, 32, 320, 80)), (shift, 32))
    return raw.convert("RGB")


class GlassProbeTests(unittest.TestCase):
    def read(self, a, b):
        return measure(a, b, (30, 40, 260, 10), 2)["signal"]

    def test_diffusion(self):
        a, b = frame(False, 12), frame(True, 12)
        self.assertEqual(self.read(a, b), "diffused-response")
        self.assertEqual(self.read(b, a), "diffused-response")

    def test_transparency_alone(self):
        self.assertEqual(self.read(frame(), frame(True)), "sharp-response")

    def test_frozen_backdrop(self):
        a, b = frame(False, 12), frame(True, 12)
        b.paste(a.crop((0, 32, 320, 80)), (0, 32))
        self.assertEqual(self.read(a, b), "no-response")

    def test_moving_sharp_edge(self):
        self.assertEqual(self.read(frame(), frame(True, shift=20)), "inconclusive")

    def test_flat_overlay_is_not_diffusion(self):
        a, b = frame(), frame(True)
        for im in (a, b):
            im.paste((83, 83, 83), (140, 32, 180, 80))
        self.assertEqual(self.read(a, b), "inconclusive")

    def test_only_one_blurred_phase(self):
        self.assertEqual(self.read(frame(False, 12), frame(True)), "inconclusive")

    def test_invalid_controls(self):
        a, b = frame(), frame(True)
        for bad in (a, b.crop((0, 0, 300, 80)), b.filter(ImageFilter.GaussianBlur(10))):
            with self.assertRaises(Inconclusive):
                self.read(a, bad)
        with self.assertRaises(Inconclusive):
            measure(a, b, (10, 2, 256, 15), 5)
        with self.assertRaises(Inconclusive):
            measure(a, b, (10, 77, 256, 15), 5)
        b.putalpha(200)
        with self.assertRaises(Inconclusive):
            self.read(a, b)


if __name__ == "__main__":
    unittest.main()
