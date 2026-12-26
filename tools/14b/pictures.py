"""Generated pictures for the codec comparisons of phase 14B. No image of a person or a device."""
import numpy as np


def ramp(h, w, top):
    y, x = np.mgrid[:h, :w]
    return ((x * 7 + y * 3) % (top + 1)).astype(np.int64)


def smooth(h, w, top):
    y, x = np.mgrid[:h, :w]
    return np.round((np.sin(x / 19) * np.cos(y / 31) + 1) / 2 * top).astype(np.int64)


def edges(h, w, top):
    y, x = np.mgrid[:h, :w]
    return (((x // 9 + y // 7) % 2) * top).astype(np.int64)


def noise(h, w, top, seed=1):
    return np.random.default_rng(seed).integers(0, top + 1, (h, w))


def flat(h, w, top):
    return np.full((h, w), top // 3, np.int64)


def body(h, w, top, seed=2):
    """Like a slice: air, an ellipse with smooth inside, small noise."""
    y, x = np.mgrid[:h, :w]
    r = ((x - w / 2) / (w * .4)) ** 2 + ((y - h / 2) / (h * .3)) ** 2
    v = np.where(r < 1, top * (.5 + .1 * np.sin(x / 23) * np.cos(y / 17)), top * .02)
    v = v + np.random.default_rng(seed).normal(0, top * .004, (h, w))
    return np.clip(np.round(v), 0, top).astype(np.int64)


KINDS = {"ramp": ramp, "smooth": smooth, "edges": edges, "noise": noise, "flat": flat, "body": body}


def color(name, h, w, top=255):
    f = KINDS[name]
    a = f(h, w, top)
    return np.stack([a, np.roll(a, 3, 1), top - a], 2)
