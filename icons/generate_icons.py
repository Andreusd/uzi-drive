#!/usr/bin/env python3
"""Generate crisp 24x24 system tray icons for UziDrive."""

from __future__ import annotations

import math
from pathlib import Path
import cairo

ICONS_DIR = Path(__file__).resolve().parent


def _rounded_rect(ctx: cairo.Context, x: float, y: float, w: float, h: float, r: float) -> None:
    ctx.new_sub_path()
    ctx.arc(x + w - r, y + r, r, -math.pi / 2, 0)
    ctx.arc(x + w - r, y + h - r, r, 0, math.pi / 2)
    ctx.arc(x + r, y + h - r, r, math.pi / 2, math.pi)
    ctx.arc(x + r, y + r, r, math.pi, 3 * math.pi / 2)
    ctx.close_path()


def draw_icon(
    out_path: Path,
    body_rgba: tuple[float, float, float, float],
    accent_rgba: tuple[float, float, float, float],
    badge_rgba: tuple[float, float, float, float] | None = None,
    dimmed: bool = False,
) -> None:
    size = 24
    surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    ctx = cairo.Context(surf)
    ctx.set_antialias(cairo.ANTIALIAS_BEST)

    # Subtle outer HDD chassis (clean external drive silhouette)
    _rounded_rect(ctx, 2.5, 4.5, 19.0, 15.0, 2.8)
    ctx.set_source_rgba(*body_rgba)
    ctx.fill_preserve()
    ctx.set_line_width(1.2)
    ctx.set_source_rgba(0.95, 0.96, 0.98, 0.35 if dimmed else 0.85)
    ctx.stroke()

    # Lower front bezel bar (gives clear HDD look)
    _rounded_rect(ctx, 4.0, 13.5, 16.0, 4.5, 1.3)
    ctx.set_source_rgba(0.08, 0.09, 0.12, 0.45 if dimmed else 0.72)
    ctx.fill()

    # Top platter/stripe accent line
    ctx.move_to(5.5, 8.8)
    ctx.line_to(18.5, 8.8)
    ctx.set_line_width(1.4)
    ctx.set_line_cap(cairo.LINE_CAP_ROUND)
    ctx.set_source_rgba(*accent_rgba)
    ctx.stroke()

    # Small drive LED on front-left of bezel
    ctx.arc(6.8, 15.75, 1.15, 0, 2 * math.pi)
    ctx.set_source_rgba(*accent_rgba)
    ctx.fill()

    # Activity vent lines on front-right
    ctx.set_line_width(1.0)
    ctx.set_source_rgba(0.85, 0.88, 0.94, 0.25 if dimmed else 0.6)
    for x in (10.2, 12.6, 15.0):
        ctx.move_to(x, 15.75)
        ctx.line_to(x + 1.2, 15.75)
        ctx.stroke()

    # Status badge dot (bottom-right, matching Plex Stream Monitor / UziClaw style)
    if badge_rgba is not None:
        ctx.arc(19.0, 19.0, 3.6, 0, 2 * math.pi)
        ctx.set_source_rgba(0.10, 0.10, 0.12, 0.95)
        ctx.fill()
        ctx.arc(19.0, 19.0, 2.7, 0, 2 * math.pi)
        ctx.set_source_rgba(*badge_rgba)
        ctx.fill()
        ctx.set_line_width(0.5)
        ctx.set_source_rgba(0.05, 0.05, 0.05, 0.65)
        ctx.stroke()

    surf.write_to_png(str(out_path))
    print(f"Generated {out_path.name}")


def make_icons() -> None:
    ICONS_DIR.mkdir(parents=True, exist_ok=True)

    # OFF: muted slate/gray drive, no bright LED
    draw_icon(
        ICONS_DIR / "uzidrive-off.png",
        body_rgba=(0.35, 0.38, 0.44, 0.72),
        accent_rgba=(0.55, 0.58, 0.64, 0.55),
        badge_rgba=None,
        dimmed=True,
    )

    # ON & Mounted: crisp bright drive + green dot
    draw_icon(
        ICONS_DIR / "uzidrive-on.png",
        body_rgba=(0.86, 0.90, 0.96, 0.96),
        accent_rgba=(0.20, 0.85, 0.35, 1.0),
        badge_rgba=(0.20, 0.85, 0.35, 1.0),
    )

    # Connected (Locked / Unmounted): bright drive + amber dot
    draw_icon(
        ICONS_DIR / "uzidrive-locked.png",
        body_rgba=(0.86, 0.90, 0.96, 0.96),
        accent_rgba=(0.95, 0.72, 0.15, 1.0),
        badge_rgba=(0.95, 0.72, 0.15, 1.0),
    )

    # Busy / Waking / Waiting for apps: bright drive + blue dot
    draw_icon(
        ICONS_DIR / "uzidrive-busy.png",
        body_rgba=(0.86, 0.90, 0.96, 0.96),
        accent_rgba=(0.22, 0.65, 1.0, 1.0),
        badge_rgba=(0.22, 0.65, 1.0, 1.0),
    )

    # Error / Stale: drive + red dot
    draw_icon(
        ICONS_DIR / "uzidrive-error.png",
        body_rgba=(0.86, 0.90, 0.96, 0.96),
        accent_rgba=(0.92, 0.25, 0.22, 1.0),
        badge_rgba=(0.92, 0.25, 0.22, 1.0),
    )


if __name__ == "__main__":
    make_icons()
