//! Whole games over a real socket, with short timings and scripted agents.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use spot_the_agent::agent::Brain;
use spot_the_agent::engine::{Echo, Engine, Event, Record};
use spot_the_agent::protocol::{ClientMsg, ServerMsg};
use spot_the_agent::rules::Ending;
use spot_the_agent::server::serve;
use spot_the_agent::settings::Settings;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::codec::{Framed, LinesCodec};

const FAST: &str = "
game: { parts: 1, rounds_per_part: 3, first_call_round: 2 }
timing: { turn_seconds: 0.2, reveal_min_seconds: 0.05, reveal_max_seconds: 0.1,
          call_seconds: 0.2, intermission_seconds: 0.05, quorum_wait_seconds: 0.2 }
agent: { brain: scripted, scripted_lines: [beep], skip_turn_chance: 0,
         think_min_seconds: 0, think_max_seconds: 0, typing_chars_per_second: 1000 }
";

struct Table {
    address: SocketAddr,
    code: String,
    events: mpsc::Sender<Event>,
    game: JoinHandle<Record>,
}

async fn open_table(extra: &str) -> Table {
    let mut settings = Settings::from_yaml(FAST).unwrap();
    if !extra.is_empty() {
        settings.game = Settings::from_yaml(extra).unwrap().game;
    }
    let settings = Arc::new(settings);
    let brain = Brain::prepare(&settings.agent).await.unwrap();
    let (engine, events) = Engine::new(Arc::clone(&settings), brain, vec![], Echo::Off);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    Table {
        address: listener.local_addr().unwrap(),
        code: engine.lobby_code().to_owned(),
        events: events.clone(),
        game: tokio::spawn(serve(listener, engine, events, settings)),
    }
}

struct Guest {
    wire: Framed<TcpStream, LinesCodec>,
    alias: String,
    seat_code: String,
    seen: Vec<ServerMsg>,
}

impl Guest {
    async fn join(table: &Table, name: &str, seat_code: Option<String>) -> Self {
        let stream = TcpStream::connect(table.address).await.unwrap();
        let mut guest = Self {
            wire: Framed::new(stream, LinesCodec::new()),
            alias: String::new(),
            seat_code: String::new(),
            seen: vec![],
        };
        guest
            .send(ClientMsg::Hello {
                lobby_code: table.code.clone(),
                name: name.into(),
                seat_code,
            })
            .await;
        guest
    }

    async fn send(&mut self, msg: ClientMsg) {
        self.wire
            .send(serde_json::to_string(&msg).unwrap())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Option<ServerMsg> {
        let line = timeout(Duration::from_secs(10), self.wire.next())
            .await
            .expect("the server went quiet")?
            .unwrap();
        let msg: ServerMsg = serde_json::from_str(&line).unwrap();
        match &msg {
            ServerMsg::Welcome { seat_code, .. } => self.seat_code = seat_code.clone(),
            ServerMsg::PartStarted { you, .. } => self.alias = you.clone().unwrap_or_default(),
            _ => {}
        }
        self.seen.push(msg.clone());
        Some(msg)
    }

    async fn until(&mut self, wanted: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
        loop {
            let msg = self.next().await.expect("the connection closed early");
            if wanted(&msg) {
                return msg;
            }
        }
    }

    /// Plays to the end: says "hi NAME" each turn, and calls whoever says
    /// `suspect_line`.
    async fn play(mut self, suspect_line: Option<&'static str>) -> Self {
        let mut suspect = None;
        while let Some(msg) = self.next().await {
            match msg {
                ServerMsg::Turn { alias, .. } if alias == self.alias => {
                    let text = "hi there".into();
                    self.send(ClientMsg::Say { text }).await;
                }
                ServerMsg::Said { alias, text } if text.as_deref() == suspect_line => {
                    if alias != self.alias {
                        suspect = Some(alias);
                    }
                }
                ServerMsg::CallPhase { .. } => {
                    if let (Some(alias), Some(_)) = (suspect.clone(), suspect_line) {
                        self.send(ClientMsg::Call { alias }).await;
                    }
                }
                ServerMsg::GameOver { .. } => break,
                _ => {}
            }
        }
        self
    }

    fn ending(&self) -> &ServerMsg {
        self.seen
            .iter()
            .find(|m| matches!(m, ServerMsg::PartEnded { .. }))
            .expect("the part ended")
    }

    fn result(&self) -> &str {
        match self.seen.last() {
            Some(ServerMsg::GameOver { result, .. }) => result,
            other => panic!("last message was {other:?}"),
        }
    }
}

async fn seated(table: &Table) -> [Guest; 3] {
    let mut guests = [
        Guest::join(table, "Ana", None).await,
        Guest::join(table, "Ben", None).await,
        Guest::join(table, "Cat", None).await,
    ];
    for guest in &mut guests {
        guest
            .until(|m| matches!(m, ServerMsg::Lobby { names, .. } if names.len() == 3))
            .await;
    }
    table.events.send(Event::Start).await.unwrap();
    guests
}

#[tokio::test]
async fn a_right_call_wins_and_nothing_leaks_before_the_reveal() {
    let table = open_table("").await;
    let [ana, ben, cat] = seated(&table).await;
    let (ana, ben, cat) = tokio::join!(ana.play(Some("beep")), ben.play(None), cat.play(None));
    assert_eq!(ana.result(), "Ana wins the game");
    assert!(matches!(
        ben.ending(),
        ServerMsg::PartEnded {
            ending: Ending::AgentCaught,
            ..
        }
    ));
    for guest in [&ben, &cat] {
        let before: Vec<String> = guest
            .seen
            .iter()
            .skip_while(|m| !matches!(m, ServerMsg::PartStarted { .. }))
            .take_while(|m| !matches!(m, ServerMsg::PartEnded { .. }))
            .map(|m| format!("{m:?}"))
            .collect();
        let before = before.join("\n");
        assert!(!before.contains("Ana"), "a real name leaked:\n{before}");
        assert!(!before.contains("You call"), "a call leaked:\n{before}");
    }
    let record = table.game.await.unwrap();
    assert!(record.agent_failures.is_empty());
}

#[tokio::test]
async fn a_wrong_call_is_announced_without_the_accused() {
    let table = open_table("").await;
    let [ana, ben, cat] = seated(&table).await;
    // Ana calls whoever last said what the humans say.
    let (ana, ben, _) = tokio::join!(ana.play(Some("hi there")), ben.play(None), cat.play(None));
    assert_eq!(ben.result(), "The agents win the game");
    let out = |g: &Guest| {
        g.seen
            .iter()
            .any(|m| matches!(m, ServerMsg::Out { aliases } if *aliases == [ana.alias.clone()]))
    };
    assert!(out(&ana) && out(&ben));
    let told = |g: &Guest| {
        g.seen
            .iter()
            .any(|m| matches!(m, ServerMsg::Private { text } if text.contains("is human")))
    };
    assert!(told(&ana) && !told(&ben));
}

#[tokio::test]
async fn nobody_joins_a_started_game_but_a_player_can_return() {
    let table = open_table("").await;
    let [mut ana, ben, cat] = seated(&table).await;
    ana.until(|m| matches!(m, ServerMsg::RoundStarted { .. }))
        .await;
    let (alias, seat_code) = (ana.alias.clone(), ana.seat_code.clone());
    drop(ana);

    let mut late = Guest::join(&table, "Dan", None).await;
    let refusal = late.next().await.unwrap();
    assert_eq!(
        refusal,
        ServerMsg::Refused {
            reason: "the game has already started".into()
        }
    );
    assert_eq!(late.next().await, None);

    let back = Guest::join(&table, "Ana", Some(seat_code)).await;
    let (back, ben, _) = tokio::join!(back.play(None), ben.play(None), cat.play(None));
    assert_eq!(back.alias, alias);
    assert_eq!(back.result(), "The agents win the game");
    let gossip = format!("{:?}", ben.seen).to_lowercase();
    assert!(!gossip.contains("disconnect") && !gossip.contains("lost"));
}

#[tokio::test]
async fn an_abandoned_game_ends_without_a_winner() {
    let table = open_table("game: { parts: 2 }").await;
    drop(seated(&table).await);
    let record = timeout(Duration::from_secs(10), table.game)
        .await
        .expect("the game ends")
        .unwrap();
    assert!(
        record
            .lines
            .iter()
            .any(|l| l.contains("Nobody wins the game")),
        "{:?}",
        record.lines
    );
}
