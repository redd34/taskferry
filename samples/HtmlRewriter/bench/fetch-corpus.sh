#!/usr/bin/env bash
# Downloads the benchmark pages into bench/corpus/ (gitignored) and checks their SHA-256.
# The pages are used locally as benchmark input and are never redistributed:
#   py.html      Python 3.12.0 docs, colorsys      PSF License Version 2
#   stub.html    Wikipedia "Taskbar"               CC BY-SA 4.0
#   big.html     Wikipedia "List of Falcon 9 ..."  CC BY-SA 4.0
#   html52.html  W3C HTML 5.2 Recommendation       W3C Document License
set -euo pipefail
dir="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/corpus"
mkdir -p "$dir"

fetch() { # name sha256 url
    local file="$dir/$1"
    if [ ! -f "$file" ]; then
        curl -fsSL --compressed --retry 2 -o "$file" "$3"
    fi
    local actual
    actual=$( (command -v sha256sum >/dev/null && sha256sum "$file" || shasum -a 256 "$file") | cut -d' ' -f1)
    if [ "$actual" != "$2" ]; then
        echo "SHA-256 mismatch for $file: $actual (expected $2). Delete it and retry." >&2
        exit 1
    fi
    echo "ok $1"
}

wayback=https://web.archive.org/web
fetch py.html     868609e16743f2512d2f4d7b9759a4b7cbc76f032fb768e7f5d96cc16b9a1401 \
    https://docs.python.org/release/3.12.0/library/colorsys.html
fetch stub.html   8141e7436bff2a47e895641d8e5a7533fe6fcdff54f58d3966cd7d20cc69cf99 \
    "$wayback/20231222082021id_/https://en.wikipedia.org/wiki/Taskbar"
fetch big.html    a68f7b55c1a858ee6055b354bf67b4927d372da9b76ba27d1849d2f557cac157 \
    "$wayback/20240102123551id_/https://en.wikipedia.org/wiki/List_of_Falcon_9_and_Falcon_Heavy_launches"
fetch html52.html c5d730fdc3fd10408d8baed58f58a4f0a6e1fa4c16e435b60425aab244892ad1 \
    https://www.w3.org/TR/2017/REC-html52-20171214/single-page.html
