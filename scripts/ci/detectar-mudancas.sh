#!/usr/bin/env bash
set -euo pipefail

SAIDA="${GITHUB_OUTPUT:-/dev/stdout}"
APP="apps/conectdroidcam"

gerar_tudo() {
  echo "$1" >&2
  {
    echo "apk=true"
    echo "flatpak=true"
  } >> "$SAIDA"
  exit 0
}

base=""
case "${EVENTO:-}" in
  pull_request) base="${BASE_PR:-}" ;;
  push)
    if [[ "${GITHUB_REF:-}" != refs/tags/* ]]; then
      base="${ANTES_PUSH:-}"
    fi
    ;;
esac

if [[ -z "$base" || "$base" =~ ^0+$ ]]; then
  gerar_tudo "Sem commit de comparação (execução manual, tag ou branch novo): gera os dois."
fi
if ! git cat-file -e "${base}^{commit}" 2>/dev/null; then
  gerar_tudo "O commit ${base} não existe neste clone: gera os dois."
fi

arquivos="$(git diff --name-only "$base" HEAD)"
echo "Arquivos alterados desde ${base:0:7}:" >&2
echo "${arquivos:-(nenhum)}" | sed 's/^/  /' >&2

comuns='^(\.flutter-version$|\.github/workflows/release\.yml$|scripts/ci/)'

apk=false
flatpak=false

if grep -E "$comuns" <<< "$arquivos" > /dev/null; then
  apk=true
  flatpak=true
fi

if grep -E "^${APP}/" <<< "$arquivos" | grep -v -E "^${APP}/(linux|macos|ios)/" > /dev/null; then
  apk=true
fi

if grep -E "^${APP}/" <<< "$arquivos" | grep -v -E "^${APP}/(android|macos|ios)/" > /dev/null; then
  flatpak=true
fi

if grep -E '^(rust/|packaging/linux/|LICENSE$|scripts/setup/linux-webcam-virtual\.sh$)' <<< "$arquivos" > /dev/null; then
  flatpak=true
fi

if grep -E '^flatpak/' <<< "$arquivos" | grep -v -E '^flatpak/flathub/' > /dev/null; then
  flatpak=true
fi

{
  echo "apk=${apk}"
  echo "flatpak=${flatpak}"
} >> "$SAIDA"
echo "APK: ${apk} | Flatpak: ${flatpak}" >&2
