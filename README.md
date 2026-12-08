# MCP Hub

macOS에서 여러 MCP 서버를 에이전트에 한 번 등록해서 사용하는 GPUI 데스크톱 앱이야. 에이전트별 연결 명령은 앱 안의 게이트웨이에 요청을 전달하고, 게이트웨이는 서버 연결을 여러 에이전트가 공유해. 구형 서버가 샘플링이나 사용자 입력을 요청하면 요청한 에이전트 전용 연결을 사용해.

## 시작하기

1. 설치용 DMG를 열고 `MCP Hub.app`을 옆의 `Applications` 폴더로 드래그해. 복사가 끝나면 응용 프로그램에서 **MCP Hub**를 열어. 소스에서 빌드하는 방법은 아래에 있어.
2. **Import servers…**에서 Claude Desktop, Claude Code, Cursor, Codex, VS Code, Windsurf, mcporter 설정에 있는 서버를 선택해. 프로젝트 설정은 **Choose file…**로 JSON, JSONC 또는 TOML 파일을 열어. 가져오기는 선택한 서버의 설정을 복사해. 원본에서 이후에 바꾼 값은 별도로 반영해야 해.
3. **Copy agent config**로 복사한 `hub` 항목을 에이전트의 기존 MCP 설정에 추가해. Codex에서는 아래 TOML 형식을 사용하고 실행 경로를 설치 위치에 맞춰 줘.

```toml
[mcp_servers.hub]
command = "/Applications/MCP Hub.app/Contents/MacOS/mcp-hub"
args = ["--stdio"]
```

4. 왼쪽에서 서버를 선택하고 공개할 도구를 켜거나 꺼. 꺼진 도구는 목록에서 빠지고, 이전에 이름을 받아 둔 에이전트의 호출도 차단돼. 허브는 목록 변경 알림을 보내. 도구 목록을 캐시하는 클라이언트에서는 새로고침이나 재연결이 필요할 수 있어.
5. **Start at login**을 켜면 다음 macOS 로그인 때 창을 열지 않고 게이트웨이가 시작돼. 창을 닫아도 허브는 실행 중이고, Dock에서 다시 열 수 있어. **Quit MCP Hub**로 종료하면 에이전트 연결도 닫혀. 앱을 옮기면 에이전트 설정을 다시 복사하고 자동 실행을 껐다 켜 줘.

도구 행의 두 번째 줄에는 에이전트가 호출할 공개 이름이 표시돼.

상태 화면의 지연 시간은 도구 목록을 읽거나, 도구가 없는 서버에 상태 요청을 보내 응답받는 데 걸린 시간이야. 새 연결에서는 초기 핸드셰이크도 포함해. 허브는 30초마다 확인하고 **Check now**로 즉시 다시 확인할 수 있어.

## 직접 등록하고 인증하기

**Edit config…**는 `~/Library/Application Support/MCP Hub/config.json`을 열어. 저장하면 실행 중인 허브에 반영돼. 서버 항목을 삭제하면 연결이 해제돼.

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
- **헤더와 환경 변수**는 `headers`, `bearerTokenEnv`, `envHeaders`로 설정해. `headers`와 stdio의 `env` 값에서 `${NAME}`이나 `${env:NAME}`을 쓸 수 있어. Finder나 로그인 시 실행한 앱은 터미널의 셸 전용 환경 변수를 상속하지 않아.
- **OAuth**는 서버를 선택하고 **Sign in with browser**를 눌러 시작해. 공개 클라이언트의 동적 등록과 PKCE를 지원해. 미리 등록한 공개 클라이언트는 `clientId`를 지정하고 리디렉션 URI를 `http://127.0.0.1:33419/callback`으로 등록해. 필요한 경우 `scopes` 배열을 추가해. 로그인은 한 번에 하나씩 진행해.
- **도구 정책**은 서버의 원래 도구 이름을 사용해. `disabledTools`로 특정 도구를 끄고, `enabledTools` 배열로 허용 목록을 정할 수 있어. 에이전트에는 보통 `github__search`, `jira__search`처럼 표시돼. 서버 이름은 `mcpServers`의 키로 정해. 특수 문자나 길이 제한 때문에 이름이 겹칠 수 있을 때만 짧은 해시를 붙여. 특정 도구의 공개 이름을 직접 정하려면 서버 항목에 `"toolNames": {"search": "find_issues"}`를 추가해. 두 서버에 같은 별칭을 주면 각각 서버 이름을 붙여 구분해. 도구를 꺼 두면 별칭으로도 호출할 수 없어. 초기 버전의 해시 이름도 계속 호출할 수 있어. 원래 이름만 요청하면 출처를 하나로 확인할 수 있을 때 전달해.
- **저장 위치**는 현재 사용자 전용 앱 디렉터리야. 허브가 쓰는 설정과 OAuth 토큰 파일은 권한 `0600`으로 저장해. 설정에 직접 쓴 헤더 값과 토큰 캐시는 디스크에 평문으로 있어. 에이전트와의 통신은 이 디렉터리의 Unix 소켓을 사용해.

가져오기 화면은 해석할 수 없는 설정이 붙은 항목에 경고를 표시해. 같은 이름으로 이미 등록된 서버는 덮어쓰지 않아. 수동으로 추가할 때는 `mcpServers` 아래에서 다른 이름을 사용할 수 있어.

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

macOS, Rust 1.100 이상, Xcode Command Line Tools이 필요해. 로컬 빌드는 Metal 셰이더를 실행 시 컴파일해.

```sh
cargo run --locked
```

배포용 앱을 만들려면 다음을 실행해.

```sh
./scripts/bundle.sh
open "dist/MCP Hub.app"
```

다른 Mac에 전달할 설치 파일은 `./scripts/dmg.sh`로 만들어. Apple Silicon에서 기본 설정으로 빌드하면 `dist/MCP-Hub-macOS-arm64.dmg`가 생겨.

GPUI와 게이트웨이는 같은 Rust 실행 파일에 들어 있어. 앱을 빌드하고 실행하는 데 Node.js가 필요 없어. 직접 등록한 서버의 명령이 `node`나 `npx`면 그 서버를 실행할 때는 Node.js가 필요해. 개발 중 다른 설정으로 실행하려면 앱과 `--stdio` 명령 양쪽에 같은 `MCP_HUB_HOME` 디렉터리를 지정해.

```sh
cargo test --locked
# 공식 JavaScript SDK와의 상호운용 테스트 (개발용 Node.js 22 이상)
npm ci
npm test
```

공식 적합성 검사를 재현하려면 TypeScript SDK의 `test/conformance/src/everythingServer.ts`를 로컬에서 띄운 뒤 `node scripts/conformance.mjs http://127.0.0.1:3000/mcp 2026-07-28`을 실행해. 마지막 인수를 `2025-11-25`로 바꾸면 해당 버전을 검사해. 검사기는 임시 허브에 참조 서버와 Tasks 테스트 서버를 등록하고 서버·클라이언트 양쪽을 실행해. [공식 검사 도구](https://github.com/modelcontextprotocol/conformance)

테스트는 임시 디렉터리와 로컬 MCP·OAuth 서버를 사용해. GPUI 클릭, 로그인 항목 생성·해제, 두 에이전트의 도구 호출과 토글, 헤더, OAuth 재연결을 검사해.
