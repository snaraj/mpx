#!/usr/bin/env bash
# Manual, trusted-source release check. This script cannot merge or deploy.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
: "${MPX_SIGNERS:?Set the path to the trusted SSH signer policy}"
: "${MPX_TRANSPORT:?Set the absolute path to a trusted private transport}"
: "${MPX_BASE:?Set the full reviewed base commit}"
: "${MPX_HEAD:?Set the full reviewed feature commit}"
: "${KUBECONFORM_SCHEMA_DIR:?Set the local strict schema directory}"
[[ $MPX_TRANSPORT == /* && -x $MPX_TRANSPORT && $MPX_SIGNERS == /* && -f $MPX_SIGNERS ]]
[[ $MPX_BASE =~ ^[0-9a-f]{40}$ && $MPX_HEAD =~ ^[0-9a-f]{40}$ ]]
git merge-base --is-ancestor "$MPX_BASE" "$MPX_HEAD"
range="$MPX_BASE..$MPX_HEAD"
check_revision() {
  local revision changes
  revision=$(git rev-parse HEAD) || return 1
  changes=$(git status --porcelain --untracked-files=normal) || return 1
  [[ $revision == "$MPX_HEAD" && -z $changes ]] || return 1
  git diff --check "$range"
  git -c gpg.format=ssh -c gpg.ssh.allowedSignersFile="$MPX_SIGNERS" log '--format=%G?' "$range" |
    awk '$1!="G"{bad=1}END{exit bad || !NR}'
}
check_revision
gitleaks git --redact=100 --no-banner --ignore-gitleaks-allow --log-opts="$range" .
MPX_REQUIRE_SCHEMA=1 make ci
check_revision
# Export only tracked Git bytes. Preserve the Git tar commit header.
checksum=$(git archive --format=tar "$MPX_HEAD" | shasum -a 256 | cut -d ' ' -f1)
[[ $checksum =~ ^[0-9a-f]{64}$ ]]
printf 'Checking revision %s and source SHA-256 %s\n' "$MPX_HEAD" "$checksum"
git archive --format=tar "$MPX_HEAD" | "$MPX_TRANSPORT" run "
  set -eu
  umask 077
  mkdir -p \"\$HOME/.local/share/mpx/builds\"
  cd \"\$HOME/.local/share/mpx/builds\"
  stage=\$(mktemp -d '$MPX_HEAD.XXXXXXXX')
  cd \"\$stage\"
  cat > source.tar
  echo '$checksum  source.tar' | sha256sum --check --status
  tar -xf source.tar
  rustc --edition=2021 --test -C opt-level=3 src/main.rs -o native-tests
  ./native-tests --quiet
  ./native-tests --ignored --nocapture synthetic_100k
  ./native-tests --ignored --nocapture full_catalog_100k
  ./native-tests --ignored --nocapture resident_lifecycle
  # Compile the CLI as well as the Rust unit harness. Native transfer,
  # migration and recovery tests need the path of the trusted staged player.
  rustc --edition=2021 -C opt-level=1 src/main.rs -o mpx-player
  MPX_TEST_BINARY=\"\$PWD/mpx-player\" /usr/bin/python3 -B -m unittest discover -q
  /usr/bin/python3 -IB packaging/build.py image.tar '$MPX_HEAD'
  /bin/sh packaging/smoke.sh '$MPX_HEAD' '$checksum'
  printf 'Verified staging directory %s\n' \"\$stage\"
"
check_revision
printf 'Delivery checks passed for %s\n' "$MPX_HEAD"
