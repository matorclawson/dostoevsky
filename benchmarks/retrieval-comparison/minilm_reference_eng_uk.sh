#!/bin/bash
printf "%s\n" "Historical ENG-UK script disabled; Dostoevsky workloads require the Linux gate-job route." >&2
exit 1
# Run under dt host-lock from a fresh ENG-UK ZEO_ROOT/jobs directory.
set -euo pipefail
root=/Users/Shared/zeo
case "$PWD" in "$root"/jobs/*) ;; *) echo 'run from a fresh ZEO_ROOT/jobs directory' >&2; exit 1;; esac
test "$(df -Pk "$root" | awk 'NR==2 {print $4}')" -ge 52428800 || { echo 'less than 50 GiB free' >&2; exit 1; }
export TMPDIR="$root/tmp" UV_CACHE_DIR="$PWD/uv-cache" XDG_CACHE_HOME="$PWD/cache" HF_HOME="$PWD/hf-cache" PYTHONDONTWRITEBYTECODE=1
rev=1110a243fdf4706b3f48f1d95db1a4f5529b4d41
base="https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/$rev"
mkdir -p model/1_Pooling
for file in model.safetensors tokenizer.json tokenizer_config.json config.json sentence_bert_config.json config_sentence_transformers.json modules.json 1_Pooling/config.json special_tokens_map.json vocab.txt; do
  curl -fsSL --retry 2 "$base/$file" -o "model/$file"
done
echo '53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db  model/model.safetensors' | shasum -a 256 -c -
shasum -a 256 model/model.safetensors model/tokenizer.json model/tokenizer_config.json model/config.json model/sentence_bert_config.json model/config_sentence_transformers.json model/modules.json model/1_Pooling/config.json model/special_tokens_map.json model/vocab.txt > model.sha256
/Users/Shared/zeo/bin/uv venv --python /Users/Shared/zeo/bin/python3 .venv
/Users/Shared/zeo/bin/uv pip install --python .venv/bin/python 'sentence-transformers==5.1.2'
/Users/Shared/zeo/bin/uv pip freeze --python .venv/bin/python > installed.txt
export HF_HUB_OFFLINE=1 TRANSFORMERS_OFFLINE=1
fixture=/Users/Shared/zeo/jobs/dostoevsky-benchmarks-minilm-smoke-20261213-01
.venv/bin/python minilm_reference_check.py --model "$PWD/model" --fixture "$fixture" --out reference.json
df -g "$root" > disk-after.txt
echo 'MiniLM independent reference check passed'
