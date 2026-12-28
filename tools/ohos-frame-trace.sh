#!/usr/bin/env bash
set -euo pipefail

output=${1:?用法 tools/ohos-frame-trace.sh OUTPUT BUNDLE_NAME [SECONDS]}
bundle=${2:?Specify the HarmonyOS bundle name (e.g. dev.impasto.host)}
seconds=${3:-10}

if [[ ! $bundle =~ ^[a-zA-Z0-9_.]+$ || ! $seconds =~ ^[1-9][0-9]{0,2}$ || $seconds -gt 300 ]]; then
  echo "BUNDLE_NAME 必须是合法包名，SECONDS 必须在 1 到 300 之间" >&2
  exit 2
fi

locate_hdc() {
  if [[ -n "${HDC_PATH:-}" && -x "${HDC_PATH}" ]]; then
    printf '%s\n' "${HDC_PATH}"
    return 0
  fi
  if command -v hdc >/dev/null 2>&1; then
    command -v hdc
    return 0
  fi
  for candidate in \
    "/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony/toolchains/hdc" \
    "$HOME/OpenHarmony/18/toolchains/hdc" \
    "$HOME/Library/OpenHarmony/Sdk/5.0.0-Release/toolchains/hdc"; do
    if [[ -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  echo "hdc not found; set HDC_PATH or install DevEco Studio" >&2
  exit 1
}

HDC="$(locate_hdc)"
remote="/data/local/tmp/impasto-hitrace-$(date +%s)-$$.ftrace"
trap '"$HDC" shell "rm -f $remote" >/dev/null 2>&1 || true' EXIT

mkdir -p "$(dirname "$output")"
echo "Capturing ${seconds}s HarmonyOS HiTrace + RenderService screen/FPS snapshot for ${bundle}..."
"$HDC" shell "hitrace -t ${seconds} -b 32768 --overwrite -o ${remote} app graphic ace sched freq sync" >/dev/null
"$HDC" file recv "$remote" "$output" >/dev/null

# Also record RenderService screen modes and process thread snapshot alongside the trace.
meta="${output}.meta.txt"
{
  echo "=== Device ==="
  "$HDC" shell "param get const.product.model; param get const.product.software.version; param get const.ohos.apiversion"
  echo "=== RenderService ScreenInfo ==="
  "$HDC" shell "hidumper -s 10 -a 'screen'" | head -n 60
  echo "=== Process Threads ==="
  "$HDC" shell "PID=\$(pidof ${bundle} || true); if [ -n \"\$PID\" ]; then ps -T -o PID,TID,PRI,NI,PCY,S,PSR,TIME,COMM -p \$PID; else echo 'process not running'; fi"
} >"$meta"

echo "Saved HiTrace to ${output} and metadata to ${meta}"
