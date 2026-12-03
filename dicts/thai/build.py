#!/usr/bin/env python3
"""Writes the MeCab source of morph-dict's Thai dictionary.

    build.py WORDS FREQ OUT

WORDS is PyThaiNLP's `words_th.txt` (one word per line), FREQ its `tnc_freq.txt` (word, tab,
count in the Thai National Corpus); both are CC0. OUT receives `thai.csv`, `matrix.def`,
`pos-id.def`, `char.def`, `unk.def` and `dicrc`, which `mecab-dict-index` compiles into the four images
`DictionaryProfile::thai` reads.

The lexicon is every all-Thai word of WORDS, plus every all-Thai word FREQ counts at least
`MIN_COUNT` times. Each entry is costed as a unigram language model, `-ln p(word)` scaled by
`COST_SCALE`, with add-half smoothing so a word the corpus never saw costs the most; one
part of speech and a 1x1 connection matrix leave Viterbi the most probable segmentation.
Measured on MIRACL-th, this beats a uniform cost (the fewest words, as maximal matching
segments) by 0.016 nDCG@10, and the cut-off and the unknown-word cost barely matter.

The feature is the class alone: `WORD`, or `SYMBOL` for an entry made only of the signs
ฯ, ฿, ๆ, ๏, ๚ and ๛, which the profile drops. Each sign is an entry of its own, so it is
dropped even where it follows an unknown word (morph-dict gives unknown words no feature). The script is deterministic: the same inputs
write the same files.
"""

import math
import re
import sys
from pathlib import Path

# Corpus words seen fewer times than this are mostly segmentation noise.
MIN_COUNT = 3
# Cost units per nat; the costliest entry stays far below MeCab's 16-bit limit.
COST_SCALE = 100
# Cost of an unknown character: dearer than any entry, so a known word always wins.
UNKNOWN_COST = 2000
# The trie walk consumes at most 64 bytes per position (`max_lookup_bytes`).
MAX_ENTRY_BYTES = 63
SMOOTHING = 0.5

# Thai letters, vowels, tone marks and signs; digits and Latin are left to other layers.
THAI_WORD = re.compile(r"^[\u0e01-\u0e3a\u0e40-\u0e4f\u0e5a\u0e5b]+$")
SYMBOLS = set("\u0e2f\u0e3f\u0e46\u0e4f\u0e5a\u0e5b")

CHAR_DEF = """\
DEFAULT 0 1 0
SPACE 0 1 0
THAI 0 0 1
MARK 0 0 1
DIGIT 1 1 0
SYMBOL 1 0 1
0x0009..0x000D SPACE
0x0020 SPACE
0x0E01..0x0E2E THAI
0x0E30 THAI
0x0E32..0x0E33 THAI
0x0E40..0x0E45 THAI
0x0E31 MARK
0x0E34..0x0E3A MARK
0x0E47..0x0E4E MARK
0x0E2F SYMBOL
0x0E3F SYMBOL
0x0E46 SYMBOL
0x0E4F SYMBOL
0x0E5A..0x0E5B SYMBOL
0x0E50..0x0E59 DIGIT
"""


def unk_def() -> str:
    # A combining mark cannot start a word: an unknown one costs thrice a letter.
    rows = [
        ("DEFAULT", UNKNOWN_COST, "WORD"),
        ("SPACE", UNKNOWN_COST, "SYMBOL"),
        ("THAI", UNKNOWN_COST, "WORD"),
        ("MARK", 3 * UNKNOWN_COST, "WORD"),
        ("DIGIT", UNKNOWN_COST, "WORD"),
        ("SYMBOL", UNKNOWN_COST, "SYMBOL"),
    ]
    return "".join(f"{name},0,0,{cost},{feature}\n" for name, cost, feature in rows)


def lexicon(words_path: Path, freq_path: Path) -> list[tuple[str, int]]:
    counts: dict[str, int] = {}
    for line in freq_path.read_text(encoding="utf-8").splitlines():
        word, count = line.split("\t")
        counts[word] = int(count)
    words = {w.strip() for w in words_path.read_text(encoding="utf-8").splitlines()}
    words |= {w for w, c in counts.items() if c >= MIN_COUNT}
    words |= SYMBOLS
    kept = sorted(
        w for w in words
        if (THAI_WORD.match(w) or w in SYMBOLS) and len(w.encode("utf-8")) <= MAX_ENTRY_BYTES
    )
    total = sum(counts.get(w, 0) for w in kept) + SMOOTHING * len(kept)
    return [
        (w, round(-math.log((counts.get(w, 0) + SMOOTHING) / total) * COST_SCALE))
        for w in kept
    ]


def main() -> None:
    words_path, freq_path, out = (Path(arg) for arg in sys.argv[1:4])
    out.mkdir(parents=True, exist_ok=True)
    with (out / "thai.csv").open("w", encoding="utf-8", newline="\n") as csv:
        for word, cost in lexicon(words_path, freq_path):
            feature = "SYMBOL" if set(word) <= SYMBOLS else "WORD"
            csv.write(f"{word},0,0,{cost},{feature}\n")
    (out / "matrix.def").write_text("1 1\n0 0 0\n")
    (out / "pos-id.def").write_text("WORD 1\nSYMBOL 2\n")
    (out / "char.def").write_text(CHAR_DEF)
    (out / "unk.def").write_text(unk_def())
    # mecab-dict-index reads the cost factor even when every cost is given.
    (out / "dicrc").write_text("cost-factor = 800\nconfig-charset = UTF-8\n")


if __name__ == "__main__":
    main()
