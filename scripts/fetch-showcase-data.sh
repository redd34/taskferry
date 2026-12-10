#!/usr/bin/env bash
# Downloads the tokenizer files and the text corpus used by samples/TokenizerShowcase into
# target/showcase-data/ (gitignored; nothing here is committed). Files are pinned to a revision and
# checked against SHA-256 sums, so every run measures the same inputs. Gutenberg has no revision
# URL: if the corpus changes upstream, a warning is printed (results are then not directly comparable).
#
#   gpt2/              openai-community/gpt2 @ 607a30d7        MIT
#   bert-base-uncased/ google-bert/bert-base-uncased @ 86b5e093  Apache-2.0
#   corpus.txt         Project Gutenberg eBook #1342, "Pride and Prejudice" (public domain in the US;
#                      the Project Gutenberg License header/footer is kept in the file)
set -euo pipefail
cd "$(dirname "$0")/.."

DEST=target/showcase-data
GPT2=https://huggingface.co/openai-community/gpt2/resolve/607a30d783dfa663caf39e06633721c8d4cfcd7e
BERT=https://huggingface.co/google-bert/bert-base-uncased/resolve/86b5e0934494bd15c9632b12f734a8a67f723594

# path | url | sha256
FILES="
gpt2/tokenizer.json|$GPT2/tokenizer.json|8414cab924d8b9b33013f0d221c5862f365ee9be39c5c2bfae8a5a9e970478a6
bert-base-uncased/tokenizer.json|$BERT/tokenizer.json|ce64fce797c24f68df90b40a3f74f579b336a493db14bd583fd520ea0d8c9a98
bert-base-uncased/vocab.txt|$BERT/vocab.txt|07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3
corpus.txt|https://www.gutenberg.org/cache/epub/1342/pg1342.txt|3f6bb9d6f78e0293b56acd4714dd68cb7d6d1d293402031ce9d5a216bcaf9d75
"

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

echo "$FILES" | while IFS='|' read -r path url sum; do
  [ -z "$path" ] && continue
  out="$DEST/$path"
  if [ ! -f "$out" ]; then
    mkdir -p "$(dirname "$out")"
    echo "fetch $path"
    curl -fsSL --retry 3 -o "$out.tmp" "$url"
    mv "$out.tmp" "$out"
  fi
  actual=$(sha256 "$out")
  if [ "$actual" != "$sum" ]; then
    if [ "$path" = corpus.txt ]; then
      echo "warning: $out changed upstream (sha256 $actual, docs/SHOWCASE.md measured $sum)" >&2
    else
      echo "checksum mismatch for $out: expected $sum, got $actual (delete it to re-download)" >&2
      exit 1
    fi
  fi
done
echo "showcase data ready in $DEST"
