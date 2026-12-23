//! The player's chat screen.

use std::io;
use std::time::Duration;

use crossterm::event::{
    Event as TermEvent, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use futures::{SinkExt, StreamExt};
use ratatui::layout::{Constraint, Layout, Position};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph};
use ratatui::{DefaultTerminal, Frame};
use tokio::net::TcpStream;
use tokio::time::{Instant, interval, sleep};
use tokio_util::codec::{Framed, LinesCodec};

use crate::protocol::{ClientMsg, ServerMsg};
use crate::settings::{self, seconds};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot connect to {address}")]
    Connect { address: String, source: io::Error },
    #[error("the server refused: {0}")]
    Refused(String),
    #[error("the connection was lost, come back with:\n  {0}")]
    Lost(String),
    #[error("terminal problem")]
    Terminal(#[from] io::Error),
}

/// How to reach a game, from the command line.
#[derive(Debug, Clone)]
pub struct Ticket {
    pub address: String,
    pub lobby_code: String,
    pub name: String,
    pub seat_code: Option<String>,
}

impl Ticket {
    fn return_command(&self, seat_code: &str) -> String {
        format!(
            "spot-the-agent join {} {} --name {} --seat {seat_code}",
            self.address, self.lobby_code, self.name
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Chat,
    Mine,
    Game,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Doing {
    Waiting,
    MyTurn,
    TurnOf(String),
    Calling,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Nothing,
    Send(ClientMsg),
    Quit,
}

/// What the screen shows. Changes only through server messages and keys.
#[derive(Debug)]
struct Screen {
    ticket: Ticket,
    seat_code: Option<String>,
    max_message_chars: usize,
    title: String,
    you: Option<String>,
    aliases: Vec<String>,
    out: Vec<String>,
    log: Vec<(Tone, String)>,
    doing: Doing,
    until: Option<Instant>,
    input: String,
    /// Lines scrolled up from the newest one.
    scroll: usize,
    over: bool,
}

const HELP: &str = "Type a message and press Enter on your turn. In a call phase: /call NAME or \
                    /pass. Any time: /help, /quit, PageUp and PageDown to scroll.";

impl Screen {
    fn new(ticket: Ticket) -> Self {
        Self {
            seat_code: ticket.seat_code.clone(),
            ticket,
            max_message_chars: usize::MAX,
            title: "Lobby".to_owned(),
            you: None,
            aliases: Vec::new(),
            out: Vec::new(),
            log: vec![(Tone::Game, HELP.to_owned())],
            doing: Doing::Waiting,
            until: None,
            input: String::new(),
            scroll: 0,
            over: false,
        }
    }

    fn apply(&mut self, msg: ServerMsg) {
        let tone = match &msg {
            ServerMsg::Said { alias, .. } if Some(alias) == self.you.as_ref() => Tone::Mine,
            ServerMsg::Said { text: Some(_), .. } => Tone::Chat,
            ServerMsg::Private { .. } => Tone::Private,
            _ => Tone::Game,
        };
        let lines = msg.describe();
        self.log.extend(lines.into_iter().map(|line| (tone, line)));
        match msg {
            ServerMsg::Welcome {
                seat_code,
                max_message_chars,
                ..
            } => {
                let command = self.ticket.return_command(&seat_code);
                self.note(&format!(
                    "If you lose the connection, come back with: {command}"
                ));
                self.seat_code = Some(seat_code);
                self.max_message_chars = max_message_chars;
                self.wait_for(Doing::Waiting, None);
            }
            ServerMsg::PartStarted {
                part,
                parts,
                you,
                aliases,
                ..
            } => {
                self.title = format!("Part {part} of {parts}");
                match &you {
                    Some(alias) => self.note(&format!("In this part you are {alias}.")),
                    None => self.note("You sit this part out, and can watch."),
                }
                self.you = you;
                self.aliases = aliases;
                self.out.clear();
            }
            ServerMsg::Turn { alias, seconds } => {
                let doing = if self.you.as_ref() == Some(&alias) {
                    Doing::MyTurn
                } else {
                    Doing::TurnOf(alias)
                };
                self.wait_for(doing, Some(seconds));
            }
            ServerMsg::CallPhase { seconds, .. } => {
                self.wait_for(Doing::Calling, Some(seconds));
                if self.is_playing() {
                    self.note("Call an agent with /call NAME, or do nothing to pass.");
                }
            }
            ServerMsg::Out { aliases } => {
                self.out.extend(aliases);
                self.wait_for(Doing::Waiting, None);
            }
            ServerMsg::PartEnded { .. } => self.wait_for(Doing::Waiting, None),
            ServerMsg::Waiting { seconds, .. } => self.wait_for(Doing::Waiting, Some(seconds)),
            ServerMsg::GameOver { .. } => {
                self.over = true;
                self.wait_for(Doing::Waiting, None);
                self.note("Press Esc or type /quit to leave.");
            }
            ServerMsg::Refused { .. }
            | ServerMsg::Lobby { .. }
            | ServerMsg::RoundStarted { .. }
            | ServerMsg::Said { .. }
            | ServerMsg::Private { .. } => {}
        }
    }

    fn note(&mut self, text: &str) {
        self.log.push((Tone::Private, text.to_owned()));
    }

    fn wait_for(&mut self, doing: Doing, time: Option<f64>) {
        self.doing = doing;
        self.until = time.map(|t| Instant::now() + seconds(t));
    }

    fn is_playing(&self) -> bool {
        self.you.as_ref().is_some_and(|you| !self.out.contains(you))
    }

    fn press(&mut self, key: KeyEvent, page: usize) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::Nothing;
        }
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Action::Quit;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.clear();
            }
            KeyCode::Esc if self.over => return Action::Quit,
            KeyCode::Char(c) => self.input.push(c),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(page),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::Enter => return self.submit(),
            _ => {}
        }
        Action::Nothing
    }

    /// Turns the typed line into an action. Text that can't be sent now stays
    /// in the input box.
    fn submit(&mut self) -> Action {
        let line = self.input.trim().to_owned();
        let Some(command) = line.strip_prefix('/') else {
            if line.is_empty() {
                return Action::Nothing;
            }
            let length = line.chars().count();
            if self.doing != Doing::MyTurn {
                self.note("It isn't your turn yet. Your text is kept, press Enter again later.");
                return Action::Nothing;
            }
            if length > self.max_message_chars {
                let limit = self.max_message_chars;
                self.note(&format!("Too long: {length} of {limit} characters."));
                return Action::Nothing;
            }
            self.input.clear();
            return Action::Send(ClientMsg::Say { text: line });
        };
        self.input.clear();
        let (verb, rest) = command.split_once(' ').unwrap_or((command, ""));
        match (verb, rest.trim()) {
            ("quit", _) => Action::Quit,
            ("pass", _) => Action::Send(ClientMsg::Pass),
            ("call", "") => {
                self.note("Say who: /call NAME");
                Action::Nothing
            }
            ("call", alias) => Action::Send(ClientMsg::Call {
                alias: alias.to_owned(),
            }),
            _ => {
                self.note(HELP);
                Action::Nothing
            }
        }
    }

    fn status(&self) -> String {
        let left = self.until.map(|until| {
            let left = until.saturating_duration_since(Instant::now());
            format!(" ({}s)", left.as_secs())
        });
        let left = left.unwrap_or_default();
        match &self.doing {
            Doing::Waiting if self.over => "The game is over".to_owned(),
            Doing::Waiting => format!("Waiting{left}"),
            Doing::MyTurn => format!("YOUR TURN{left}"),
            Doing::TurnOf(alias) => format!("{alias}'s turn{left}"),
            Doing::Calling if self.is_playing() => format!("CALL PHASE: /call NAME or /pass{left}"),
            Doing::Calling => format!("Call phase{left}"),
        }
    }

    /// Draws the screen and returns the height of the chat pane.
    fn draw(&mut self, frame: &mut Frame) -> usize {
        let [chat, players, input] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .areas(frame.area());

        let you = self.you.as_deref().unwrap_or("watching");
        let title = match &self.you {
            Some(_) => format!(" {} | you are {you} ", self.title),
            None => format!(" {} ", self.title),
        };
        let block = Block::bordered().title(title);
        let inner = block.inner(chat);
        let (width, height) = (usize::from(inner.width.max(1)), usize::from(inner.height));
        let lines: Vec<Line> = self
            .log
            .iter()
            .flat_map(|(tone, text)| {
                textwrap::wrap(text, width)
                    .into_iter()
                    .map(|part| Line::styled(part.into_owned(), tone.style()))
            })
            .collect();
        self.scroll = self.scroll.min(lines.len().saturating_sub(height));
        let end = lines.len() - self.scroll;
        let visible = lines[end.saturating_sub(height)..end].to_vec();
        frame.render_widget(Paragraph::new(visible).block(block), chat);

        let names: Vec<String> = self
            .aliases
            .iter()
            .map(|alias| {
                if self.out.contains(alias) {
                    format!("{alias} (out)")
                } else {
                    alias.clone()
                }
            })
            .collect();
        frame.render_widget(Line::raw(format!(" {}", names.join("  "))), players);

        let urgent = matches!(self.doing, Doing::MyTurn)
            || (self.doing == Doing::Calling && self.is_playing());
        let style = if urgent {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        let block = Block::bordered()
            .title(format!(" {} ", self.status()))
            .border_style(style);
        let inner = block.inner(input);
        // Shows the end of a line that is longer than the box.
        let mut shown = self.input.as_str();
        while Line::raw(shown).width() >= usize::from(inner.width.max(1)) {
            let mut chars = shown.chars();
            chars.next();
            shown = chars.as_str();
        }
        let column = u16::try_from(Line::raw(shown).width()).unwrap_or(inner.width);
        frame.render_widget(Paragraph::new(shown).block(block), input);
        frame.set_cursor_position(Position::new(inner.x + column, inner.y));
        height
    }
}

impl Tone {
    fn style(self) -> Style {
        match self {
            Self::Chat => Style::new(),
            Self::Mine => Style::new().fg(Color::Green),
            Self::Game => Style::new().fg(Color::Cyan),
            Self::Private => Style::new().fg(Color::Yellow),
        }
    }
}

type Wire = Framed<TcpStream, LinesCodec>;

async fn connect(ticket: &Ticket, seat_code: Option<String>) -> io::Result<Wire> {
    let stream = TcpStream::connect(&ticket.address).await?;
    let mut wire = Framed::new(stream, LinesCodec::new());
    let hello = ClientMsg::Hello {
        lobby_code: ticket.lobby_code.clone(),
        name: ticket.name.clone(),
        seat_code,
    };
    transmit(&mut wire, &hello).await?;
    Ok(wire)
}

async fn transmit(wire: &mut Wire, msg: &ClientMsg) -> io::Result<()> {
    let line = serde_json::to_string(msg)?;
    wire.send(line).await.map_err(io::Error::other)
}

/// Joins a game and shows it until the player leaves.
///
/// # Errors
///
/// Fails if the server can't be reached, refuses the player, or stays away
/// after the connection is lost.
pub async fn play(ticket: Ticket, settings: &settings::Client) -> Result<(), ClientError> {
    let wire = connect(&ticket, ticket.seat_code.clone())
        .await
        .map_err(|source| ClientError::Connect {
            address: ticket.address.clone(),
            source,
        })?;
    let mut terminal = ratatui::try_init()?;
    let result = run(&mut terminal, wire, Screen::new(ticket), settings).await;
    ratatui::restore();
    result
}

async fn run(
    terminal: &mut DefaultTerminal,
    wire: Wire,
    mut screen: Screen,
    settings: &settings::Client,
) -> Result<(), ClientError> {
    let mut wire = Some(wire);
    let mut attempts = 0;
    let mut keys = EventStream::new();
    let mut redraw = interval(Duration::from_millis(settings.redraw_millis));
    let mut page = 0;
    loop {
        terminal.draw(|frame| page = screen.draw(frame))?;
        tokio::select! {
            _ = redraw.tick() => {}
            key = keys.next() => {
                let action = match key {
                    Some(Ok(TermEvent::Key(key))) => screen.press(key, page),
                    Some(Ok(_)) => Action::Nothing,
                    Some(Err(problem)) => return Err(problem.into()),
                    None => Action::Quit,
                };
                match (action, &mut wire) {
                    (Action::Quit, _) => return Ok(()),
                    // A failed write shows up as a closed connection next.
                    (Action::Send(msg), Some(wire)) => {
                        let _ = transmit(wire, &msg).await;
                    }
                    (Action::Send(_), None) => screen.note("Not connected, that was not sent."),
                    (Action::Nothing, _) => {}
                }
            }
            line = receive(&mut wire) => match line {
                Some(ServerMsg::Refused { reason }) => return Err(ClientError::Refused(reason)),
                Some(msg) => {
                    attempts = 0;
                    screen.apply(msg);
                }
                None => {
                    wire = None;
                    if !screen.over {
                        screen.note("Connection lost, trying to come back...");
                    }
                }
            },
            () = sleep(seconds(settings.reconnect_delay_seconds)), if wire.is_none() && !screen.over => {
                attempts += 1;
                let Some(seat_code) = screen.seat_code.clone() else {
                    return Err(ClientError::Refused("no answer to the greeting".to_owned()));
                };
                if attempts > settings.reconnect_attempts {
                    return Err(ClientError::Lost(screen.ticket.return_command(&seat_code)));
                }
                wire = connect(&screen.ticket, Some(seat_code)).await.ok();
            }
        }
    }
}

/// The next message, or `None` once when the connection ends. Never returns
/// while there is no connection.
async fn receive(wire: &mut Option<Wire>) -> Option<ServerMsg> {
    match wire {
        Some(wire) => {
            let line = wire.next().await?.ok()?;
            serde_json::from_str(&line).ok()
        }
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn screen() -> Screen {
        let mut screen = Screen::new(Ticket {
            address: "host:1".into(),
            lobby_code: "abc".into(),
            name: "Ana".into(),
            seat_code: None,
        });
        screen.apply(ServerMsg::PartStarted {
            part: 1,
            parts: 3,
            you: Some("Maple".into()),
            aliases: vec!["Maple".into(), "Comet".into()],
            agents: 1,
            rounds: 6,
            first_call_round: 3,
        });
        screen
    }

    fn turn(alias: &str) -> ServerMsg {
        ServerMsg::Turn {
            alias: alias.into(),
            seconds: 60.0,
        }
    }

    #[test]
    fn a_draft_is_kept_until_it_is_your_turn() {
        let mut screen = screen();
        screen.apply(turn("Comet"));
        screen.input = "hello".into();
        assert_eq!(screen.submit(), Action::Nothing);
        screen.apply(turn("Maple"));
        let sent = Action::Send(ClientMsg::Say {
            text: "hello".into(),
        });
        assert_eq!(screen.submit(), sent);
        assert!(screen.input.is_empty());
    }

    #[test]
    fn commands_are_parsed() {
        let mut screen = screen();
        let mut submit = |line: &str| {
            screen.input = line.into();
            screen.submit()
        };
        let call = ClientMsg::Call {
            alias: "Comet".into(),
        };
        assert_eq!(submit("/call Comet"), Action::Send(call));
        assert_eq!(submit("/pass"), Action::Send(ClientMsg::Pass));
        assert_eq!(submit("/call"), Action::Nothing);
        assert_eq!(submit("/quit"), Action::Quit);
    }

    #[test]
    fn the_screen_shows_chat_and_who_is_out() {
        let mut screen = screen();
        screen.apply(ServerMsg::Said {
            alias: "Comet".into(),
            text: Some("g'day".into()),
        });
        screen.apply(ServerMsg::Out {
            aliases: vec!["Comet".into()],
        });
        screen.apply(turn("Maple"));
        for (width, height) in [(80, 20), (12, 6), (1, 1)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| {
                    screen.draw(frame);
                })
                .unwrap();
            if width == 80 {
                let shown = terminal.backend().to_string();
                for text in ["you are Maple", "Comet: g'day", "Comet (out)", "YOUR TURN"] {
                    assert!(shown.contains(text), "missing {text} in\n{shown}");
                }
            }
        }
    }
}
