# MCP Hub

macOS에서 여러 MCP 서버를 에이전트에 한 번 등록해서 사용하는 AppKit 데스크톱 앱이야. 에이전트별 연결 명령은 앱 안의 게이트웨이에 요청을 전달하고, 게이트웨이는 서버 연결을 여러 에이전트가 공유해. 구형 서버가 샘플링이나 사용자 입력을 요청하면 요청한 에이전트 전용 연결을 사용해.

## 시작하기

v0.3.0부터 Apple Silicon Mac용 앱과 `mh`를 함께 배포해. 릴리스와 Homebrew 탭에 해당 버전이 올라간 뒤에는 아래 명령으로 설치할 수 있어. Homebrew에서 탭 신뢰를 요청하면 `brew trust --cask leesangb/cli/mcp-hub`를 실행하고 다시 설치해.

```sh
brew install --cask leesangb/cli/mcp-hub
```

Homebrew 없이 설치하려면 GitHub Releases의 설치기를 실행해. 설치 후 앱은 `mh app`으로, 터미널 화면은 `mh tui`로 열 수 있어. Developer ID 공증이 없는 빌드는 macOS가 첫 실행을 차단할 수 있어.

```sh
curl -fsSL https://github.com/leesangb/mcp-hub/releases/latest/download/install.sh | /bin/sh
```

1. DMG로 직접 설치하는 경우 `mcp-hub.app`을 옆의 `Applications` 폴더로 드래그해. 복사가 끝나면 응용 프로그램에서 **MCP Hub**를 열어.
2. **서버 가져오기**에서 **복사만 하기**를 누르면 직접 연결을 유지한 채 서버가 허브에 등록돼. **전환 내용 보기…**에서 설정 파일과 연결 경로를 확인한 뒤 **백업 후 전환**을 누르면 직접 연결이 허브 연결로 바뀌어. 이름이 겹치면 **비교 및 해결…**에서 두 등록을 비교하고 새 이름으로 저장할 수 있어. 전환 직후 **전환 되돌리기**로 클라이언트 파일을 원래대로 복구할 수 있어. 허브 등록은 유지되고, 전환 이후 파일을 고쳤다면 원본 백업이 있는 허브 데이터 폴더의 `backups`에서 확인할 수 있어.
3. 사이드바의 **하네스(Harnesses)**에서 Codex, Claude Code, Claude Desktop, OpenCode, Cursor, VS Code, Windsurf 중 사용할 앱의 **Install Hub**를 눌러. 각 행에서 사용자 설정 경로, 설치 여부, 허브와 겹치는 직접 연결을 확인해. **연결 검토**에서 해당 파일의 서버를 허브로 전환할 수 있어. 다른 서버가 `hub` 이름을 쓰면 제안된 대체 이름으로 설치할 수 있어. 설정 파일을 고친 뒤에는 **다시 확인**을 눌러. 설치 버튼은 해당 클라이언트의 사용자 설정에 `hub`를 추가해. 설치 뒤 클라이언트를 다시 열어. 허브는 식별 가능한 클라이언트의 MCP 통신이 확인되면 하네스 화면에 마지막 확인 시각을 표시해. 이 기록은 허브를 다시 시작하면 새로 수집해. 수동으로 등록하려면 **Copy agent config**를 쓰거나 Codex에 아래 TOML을 추가해.

```toml
[mcp_servers.hub]
command = "/Applications/mcp-hub.app/Contents/MacOS/mcp-hub"
args = ["--stdio"]
```

4. 왼쪽에서 서버를 선택해. **Enable server**를 끄면 허브가 그 서버의 연결과 자동 체크를 중단해. 서버 등록 정보와 도구별 설정은 보존되고, 다시 켜면 즉시 연결을 시도해. 서버를 켠 상태에서 공개할 도구를 켜거나 꺼. 꺼진 도구는 목록에서 빠지고, 이전에 이름을 받아 둔 에이전트의 호출도 차단돼. 허브는 목록 변경 알림을 보내. 도구 목록을 캐시하는 클라이언트에서는 새로고침이나 재연결이 필요할 수 있어.
5. **General → Start at login**을 켜면 다음 macOS 로그인 때 창을 열지 않고 게이트웨이가 시작돼. 창을 닫아도 허브는 실행 중이고, Dock에서 다시 열 수 있어. **⌘Q**를 누르면 창과 Dock 아이콘이 숨고 게이트웨이는 계속 실행돼. 메뉴 막대의 MCP Hub 아이콘을 클릭하면 창이 다시 열려. 메뉴 막대의 **Quit MCP Hub**는 데스크톱 앱을 종료해. 브로커까지 종료하려면 터미널에서 `mh stop`를 실행해. 앱을 옮기면 에이전트 설정을 다시 복사하고 자동 실행을 껐다 켜 줘.

**Add Server…**에서는 이름과 전송 방식을 고르고 실행 파일 또는 서버 URL을 입력해. 로컬 프로세스 인수는 JSON 문자열 배열로, 환경 변수·헤더 같은 추가 설정은 **Other settings**에 JSON 객체로 넣을 수 있어. 저장하면 허브가 연결을 시도해. 사이드바와 메뉴 막대 아이콘의 우클릭 메뉴에 마지막 연결 상태와 응답 중인 서버 수가 표시돼. 예를 들어 `2/3 connected`는 비활성 서버를 포함한 등록 서버 3개 중 2개가 마지막 확인에 응답했다는 뜻이야.

**⌘F** 또는 사이드바 **도구 검색**에서 원래 이름이나 에이전트에 표시되는 이름으로 모든 서버의 도구를 찾아. 결과에서 상세 정보나 호출 테스트를 바로 열 수 있어. 도구 이름을 누르면 **Details**에서 원래 이름, 에이전트에 공개된 이름, 설명을 각각 볼 수 있어. **Schema**에서 서버가 제공한 입력·출력 스키마를 전환해. **Test Call**은 입력 스키마에 나온 예시·기본값이나 타입으로 편집 가능한 JSON을 채워 줘. 필요하면 값을 직접 수정하거나 **Fill Example**로 다시 채울 수 있어. 예시를 만들 수 없는 스키마는 직접 입력해. 인수를 확인하고 **Run Tool**을 누르면 선택한 서버에서 실제로 실행돼. 인수가 없는 도구는 `{}`로 호출해. 응답과 오류는 아래 **Response**에 표시되고, 꺼진 도구는 설명만 볼 수 있어.

화면 언어는 macOS의 앱 언어 설정을 따라 한국어 또는 영어로 표시돼. 서버의 마지막 확인 날짜와 시간은 Mac의 현지 시간대로 표시돼.

상태 화면의 지연 시간은 도구 목록을 읽거나, 도구가 없는 서버에 상태 요청을 보내 응답받는 데 걸린 시간이야. 새 연결에서는 초기 핸드셰이크도 포함해. 자동 상태 확인은 기본 5분 주기야. **General → Server health checks**에서 수동만, 5분, 15분, 1시간, 3시간, 하루 중 선택해. 수동 모드에서도 서버를 처음 등록하거나 켜면 연결을 시도하고, **Check now**로 즉시 확인할 수 있어.

## 터미널에서 관리하기

`mh tui`, 데스크톱 앱, 에이전트의 `--stdio` 연결은 같은 프로필의 Rust 게이트웨이를 공유해. 첫 연결 때 macOS의 사용자 launchd 서비스로 시작하고 이미 실행 중이면 그대로 연결해. 창이나 TUI를 종료해도 게이트웨이는 계속 동작해. `mh stop`은 이 프로필의 게이트웨이와 현재 연결을 종료해. `status`는 현재 상태만 확인해. HTTP로 접속할 때는 먼저 `mh`으로 리스너를 시작할 수 있어.

릴리스의 `install.sh`를 받아 `/bin/sh install.sh`를 실행하면 앱과 CLI만 설치돼. 나중에 `mh app`으로 열거나, 설치 직후 열고 싶으면 `/bin/sh install.sh --open`을 쓰면 돼. 다운로드 주소가 포함된 설치기는 DMG를 받고 SHA-256을 확인해. DMG를 이미 받았거나 로컬 빌드를 사용한다면 `/bin/sh scripts/install.sh ./dist/MCP-Hub-macOS-arm64.dmg`로 설치할 수 있어. 새 설치 위치는 `~/Applications/mcp-hub.app`이야. 기존 앱은 같은 위치에서 업데이트하고 CLI를 `~/.local/bin`에 연결해.

앱을 응용 프로그램 폴더에 복사한 뒤 **일반 → CLI 설치**를 눌러. `~/.local/bin/mh`에서 앱의 실행 파일로 연결돼. 터미널에서 명령을 찾지 못하면 `export PATH="$HOME/.local/bin:$PATH"`를 현재 셸과 `~/.zshrc`에 적용해. 터미널에서도 같은 설치 작업을 실행할 수 있어.

```sh
"/Applications/mcp-hub.app/Contents/MacOS/mcp-hub" install-cli
```

```sh
mh             # 브로커 시작 또는 재사용
mh tui         # 터미널 화면 열기
mh app         # 데스크톱 창 열기
mh stop        # 브로커 종료
mh list
mh status
mh status github --json
mh import                      # 가져올 수 있는 서버와 출처 조회
mh import github               # 선택한 서버를 허브에 복사
mh import github --file .mcp.json --as project-github

mh add docs --url https://docs.example.com/mcp
mh add local -- /absolute/path/to/my-mcp --stdio
mh add legacy --sse https://example.com/sse
mh add internal --config ./server.json
```

`list`는 등록 여부와 전송 방식을, `status`는 마지막으로 관측한 연결 상태, 활성 도구 수/전체 수, 확인 시각(UTC)을 보여줘. 앱이 꺼져 있어도 목록 조회와 서버 추가가 가능해. 게이트웨이가 꺼진 동안 추가한 서버는 다음 게이트웨이 시작 때 연결해. 게이트웨이가 실행 중이면 즉시 반영돼. 같은 이름은 덮어쓰지 않아. `--`로 추가한 stdio 서버는 명령을 실행한 디렉터리에서 시작해.

`--config`는 허브 설정의 서버 한 개에 해당하는 JSON 객체를 받아. 헤더, 환경 변수, OAuth 등 아래 설정을 그대로 쓸 수 있고, 파일명 대신 `-`를 주면 표준 입력으로 받아. `list`와 `status`에는 `--json`도 쓸 수 있어.

`import`는 앱과 같은 방식으로 로컬 하네스 설정을 찾아. 같은 이름이 여러 곳에 있으면 목록의 `--file 경로` 또는 `--source "출처"`로 선택하고, 허브에 이미 있는 이름은 `--as 새이름`으로 등록할 수 있어. 원본 하네스의 연결을 허브로 교체하려면 앱의 **서버 가져오기**에서 교체를 선택해.

`mh tui`는 터미널에서 서버 연결 상태와 도구를 탐색하는 화면이야. ↑↓로 서버를 고르고 Enter로 도구 목록에 들어가면 설명과 스키마가 보여. 도구에서 Enter를 누르면 JSON 예시를 편집할 수 있고, **Ctrl+R** 또는 **F5**를 누르면 실제 서버에 한 번 호출해. 결과에서는 Esc로 인수 편집에 돌아갈 수 있어. PNG, JPEG, GIF, WebP 결과의 첫 번째 미리보기 가능 이미지를 터미널에 표시해. 터미널에 맞춰 Kitty, iTerm2, Sixel 또는 문자 블록을 사용해. 앱이 꺼져 있어도 서버 목록을 보고 추가하거나 가져올 수 있어.

TUI에서 **m**을 누르면 일반, 하네스, 도구 검색, 서버 추가, 서버 가져오기 메뉴가 열려. **a**로 직접 추가하고 **i**로 로컬 설정에서 가져올 수 있어. 추가 폼은 Tab으로 이동하고 연결 방식은 ← →로 바꿔. stdio 인수는 한 줄에 하나씩 입력하고 헤더나 OAuth는 추가 설정 JSON에 넣어. F5 또는 Ctrl+S로 등록해. 가져오기에서는 **f**로 프로젝트 설정 파일을 지정할 수 있어. **/**는 전체 도구 검색, **Space**는 선택한 서버나 도구 켜기·끄기, **c**는 해당 서버의 상태 확인이야.

## 직접 등록하고 인증하기

**General → Edit config…**는 `~/Library/Application Support/MCP Hub/config.json`을 열어. 저장하면 실행 중인 허브에 반영돼. 서버 항목을 삭제하면 연결이 해제돼.

```json
{
  "mcpServers": {
    "local-tools": {
      "command": "/absolute/path/to/my-mcp",
      "args": ["--stdio"],
      "disabledTools": ["publish"]
    },
    "internal": {
      "url": "https://mcp.example.com/mcp",
      "headers": {"X-Workspace": "engineering"},
      "bearerTokenEnv": "INTERNAL_MCP_TOKEN"
    },
    "workspace": {
      "url": "https://workspace.example.com/mcp",
      "auth": "oauth"
    },
    "legacy": {
      "type": "sse",
      "url": "https://legacy.example.com/sse"
    }
  }
}
```

- **stdio** 서버에는 실행 파일, 인수 배열, `cwd`, `env`를 지정할 수 있어. 앱은 실행 파일을 직접 시작해. 셸 전용 설정에 의존하는 명령은 절대 경로를 사용하는 편이 확실해.
- **Streamable HTTP**가 URL 서버의 기본 전송 방식이야. 기존 HTTP+SSE 서버는 `"type": "sse"`로 지정해.
- **헤더와 환경 변수**는 `headers`, `bearerTokenEnv`, `envHeaders`로 설정해. `headers`와 stdio의 `env` 값에서 `${NAME}`이나 `${env:NAME}`을 쓸 수 있어. 게이트웨이는 macOS 사용자 launchd 환경에서 실행돼. 터미널에서만 설정한 인증 환경 변수는 별도로 게이트웨이 환경에 제공해야 해.
- **OAuth**는 서버를 선택하고 **Sign in with browser**를 눌러 시작해. 공개 클라이언트의 동적 등록과 PKCE를 지원해. 미리 등록한 공개 클라이언트는 `clientId`를 지정하고 리디렉션 URI를 `http://127.0.0.1:33419/callback`으로 등록해. 필요한 경우 `scopes` 배열을 추가해. 로그인은 한 번에 하나씩 진행해.
- **도구 정책**은 서버의 원래 도구 이름을 사용해. `disabledTools`로 특정 도구를 끄고, `enabledTools` 배열로 허용 목록을 정할 수 있어. 에이전트에는 보통 `github__search`, `jira__search`처럼 표시돼. 서버 이름은 `mcpServers`의 키로 정해. 특수 문자나 길이 제한 때문에 이름이 겹칠 수 있을 때만 짧은 해시를 붙여. 특정 도구의 공개 이름을 직접 정하려면 서버 항목에 `"toolNames": {"search": "find_issues"}`를 추가해. 두 서버에 같은 별칭을 주면 각각 서버 이름을 붙여 구분해. 도구를 꺼 두면 별칭으로도 호출할 수 없어. 초기 버전의 해시 이름도 계속 호출할 수 있어. 원래 이름만 요청하면 출처를 하나로 확인할 수 있을 때 전달해.
- **저장 위치**는 현재 사용자 전용 앱 디렉터리야. 허브가 쓰는 설정과 OAuth 토큰 파일은 권한 `0600`으로 저장해. 설정에 직접 쓴 헤더 값과 토큰 캐시는 디스크에 평문으로 있어. 에이전트와의 통신은 이 디렉터리의 Unix 소켓을 사용해.

클라이언트 경로를 확인할 수 있는 로컬 설정에는 교체 버튼이 표시돼. **Choose file…**로 프로젝트의 설정 파일도 선택할 수 있어. Claude Code 프로젝트별 등록은 해당 프로젝트 안에서 교체돼. OpenCode는 새 설정에 V2 형식을 쓰고, 기존 V1 서버 목록은 그 형식을 유지해. mcporter나 서버 카드처럼 가져오기만 지원하는 소스에는 **Import**가 표시돼. 가져오기 화면은 해석할 수 없는 설정이 붙은 항목에 경고를 표시해. 같은 이름으로 이미 등록된 서버는 덮어쓰지 않아. 수동으로 추가할 때는 `mcpServers` 아래에서 다른 이름을 사용할 수 있어.

## 프로토콜과 연결 방식

허브는 에이전트와 업스트림의 프로토콜 버전을 각각 협상해. MCP 2026-07-28의 요청 단위 메타데이터와 이전 버전의 `initialize`를 처리해. 도구 외에도 프롬프트, 리소스와 URI 템플릿, 자동 완성, 변경 구독을 중계해. 샘플링·루트·입력 요청은 에이전트가 제공한 기능을 사용해. [MCP 명세](https://modelcontextprotocol.io/specification/2026-07-28)

- **MCP Apps** 도구가 가리키는 UI 리소스와 콘텐츠 정책을 전달해. 화면을 표시하려면 Apps를 지원하는 에이전트가 필요해. 앱이 자기 서버의 도구를 다시 부르면 공개 이름을 쓰거나 도구 메타데이터의 `local.mcp-hub/toolNames`에서 이름을 찾을 수 있어. 서로 다른 두 앱이 같은 짧은 이름만 보내면 허브가 요청할 수 있는 서버 이름을 알려줘.
- **Skills**는 목록, 메타데이터, 본문과 디렉터리 읽기를 지원해. 서버별로 URI를 구분하고 파일의 원본 바이트와 무결성 해시를 유지해.
- **Tasks와 Events**는 업스트림의 기능 광고에 따라 활성화돼. 2025-11-25의 실험적 Tasks도 해당 버전에서 생성·목록·상태·결과·취소와 작업 중 입력을 중계해. 세대가 서로 다를 때도 추가 입력과 결과를 해당 세대의 형식으로 변환해. 현행 Tasks의 작업 ID는 원래 서버에 연결되고 허브를 재시작한 뒤에도 조회할 수 있어. 이벤트는 폴링·푸시·웹훅을 중계해. 서로 다른 서버에서 웹훅 이벤트 이름이 겹치면 서명된 원본의 출처를 보존할 수 있는 경우에만 웹훅을 제공해.
- **서버 카드 가져오기**는 Import 화면에서 카드 또는 AI Catalog 주소를 붙여넣고 등록할 항목을 선택해.
- **인증**은 브라우저 OAuth에서 `clientMetadataUrl`, `redirectUri`, `clientId`, `scopes`를 지정할 수 있어. `dpop: true`는 토큰을 로컬 서명 키와 결합해. `auth: "client_credentials"`에는 `expectedIssuer`, `clientId`와 `clientSecretEnv` 또는 `privateKeyEnv`를 지정해. 기업 IdP를 쓰는 `auth: "enterprise"`에는 `expectedIssuer`, `clientId`, `clientSecretEnv`, `idpUrl`, `idpClientId`, `idTokenEnv`를 지정해. 워크로드 JWT에는 `auth: "workload"`, `expectedIssuer`와 `assertionFile` 또는 `assertionEnv`를 써. 값이 `Env`로 끝나는 항목에는 비밀을 보관한 환경 변수의 이름을 넣어.

에이전트에서 HTTP로 연결하려면 설정 파일의 최상위에 아래 항목을 추가하고 앱을 실행하는 환경에 토큰을 설정해. 주소는 `http://127.0.0.1:4180/mcp`이고 요청에는 `Authorization: Bearer <토큰>` 헤더가 필요해. 원본 이름을 하드코딩한 Apps나 동명 웹훅 이벤트에 특정 서버의 문맥이 필요하면 같은 주소에 `?server=github`를 붙여. 해당 서버에서 켠 도구만 보이고, 원래 이름으로 호출할 수 있어. 기존 HTTP+SSE 에이전트는 같은 포트의 `/sse`에 연결해. 기본 stdio 연결에는 이 설정이 필요 없어.

```json
{"agentHttp":{"port":4180,"tokenEnv":"MCP_HUB_AGENT_TOKEN"},"mcpServers":{}}
```

## 소스에서 실행

macOS, Rust 1.100 이상, Xcode Command Line Tools이 필요해.

```sh
cargo run --locked
```

배포용 앱을 만들려면 다음을 실행해.

```sh
./scripts/bundle.sh
open "dist/mcp-hub.app"
```

다른 Mac에 전달할 설치 파일은 `./scripts/dmg.sh`로 만들어. Apple Silicon에서 기본 설정으로 빌드하면 `dist/MCP-Hub-macOS-arm64.dmg`가 생겨.

### CI에서 릴리스하기

`main`에 푸시하면 GitHub Actions가 Apple Silicon macOS에서 테스트하고 DMG로 새 설치까지 확인해. 배포할 때는 `Cargo.toml`의 패키지 버전을 올리고 `cargo check`로 갱신한 `Cargo.lock`을 함께 커밋해. 해당 커밋에 버전과 일치하는 태그를 푸시하면 검증을 통과한 DMG와 설치기가 GitHub Release에 올라가. 예를 들어 버전이 `0.3.1`이면 다음과 같아.

```sh
git tag v0.3.1
git push origin v0.3.1
```

공개된 설치기는 해당 태그의 DMG 주소와 SHA-256을 포함해. WT의 Homebrew 탭은 15분 간격으로 최신 공개 릴리스를 확인해 cask를 갱신해. 바로 반영하려면 탭의 Actions에서 **Sync MCP Hub cask → Run workflow**를 실행해. 사용자는 `brew upgrade --cask mcp-hub`로 업데이트해. 셸 설치를 사용했다면 릴리스 설치기를 다시 실행해.

CI 빌드는 ad hoc 서명을 사용해. 로컬에서 공증한 배포본을 만들 때는 `MCP_HUB_SIGN_IDENTITY`와 `MCP_HUB_NOTARY_PROFILE`을 설정하고 `./scripts/dmg.sh --release`를 실행해. 결과는 `dist/releases/v<버전>/`에 생겨.

AppKit 화면과 Rust 게이트웨이는 하나의 실행 파일에 들어 있어. 앱을 빌드하고 실행하는 데 Node.js가 필요 없어. 직접 등록한 서버의 명령이 `node`나 `npx`면 그 서버를 실행할 때는 Node.js가 필요해. 개발 중 다른 설정으로 실행하려면 앱과 `--stdio` 명령 양쪽에 같은 `MCP_HUB_HOME` 디렉터리를 지정해.

```sh
cargo test --locked
# 공식 JavaScript SDK와의 상호운용 테스트 (개발용 Node.js 22 이상)
npm ci
npm test
```

공식 적합성 검사를 재현하려면 TypeScript SDK의 `test/conformance/src/everythingServer.ts`를 로컬에서 띄운 뒤 `node scripts/conformance.mjs http://127.0.0.1:3000/mcp 2026-07-28`을 실행해. 마지막 인수를 `2025-11-25`로 바꾸면 해당 버전을 검사해. 검사기는 임시 허브에 참조 서버와 Tasks 테스트 서버를 등록하고 서버·클라이언트 양쪽을 실행해. [공식 검사 도구](https://github.com/modelcontextprotocol/conformance)

테스트는 임시 디렉터리와 로컬 MCP·OAuth 서버를 사용해. 네이티브 서버 선택과 도구 스위치, 로그인 항목 생성·해제, 두 에이전트의 도구 호출과 토글, 헤더, OAuth 재연결을 검사해.
