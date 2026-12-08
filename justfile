# Gates for `morph-dict`.

crate := "morph-dict"

# Every gate; CI and pre-commit run this.
gate: fmt clippy test doc deslop smells

fmt:
    cargo fmt --all --check

clippy:
    cargo clippy -p {{crate}} --all-targets --all-features -- -D warnings

# The modules' documentation is the specification: every link in it must resolve.
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc -p {{crate}} --all-features --document-private-items --no-deps

# Architecture: modules depend one way, stay deep, and keep their fields to themselves
# (deslop-please: `cargo install deslop-please`).
deslop:
    deslop-please {{crate}} --all-features

# Includes the public API snapshot (`tests/public_api.rs`) and, when `MORPH_DICT_IPADIC` names a
# compiled ipadic directory, the real-dictionary smoke test (`just ipadic` fetches one), and with
# `MORPH_DICT_THAI` the Thai one (`just thai` builds it), `MORPH_DICT_CHINESE` the Chinese one
# (`just chinese`).
test:
    cargo test -p {{crate}} --all-features

# Proofs over every input of the parsers (`#[cfg(kani)] mod proofs`). Needs Kani
# (`cargo install --locked kani-verifier && cargo kani setup`).
kani:
    cargo kani -p {{crate}}

# Every surviving mutant is a test the suite is missing. Set `MORPH_DICT_IPADIC` first: the
# real-dictionary golden file is what catches the lattice's and Viterbi's mutants.
# A timed-out mutant hung the suite, so the tests noticed it: only a missed one (exit 2) fails.
mutants:
    #!/usr/bin/env bash
    cargo mutants -p {{crate}} --test-tool cargo || [ $? -eq 3 ]

# Duplication and complexity (thresholds in `.qlty/qlty.toml`). `qlty smells` exits 0 even with
# findings, so the gate counts the SARIF results and prints them before failing.
smells:
    #!/usr/bin/env bash
    set -euo pipefail
    count=$(qlty smells --all --sarif --no-upgrade-check | jq '[.runs[].results[]] | length')
    if [ "$count" -ne 0 ]; then
        qlty smells --all --no-snippets --no-upgrade-check
        echo "qlty: $count smell(s)" >&2
        exit 1
    fi

# Fetches the compiled mecab-ipadic 2.7.0 (PyPI `ipadic` 1.0.0) into `crates/morph-dict/tests/dict`.
ipadic:
    #!/usr/bin/env bash
    set -euo pipefail
    dir=crates/morph-dict/tests/dict
    mkdir -p "$dir"
    curl -fsSL https://files.pythonhosted.org/packages/source/i/ipadic/ipadic-1.0.0.tar.gz \
        | tar xz -C "$dir" --strip-components=3 ipadic-1.0.0/ipadic/dicdir
    echo "export MORPH_DICT_IPADIC=$PWD/$dir"

# Builds the Thai dictionary (`dicts/thai/build.py`) into `crates/morph-dict/tests/dict-thai` from
# PyThaiNLP 5.4.0's word list and Thai National Corpus frequencies (CC0), checked against their
# SHA-256, and prints the `MORPH_DICT_THAI` export. Needs python3 and MeCab's `mecab-dict-index`
# (Debian/Ubuntu `mecab-utils`, Homebrew `mecab`); `MECAB_DICT_INDEX` names it when it is
# elsewhere.
thai:
    #!/usr/bin/env bash
    set -euo pipefail
    dir=crates/morph-dict/tests/dict-thai
    corpus=https://raw.githubusercontent.com/PyThaiNLP/pythainlp/v5.4.0/pythainlp/corpus
    mkdir -p "$dir/data"
    curl -fsSL -o "$dir/data/words_th.txt" "$corpus/words_th.txt"
    curl -fsSL -o "$dir/data/tnc_freq.txt" "$corpus/tnc_freq.txt"
    (cd "$dir/data" && sha256sum -c --quiet) <<'SUMS'
    35f65d43ea83b5b981134d5edc3b9afcb64b4ba96146900fc4d312f2940c3265  words_th.txt
    554984d62e8735e2705bb30b06096d5710d0c9011e340ab717134e10d6dd0dda  tnc_freq.txt
    SUMS
    python3 dicts/thai/build.py "$dir/data/words_th.txt" "$dir/data/tnc_freq.txt" "$dir/src"
    index=${MECAB_DICT_INDEX:-}
    for candidate in "$(command -v mecab-dict-index || true)" /usr/lib/mecab/mecab-dict-index \
        /usr/libexec/mecab/mecab-dict-index "$(brew --prefix 2>/dev/null || true)/libexec/mecab/mecab-dict-index"; do
        if [ -z "$index" ] && [ -x "$candidate" ]; then index=$candidate; fi
    done
    [ -n "$index" ] || { echo "mecab-dict-index not found; set MECAB_DICT_INDEX" >&2; exit 1; }
    "$index" -d "$dir/src" -o "$dir" -f UTF-8 -t UTF-8 > /dev/null
    echo "export MORPH_DICT_THAI=$PWD/$dir"

# Builds the Chinese dictionary (`dicts/chinese/build.py`) into `crates/morph-dict/tests/dict-zh`
# from jieba 0.42.1's `dict.txt.big` (MIT), checked against its SHA-256, and prints the
# `MORPH_DICT_CHINESE` export. Needs what `just thai` needs.
chinese:
    #!/usr/bin/env bash
    set -euo pipefail
    dir=crates/morph-dict/tests/dict-zh
    mkdir -p "$dir/data"
    curl -fsSL -o "$dir/data/dict.txt.big" \
        https://raw.githubusercontent.com/fxsjy/jieba/v0.42.1/extra_dict/dict.txt.big
    (cd "$dir/data" && sha256sum -c --quiet) <<'SUMS'
    b16011275c42955ccd81fc1adecc93a59dbb7926af69d93fc95d4943d40f6aad  dict.txt.big
    SUMS
    python3 dicts/chinese/build.py "$dir/data/dict.txt.big" "$dir/src"
    index=${MECAB_DICT_INDEX:-}
    for candidate in "$(command -v mecab-dict-index || true)" /usr/lib/mecab/mecab-dict-index \
        /usr/libexec/mecab/mecab-dict-index "$(brew --prefix 2>/dev/null || true)/libexec/mecab/mecab-dict-index"; do
        if [ -z "$index" ] && [ -x "$candidate" ]; then index=$candidate; fi
    done
    [ -n "$index" ] || { echo "mecab-dict-index not found; set MECAB_DICT_INDEX" >&2; exit 1; }
    "$index" -d "$dir/src" -o "$dir" -f UTF-8 -t UTF-8 > /dev/null
    echo "export MORPH_DICT_CHINESE=$PWD/$dir"

# Use the repository's git hooks (`.githooks`): format and lints before a commit, the gate before a
# push. Once per clone.
hooks:
    git config core.hooksPath .githooks

# Regenerate `tests/public-api.txt` after a deliberate API change; review the diff.
bless-api:
    UPDATE_EXPECT=1 cargo test -p {{crate}} --test public_api
