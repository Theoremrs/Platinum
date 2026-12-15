#!/usr/bin/env bash
# Check that vendor/theorem-design-language is byte-identical to the pinned
# Theorem commit. Usage: check-design-language-vendor.sh <theorem-checkout>
# The Theorem checkout must contain the pinned commit (fetch it first).
# Exit 0 only when every file matches and no file is missing or extra.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pin="${here}/vendor/theorem-design-language.pin"
vendored="${here}/vendor/theorem-design-language"
theorem="${1:?usage: $0 <theorem-checkout>}"

commit="$(sed -n 's/^commit=//p' "${pin}")"
path="$(sed -n 's/^path=//p' "${pin}")"
[[ -n "${commit}" && -n "${path}" ]] || { echo "pin file is missing commit= or path=" >&2; exit 2; }
git -C "${theorem}" cat-file -e "${commit}^{commit}" 2>/dev/null \
  || { echo "commit ${commit} is not in ${theorem}; fetch it first" >&2; exit 2; }

scratch="$(mktemp -d)"
trap 'rm -rf "${scratch}"' EXIT
git -C "${theorem}" archive "${commit}" "${path}" | tar -x -C "${scratch}"
upstream="${scratch}/${path}"
[[ -d "${upstream}" ]] || { echo "${path} does not exist at ${commit}" >&2; exit 2; }

if diff -r "${upstream}" "${vendored}" >"${scratch}/diff.txt"; then
  files="$(find "${vendored}" -type f | wc -l | tr -d ' ')"
  echo "vendor/theorem-design-language matches ${commit} (${files} files)"
else
  cat "${scratch}/diff.txt" >&2
  echo "vendor/theorem-design-language differs from ${commit}" >&2
  exit 1
fi
