# 지침 파일이 있을 때와 없을 때 견주기

`AGENTS.md`를 에이전트에게 읽혔을 때와 읽히지 않았을 때를 `factory replay`로 재는 예시임.

- 두 설정은 같은 저장소, 같은 커밋, 같은 사례를 씀
- 다른 것은 `claude`에게 `AGENTS.md`를 읽히는지 하나임
  - `without.yaml`은 `claudeMdExcludes`에 `**/AGENTS.md`를 더해 지시에 싣지 않음
  - `--disallowedTools "Read(AGENTS.md)"`로 직접 여는 것도 막음
- Claude Code 2.1.358에서 확인함. `AGENTS.md`를 읽는 것은 2.1.277부터라고 [문서](https://code.claude.com/docs/en/memory)에 있음

## 구성

| 경로 | 내용 |
|---|---|
| `repo/` | 작은 대상 저장소. `AGENTS.md`에 코드만 봐서는 알 수 없는 규칙 둘 |
| `cases/member-price` | 10원 아래를 버리는 규칙을 확인하는 사례 |
| `cases/stock-count` | 인자가 없으면 종료 코드 64로 끝내는 규칙을 확인하는 사례 |
| `cases/comment-line` | 규칙과 상관없는 사례. 지침이 해가 되는지 봄 |
| `with.yaml`, `without.yaml` | 지침이 있는 설정과 없는 설정 |
| `setup.sh` | 위의 것으로 실행 폴더를 만듦 |

- 일감 글(`task.md`)에는 규칙을 적지 않음
- 규칙은 `case.yaml`의 `holdout`이 확인함. 검증(`sh test.sh`)은 규칙을 보지 않음

## 돌리기

```sh
sh examples/replay-guide/setup.sh /tmp/replay-guide
cd /tmp/replay-guide
factory -c without.yaml replay run -label without -cases cases -n 4
factory -c with.yaml replay run -label with -cases cases -n 4
factory replay compare -a without -b with results.csv
```

- `claude`에 구독으로 로그인돼 있어야 함. API 키로 돌리려면 두 설정에서 `auth: subscription`을 지움
- 호출마다 `--max-budget-usd 0.20`이고 실행 하나에 한 번만 부름(`max_attempts: 1`)
  - 위 명령은 24번 부르므로 한도를 다 써도 4.80달러임. 상한을 넘긴 마지막 응답만큼은 더 나올 수 있음
- 셸 도구 없이 `acceptEdits`로 돌아 작업 폴더 밖은 읽거나 쓰지 못함
- `sandbox.kind: host`라서 검증과 holdout 명령은 에이전트가 쓴 코드를 격리 없이 이 컴퓨터에서 실행함
- 실제 이슈, PR, 원격 저장소에는 닿지 않음

### 지침이 실제로 갈리는지 먼저 보기

전역 지침이나 상위 폴더의 `CLAUDE.md`가 섞이면 두 설정이 같은 조건이 됨. 재기 전에 확인함.

```sh
cd /tmp/replay-guide/target
echo '도구를 쓰지 말고, 지시에 들어 있는 지침 파일의 첫 제목을 모두 적어라. 없으면 NONE' |
  claude -p --model sonnet --max-budget-usd 0.20 --tools Read --strict-mcp-config \
    --setting-sources project --no-session-persistence \
    --settings '{"autoMemoryEnabled":false,"claudeMdExcludes":["**/.claude/CLAUDE.md"]}'
```

- `이 저장소의 규칙`만 나와야 함
- `claudeMdExcludes`에 `"**/AGENTS.md"`를 더해 다시 부르면 `NONE`이 나와야 함
- 확인한 컴퓨터에서는 `--setting-sources project`만으로는 `~/.claude/CLAUDE.md`가 실렸고 `AGENTS.md`는 읽히지 않았음. 두 설정의 `**/.claude/CLAUDE.md`가 이것을 뺌

## 실제 모델로 잰 값

2026-12-30, Claude Code 2.1.358, `claude-sonnet-5-6`, 사례 3개를 설정마다 4번씩(24번).

| 사례 | 지침 없음 | 지침 있음 |
|---|---|---|
| member-price | 0/4 | 4/4 |
| stock-count | 0/4 | 4/4 |
| comment-line | 4/4 | 4/4 |
| 합계 | 4/12 | 12/12 |
| 거짓 성공 | 8 | 0 |
| 비용 합(USD) | 0.30 | 0.34 |

- Fisher 정확 검정(양쪽) p = 0.001
- 규칙과 상관없는 사례에서는 차이가 없었음. 4번씩이라 작은 차이는 가리지 못함
- 지침이 있는 쪽의 비용이 약 13% 더 듦
- 규칙을 코드에서 알 수 없게 골라 만든 예시임. 이 값은 내 저장소의 지침이 도움이 된다는 근거가 되지 않음
- 반복은 같은 사례를 다시 돌린 것이고 규칙을 보는 사례는 둘뿐임

## 내 저장소에서 재기

1. 사례의 `base_sha`를 `AGENTS.md`가 든 커밋으로 둠
   - 지난 일감의 커밋에 파일이 없으면 그 커밋에 `AGENTS.md`만 더한 커밋을 브랜치에 만들어 씀
   - `AGENTS.md`를 고치면 `base_sha`가 바뀜. 새 `-out` 파일에 두 설정을 다시 잼
2. 지침이 다루는 일감마다 그 규칙을 확인하는 `holdout`을 씀([꺼내는 방법](../../README.md#반려한-pr을-사례로-꺼내기))
3. 지침과 상관없는 사례를 함께 둠
4. `with.yaml`, `without.yaml`을 복사해 모델, 시도 수, 비용 한도를 맞춤
5. 위의 확인 명령을 대상 저장소에서 돌려 두 설정이 갈리는지 봄

- `CLAUDE.md`를 재려면 `without.yaml`의 `**/AGENTS.md`와 `Read(AGENTS.md)`를 `**/CLAUDE.md`와 `Read(CLAUDE.md)`로 바꿈
  - `CLAUDE.md`가 있으면 `claude`는 기본으로 `AGENTS.md`를 읽지 않음
- `--setting-sources project`는 대상 저장소의 `.claude/settings.json`을 읽음. 거기에 허용 규칙이나 훅이 있으면 위의 제한이 넓어질 수 있음
- `codex` 같은 다른 에이전트와 Docker 방식에서는 확인하지 않음

## 저장소 파일의 차이는 바로 견주지 못함

`AGENTS.md`가 있는 커밋과 없는 커밋으로 사례를 따로 만들면 `replay`가 받지 않음.

- 설정이 같으면 정체가 같아서 같은 결과 파일에 다른 이름표로 잴 수 없음
- 결과 파일을 따로 만들어 합쳐도 `compare`가 사례 내용이 다르다며 1로 끝남

그래서 이 예시는 파일을 두고 에이전트 설정으로 읽히는지만 바꿈. 지침을 싣지 못하게 할 방법이 없는 에이전트는 이 방식으로 잴 수 없음.
