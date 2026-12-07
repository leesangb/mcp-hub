use super::{Broker, directory, login_item, login_path};
use gpui::{prelude::*, *};
use serde::Deserialize;
use serde_json::{Value, json};
use std::process::Command;

const PAPER: u32 = 0xf8f9f6;
const INK: u32 = 0x202921;
const MUTED: u32 = 0x58645c;
const LINE: u32 = 0xd5dbd4;
const GREEN: u32 = 0x285a43;

#[derive(Deserialize, Default)]
struct Snapshot {
    error: String,
    servers: Vec<Server>,
    candidates: Vec<Candidate>,
    warnings: Vec<String>,
}
#[derive(Deserialize)]
struct Server {
    name: String,
    status: String,
    latency: Option<u64>,
    checked: Option<String>,
    transport: String,
    oauth: bool,
    tools: Vec<Tool>,
}
#[derive(Deserialize)]
struct Tool {
    name: String,
    public_name: Option<String>,
    enabled: bool,
}
#[derive(Deserialize)]
struct Candidate {
    index: usize,
    name: String,
    source: String,
    target: String,
    exists: bool,
}

struct Dashboard {
    broker: Option<Broker>,
    state: Snapshot,
    selected: Option<String>,
    importing: bool,
    notice: String,
    login: bool,
}
struct Shared(Entity<Dashboard>);
impl Global for Shared {}

#[derive(Clone)]
enum Action {
    Select(String),
    Imports,
    File,
    Card,
    Edit,
    Copy,
    Login,
    Send(Value),
}
type UiContext<'a> = Context<'a, Dashboard>;

impl Dashboard {
    fn new(cx: &mut UiContext) -> Self {
        let mut view = Self {
            broker: None,
            state: Snapshot::default(),
            selected: None,
            importing: false,
            notice: String::new(),
            login: login_path().is_file(),
        };
        match Broker::start() {
            Err(e) => view.notice = format!("{e:#}"),
            Ok((broker, receiver)) => {
                view.broker = Some(broker);
                cx.spawn(async move |view, cx| {
                    while let Ok(line) = receiver.recv().await {
                        if view
                            .update(cx, |view, cx| {
                                match serde_json::from_str::<Snapshot>(&line) {
                                    Ok(state) => {
                                        view.state = state;
                                        if !view
                                            .state
                                            .servers
                                            .iter()
                                            .any(|s| Some(&s.name) == view.selected.as_ref())
                                        {
                                            view.selected =
                                                view.state.servers.first().map(|s| s.name.clone());
                                        }
                                    }
                                    Err(_) => {
                                        if let Ok(msg) = serde_json::from_str::<Value>(&line)
                                            && let Some(url) = msg["openUrl"].as_str()
                                        {
                                            cx.open_url(url);
                                        } else if let Ok(msg) = serde_json::from_str::<Value>(&line)
                                            && let Some(text) = msg["notice"].as_str()
                                        {
                                            view.notice = text.into();
                                        }
                                    }
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    let _ = view.update(cx, |view, cx| {
                        view.notice = "Gateway stopped. Quit and reopen MCP Hub.".into();
                        view.state = Snapshot::default();
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        view
    }

    fn handle(&mut self, action: Action, cx: &mut UiContext) -> anyhow::Result<()> {
        self.notice.clear();
        match action {
            Action::Select(name) => {
                self.selected = Some(name);
                self.importing = false;
            }
            Action::Imports => {
                self.importing = true;
                self.send(json!({"op":"discover"}))?;
            }
            Action::File => {
                let file = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Choose MCP config".into()),
                });
                cx.spawn(async move |view, cx| {
                    if let Ok(Ok(Some(paths))) = file.await
                        && let Some(path) = paths.first()
                    {
                        let _ = view.update(cx, |view, cx| {
                            if let Err(e) = view.send(json!({"op":"discover","path":path})) {
                                view.notice = e.to_string();
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Action::Card => {
                let url = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .ok_or_else(|| anyhow::anyhow!("Copy a catalog or server card URL first"))?;
                self.send(json!({"op":"discover","url":url}))?;
            }
            Action::Edit => {
                Command::new("/usr/bin/open")
                    .arg("-e")
                    .arg(directory().join("config.json"))
                    .spawn()?;
            }
            Action::Copy => {
                let mut hub = json!({"command":std::env::current_exe()?, "args":["--stdio"]});
                if let Some(dir) = std::env::var_os("MCP_HUB_HOME") {
                    hub["env"] = json!({"MCP_HUB_HOME":std::path::PathBuf::from(dir)});
                }
                let config = json!({"mcpServers":{"hub":hub}});
                cx.write_to_clipboard(ClipboardItem::new_string(serde_json::to_string_pretty(
                    &config,
                )?));
                self.notice = "Agent configuration copied.".into();
            }
            Action::Login => {
                login_item(&login_path(), &std::env::current_exe()?, !self.login)?;
                self.login = login_path().is_file();
            }
            Action::Send(msg) => self.send(msg)?,
        }
        Ok(())
    }
    fn send(&mut self, msg: Value) -> anyhow::Result<()> {
        self.broker
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Gateway unavailable"))?
            .send(msg)
    }

    fn button(
        &self,
        id: String,
        label: String,
        action: Action,
        active: bool,
        cx: &mut UiContext,
    ) -> impl IntoElement {
        div()
            .debug_selector(|| id.clone())
            .id(SharedString::from(id))
            .cursor_pointer()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .px_3()
            .py_1()
            .text_sm()
            .bg(rgb(if active { GREEN } else { 0xffffff }))
            .text_color(rgb(if active { 0xffffff } else { INK }))
            .hover(|d| d.border_color(rgb(GREEN)))
            .child(label)
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Err(e) = view.handle(action.clone(), cx) {
                    view.notice = e.to_string();
                }
                cx.notify();
            }))
    }
}

fn caption(label: impl Into<SharedString>) -> Div {
    div().text_sm().text_color(rgb(MUTED)).child(label.into())
}
fn row() -> Div {
    div().flex().items_center().justify_between().gap_3()
}
fn heading(label: String) -> Div {
    div()
        .text_2xl()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

impl Render for Dashboard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sidebar = div()
            .w(px(228.))
            .flex_shrink_0()
            .h_full()
            .bg(rgb(0xeef1eb))
            .border_r_1()
            .border_color(rgb(LINE))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .child("MCP Hub"),
            )
            .child(caption(format!(
                "{} connected / {} registered",
                self.state
                    .servers
                    .iter()
                    .filter(|s| s.status == "Connected")
                    .count(),
                self.state.servers.len()
            )));
        let mut nav = div()
            .id("servers")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .py_3();
        for s in &self.state.servers {
            nav = nav.child(self.button(
                format!("server-{}", s.name),
                s.name.clone(),
                Action::Select(s.name.clone()),
                !self.importing && self.selected.as_ref() == Some(&s.name),
                cx,
            ));
        }
        sidebar = sidebar
            .child(nav)
            .child(self.button(
                "import".into(),
                "Import servers…".into(),
                Action::Imports,
                self.importing,
                cx,
            ))
            .child(self.button(
                "edit".into(),
                "Edit config…".into(),
                Action::Edit,
                false,
                cx,
            ))
            .child(self.button(
                "agent".into(),
                "Copy agent config".into(),
                Action::Copy,
                false,
                cx,
            ))
            .child(self.button(
                "login".into(),
                format!("Start at login   {}", if self.login { "On" } else { "Off" }),
                Action::Login,
                self.login,
                cx,
            ));
        let mut pane = div()
            .id("detail")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_3();
        if !self.notice.is_empty() {
            pane = pane.child(caption(self.notice.clone()));
        }
        if !self.state.error.is_empty() {
            pane = pane.child(caption(self.state.error.clone()));
        }
        if self.importing {
            pane = pane.child(
                row()
                    .child(heading("Import servers".into()))
                    .child(self.button(
                        "card".into(),
                        "Paste card URL".into(),
                        Action::Card,
                        false,
                        cx,
                    ))
                    .child(self.button(
                        "file".into(),
                        "Choose file…".into(),
                        Action::File,
                        false,
                        cx,
                    )),
            );
            if self.state.candidates.is_empty() {
                pane = pane.child(caption("No servers found. Choose a JSON or TOML config."));
            }
            for c in &self.state.candidates {
                let mut r = row().py_2().border_b_1().border_color(rgb(LINE)).child(
                    div()
                        .flex()
                        .flex_col()
                        .child(c.name.clone())
                        .child(caption(format!("{} · {}", c.source, c.target))),
                );
                if c.exists {
                    r = r.child(caption("Registered"));
                } else {
                    r = r.child(self.button(
                        format!("import-{}", c.index),
                        "Import".into(),
                        Action::Send(json!({"op":"import","index":c.index})),
                        false,
                        cx,
                    ));
                }
                pane = pane.child(r);
            }
            for warning in &self.state.warnings {
                pane = pane.child(caption(warning.clone()));
            }
        } else if let Some(s) = self
            .state
            .servers
            .iter()
            .find(|s| Some(&s.name) == self.selected.as_ref())
        {
            pane = pane.child(row().child(heading(s.name.clone())).child(self.button(
                "refresh".into(),
                "Check now".into(),
                Action::Send(json!({"op":"refresh","name":s.name})),
                false,
                cx,
            )));
            let mut status = format!("{}  ·  {}", s.transport, s.status);
            if let Some(ms) = s.latency
                && s.status == "Connected"
            {
                status.push_str(&format!("  ·  {ms} ms"));
            }
            if let Some(at) = &s.checked {
                status.push_str(&format!("  ·  checked {at}"));
            }
            pane = pane.child(caption(status));
            if s.oauth && s.status != "Connected" {
                pane = pane.child(self.button(
                    "oauth".into(),
                    "Sign in with browser".into(),
                    Action::Send(json!({"op":"authorize","name":s.name})),
                    true,
                    cx,
                ));
            }
            pane = pane.child(
                div()
                    .mt_4()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Tools ({})", s.tools.len())),
            );
            for t in &s.tools {
                let toggle = self.button(
                    format!("tool-{}", t.name),
                    if t.enabled { "On" } else { "Off" }.into(),
                    Action::Send(
                        json!({"op":"toggle","name":s.name,"tool":t.name,"enabled":!t.enabled}),
                    ),
                    t.enabled,
                    cx,
                );
                pane = pane.child(
                    row()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .child(div().flex().flex_col().child(t.name.clone()).when_some(
                            t.public_name.as_ref().filter(|public| *public != &t.name),
                            |el, name| el.child(caption(name.clone())),
                        ))
                        .child(toggle),
                );
            }
        } else {
            pane = pane
                .justify_center()
                .items_center()
                .child(heading("Connect your first server".into()))
                .child(caption(
                    "Import an existing MCP config or add a server in Edit config.",
                ))
                .child(self.button(
                    "empty-import".into(),
                    "Import servers…".into(),
                    Action::Imports,
                    true,
                    cx,
                ));
        }
        div()
            .size_full()
            .flex()
            .bg(rgb(PAPER))
            .text_color(rgb(INK))
            .child(sidebar)
            .child(pane)
    }
}

actions!(hub, [Quit]);
fn open_window(cx: &mut App) {
    let view = cx.global::<Shared>().0.clone();
    let bounds = Bounds::centered(None, size(px(850.), px(570.)), cx);
    if let Err(e) = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(650.), px(400.))),
            titlebar: Some(TitlebarOptions {
                title: Some("MCP Hub".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |_, _| view,
    ) {
        eprintln!("Could not open MCP Hub: {e}");
    }
    cx.activate(true);
}
pub fn run(background: bool) {
    let app = Application::new();
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(cx);
        } else {
            cx.activate(true);
        }
    });
    app.run(move |cx| {
        cx.on_action(|_: &Quit, cx: &mut App| cx.quit());
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.set_menus(vec![Menu {
            name: "MCP Hub".into(),
            items: vec![MenuItem::action("Quit MCP Hub", Quit)],
        }]);
        let view = cx.new(Dashboard::new);
        cx.set_global(Shared(view));
        if !background {
            open_window(cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{Broker, Dashboard, Server, Snapshot, Tool};
    use gpui::{Modifiers, TestAppContext};
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader};
    use std::process::Command;
    use std::process::Stdio;

    #[gpui::test]
    fn selecting_a_server_and_clicking_its_tool_sends_the_scoped_change(cx: &mut TestAppContext) {
        let mut echo = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = echo.stdin.take();
        let output = echo.stdout.take().unwrap();
        let broker = Broker {
            child: echo,
            input,
            _lock: std::fs::File::open("/dev/null").unwrap(),
        };
        let server = |name: &str| Server {
            name: name.into(),
            status: "Connected".into(),
            transport: "stdio".into(),
            checked: None,
            latency: Some(1),
            oauth: false,
            tools: vec![Tool {
                name: "echo".into(),
                public_name: None,
                enabled: true,
            }],
        };
        let (view, cx) = cx.add_window_view(|_, _| Dashboard {
            broker: Some(broker),
            state: Snapshot {
                servers: vec![server("first"), server("second")],
                ..Default::default()
            },
            selected: Some("first".into()),
            importing: false,
            notice: String::new(),
            login: false,
        });
        let second = cx.debug_bounds("server-second").unwrap();
        cx.simulate_click(second.center(), Modifiers::none());
        assert_eq!(
            view.read_with(cx, |view, _| view.selected.clone())
                .as_deref(),
            Some("second")
        );
        let toggle = cx.debug_bounds("tool-echo").unwrap();
        cx.simulate_click(toggle.center(), Modifiers::none());
        view.update(cx, |view, _| drop(view.broker.take()));
        let command = BufReader::new(output).lines().next().unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&command).unwrap(),
            json!({"op":"toggle","name":"second","tool":"echo","enabled":false})
        );
    }
}
