"""Regenerate the checked-in Android UI fallback with fontTools."""
import argparse
from io import BytesIO
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = Path(__file__).resolve().parents[1]
FONTS = ROOT / "android/fonts"
SOURCE = FONTS / "NotoSansSC-VF.otf"
OUTPUT = FONTS / "MusicPlayerUI.otf"


def interface_characters():
    patterns = (
        "crates/app/ui/**/*.slint", "crates/*/src/**/*.rs", "android/src/**/*.java",
        "plugins/*/plugin.json", "plugins/*/locales/zh-*.json",
    )
    characters = set(range(32, 127))
    for pattern in patterns:
        for source in ROOT.glob(pattern):
            characters.update(map(ord, source.read_text(encoding="utf-8-sig")))
    return characters


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify the checked-in subset")
    args = parser.parse_args()
    font = TTFont(SOURCE, recalcTimestamp=False)
    characters = interface_characters() & font.getBestCmap().keys()
    if args.check:
        existing = TTFont(OUTPUT)
        actual = existing.getBestCmap().keys()
        if actual != characters or existing["name"].getBestFamilyName() != "Music Player UI":
            parser.exit(1, f"Regenerate {OUTPUT.name} ({len(characters - actual)} missing, "
                           f"{len(actual - characters)} unused code points).\n")
        return

    cutter = subset.Subsetter()
    cutter.populate(unicodes=characters)
    cutter.subset(font)
    # Give the subset its own family so it never shadows a complete system Noto font.
    names = {1: "Music Player UI", 2: "Regular", 3: "MusicPlayerUI-Regular", 4: "Music Player UI",
             6: "MusicPlayerUI-Regular", 16: "Music Player UI", 17: "Regular", 25: "MusicPlayerUI"}
    for record in font["name"].names:
        if record.nameID in names:
            record.string = names[record.nameID].encode(record.getEncoding())
    data = BytesIO()
    font.save(data)
    OUTPUT.write_bytes(data.getvalue())
    print(f"{OUTPUT.name}: {len(characters)} code points, {OUTPUT.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
