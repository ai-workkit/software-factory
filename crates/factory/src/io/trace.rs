//! 끝난 실행을 받는 OTLP/HTTP 수신기와, 어디까지 보냈는지 적는 파일.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::http::{encode, Auth, Client, Method, Request, Url};
use super::runner::unique;
use super::{failed, read_file};
use crate::judge::trace::Cursor;
use crate::roles::{Cancel, RoleError};

/// 요청 하나의 상한이다.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// 답에서 읽는 바이트 상한이다.
const BODY: usize = 64 << 10;
const AT: &str = "trace.url";

/// 실행을 받는 곳. 키를 들고 있으므로 `Debug`를 구현하지 않는다.
pub struct Receiver<'a> {
    client: Client,
    url: Url,
    auth: Auth<'a>,
}

impl<'a> Receiver<'a> {
    /// 평문 `http`는 이 컴퓨터로만 보낸다. `keys`는 Langfuse의 공개 키와 비밀 키다.
    pub fn new(url: &str, keys: Option<(&'a str, &'a str)>) -> Result<Receiver<'a>, RoleError> {
        let wrong = |why: &str| Err(RoleError::Local(format!("trace.url{why}")));
        let Ok(url) = Url::parse(url) else {
            return wrong("을 읽지 못했습니다");
        };
        let host = url.host_str().unwrap_or_default();
        let here = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
        match url.scheme() {
            "https" => {}
            "http" if here => {}
            "http" => {
                return wrong("의 평문 http는 이 컴퓨터(127.0.0.1, localhost)에만 쓸 수 있습니다")
            }
            _ => return wrong("은 http나 https 주소여야 합니다"),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return wrong("에 사용자 이름이나 비밀번호를 적지 않습니다 (trace.public_key_env와 trace.secret_key_env로 줍니다)");
        }
        if url.path() == "/" {
            return wrong("에는 /v1/traces 같은 경로까지 적어야 합니다");
        }
        let auth = match keys {
            Some((user, token)) => Auth::Basic { user, token },
            None => Auth::None,
        };
        Ok(Receiver {
            client: Client::direct(TIMEOUT)?,
            url,
            auth,
        })
    }

    /// 실행 하나를 보낸다. 일부만 받았다는 답도 오류다. 다시 보내도 id가 같아 늘지 않는다.
    pub fn send(&self, cx: &Cancel, body: &Value) -> Result<(), RoleError> {
        let mut request = Request::new(Method::POST, self.url.clone());
        request.auth = self.auth;
        request.json = Some(encode(body)?);
        let mut answer = self.client.send(cx, request).map_err(|e| match e {
            RoleError::Transport(why) => RoleError::Transport(format!("{AT} {why}")),
            e => e,
        })?;
        if !answer.ok() {
            return Err(answer.refuse(AT).0);
        }
        // 본문이 없거나 JSON이 아닌 2xx는 모두 받은 것이다
        let read: Option<Value> = serde_json::from_slice(&answer.body(BODY)?).ok();
        let rejected = read.map(|v| v["partialSuccess"]["rejectedSpans"].clone());
        match rejected {
            None | Some(Value::Null) => Ok(()),
            Some(n) if n == 0 || n == "0" => Ok(()),
            Some(_) => Err(RoleError::Transport(format!(
                "{AT} 받는 쪽이 span 일부를 거절함"
            ))),
        }
    }
}

const VERSION: i64 = 1;

/// 파일의 모양이다.
#[derive(Serialize, Deserialize)]
struct Saved {
    version: i64,
    through: i64,
    started_at: i64,
    open: Vec<i64>,
}

/// 보낸 자리를 두는 JSON 파일. 저널은 읽기만 하므로 옆에 둔다. 잃어도 처음부터 다시 보낼 뿐이다.
pub struct CursorFile {
    pub path: PathBuf,
}

impl CursorFile {
    /// 파일이 없으면 처음이다. 읽을 수 없는 내용이면 덮어쓰지 않게 오류를 낸다.
    pub fn load(&self) -> Result<Cursor, RoleError> {
        if matches!(self.path.try_exists(), Ok(false)) {
            return Ok(Cursor::default());
        }
        let wrong = |why: String| {
            let path = self.path.display();
            RoleError::Local(format!(
                "보낸 자리 {path}를 읽을 수 없습니다. 파일을 지우면 처음부터 다시 보냅니다: {why}"
            ))
        };
        let read: Saved =
            serde_json::from_slice(&read_file(&self.path)?).map_err(|e| wrong(e.to_string()))?;
        if read.version != VERSION {
            return Err(wrong(format!("version {}을 모릅니다", read.version)));
        }
        Ok(Cursor {
            through: read.through,
            started_at: read.started_at,
            open: read.open,
        })
    }

    /// 임시 파일에 쓰고 이름을 바꿔, 중간에 끊겨도 반쯤 쓰인 파일이 남지 않게 한다.
    pub fn save(&self, at: &Cursor) -> Result<(), RoleError> {
        let saved = Saved {
            version: VERSION,
            through: at.through,
            started_at: at.started_at,
            open: at.open.clone(),
        };
        let raw = gocompat::json::marshal(&saved)
            .map_err(|e| RoleError::Local(format!("보낸 자리: {e}")))?;
        let folder = self.path.parent().unwrap_or(Path::new("."));
        let tmp = folder.join(format!(".trace-sent-{}", unique()));
        let mut how = OpenOptions::new();
        how.write(true).create_new(true).mode(0o600);
        let wrote = how
            .open(&tmp)
            .and_then(|mut file| file.write_all(format!("{raw}\n").as_bytes()))
            .and_then(|()| fs::rename(&tmp, &self.path));
        wrote.map_err(|e| {
            let _ = fs::remove_file(&tmp); // 쓰지 못한 까닭만 알린다
            failed("write", &self.path, &e)
        })
    }
}
