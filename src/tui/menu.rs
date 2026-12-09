use super::{App, Page, panel, plain, selection};
use crate::gateway::{
    HEALTH_INTERVALS,
    management::{self, Change, Request},
};
use anyhow::{Context, Result, ensure};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout},
    style::{Color, Style, Stylize},
    widgets::{Paragraph, Wrap},
};
use ratatui_textarea::TextArea;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Menu,
    General,
    Harnesses,
    Search,
    Add,
    Import,
    ImportFile,
    ImportName,
}

const ITEMS: [(Screen, &str, &str); 5] = [
    (Screen::General, "General", "일반"),
    (Screen::Harnesses, "Harnesses", "하네스"),
    (Screen::Search, "Find tool", "도구 검색"),
    (Screen::Add, "Add server", "서버 추가"),
    (Screen::Import, "Import servers", "서버 가져오기"),
];
const TRANSPORTS: [&str; 3] = ["stdio", "HTTP", "SSE"];

fn field(value: &str) -> TextArea<'static> {
    let mut field = TextArea::from(value.lines());
    field.set_cursor_line_style(Style::default());
    field
}

pub(super) struct Menu {
    screen: Screen,
    index: usize,
    field_index: usize,
    transport: usize,
    fields: Vec<TextArea<'static>>,
    rows: Vec<Value>,
    warnings: Vec<String>,
    file: Option<String>,
    pub error: String,
}

impl Menu {
    pub fn new() -> Self {
        Self {
            screen: Screen::Menu,
            index: 0,
            field_index: 0,
            transport: 0,
            fields: vec![],
            rows: vec![],
            warnings: vec![],
            file: None,
            error: String::new(),
        }
    }
    fn visit(&mut self, screen: Screen, app: &App) -> Result<()> {
        self.screen = screen;
        self.index = 0;
        self.field_index = 0;
        self.error.clear();
        self.warnings.clear();
        match screen {
            Screen::Add => {
                self.transport = 0;
                self.fields = (0..5).map(|_| field("")).collect();
            }
            Screen::Search => self.fields = vec![field("")],
            Screen::Import => {
                self.file = None;
                self.rows.clear();
                self.scan(None)?;
            }
            Screen::Harnesses => {
                self.rows.clear();
                self.rows = serde_json::from_value(management::execute(
                    &crate::directory(),
                    Request::Harnesses,
                )?)?;
            }
            Screen::General => {
                self.index = HEALTH_INTERVALS
                    .iter()
                    .position(|m| Some(*m) == app.catalog.interval)
                    .unwrap_or(1)
            }
            _ => {}
        }
        Ok(())
    }
    fn scan(&mut self, file: Option<String>) -> Result<()> {
        let (rows, warnings) = management::import_candidates(&crate::directory(), file.as_deref())?;
        self.rows = rows;
        self.warnings = warnings;
        self.file = file;
        self.index = 0;
        self.screen = Screen::Import;
        Ok(())
    }
    pub fn shortcut(&mut self, key: KeyCode, app: &App) -> Result<()> {
        self.visit(
            match key {
                KeyCode::Char('a') => Screen::Add,
                KeyCode::Char('i') => Screen::Import,
                KeyCode::Char('/') => Screen::Search,
                _ => Screen::Menu,
            },
            app,
        )
    }
    fn text(&self, i: usize) -> String {
        self.fields[i].lines().join("\n")
    }
    fn input_index(&self) -> Option<usize> {
        match self.screen {
            Screen::Add if self.field_index != 1 => Some(self.field_index),
            Screen::Search | Screen::ImportFile | Screen::ImportName => Some(0),
            _ => None,
        }
    }
    pub fn paste(&mut self, text: &str) {
        if let Some(i) = self.input_index() {
            let value = plain(text);
            if self.screen == Screen::Add && i >= 3 || !value.contains('\n') {
                self.fields[i].insert_str(value);
            } else {
                self.error = "Expected one line".into();
            }
        }
    }
    fn move_index(&mut self, count: usize, down: bool) {
        self.index = if down {
            self.index.saturating_add(1).min(count.saturating_sub(1))
        } else {
            self.index.saturating_sub(1)
        };
    }
    fn results(&self, app: &App) -> Vec<(usize, usize, String)> {
        let query = self.text(0).to_lowercase();
        app.catalog
            .servers
            .iter()
            .enumerate()
            .flat_map(|(si, s)| {
                s.tools.iter().enumerate().filter_map({
                    let q = &query;
                    move |(ti, t)| {
                        let title = format!("{} / {}", s.name, t.name);
                        (title.to_lowercase().contains(q)
                            || t.description
                                .as_deref()
                                .unwrap_or("")
                                .to_lowercase()
                                .contains(q))
                        .then(|| (si, ti, plain(&title)))
                    }
                })
            })
            .collect()
    }
    fn add(&self) -> Result<(String, Value)> {
        let name = self.text(0).trim().to_owned();
        let target = self.text(2).trim().to_owned();
        ensure!(
            !name.is_empty() && !target.is_empty(),
            "Enter a server name and a command or URL"
        );
        let extra = self.text(4);
        let mut entry = if extra.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&extra).context("Invalid options JSON")?
        };
        let object = entry
            .as_object_mut()
            .context("Options must be a JSON object")?;
        ensure!(
            ["command", "url", "type", "args"]
                .iter()
                .all(|key| !object.contains_key(*key)),
            "Set the command, URL, transport and arguments in their form fields"
        );
        if self.transport == 0 {
            entry["command"] = json!(target);
            entry["args"] = json!(
                self.fields[3]
                    .lines()
                    .iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            );
            if entry.get("cwd").is_none() {
                entry["cwd"] = json!(std::env::current_dir()?);
            }
        } else {
            entry["url"] = json!(target);
            if self.transport == 2 {
                entry["type"] = json!("sse");
            }
        }
        Ok((name, entry))
    }
    fn register(&self, app: &mut App) -> Result<()> {
        let (name, entry) = if self.screen == Screen::Add {
            self.add()?
        } else {
            let name = self.text(0).trim().to_owned();
            ensure!(!name.is_empty(), "Enter a server name");
            (
                name,
                self.rows.get(self.index).context("Select a server")?["entry"].clone(),
            )
        };
        management::execute(
            &crate::directory(),
            Request::Add {
                name: name.clone(),
                entry,
            },
        )?;
        app.select_after_save = Some(name);
        app.page = Page::Servers;
        app.scroll = 0;
        Ok(())
    }
    pub fn key(&mut self, key: KeyEvent, app: &mut App) -> Result<bool> {
        use KeyCode::*;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let save = key.code == F(5) || ctrl && key.code == Char('s');
        self.error.clear();
        if key.code == Esc {
            match self.screen {
                Screen::Menu => return Ok(true),
                Screen::ImportFile | Screen::ImportName => self.screen = Screen::Import,
                from => {
                    self.screen = Screen::Menu;
                    self.index = ITEMS.iter().position(|i| i.0 == from).unwrap_or(0);
                }
            }
            return Ok(false);
        }
        match self.screen {
            Screen::Menu => match key.code {
                Up | Down => self.move_index(ITEMS.len(), key.code == Down),
                Enter => self.visit(ITEMS[self.index].0, app)?,
                Char('q') => return Ok(true),
                Char('a' | 'i' | '/') => self.shortcut(key.code, app)?,
                _ => {}
            },
            Screen::Add => {
                if save {
                    self.register(app)?;
                    return Ok(true);
                }
                match key.code {
                    Tab | BackTab | Enter if key.code != Enter || self.field_index < 3 => {
                        let step = if key.code == BackTab { 4 } else { 1 };
                        self.field_index = (self.field_index + step) % 5;
                        if self.transport != 0 && self.field_index == 3 {
                            self.field_index = (self.field_index + step) % 5;
                        }
                    }
                    Left | Right | Char(' ') if self.field_index == 1 => {
                        self.transport =
                            (self.transport + if key.code == Left { 2 } else { 1 }) % 3;
                    }
                    _ => self.type_key(key),
                }
            }
            Screen::Import => match key.code {
                Up | Down => self.move_index(self.rows.len(), key.code == Down),
                Char('r') => self.scan(self.file.clone())?,
                Char('f') => {
                    self.screen = Screen::ImportFile;
                    self.fields = vec![field(self.file.as_deref().unwrap_or(""))];
                }
                Enter if !self.rows.is_empty() => {
                    self.fields = vec![field(self.rows[self.index]["name"].as_str().unwrap_or(""))];
                    self.fields[0].select_all();
                    self.screen = Screen::ImportName;
                }
                _ => {}
            },
            Screen::ImportFile if key.code == Enter => {
                let path = self.text(0);
                let path = path.trim();
                self.scan((!path.is_empty()).then(|| {
                    path.strip_prefix("~/")
                        .map(|s| crate::home().join(s).to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.to_owned())
                }))?;
            }
            Screen::ImportName if key.code == Enter || save => {
                self.register(app)?;
                return Ok(true);
            }
            Screen::ImportFile | Screen::ImportName => self.type_key(key),
            Screen::Search => {
                let results = self.results(app);
                match key.code {
                    Up | Down => self.move_index(results.len(), key.code == Down),
                    Enter => {
                        if let Some((s, t, _)) = results.get(self.index) {
                            app.server = *s;
                            app.tool = *t;
                            app.page = Page::Tools;
                            app.scroll = 0;
                            return Ok(true);
                        }
                    }
                    _ => {
                        self.type_key(key);
                        self.index = 0;
                    }
                }
            }
            Screen::General => match key.code {
                Up | Down => self.move_index(HEALTH_INTERVALS.len() + 1, key.code == Down),
                Enter if self.index == HEALTH_INTERVALS.len() => {
                    let path = crate::login_path();
                    let enable = !path.is_file();
                    crate::login_item(&path, &std::env::current_exe()?, enable)?;
                }
                Enter => {
                    let minutes = HEALTH_INTERVALS[self.index];
                    management::execute(
                        &crate::directory(),
                        Request::Manage(Change::SetHealthInterval { minutes }),
                    )?;
                    app.catalog.interval = Some(minutes);
                }
                _ => {}
            },
            Screen::Harnesses => match key.code {
                Up | Down => self.move_index(self.rows.len(), key.code == Down),
                Char('r') => self.visit(Screen::Harnesses, app)?,
                _ if save && !self.rows.is_empty() => {
                    let row = &self.rows[self.index];
                    ensure!(
                        matches!(
                            row["state"].as_str(),
                            Some("ready" | "newFile" | "nameConflict")
                        ),
                        "This harness is already configured or blocked"
                    );
                    let index = self.index;
                    management::execute(
                        &crate::directory(),
                        Request::Manage(Change::InstallClient {
                            client: row["client"].as_str().context("Missing client")?.into(),
                            registration_name: row["name"]
                                .as_str()
                                .context("Missing registration name")?
                                .into(),
                        }),
                    )?;
                    self.visit(Screen::Harnesses, app)?;
                    self.index = index.min(self.rows.len().saturating_sub(1));
                }
                _ => {}
            },
        }
        Ok(false)
    }
    fn type_key(&mut self, key: KeyEvent) {
        if let Some(i) = self.input_index() {
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('a') {
                self.fields[i].select_all();
            } else if self.screen == Screen::Add && i >= 3 || key.code != KeyCode::Enter {
                self.fields[i].input(key);
            }
        }
    }
    pub fn draw(&mut self, f: &mut Frame, app: &App) {
        use Constraint::*;
        let tr = |en: &'static str, ko: &'static str| app.tr(en, ko);
        let [header, body, notice, hints] =
            Layout::vertical([Length(1), Min(0), Length(1), Length(1)]).areas(f.area());
        let section = match self.screen {
            Screen::ImportName | Screen::ImportFile => Screen::Import,
            s => s,
        };
        let title = ITEMS
            .iter()
            .find(|i| i.0 == section)
            .map(|i| tr(i.1, i.2))
            .unwrap_or(tr("Menu", "메뉴"));
        f.render_widget(
            Paragraph::new(format!(" MCP Hub  /  {title}")).bold(),
            header,
        );
        let navigation = tr(
            "↑↓ select   Enter open   Esc back",
            "↑↓ 선택   Enter 열기   Esc 뒤로",
        );
        let help = match self.screen {
            Screen::Menu => {
                selection(
                    f,
                    body,
                    tr("Menu", "메뉴"),
                    ITEMS.iter().map(|i| tr(i.1, i.2).to_owned()).collect(),
                    self.index,
                    true,
                    "",
                );
                navigation
            }
            Screen::Add => {
                let name = tr("Server name", "서버 이름");
                let transport = tr("Transport · ← →", "연결 방식 · ← →");
                let target = if self.transport == 0 {
                    tr("Executable", "실행 파일")
                } else {
                    "URL"
                };
                let args = tr("Arguments · one per line", "실행 인수 · 한 줄에 하나");
                let options = tr("Additional options · JSON", "추가 설정 · JSON");
                let rects = Layout::vertical([
                    Length(3),
                    Length(3),
                    Length(3),
                    if self.transport == 0 {
                        Length((body.height / 4).clamp(3, 6))
                    } else {
                        Length(0)
                    },
                    Min(3),
                ])
                .split(body);
                for (i, label) in [name, transport, target, args, options]
                    .into_iter()
                    .enumerate()
                {
                    if i == 3 && self.transport != 0 {
                        continue;
                    }
                    let block = panel(label, self.field_index == i);
                    if i == 1 {
                        f.render_widget(
                            Paragraph::new(TRANSPORTS[self.transport]).block(block),
                            rects[i],
                        );
                    } else {
                        self.fields[i].set_cursor_style(if self.field_index == i {
                            Style::new().reversed()
                        } else {
                            Style::default()
                        });
                        self.fields[i].set_block(block);
                        self.fields[i].set_placeholder_text(match i {
                            2 if self.transport == 0 => "/path/to/mcp-server",
                            2 => "https://example.com/mcp",
                            4 if self.transport == 0 => r#"{"env":{"PROJECT":"my-project"}}"#,
                            4 => r#"{"auth":"oauth"}"#,
                            _ => "",
                        });
                        f.render_widget(&self.fields[i], rects[i]);
                    }
                }
                tr(
                    "Tab field   ← → transport   F5 / Ctrl+S register   Esc back",
                    "Tab 항목 이동   ← → 연결 방식   F5 / Ctrl+S 등록   Esc 뒤로",
                )
            }
            Screen::Import => {
                let [list, info] =
                    Layout::vertical([Min(3), Length((body.height / 3).clamp(3, 8))]).areas(body);
                let rows = self
                    .rows
                    .iter()
                    .map(|r| format!("{}  ·  {}", value(r, "name"), value(r, "source")))
                    .collect();
                selection(
                    f,
                    list,
                    tr("Available servers", "가져올 서버"),
                    rows,
                    self.index,
                    true,
                    tr(
                        "No candidates · press f to choose a file",
                        "후보 없음 · f로 설정 파일 선택",
                    ),
                );
                let mut details = self
                    .rows
                    .get(self.index)
                    .map(|r| value(r, "path"))
                    .or_else(|| self.file.clone())
                    .unwrap_or_default();
                for w in &self.warnings {
                    details.push('\n');
                    details.push_str(&plain(w));
                }
                f.render_widget(
                    Paragraph::new(details)
                        .block(panel(tr("Source", "출처"), false))
                        .wrap(Wrap { trim: false }),
                    info,
                );
                tr(
                    "↑↓ select   Enter import a copy   f choose file   r rescan   Esc back",
                    "↑↓ 선택   Enter 복사해서 가져오기   f 파일 선택   r 다시 검색   Esc 뒤로",
                )
            }
            Screen::ImportFile | Screen::ImportName => {
                let [box_area, info] = Layout::vertical([Length(3), Min(0)]).areas(body);
                let (label, hint) = if self.screen == Screen::ImportFile {
                    (
                        tr("Config file path", "설정 파일 경로"),
                        tr(
                            "Leave empty to scan known locations.",
                            "비우면 기본 경로에서 찾아.",
                        )
                        .to_owned(),
                    )
                } else {
                    (
                        tr("Register as", "허브에 등록할 이름"),
                        self.rows
                            .get(self.index)
                            .map(|r| format!("{}\n{}", value(r, "source"), value(r, "path")))
                            .unwrap_or_default(),
                    )
                };
                self.fields[0].set_block(panel(label, true));
                f.render_widget(&self.fields[0], box_area);
                f.render_widget(Paragraph::new(hint).wrap(Wrap { trim: false }), info);
                tr("Enter apply   Esc back", "Enter 적용   Esc 뒤로")
            }
            Screen::Search => {
                let [query, list] = Layout::vertical([Length(3), Min(0)]).areas(body);
                self.fields[0].set_block(panel(
                    tr(
                        "Server, tool or description",
                        "서버 이름, 도구 이름 또는 설명",
                    ),
                    true,
                ));
                f.render_widget(&self.fields[0], query);
                selection(
                    f,
                    list,
                    tr("Results", "검색 결과"),
                    self.results(app).into_iter().map(|(_, _, s)| s).collect(),
                    self.index,
                    true,
                    tr("No matching tools", "일치하는 도구 없음"),
                );
                navigation
            }
            Screen::General => {
                let mut rows: Vec<String> = HEALTH_INTERVALS
                    .iter()
                    .map(|&n| {
                        let mark = if Some(n) == app.catalog.interval {
                            "●"
                        } else {
                            "○"
                        };
                        let period = match n {
                            0 => tr("Manual", "수동"),
                            5 => tr("5 minutes", "5분"),
                            15 => tr("15 minutes", "15분"),
                            60 => tr("1 hour", "1시간"),
                            180 => tr("3 hours", "3시간"),
                            _ => tr("1 day", "하루"),
                        };
                        format!(
                            "{mark}  {}  ·  {period}",
                            tr("Check interval", "서버 확인 주기")
                        )
                    })
                    .collect();
                rows.push(format!(
                    "{}  {}",
                    if crate::login_path().is_file() {
                        "●"
                    } else {
                        "○"
                    },
                    tr("Start at login", "로그인 시 시작")
                ));
                selection(f, body, tr("General", "일반"), rows, self.index, true, "");
                tr(
                    "↑↓ select   Enter apply   Esc back",
                    "↑↓ 선택   Enter 적용   Esc 뒤로",
                )
            }
            Screen::Harnesses => {
                let [list, detail] = Layout::vertical([
                    Length((self.rows.len() as u16 + 2).min(body.height / 2)),
                    Min(0),
                ])
                .areas(body);
                let rows = self
                    .rows
                    .iter()
                    .map(|r| {
                        let state = match r["state"].as_str() {
                            Some("installed") => tr("Installed", "설치됨"),
                            Some("nameConflict") => tr("Name conflict", "이름 충돌"),
                            Some("blocked") => tr("Blocked", "설치 불가"),
                            _ => tr("Not installed", "설치 전"),
                        };
                        format!("{}  ·  {state}", value(r, "client"))
                    })
                    .collect();
                selection(
                    f,
                    list,
                    tr("Harnesses", "하네스"),
                    rows,
                    self.index,
                    true,
                    tr("No harnesses", "하네스 없음"),
                );
                if let Some(row) = self.rows.get(self.index) {
                    let mut lines = vec![value(row, "path")];
                    if row["name"].is_string() {
                        lines.push(format!(
                            "{}  {}",
                            tr("Registration name", "등록 이름"),
                            value(row, "name")
                        ));
                    }
                    if row["reason"].is_string() {
                        lines.push(value(row, "reason"));
                    }
                    for (key, label) in [
                        (
                            "duplicates",
                            tr("Also connected directly", "직접 연결 중복"),
                        ),
                        (
                            "different",
                            tr("Same name with different settings", "동일 이름의 다른 설정"),
                        ),
                        ("overrides", tr("Project overrides", "프로젝트별 재정의")),
                    ] {
                        if let Some(values) = row[key].as_array().filter(|v| !v.is_empty()) {
                            lines.push(format!(
                                "{label}  {}",
                                values
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(plain)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                    }
                    f.render_widget(
                        Paragraph::new(lines.join("\n"))
                            .wrap(Wrap { trim: false })
                            .block(panel(tr("Configuration", "등록 설정"), false)),
                        detail,
                    );
                }
                tr(
                    "↑↓ select   F5 / Ctrl+S install   r reload   Esc back",
                    "↑↓ 선택   F5 / Ctrl+S 허브 설치   r 갱신   Esc 뒤로",
                )
            }
        };
        let error = match self.error.as_str() {
            "Enter a server name and a command or URL" => tr(
                "Enter a server name and a command or URL",
                "서버 이름과 실행 파일 또는 URL을 입력해.",
            ),
            "Server already registered" => tr(
                "Server already registered",
                "이미 등록된 서버 이름이야. 다른 이름을 입력해.",
            ),
            "Expected an existing configuration file" => tr(
                "Expected an existing configuration file",
                "설정 파일 경로를 확인해.",
            ),
            "Invalid options JSON" => tr("Invalid options JSON", "추가 설정의 JSON 형식을 확인해."),
            "Options must be a JSON object" => tr(
                "Options must be a JSON object",
                "추가 설정은 JSON 객체로 입력해.",
            ),
            "Open mcp-hub.app to apply this change" => tr(
                "Open mcp-hub.app to apply this change",
                "이 설정을 적용하려면 mcp-hub.app을 열어줘.",
            ),
            other => other,
        };
        f.render_widget(Paragraph::new(error).fg(Color::Yellow), notice);
        f.render_widget(Paragraph::new(help).fg(Color::Cyan), hints);
    }
}
fn value(row: &Value, key: &str) -> String {
    plain(row[key].as_str().unwrap_or(""))
}
