"""Bake Space Grotesk's ss04 set into its default letters.

Space Grotesk's own B, D, Đ, Ď and Ð carry spurs from Space Mono that read as serifs
(the owner, 2026-12-11: sans only). The font ships plain ones as stylistic set 04;
egui cannot turn OpenType features on, so the character map points at them instead.
No outline changes. Run: python scripts/fonts/space_grotesk_sans_d.py <in.ttf> <out.ttf>
"""
import sys
from fontTools.ttLib import TTFont

font = TTFont(sys.argv[1])
names = set(font.getGlyphOrder())
for table in font["cmap"].tables:
    for code, glyph in list(table.cmap.items()):
        if glyph + ".ss04" in names:
            table.cmap[code] = glyph + ".ss04"
font.save(sys.argv[2])
