//! 컨테이너에 보이는 작업 폴더가 호스트와 같은지 대조한다. Go `internal/runner/listing.go`.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// 컨테이너의 `sh -c`에 넣는 감싸개다. 컨테이너에 보이는 작업 폴더의 목록 지문이 호스트에서 만든 것(`$1`)과
/// 같을 때만 뒤의 명령을 돌린다. 파일 공유가 어긋나 목록이 비어 보이면 테스트 0개가 성공으로 끝나기 때문이다.
/// 125는 docker 자신의 실패와 같은 코드라 통과나 검증 실패로 읽히지 않는다. find, sort, cksum이 없어도 지문이 달라진다.
/// `echo`는 cksum 구현마다 다른 공백을 고르게 만든다. Go와 같은 글이어야 한다.
pub const SAME_LISTING: &str = r#"[ "$(echo $(find . 2>/dev/null | LC_ALL=C sort | cksum))" = "$1" ] || { echo "컨테이너에 보이는 작업 폴더가 호스트와 다릅니다 (이미지에 find, sort, cksum이 있어야 합니다)" >&2; exit 125; }; shift; exec "$@""#;

/// `argv`를 [`SAME_LISTING`]으로 감싼다. 컨테이너를 띄우기 직전에 부른다.
pub fn guarded(dir: &Path, argv: &[String]) -> io::Result<Vec<String>> {
    let sum = listing_sum(dir)?;
    let head = ["sh", "-c", SAME_LISTING, "sh", &sum].map(String::from);
    Ok(head.into_iter().chain(argv.iter().cloned()).collect())
}

/// `dir`에서 `find . | LC_ALL=C sort | cksum`이 낼 값을 외부 명령 없이 만든다. 링크는 따라가지 않는다.
/// 읽을 수 없는 폴더는 `find`처럼 이름만 넣는다. 그 밖의 읽기 실패는 오류다(빈 목록끼리 같다고 보지 않게).
pub fn listing_sum(dir: &Path) -> io::Result<String> {
    let mut found = b".\n".to_vec();
    walk(dir, b".", &mut found)?;
    // sort는 줄 단위라 이름에 줄바꿈이 있으면 나뉜 줄을 따로 정렬한다
    let body = found.strip_suffix(b"\n").unwrap_or(&found);
    let mut lines: Vec<&[u8]> = body.split(|b| *b == b'\n').collect();
    lines.sort_unstable();
    let mut sorted = lines.join(&b'\n');
    sorted.push(b'\n');
    Ok(format!("{} {}", posix_cksum(&sorted), sorted.len()))
}

fn walk(path: &Path, rel: &[u8], found: &mut Vec<u8>) -> io::Result<()> {
    let passed =
        |e: &io::Error| matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::NotFound);
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if passed(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = [rel, b"/", entry.file_name().as_bytes()].concat();
        found.extend_from_slice(&name);
        found.push(b'\n');
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), &name, found)?;
        }
    }
    Ok(())
}

/// POSIX `cksum`의 CRC다. 내용 뒤에 길이를 낮은 바이트부터 이어 계산하고 뒤집는다.
fn posix_cksum(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    let mut add = |byte: u8| {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            let top = crc & 0x8000_0000 != 0;
            crc <<= 1;
            if top {
                crc ^= 0x04c1_1db7;
            }
        }
    };
    bytes.iter().for_each(|b| add(*b));
    let mut length = bytes.len();
    while length > 0 {
        add(length as u8);
        length >>= 8;
    }
    !crc
}
