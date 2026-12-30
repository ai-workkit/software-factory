#!/bin/sh
# 예시의 대상 저장소, 사례, 설정 둘을 빈 폴더에 만듦. 원격은 만들지 않음
# 쓰는 법: sh setup.sh <없거나 빈 폴더>
set -eu
[ $# -eq 1 ] || { echo '쓰는 법: sh setup.sh <없거나 빈 폴더>' >&2; exit 64; }
from=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
dir=$(cd "$1" && pwd)
[ -z "$(ls -A "$dir")" ] || { echo "$dir 가 비어 있지 않습니다" >&2; exit 1; }
# 사용자의 git 설정과 상관없이 같은 내용이면 늘 같은 커밋이 나옴
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=example GIT_AUTHOR_EMAIL=example@example.com GIT_AUTHOR_DATE='2026-01-02T03:04:05Z'
export GIT_COMMITTER_NAME=example GIT_COMMITTER_EMAIL=example@example.com GIT_COMMITTER_DATE='2026-01-02T03:04:05Z'
cp -R "$from/repo" "$dir/target"
git -C "$dir/target" init -q -b main
git -C "$dir/target" add -A -f   # 이 컴퓨터의 무시 규칙에 걸리지 않게 함
git -C "$dir/target" commit -q -m init
sha=$(git -C "$dir/target" rev-parse HEAD)
cp -R "$from/cases" "$dir/cases"
for f in "$dir"/cases/*/case.yaml; do
  sed "s|@REPO@|$dir/target|; s|@SHA@|$sha|" "$f" > "$dir/filled"
  mv "$dir/filled" "$f"
done
cp "$from/with.yaml" "$from/without.yaml" "$dir/"
echo "$dir 에 만들었습니다"
