"""Subsets the Material Symbols Outlined variable font to the icons SuiDock uses.

The full font is ~4 MB compressed (~10 MB in memory); the subset keeps every variable axis
(FILL, wght, GRAD, opsz) but only the ligatures named below plus every quoted lowercase
identifier found in src/**.rs that is an icon name.

Usage:  python .scripts/subset-icons.py <full material-symbols-outlined.woff2>
Output: assets/fonts/material-symbols-outlined.woff2 (overwritten)
Needs:  fontTools + brotli (pip install fonttools brotli)
"""

import pathlib
import re
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "fonts" / "material-symbols-outlined.woff2"

# Icons planned for widgets that are not written yet (PLAN.md §7-8), so adding one does not
# need a re-subset.
PLANNED = """
apps grid_view window desktop_windows notifications notifications_active notifications_off
battery_full battery_charging_full bolt schedule timer timer_off hourglass_top avg_pace flag
play_arrow pause stop skip_next skip_previous replay music_note coffee self_improvement
volume_up volume_down volume_mute volume_off speaker headphones mic mic_off
wifi wifi_off bluetooth bluetooth_disabled airplanemode_active wifi_tethering
brightness_6 dark_mode light_mode do_not_disturb_on notifications_paused keyboard language memory
developer_board thermostat network_check storage download screenshot_monitor history
delete delete_sweep terminal search folder folder_open description sticky_note_2 checklist
check_circle radio_button_unchecked public wb_sunny wb_twilight calendar_month lock bedtime
logout restart_alt power_settings_new close add remove push_pin keep keep_off open_in_new
admin_panel_settings more_horiz chevron_left chevron_right expand_more expand_less settings
info content_paste palette tune visibility visibility_off swap_horiz monitor_heart
""".split()


def wanted_names() -> set:
    names = set(PLANNED)
    for f in (ROOT / "src").rglob("*.rs"):
        names.update(re.findall(r'"([a-z][a-z0-9_]{1,40})"', f.read_text(encoding="utf-8")))
    return names


def ligature_glyphs(font: TTFont) -> dict:
    """Maps each ligature string to its glyph name."""
    cmap = font.getBestCmap()
    to_char = {g: chr(c) for c, g in cmap.items()}
    out = {}
    for lookup in font["GSUB"].table.LookupList.Lookup:
        for st in lookup.SubTable:
            if st.LookupType == 7:  # extension
                st = st.ExtSubTable
            if getattr(st, "LookupType", None) != 4:
                continue
            for first, ligs in st.ligatures.items():
                for lig in ligs:
                    comps = [first] + list(lig.Component)
                    if all(c in to_char for c in comps):
                        out["".join(to_char[c] for c in comps)] = lig.LigGlyph
    return out


def prune_ligatures(font: TTFont, keep: set) -> None:
    """Drops every ligature not producing a kept glyph; otherwise the GSUB closure pulls in
    every icon spelled with the kept letters."""
    for lookup in font["GSUB"].table.LookupList.Lookup:
        for st in lookup.SubTable:
            if st.LookupType == 7:
                st = st.ExtSubTable
            if getattr(st, "LookupType", None) != 4:
                continue
            for first in list(st.ligatures):
                st.ligatures[first] = [l for l in st.ligatures[first] if l.LigGlyph in keep]
                if not st.ligatures[first]:
                    del st.ligatures[first]


def main() -> None:
    src = pathlib.Path(sys.argv[1])
    font = TTFont(src)
    ligs = ligature_glyphs(font)
    names = sorted(n for n in wanted_names() if n in ligs)
    glyphs = [ligs[n] for n in names]
    opts = subset.Options()
    opts.flavor = "woff2"
    opts.layout_features = ["liga", "rlig"]
    opts.glyph_names = False
    opts.notdef_outline = True
    opts.name_IDs = ["*"]
    sub = subset.Subsetter(opts)
    # Letters, digits and '_' are the ligature components; keep them so shaping still matches.
    sub.populate(glyphs=glyphs, text="abcdefghijklmnopqrstuvwxyz0123456789_")
    font = TTFont(src)
    prune_ligatures(font, set(glyphs))
    sub.subset(font)
    font.flavor = "woff2"
    font.save(OUT)
    print(f"{len(names)} icons -> {OUT} ({OUT.stat().st_size // 1024} KB)")


if __name__ == "__main__":
    main()
