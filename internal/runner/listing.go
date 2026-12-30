package runner

import (
	"errors"
	"io/fs"
	"os"
	"slices"
	"strconv"
	"strings"
)

// sameListing은 컨테이너의 sh -c에 넣는 감싸개다. 컨테이너에 보이는 작업 폴더의 목록 지문이 호스트에서 만든 것($1)과
// 같을 때만 뒤의 명령을 돌린다. 파일 공유가 어긋나 목록이 비어 보이면 테스트 0개가 성공으로 끝나기 때문이다.
// 125는 docker 자신의 실패와 같은 코드라 통과나 검증 실패로 읽히지 않는다. find, sort, cksum이 없어도 지문이 달라진다.
// echo는 cksum 구현마다 다른 공백을 고르게 만든다. 대조용 Rust 구현과 같은 글이어야 한다.
const sameListing = `[ "$(echo $(find . 2>/dev/null | LC_ALL=C sort | cksum))" = "$1" ] || { echo "컨테이너에 보이는 작업 폴더가 호스트와 다릅니다 (이미지에 find, sort, cksum이 있어야 합니다)" >&2; exit 125; }; shift; exec "$@"`

// guarded는 argv를 sameListing으로 감싼다. 컨테이너를 띄우기 직전에 부른다.
func guarded(dir string, argv []string) ([]string, error) {
	sum, err := listingSum(dir)
	if err != nil {
		return nil, err
	}
	return append([]string{"sh", "-c", sameListing, "sh", sum}, argv...), nil
}

// listingSum은 dir에서 `find . | LC_ALL=C sort | cksum`이 낼 값을 외부 명령 없이 만든다. 링크는 따라가지 않는다.
// 읽을 수 없는 폴더는 find처럼 이름만 넣는다. 그 밖의 읽기 실패는 오류다(빈 목록끼리 같다고 보지 않게).
func listingSum(dir string) (string, error) {
	found := []byte(".\n")
	var walk func(path, rel string) error
	walk = func(path, rel string) error {
		entries, err := os.ReadDir(path)
		if err != nil && !errors.Is(err, fs.ErrPermission) && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
		for _, e := range entries {
			name := rel + "/" + e.Name()
			found = append(found, name+"\n"...)
			if e.IsDir() {
				if err := walk(path+"/"+e.Name(), name); err != nil {
					return err
				}
			}
		}
		return nil
	}
	if err := walk(dir, "."); err != nil {
		return "", err
	}
	// sort는 줄 단위라 이름에 줄바꿈이 있으면 나뉜 줄을 따로 정렬한다
	lines := strings.Split(strings.TrimSuffix(string(found), "\n"), "\n")
	slices.Sort(lines)
	sorted := []byte(strings.Join(lines, "\n") + "\n")
	return strconv.FormatUint(uint64(posixCksum(sorted)), 10) + " " + strconv.Itoa(len(sorted)), nil
}

// posixCksum은 POSIX cksum의 CRC다. 내용 뒤에 길이를 낮은 바이트부터 이어 계산하고 뒤집는다.
func posixCksum(b []byte) uint32 {
	var crc uint32
	add := func(c byte) {
		crc ^= uint32(c) << 24
		for range 8 {
			if crc&0x80000000 != 0 {
				crc = crc<<1 ^ 0x04c11db7
			} else {
				crc <<= 1
			}
		}
	}
	for _, c := range b {
		add(c)
	}
	for n := len(b); n > 0; n >>= 8 {
		add(byte(n))
	}
	return ^crc
}
