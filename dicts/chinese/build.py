#!/usr/bin/env python3
"""Writes the MeCab source of morph-dict's Chinese dictionary.

    build.py WORDS OUT

WORDS is jieba 0.42.1's `extra_dict/dict.txt.big` (MIT): one entry per line, the word, its
count and its part of speech, separated by spaces, for Simplified and Traditional Chinese. OUT
receives `chinese.csv`, `matrix.def`, `pos-id.def`, `char.def`, `unk.def` and `dicrc`, which
`mecab-dict-index` compiles into the four images `DictionaryProfile::chinese` reads.

The lexicon is every entry made only of CJK Unified Ideographs (U+4E00..U+9FFF, the run Gleaph
hands the dictionary; entries with Latin letters or digits never meet one). Each is costed as
a unigram language model, `-ln p(word)` scaled by `COST_SCALE`, the counts add-half smoothed;
one part of speech and a 1x1 connection matrix leave Viterbi the most probable segmentation,
as jieba's own dictionary-only mode finds it. The Thai dictionary is built the same way.

The feature is `WORD` for every entry (unknown spaces are `SYMBOL`, which the profile drops).
The script is deterministic: the same input writes the same files.
"""

import math
import re
import sys
from pathlib import Path

# Cost units per nat; the costliest entry stays far below MeCab's 16-bit limit.
COST_SCALE = 100
# Cost of an unknown character: dearer than any entry, so a known word always wins.
UNKNOWN_COST = 2000
# The trie walk consumes at most 64 bytes per position (`max_lookup_bytes`): 21 ideographs.
MAX_ENTRY_BYTES = 63
SMOOTHING = 0.5

HAN_WORD = re.compile(r"^[一-鿿]+$")

CHAR_DEF = """\
DEFAULT 0 1 0
SPACE 0 1 0
HAN 0 0 1
0x0009..0x000D SPACE
0x0020 SPACE
0x4E00..0x9FFF HAN
"""

UNK_DEF = f"""\
DEFAULT,0,0,{UNKNOWN_COST},WORD
SPACE,0,0,{UNKNOWN_COST},SYMBOL
HAN,0,0,{UNKNOWN_COST},WORD
"""


def lexicon(words_path: Path) -> list[tuple[str, int]]:
    counts: dict[str, int] = {}
    for line in words_path.read_text(encoding="utf-8").splitlines():
        word, count, _pos = line.split(" ")
        if HAN_WORD.match(word) and len(word.encode("utf-8")) <= MAX_ENTRY_BYTES:
            # A word listed twice keeps its larger count.
            counts[word] = max(counts.get(word, 0), int(count))
    kept = sorted(counts)
    total = sum(counts.values()) + SMOOTHING * len(kept)
    return [
        (w, round(-math.log((counts[w] + SMOOTHING) / total) * COST_SCALE)) for w in kept
    ]


def main() -> None:
    words_path, out = (Path(arg) for arg in sys.argv[1:3])
    out.mkdir(parents=True, exist_ok=True)
    with (out / "chinese.csv").open("w", encoding="utf-8", newline="\n") as csv:
        for word, cost in lexicon(words_path):
            csv.write(f"{word},0,0,{cost},WORD\n")
    (out / "matrix.def").write_text("1 1\n0 0 0\n")
    (out / "pos-id.def").write_text("WORD 1\nSYMBOL 2\n")
    (out / "char.def").write_text(CHAR_DEF)
    (out / "unk.def").write_text(UNK_DEF)
    # mecab-dict-index reads the cost factor even when every cost is given.
    (out / "dicrc").write_text("cost-factor = 800\nconfig-charset = UTF-8\n")


if __name__ == "__main__":
    main()
