//! `factory board`가 만드는 HTML 파일. 권한은 저널과 같게 두고, 이 명령이 만들지 않은 파일은 덮어쓰지 않는다.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::failed;
use super::runner::unique;

/// 현황 페이지의 첫머리. 이것으로 시작하는 파일만 덮어쓴다.
pub const MARK: &str = "<!doctype html>\n<!-- factory board -->\n";

/// 저널들의 권한에서 모두에게 있는 것만 남긴다. 볼 수 있는 저널이 없으면 이 사용자만 읽는다.
pub fn mode_of(journals: &[PathBuf]) -> u32 {
    let modes = journals.iter().filter_map(|path| fs::metadata(path).ok());
    let modes = modes.map(|m| m.permissions().mode() & 0o777);
    modes.reduce(|a, b| a & b).unwrap_or(0o600)
}

/// 같은 폴더의 임시 파일에 다 쓴 뒤 이름을 바꿔서 반쪽 페이지가 보이지 않는다.
pub fn save(path: &Path, html: &str, mode: u32) -> Result<(), String> {
    if !replaceable(path)? {
        let path = path.display();
        return Err(format!(
            "{path}: factory board가 만든 파일이 아니라서 덮어쓰지 않습니다"
        ));
    }
    let tmp = path.with_file_name(format!(".factory-board-{}", unique()));
    let wrote = write_new(&tmp, html, mode)
        .and_then(|()| fs::rename(&tmp, path).map_err(|e| failed("rename", path, &e).to_string()));
    wrote.map_err(|e| match fs::remove_file(&tmp) {
        Err(left) if left.kind() != ErrorKind::NotFound => {
            format!("{e}\n{}", failed("remove", &tmp, &left))
        }
        _ => e,
    })
}

fn replaceable(path: &Path) -> Result<bool, String> {
    let why = |e| failed("open", path, &e).to_string();
    match fs::metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(why(e)),
        // 파이프를 열면 끝나지 않는다
        Ok(found) if !found.is_file() => return Ok(false),
        Ok(_) => {}
    }
    let mut head = Vec::new();
    let file = File::open(path).map_err(why)?;
    let read = file.take(MARK.len() as u64).read_to_end(&mut head);
    read.map_err(|e| failed("read", path, &e).to_string())?;
    Ok(head == MARK.as_bytes())
}

/// 다 쓸 때까지는 이 사용자만 읽는다. 권한은 umask와 상관없이 `mode` 그대로다.
fn write_new(path: &Path, html: &str, mode: u32) -> Result<(), String> {
    let mut how = OpenOptions::new();
    how.write(true).create_new(true).mode(0o600);
    let wrote = how.open(path).and_then(|mut file| {
        file.write_all(html.as_bytes())?;
        file.set_permissions(Permissions::from_mode(mode))
    });
    wrote.map_err(|e| failed("write", path, &e).to_string())
}
