#!/usr/bin/env bash
# Install local speech inference without fetching anything on voice activation.
set -euo pipefail
umask 077
dir="$HOME/.local/share/atelier-voice"
mkdir -p "$dir"
cd "$dir"
if [[ ! -x tera-venv/bin/python ]]; then uv venv --python 3.12 tera-venv; fi
uv pip install --python tera-venv/bin/python numpy==1.26.4 onnxruntime==1.23.2 transformers==4.57.3 num2words==0.5.14
uv pip install --only-binary :all: --no-deps --python tera-venv/bin/python silero-vad==6.3
revision=4c3bf2eb99c148cb657af10bd3bf717befb714c8
if [[ -n ${TERATTS_SNAPSHOT:-} ]]; then
    test -f "$TERATTS_SNAPSHOT/teratts.py"
    mkdir -p tera-v2
    cp -RL "$TERATTS_SNAPSHOT/." tera-v2/
else
    tera-venv/bin/python -I -c 'from huggingface_hub import snapshot_download; import sys; snapshot_download("TeraSpace/TeraTTSv2", revision=sys.argv[1], local_dir="tera-v2")' "$revision"
fi
