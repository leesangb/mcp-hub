# MCP Hub

Codex, Claude, Cursor 같은 에이전트가 하나의 허브를 통해 MCP 서버를 공유하는 macOS 앱이야. 서버는 허브에 한 번 등록하고, 에이전트에는 허브만 연결해. 어떤 도구를 공개할지는 앱이나 터미널에서 바꿀 수 있어.

## 설치와 사용

Apple Silicon Mac에서 최신 GitHub Release의 앱과 `mh` CLI를 한 줄로 설치해.

```sh
curl -fsSL https://github.com/leesangb/mcp-hub/releases/latest/download/install.sh | /bin/sh
```

공개 릴리스가 없는 동안에는 Rust와 Xcode Command Line Tools가 설치된 Mac에서 이 저장소를 받은 뒤 `./scripts/dmg.sh && /bin/sh dist/install.sh dist/MCP-Hub-macOS-arm64.dmg`로 설치할 수 있어. 설치기가 안내하는 대로 `~/.local/bin`을 PATH에 추가해.

```sh
mh app      # 데스크톱 앱 열기
mh tui      # 터미널 화면 열기
mh status   # 서버 연결 상태와 켜진 도구 수 확인
```

앱의 **서버 가져오기**에서 기존 서버를 선택하고, **하네스 → 허브 설치**에서 사용할 에이전트를 연결해. 앱과 TUI는 같은 브로커를 사용해.

## 에이전트에 붙여넣을 마이그레이션 프롬프트

```text
이 Mac에서 쓰는 MCP 서버를 MCP Hub로 옮겨줘.

1. mh import와 mh list로 기존 서버의 출처와 허브 등록 여부를 확인해.
   프로젝트에 .mcp.json이 있으면 mh import --file .mcp.json으로 확인하고,
   프로젝트 전용 서버는 다른 에이전트와 공유해도 되는지 먼저 물어봐.
2. mh import "<서버 이름>" --file "<원본 설정 경로>"로 각 서버를 복사해.
   기본 저장 위치는 ~/Library/Application Support/MCP Hub/config.json의 mcpServers야.
   허브 자체는 제외하고, 같은 이름에 설정이 다르면 --as로 구분해. 인증 값은 출력하지 마.
3. mh로 브로커를 시작하고 mh status로 서버 응답을 확인해. 에이전트 설정을 백업한 뒤
   각 에이전트의 형식에 맞게 실제 mh 절대 경로와 인수 ["--stdio"]로 허브를 등록해.
   기존 허브 등록은 재사용해. 허브를 통해 도구가 보이는 서버만 기존 직접 연결을 제거해.
4. 옮긴 서버, 연결을 확인하지 못해 원본을 유지한 서버, 백업 위치를 알려줘.
```
