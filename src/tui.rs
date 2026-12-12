mod menu;
mod result;

use crate::gateway::management::{self, Request};
use anyhow::{Context, Result, ensure};
use ratatui::{
    Frame,
    crossterm::{
        event::{
            self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent,
            KeyEventKind, KeyModifiers,
        },
        execute,
    },
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, List, ListState, Paragraph, Wrap},
};
use ratatui_image::{StatefulImage, picker::Picker};
use ratatui_textarea::TextArea;
use result::Output;
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::{CStr, c_char},
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn hub_example_json(bytes: *const u8, length: usize) -> *mut c_char;
}

fn example(schema: &Value) -> Option<String> {
    let bytes = serde_json::to_vec(schema).ok()?;
    // The Foundation helper returns an owned, NUL-terminated copy or null for manual input.
    let ptr = unsafe { hub_example_json(bytes.as_ptr(), bytes.len()) };
    if ptr.is_null() {
        return None;
    }
    let value = unsafe { serde_json::from_slice::<Value>(CStr::from_ptr(ptr).to_bytes()) };
    unsafe { libc::free(ptr.cast()) };
    serde_json::to_string_pretty(&value.ok()?).ok()
}

fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect()
}

#[derive(Default, Deserialize)]
struct Catalog {
    running: bool,
    servers: Vec<Server>,
    #[serde(default, rename = "healthCheckIntervalMinutes")]
    interval: Option<u64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Server {
    name: String,
    enabled: bool,
    status: String,
    transport: String,
    enabled_tools: Option<u64>,
    total_tools: Option<u64>,
    #[serde(default)]
    tools: Vec<Tool>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tool {
    name: String,
    enabled: bool,
    description: Option<String>,
    input_schema: Value,
    output_schema: Value,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Servers,
    Tools,
    Edit,
    Waiting,
    Result,
}

enum Update {
    Catalog(u64, Result<Catalog>),
    Result(Result<Value>),
}

struct App {
    menu: Option<menu::Menu>,
    generation: u64,
    select_after_save: Option<String>,
    catalog: Catalog,
    server: usize,
    tool: usize,
    page: Page,
    editor: TextArea<'static>,
    output: Option<Output>,
    scroll: u16,
    notice: String,
    picker: Picker,
    tx: mpsc::Sender<Update>,
    refreshing: bool,
    refreshed: Instant,
    korean: bool,
}

impl App {
    fn tr(&self, en: &'static str, ko: &'static str) -> &'static str {
        if self.korean { ko } else { en }
    }
    fn server(&self) -> Option<&Server> {
        self.catalog.servers.get(self.server)
    }
    fn tool(&self) -> Option<&Tool> {
        self.server()?.tools.get(self.tool)
    }
    fn browsing(&self) -> bool {
        self.menu.is_none() && matches!(self.page, Page::Servers | Page::Tools)
    }

    fn refresh(&mut self) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        self.generation += 1;
        let generation = self.generation;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = management::execute(&crate::directory(), Request::Catalog)
                .and_then(|v| Ok(serde_json::from_value(v)?));
            let _ = tx.send(Update::Catalog(generation, result));
        });
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::Catalog(generation, report) => {
                if generation != self.generation {
                    return;
                }
                self.refreshing = false;
                self.refreshed = Instant::now();
                // The editor and result belong to the server and tool chosen when opened.
                if !matches!(self.page, Page::Servers | Page::Tools) {
                    return;
                }
                match report {
                    Ok(report) => {
                        let saved = self.select_after_save.take();
                        let old = saved.as_ref().or_else(|| self.server().map(|s| &s.name));
                        let index = report.servers.iter().position(|s| Some(&s.name) == old);
                        let old_tool = self.tool().map(|t| &t.name);
                        self.tool = index
                            .and_then(|i| {
                                report.servers[i]
                                    .tools
                                    .iter()
                                    .position(|t| Some(&t.name) == old_tool)
                            })
                            .unwrap_or(0);
                        self.server = index.unwrap_or(0);
                        self.catalog = report;
                        self.notice = saved
                            .map(|name| {
                                format!("{} {}", self.tr("Registered", "등록됨"), plain(&name))
                            })
                            .unwrap_or_default();
                    }
                    Err(e) => {
                        self.catalog = Catalog::default();
                        self.notice = if e.to_string() == "Invalid management request" {
                            self.tr(
                                "Reopen the updated mcp-hub.app to use the TUI.",
                                "업데이트한 mcp-hub.app을 다시 열어줘.",
                            )
                            .into()
                        } else {
                            plain(&e.to_string())
                        };
                    }
                }
            }
            Update::Result(reply) => {
                self.page = Page::Result;
                self.scroll = 0;
                self.output = Some(match reply {
                    Ok(v) => Output::from_reply(v, &self.picker),
                    Err(e) => Output {
                        text: plain(&e.to_string()),
                        image: None,
                    },
                });
            }
        }
    }

    fn edit(&mut self) {
        let Some(tool) = self.tool() else { return };
        if !tool.enabled || self.server().is_none_or(|s| s.status != "Connected") {
            self.notice = self
                .tr(
                    "Tool unavailable or disabled",
                    "연결됐고 활성화된 도구만 호출할 수 있어",
                )
                .into();
            return;
        }
        let sample = example(&tool.input_schema);
        self.notice = if sample.is_none() {
            self.tr(
                "Enter arguments for this schema",
                "스키마에 맞는 인수를 입력해",
            )
            .into()
        } else {
            String::new()
        };
        self.editor = TextArea::from(sample.as_deref().unwrap_or("{}").lines());
        self.editor.set_cursor_line_style(Style::default());
        self.page = Page::Edit;
    }

    fn submit(&mut self) -> Result<()> {
        let arguments: Value = serde_json::from_str(&self.editor.lines().join("\n"))?;
        ensure!(arguments.is_object(), "Arguments must be a JSON object");
        let request = Request::TestTool {
            server: self.server().context("Select a server")?.name.clone(),
            tool: self.tool().context("Select a tool")?.name.clone(),
            arguments,
        };
        self.page = Page::Waiting;
        self.notice.clear();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Update::Result(management::execute(
                &crate::directory(),
                request,
            )));
        });
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        use KeyCode::*;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(mut menu) = self.menu.take() {
            let close = match menu.key(key, self) {
                Ok(close) => close,
                Err(e) => {
                    menu.error = plain(&e.to_string());
                    false
                }
            };
            if !close {
                self.menu = Some(menu);
            } else {
                self.refreshing = false;
                self.refresh();
            }
            return false;
        }
        if self.page == Page::Edit {
            match key.code {
                Esc => {
                    self.page = Page::Tools;
                    self.notice.clear();
                }
                F(5) | Char('r') if ctrl || key.code == F(5) => {
                    if let Err(e) = self.submit() {
                        self.notice = plain(&e.to_string());
                    }
                }
                _ => {
                    self.editor.input(key);
                }
            }
            return false;
        }
        match key.code {
            Char('q') => return true,
            Esc if self.page == Page::Result => {
                self.page = Page::Edit;
                self.output = None;
            }
            PageDown => self.scroll = self.scroll.saturating_add(6),
            PageUp => self.scroll = self.scroll.saturating_sub(6),
            _ if !self.browsing() => {}
            Char('m' | 'a' | 'i' | '/') => {
                let mut menu = menu::Menu::new();
                if let Err(e) = menu.shortcut(key.code, self) {
                    menu.error = plain(&e.to_string());
                }
                self.menu = Some(menu);
            }
            Char(' ') | Char('c') => {
                use management::Change;
                if let Some(s) = self.server() {
                    let change = if key.code == Char('c') {
                        Change::Refresh {
                            name: s.name.clone(),
                        }
                    } else if self.page == Page::Servers {
                        Change::SetServerEnabled {
                            name: s.name.clone(),
                            enabled: !s.enabled,
                        }
                    } else if let Some(t) = self.tool() {
                        Change::Toggle {
                            name: s.name.clone(),
                            tool: t.name.clone(),
                            enabled: !t.enabled,
                        }
                    } else {
                        return false;
                    };
                    match management::execute(&crate::directory(), Request::Manage(change)) {
                        Ok(_) => {
                            self.refreshing = false;
                            self.refresh();
                        }
                        Err(e) => self.notice = plain(&e.to_string()),
                    }
                }
            }
            Char('r') => self.refresh(),
            Tab | BackTab | Left | Right => {
                self.page = match key.code {
                    Left => Page::Servers,
                    Right => Page::Tools,
                    _ if self.page == Page::Servers => Page::Tools,
                    _ => Page::Servers,
                };
                self.notice.clear();
            }
            Enter if self.page == Page::Servers => self.page = Page::Tools,
            Enter | Char('e') => self.edit(),
            Up | Down | Char('j') | Char('k') => {
                let forward = matches!(key.code, Down | Char('j'));
                let next = |i: usize, len: usize| {
                    if forward {
                        i.saturating_add(1).min(len.saturating_sub(1))
                    } else {
                        i.saturating_sub(1)
                    }
                };
                if self.page == Page::Servers {
                    let i = next(self.server, self.catalog.servers.len());
                    if i != self.server {
                        self.tool = 0;
                    }
                    self.server = i;
                } else {
                    self.tool = next(self.tool, self.server().map_or(0, |s| s.tools.len()));
                }
                self.scroll = 0;
                self.notice.clear();
            }
            _ => {}
        }
        false
    }

    fn draw(&mut self, f: &mut Frame) {
        if let Some(mut menu) = self.menu.take() {
            menu.draw(f, self);
            self.menu = Some(menu);
            return;
        }
        use Constraint::*;
        let [head, body, status, keys] =
            Layout::vertical([Length(1), Min(0), Length(1), Length(1)]).areas(f.area());
        let connected = self
            .catalog
            .servers
            .iter()
            .filter(|s| s.status == "Connected")
            .count();
        let health = if self.catalog.running {
            format!(
                "{}  {connected}/{}",
                self.tr("Connected", "연결됨"),
                self.catalog.servers.len()
            )
        } else if self.refreshing && self.catalog.servers.is_empty() {
            self.tr("Loading…", "불러오는 중…").into()
        } else {
            self.tr(
                "Gateway stopped · start with mh",
                "게이트웨이 꺼짐 · mh으로 시작",
            )
            .into()
        };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" MCP Hub ", Style::new().bold().reversed()),
                Span::raw("  "),
                Span::raw(health),
            ])),
            head,
        );
        if self.browsing() {
            let [side, detail] = if body.width >= 64 {
                Layout::horizontal([Length((body.width / 3).clamp(22, 36)), Min(0)]).areas(body)
            } else {
                Layout::vertical([Percentage(45), Min(0)]).areas(body)
            };
            let [servers, tools] = Layout::vertical([Percentage(43), Min(0)]).areas(side);
            let rows: Vec<_> = self
                .catalog
                .servers
                .iter()
                .map(|s| {
                    let marker = match s.status.as_str() {
                        "Connected" => "●",
                        "Disabled" => "○",
                        _ => "·",
                    };
                    format!("{marker} {}", crate::cli::output::printable(&s.name))
                })
                .collect();
            selection(
                f,
                servers,
                self.tr("Servers", "서버"),
                rows,
                self.server,
                self.page == Page::Servers,
                self.tr("No servers", "등록된 서버 없음"),
            );
            let rows = self
                .server()
                .into_iter()
                .flat_map(|s| &s.tools)
                .map(|t| {
                    format!(
                        "{} {}",
                        if t.enabled { "●" } else { "○" },
                        crate::cli::output::printable(&t.name)
                    )
                })
                .collect();
            selection(
                f,
                tools,
                self.tr("Tools", "도구"),
                rows,
                self.tool,
                self.page == Page::Tools,
                self.tr("No tools", "도구 없음"),
            );
            let mut lines = Vec::new();
            if let Some(server) = self.server() {
                lines.push(Line::from(crate::cli::output::printable(&server.name)).bold());
                let counts = server
                    .total_tools
                    .map(|n| {
                        format!(
                            "  ·  {}/{} {}",
                            server.enabled_tools.unwrap_or(0),
                            n,
                            self.tr("tools on", "도구 활성")
                        )
                    })
                    .unwrap_or_default();
                lines.push(
                    Line::from(format!(
                        "{}  ·  {}{counts}",
                        plain(if self.korean {
                            match server.status.as_str() {
                                "Connected" => "연결됨",
                                "Connecting" => "연결 중",
                                "Disabled" => "비활성",
                                "Hub stopped" => "허브 꺼짐",
                                "Authentication required" => "인증 필요",
                                other => other,
                            }
                        } else {
                            &server.status
                        }),
                        plain(&server.transport)
                    ))
                    .fg(Color::Gray),
                );
            }
            if let Some(tool) = self.tool() {
                for (label, value) in [
                    (self.tr("Tool name", "도구 이름"), plain(&tool.name)),
                    (
                        self.tr("Description", "설명"),
                        plain(tool.description.as_deref().unwrap_or("—")),
                    ),
                    (
                        self.tr("Input schema", "입력 스키마"),
                        pretty(&tool.input_schema),
                    ),
                    (
                        self.tr("Output schema", "출력 스키마"),
                        if tool.output_schema.is_null() {
                            String::new()
                        } else {
                            pretty(&tool.output_schema)
                        },
                    ),
                ] {
                    if value.is_empty() {
                        continue;
                    }
                    lines.push(Line::raw(""));
                    lines.push(Line::from(label).fg(Color::Cyan).bold());
                    lines.extend(value.lines().map(|s| Line::from(s.to_owned())));
                }
            }
            if lines.is_empty() {
                lines.push(Line::from(self.tr(
                    "Press a to add a server or i to import one.",
                    "a로 서버를 추가하거나 i로 가져올 수 있어.",
                )));
            }
            let content = Paragraph::new(lines)
                .block(panel(self.tr("Inspector", "상세"), false))
                .wrap(Wrap { trim: false });
            self.scroll = self.scroll.min(
                content
                    .line_count(detail.width)
                    .saturating_sub(detail.height as usize)
                    .min(u16::MAX as usize) as u16,
            );
            f.render_widget(content.scroll((self.scroll, 0)), detail);
        } else {
            let target = format!(
                "{} / {}",
                self.server()
                    .map(|s| crate::cli::output::printable(&s.name))
                    .unwrap_or_default(),
                self.tool()
                    .map(|t| crate::cli::output::printable(&t.name))
                    .unwrap_or_default()
            );
            let [label, area] = Layout::vertical([Length(1), Min(0)]).areas(body);
            f.render_widget(Paragraph::new(target).bold(), label);
            match self.page {
                Page::Edit => {
                    self.editor
                        .set_block(panel(self.tr("Arguments · JSON", "호출 인수 · JSON"), true));
                    f.render_widget(&self.editor, area);
                }
                Page::Waiting => f.render_widget(
                    Paragraph::new(self.tr("Calling tool…", "도구 호출 중…"))
                        .block(panel(self.tr("Result", "결과"), true)),
                    area,
                ),
                Page::Result => {
                    let block = panel(self.tr("Result", "결과"), true);
                    let inner = block.inner(area);
                    f.render_widget(block, area);
                    if let Some(out) = &mut self.output {
                        let [text, graphic] = if out.image.is_some() {
                            Layout::vertical([
                                Length(
                                    (out.text.lines().count() as u16)
                                        .clamp(1, (inner.height / 3).max(1)),
                                ),
                                Min(0),
                            ])
                            .areas(inner)
                        } else {
                            [inner, Rect::default()]
                        };
                        let paragraph =
                            Paragraph::new(out.text.as_str()).wrap(Wrap { trim: false });
                        self.scroll = self.scroll.min(
                            paragraph
                                .line_count(text.width)
                                .saturating_sub(text.height as usize)
                                .min(u16::MAX as usize) as u16,
                        );
                        f.render_widget(paragraph.scroll((self.scroll, 0)), text);
                        if let Some(image) = &mut out.image {
                            f.render_stateful_widget(StatefulImage::default(), graphic, image);
                        }
                    }
                }
                _ => {}
            }
        }
        f.render_widget(
            Paragraph::new(self.notice.as_str()).fg(Color::Yellow),
            status,
        );
        let help = match self.page {
            Page::Edit => self.tr("F5 / Ctrl+R run   Esc back", "F5 / Ctrl+R 호출   Esc 뒤로"),
            Page::Waiting => self.tr(
                "q quit · call continues in gateway",
                "q 종료 · 호출은 게이트웨이에서 계속돼",
            ),
            Page::Result => self.tr(
                "PgUp/PgDn scroll   Esc edit   q quit",
                "PgUp/PgDn 스크롤   Esc 편집   q 종료",
            ),
            _ => self.tr(
                "m menu  a add  i import  / search  Tab pane  Enter open  Space toggle  c check  q quit",
                "m 메뉴  a 추가  i 가져오기  / 검색  Tab 전환  Enter 열기  Space 켜기/끄기  c 확인  q 종료",
            ),
        };
        f.render_widget(Paragraph::new(help).fg(Color::Cyan), keys);
    }
}

fn pretty(v: &Value) -> String {
    plain(&serde_json::to_string_pretty(v).unwrap_or_default())
}

fn panel(title: &str, active: bool) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" {title} "))
        .border_style(Style::new().fg(if active { Color::Cyan } else { Color::DarkGray }))
        .title_style(
            Style::new()
                .fg(if active { Color::Cyan } else { Color::Gray })
                .bold(),
        )
}

fn selection(
    f: &mut Frame,
    area: Rect,
    title: &str,
    rows: Vec<String>,
    index: usize,
    active: bool,
    empty: &str,
) {
    let block = panel(title, active);
    if rows.is_empty() {
        f.render_widget(Paragraph::new(empty).block(block).dark_gray(), area);
    } else {
        let list = List::new(rows)
            .block(block)
            .highlight_symbol("› ")
            .highlight_style(if active {
                Style::new().bg(Color::Cyan).fg(Color::Black).bold()
            } else {
                Style::new().add_modifier(Modifier::UNDERLINED)
            });
        f.render_stateful_widget(
            list,
            area,
            &mut ListState::default().with_selected(Some(index)),
        );
    }
}

pub fn run() -> Result<()> {
    crate::daemon::ensure_running()?;
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    let (tx, rx) = mpsc::channel();
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    let mut app = App {
        menu: None,
        generation: 0,
        select_after_save: None,
        catalog: Catalog::default(),
        server: 0,
        tool: 0,
        page: Page::Servers,
        editor: TextArea::default(),
        output: None,
        scroll: 0,
        notice: String::new(),
        picker,
        tx,
        refreshing: false,
        refreshed: Instant::now(),
        korean: locale.starts_with("ko"),
    };
    app.refresh();
    let mut terminal = ratatui::try_init()?;
    let result = (|| -> Result<()> {
        execute!(io::stdout(), EnableBracketedPaste)?;
        let mut dirty = true;
        loop {
            for update in rx.try_iter() {
                app.update(update);
                dirty = true;
            }
            if app.browsing() && app.refreshed.elapsed() >= Duration::from_secs(5) {
                app.refresh();
            }
            if dirty {
                terminal.draw(|f| app.draw(f))?;
                dirty = false;
            }
            if !event::poll(Duration::from_millis(120))? {
                continue;
            }
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                        let message = if app.page == Page::Waiting {
                            "Canceled waiting. The tool call may continue."
                        } else {
                            "Canceled."
                        };
                        return Err(crate::cli::output::Failure(
                            "canceled",
                            130,
                            message.to_owned(),
                        )
                        .into());
                    }
                    if app.key(k) {
                        break;
                    }
                }
                Event::Paste(text) if app.menu.is_some() => {
                    if let Some(menu) = &mut app.menu {
                        menu.paste(&text);
                    }
                }
                Event::Paste(text) if app.page == Page::Edit => {
                    app.editor.insert_str(plain(&text));
                }
                Event::Resize(..) => {}
                _ => continue,
            }
            dirty = true;
        }
        Ok(())
    })();
    let paste = execute!(io::stdout(), DisableBracketedPaste);
    let restore = ratatui::try_restore();
    result?;
    paste?;
    restore?;
    Ok(())
}
