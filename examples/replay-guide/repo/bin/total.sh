#!/bin/sh
# 「품목 단가 수량」 줄이 든 파일의 합계를 냄
awk '{ sum += $2 * $3 } END { print sum + 0 }' "$1"
