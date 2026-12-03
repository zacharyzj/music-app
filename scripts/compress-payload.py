"""Compress the bundled libmpv payload for the single-file player.

The player appends a ZIP to its own executable and extracts it on first launch
(see crates/player/src/portable.rs). Deflate needs ~46 MB for the 116 MB DLL, while
LZMA needs ~33 MB, so the payload is stored pre-compressed and decoded at runtime.

The output is the LZMA "alone" container (13-byte header + LZMA1 stream), which is
what lzma-rs decodes. Usage:

    python scripts/compress-payload.py <libmpv-2.dll> <out.lzma>
"""

import lzma
import os
import sys

CHUNK = 1 << 20


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__.strip().splitlines()[-1].strip(), file=sys.stderr)
        return 2
    source, destination = sys.argv[1], sys.argv[2]
    compressor = lzma.LZMACompressor(format=lzma.FORMAT_ALONE, preset=6)
    with open(source, "rb") as src, open(destination, "wb") as out:
        while chunk := src.read(CHUNK):
            out.write(compressor.compress(chunk))
        out.write(compressor.flush())
    raw = os.path.getsize(source)
    packed = os.path.getsize(destination)
    print(f"payload: {packed:,} bytes ({100.0 * packed / raw:.1f}% of {raw:,})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
