//! 바이트 수는 `read`가 준 글이 아니라 파일에 적힌 바이트(`original`)로 센다.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use wiki::lint;
use wiki::rules::MAX_NORM_BYTES;
use wiki::store::{Entry, MemStore, Store};

const SECRET: &str = "SECRET-TOKEN";
/// 가린 글이 원문보다 짧은 경우와 긴 경우. 한쪽만 보면 `read`로 센 값이 판정을 바꾸지 않는 방향이 남는다.
const MASKS: [&str; 2] = ["*", "******************************"];

/// `read`에서만 [`SECRET`]을 `mask`로 바꾸는 저장소.
struct Masked {
    inner: MemStore,
    mask: &'static str,
}

impl Store for Masked {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let text = String::from_utf8(self.inner.read(path)?).unwrap();
        Ok(text.replace(SECRET, self.mask).into_bytes())
    }
    fn original(&self, path: &Path) -> Result<Vec<u8>, String> {
        self.inner.read(path)
    }
    fn is_file(&self, path: &Path) -> bool {
        self.inner.is_file(path)
    }
    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }
    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }
    fn is_link(&self, path: &Path) -> bool {
        self.inner.is_link(path)
    }
    fn escapes(&self, root: &Path, path: &Path) -> bool {
        self.inner.escapes(root, path)
    }
    fn size(&self, path: &Path) -> Result<u64, String> {
        self.inner.size(path)
    }
    fn list(&self, dir: &Path) -> Vec<Entry> {
        self.inner.list(dir)
    }
    fn write(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        self.inner.write(path, data)
    }
    fn append(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        self.inner.append(path, data)
    }
}

/// `head` 뒤에 비밀값을 두고 `len`바이트까지 채운 글.
fn filled(head: &str, len: usize) -> String {
    let text = format!("{head}{SECRET}");
    let pad = len.checked_sub(text.len()).unwrap();
    format!("{text}{}", "x".repeat(pad))
}

#[test]
fn compression_adds_up_the_bytes_of_the_files() {
    let head = "---\ntitle: 가\nsources: [raw/a.md, raw/b.md]\n---\n";
    let (a, b) = (100, 200);
    for mask in MASKS {
        // 원본 합과 같은 크기까지는 넘지 않고 1바이트 크면 넘는다
        for (page, over) in [(a + b, false), (a + b + 1, true)] {
            let mut inner = MemStore::new();
            inner.put("raw/a.md", &filled("", a));
            inner.put("raw/b.md", &filled("", b));
            inner.put("wiki/가.md", &filled(head, page));
            let st = Masked { inner, mask };

            let (found, total) = lint::compression(&st, Path::new("")).unwrap();

            let want = format!("페이지가 {page}바이트로 근거 원본 합({}바이트)", a + b);
            assert_eq!(found.len(), usize::from(over), "{mask} {page}: {found:?}");
            assert!(found.iter().all(|l| l.contains(&want)), "{found:?}");
            let want = format!(
                "페이지 1개 합 {page}바이트, 근거 원본 2개 합 {}바이트",
                a + b
            );
            assert!(total.contains(&want), "{mask}: {want}: {total}");
        }
    }
}

#[test]
fn norm_limit_is_judged_on_the_bytes_of_the_file() {
    let limit = usize::try_from(MAX_NORM_BYTES).unwrap();
    for mask in MASKS {
        // 상한까지는 되고 1바이트 넘으면 안 된다
        for (len, over) in [(limit, false), (limit + 1, true)] {
            let mut inner = MemStore::new();
            inner.put("norms/가.md", &filled("---\ntitle: 가\n---\n", len));
            let st = Masked { inner, mask };

            let problems = lint::check(&st, Path::new("")).unwrap();

            let found: Vec<_> = problems
                .iter()
                .filter(|p| p.contains("지시에서 빠질 수 있습니다"))
                .collect();
            assert_eq!(found.len(), usize::from(over), "{mask} {len}: {problems:?}");
            let want = format!("파일이 {len}바이트입니다");
            assert!(found.iter().all(|p| p.contains(&want)), "{found:?}");
        }
    }
}
