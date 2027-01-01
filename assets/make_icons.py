"""Draws the status icons in assets/icons. Needs Pillow: python assets/make_icons.py

The bot uploads each icon once and finds it again by its name. After changing a
drawing, also change its name in src/icons.rs.
"""

from pathlib import Path

from PIL import Image, ImageDraw

SIZE = 128
SCALE = 4  # drawn larger, then scaled down for smooth edges
FRAMES = 30
FRAME_MS = 66

GREEN = (0x2E, 0xCC, 0x71)
AMBER = (0xFA, 0xA6, 0x1A)
RED = (0xED, 0x42, 0x45)
GRAY = (0xB5, 0xBA, 0xC1)


def dot(radius):
    c = SIZE / 2
    return "ellipse", [c - radius, c - radius, c + radius, c + radius]


def diamond(radius):
    c, r = SIZE / 2, radius * 1.15
    return "polygon", [c, c - r, c + r, c, c, c + r, c - r, c]


def triangle(radius):
    c, r = SIZE / 2, radius * 1.2
    return "polygon", [c, c - r, c + r, c + r * 0.8, c - r, c + r * 0.8]


def layer(shape, radius, color, alpha=255, width=0):
    image = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (*color, 0))
    kind, points = shape(radius)
    points = [point * SCALE for point in points]
    style = {"outline": (*color, alpha), "width": width * SCALE} if width else {"fill": (*color, alpha)}
    getattr(ImageDraw.Draw(image), kind)(points, **style)
    return image


def finish(image):
    return image.resize((SIZE, SIZE), Image.Resampling.LANCZOS)


def still(name, shape, color, width=0):
    finish(layer(shape, 34, color, width=width)).save(OUT / f"{name}.png", optimize=True)


def pulse(name, shape, color):
    """The icon itself never fades, so it stays readable when animations are off."""
    frames = []
    for index in range(FRAMES):
        # The wave takes two thirds of the loop, then the icon rests.
        step = index / (FRAMES * 2 / 3)
        frame = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (*color, 0))
        if 0 < step < 1:
            eased = 1 - (1 - step) ** 2
            frame = layer(shape, 34 + 18 * eased, color, round(150 * (1 - step)))
        frames.append(finish(Image.alpha_composite(frame, layer(shape, 34, color))))
    frames[0].save(
        OUT / f"{name}.webp",
        save_all=True,
        append_images=frames[1:],
        duration=FRAME_MS,
        loop=0,
        lossless=True,
        method=6,
    )


OUT = Path(__file__).parent / "icons"
still("ok", dot, GREEN)
still("closed", dot, GRAY, width=9)
pulse("open", dot, GREEN)
pulse("warn", triangle, AMBER)
pulse("down", diamond, RED)
