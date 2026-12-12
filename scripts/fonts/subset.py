"""Cut the app's fonts down to the characters Secpar can show.

The full Inter and Space Grotesk files carry hundreds of glyphs for scripts the app never
renders, plus TrueType hinting that egui ignores. This keeps Latin (with Vietnamese and the
extended sets), Greek, Cyrillic, punctuation, currency, arrows, maths and the symbols the UI
uses, and the kerning and ligature tables Android's text engine reads. Anything outside the set
still shows: egui falls back to its built-in faces and Android to the system font.

The originals are in the git history before this script was added. Space Grotesk's sans B/D
(space_grotesk_sans_d.py) are already baked into its character map, and subsetting keeps them.

Run from the repository root: python scripts/fonts/subset.py <in.ttf> <out.ttf>
Then copy the results to app/src/main/res/font/ (inter_medium, inter_bold, space_grotesk_bold).
"""
import sys
from fontTools import subset

UNICODES = (
    "U+0020-007E,U+00A0-024F,U+0370-03FF,U+0400-04FF,U+1E00-1EFF,U+2000-206F,U+20A0-20CF,"
    "U+2100-215F,U+2190-21FF,U+2200-22FF,U+2300-23FF,U+25A0-25FF,U+2600-26FF,U+29C9,U+FFFD"
)

subset.main([
    sys.argv[1],
    f"--unicodes={UNICODES}",
    "--layout-features=kern,liga,calt,ccmp,locl,mark,mkmk,case,tnum",
    "--no-hinting",
    "--desubroutinize",
    f"--output-file={sys.argv[2]}",
])
