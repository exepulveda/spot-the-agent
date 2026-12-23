//! Runs a game: takes events from connections and agents, keeps the clock, and
//! applies the rules.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rand::rngs::StdRng;
use rand::{Rng, RngExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::agent::{Brain, Persona, SeatView};
use crate::protocol::{ClientMsg, PlayerScore, Reveal, RevealedCall, ServerMsg};
use crate::rules::{
    AfterCalls, Ending, GameWinner, Occupant, Part, PartRules, PlayerId, Scoreboard, SeatId,
};
use crate::settings::{Settings, is_single_word, seconds};
use crate::text;

/// One connection of a player. A player who reconnects gets a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub player: PlayerId,
    number: u64,
}

#[derive(Debug)]
pub enum Event {
    /// Someone wants in. The reply is `None` if they were refused.
    Hello {
        lobby_code: String,
        name: String,
        seat_code: Option<String>,
        out: mpsc::Sender<ServerMsg>,
        reply: oneshot::Sender<Option<Link>>,
    },
    Message {
        link: Link,
        msg: ClientMsg,
    },
    Gone {
        link: Link,
    },
    /// The host starts the game.
    Start,
    AgentReply {
        turn: u64,
        line: Result<String, String>,
    },
}

/// What is left of an event once connections have been dealt with.
#[derive(Debug)]
enum Input {
    Player(PlayerId, ClientMsg),
    Agent {
        turn: u64,
        line: Result<String, String>,
    },
    Start,
}

/// Where the public course of the game is echoed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Echo {
    Terminal,
    Off,
}

#[derive(Debug)]
struct Player {
    name: String,
    seat_code: String,
    connection: Option<(Link, mpsc::Sender<ServerMsg>)>,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Lobby,
    Turn { seat: SeatId, until: Instant },
    Calls { until: Instant },
    Between,
}

/// The finished game, for the transcript.
#[derive(Debug, Default)]
pub struct Record {
    /// Everything the table saw.
    pub lines: Vec<String>,
    /// Turns an agent lost to a technical failure.
    pub agent_failures: Vec<String>,
}

#[derive(Debug)]
pub struct Engine {
    settings: Arc<Settings>,
    brain: Arc<Brain>,
    facts: Arc<[String]>,
    events: mpsc::Receiver<Event>,
    events_in: mpsc::Sender<Event>,
    lobby_code: String,
    echo: Echo,
    rng: StdRng,
    players: BTreeMap<PlayerId, Player>,
    next_id: u64,
    phase: Phase,
    part_number: u32,
    part: Option<Part>,
    personas: BTreeMap<SeatId, Persona>,
    board: Scoreboard,
    record: Record,
}

/// Lower case without characters that look alike.
const CODE_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

pub fn random_code<R: Rng>(length: usize, rng: &mut R) -> String {
    (0..length)
        .map(|_| char::from(CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())]))
        .collect()
}

impl Engine {
    /// Creates an engine and the channel that feeds it.
    pub fn new(
        settings: Arc<Settings>,
        brain: Brain,
        facts: Vec<String>,
        echo: Echo,
    ) -> (Self, mpsc::Sender<Event>) {
        let mut rng: StdRng = rand::make_rng();
        let (events_in, events) = mpsc::channel(settings.network.outbound_queue);
        let engine = Self {
            lobby_code: random_code(settings.network.lobby_code_chars, &mut rng),
            settings,
            brain: Arc::new(brain),
            facts: facts.into(),
            events,
            events_in: events_in.clone(),
            echo,
            rng,
            players: BTreeMap::new(),
            next_id: 0,
            phase: Phase::Lobby,
            part_number: 0,
            part: None,
            personas: BTreeMap::new(),
            board: Scoreboard::default(),
            record: Record::default(),
        };
        (engine, events_in)
    }

    pub fn lobby_code(&self) -> &str {
        &self.lobby_code
    }

    /// Plays a whole game, from the lobby to the final score.
    pub async fn run(mut self) -> Record {
        self.wait_in_lobby().await;
        self.phase = Phase::Between;
        self.board = Scoreboard::new(self.players.keys().copied());
        for number in 1..=self.settings.game.parts {
            if number > 1 {
                self.intermission().await;
            }
            if !self.wait_for_quorum().await {
                break;
            }
            self.part_number = number;
            self.play_part().await;
        }
        self.finish()
    }

    // ----- the course of the game -----

    async fn wait_in_lobby(&mut self) {
        loop {
            // The engine holds a sender itself, so the channel never closes.
            let Some(event) = self.events.recv().await else {
                return;
            };
            if let Some(Input::Start) = self.absorb(event) {
                let (joined, min) = (self.players.len(), self.settings.players.min_humans);
                if joined >= min {
                    return;
                }
                self.say_on_terminal(&format!("Can't start yet: {joined} joined, {min} needed."));
            }
        }
    }

    async fn intermission(&mut self) {
        let pause = self.settings.timing.intermission_seconds;
        self.broadcast(&ServerMsg::Waiting {
            seconds: pause,
            for_players: false,
        });
        let until = Instant::now() + seconds(pause);
        while self.next_input(until).await.is_some() {}
    }

    /// Waits until enough humans are connected. Gives up after a while.
    async fn wait_for_quorum(&mut self) -> bool {
        let min = self.settings.players.min_humans;
        if self.connected().count() >= min {
            return true;
        }
        let wait = self.settings.timing.quorum_wait_seconds;
        self.broadcast(&ServerMsg::Waiting {
            seconds: wait,
            for_players: true,
        });
        let until = Instant::now() + seconds(wait);
        while Instant::now() < until {
            let Ok(Some(event)) = timeout_at(until, self.events.recv()).await else {
                break;
            };
            self.absorb(event);
            if self.connected().count() >= min {
                return true;
            }
        }
        false
    }

    async fn play_part(&mut self) {
        let settings = Arc::clone(&self.settings);
        let humans: Vec<PlayerId> = self.connected().collect();
        let mut part = Part::deal(
            &humans,
            settings.players.agents_for(humans.len()),
            &settings.players.aliases,
            PartRules {
                rounds: settings.game.rounds_per_part,
                first_call_round: settings.game.first_call_round,
            },
            &mut self.rng,
        );
        self.personas = part
            .seats()
            .filter(|(_, seat)| seat.occupant() == Occupant::Agent)
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
            .into_iter()
            .map(|id| (id, Persona::draw(&settings.agent.persona, &mut self.rng)))
            .collect();

        self.show(&self.part_started(&part, None));
        let players: Vec<PlayerId> = self.players.keys().copied().collect();
        for player in players {
            let msg = self.part_started(&part, Some(player));
            self.send(player, msg);
        }

        let ending = loop {
            // The part lives in `self` while waiting for events, so that a
            // returning player can be shown where the game is.
            let order = part.begin_round(&mut self.rng);
            self.broadcast(&round_started(&part, &order));
            self.part = Some(part);
            let ending = self.play_round(&order).await;
            let Some(back) = self.part.take() else {
                return;
            };
            part = back;
            if let Some(ending) = ending {
                break ending;
            }
        };
        self.phase = Phase::Between;
        self.board.add_part(&part, ending);
        let reveal = self.reveal(&part, ending);
        self.broadcast(&reveal);
    }

    /// Plays the turns and the call phase of one round.
    async fn play_round(&mut self, order: &[SeatId]) -> Option<Ending> {
        for &seat in order {
            let line = self.take_turn(seat).await;
            let part = self.part.as_mut()?;
            part.record_turn(seat, line.clone());
            let alias = part.seat(seat).alias().to_owned();
            self.broadcast(&ServerMsg::Said { alias, text: line });
            if self.all_humans_gone() {
                return Some(Ending::Abandoned);
            }
        }
        if !self.part.as_ref()?.has_call_phase() {
            return None;
        }

        let calls = self.collect_calls().await;
        if self.all_humans_gone() {
            return Some(Ending::Abandoned);
        }
        let part = self.part.as_mut()?;
        let after = part.resolve_calls(&calls);
        if after == AfterCalls::Ended(Ending::AgentCaught) {
            return Some(Ending::AgentCaught);
        }
        // Nobody was right, so every call was wrong. The table learns who is
        // out; only the caller learns who they had accused.
        let mut aliases = Vec::new();
        let mut notes = Vec::new();
        for (&caller, &accused) in &calls {
            let caller = part.seat(caller);
            aliases.push(caller.alias().to_owned());
            if let Occupant::Human(player) = caller.occupant() {
                let accused = part.seat(accused).alias();
                notes.push((
                    player,
                    format!("{accused} is human. You are out, but you can keep watching."),
                ));
            }
        }
        self.broadcast(&ServerMsg::Out { aliases });
        for (player, text) in notes {
            self.send(player, ServerMsg::Private { text });
        }
        match after {
            AfterCalls::NextRound => None,
            AfterCalls::Ended(ending) => Some(ending),
        }
    }

    /// Waits for one player's line and holds it until its random moment, so
    /// that nobody can tell how fast it was written.
    async fn take_turn(&mut self, seat: SeatId) -> Option<String> {
        let timing = self.settings.timing.clone();
        let start = Instant::now();
        let until = start + seconds(timing.turn_seconds);
        let reveal = start
            + seconds(
                self.rng
                    .random_range(timing.reveal_min_seconds..=timing.reveal_max_seconds),
            );
        let (alias, occupant) = {
            let seat = self.part.as_ref()?.seat(seat);
            (seat.alias().to_owned(), seat.occupant())
        };
        self.phase = Phase::Turn { seat, until };
        self.broadcast(&ServerMsg::Turn {
            alias,
            seconds: timing.turn_seconds,
        });

        self.next_id += 1;
        let turn = self.next_id;
        let thinking = match occupant {
            Occupant::Agent => self.start_agent(seat, turn),
            Occupant::Human(_) => None,
        };

        let mut line: Option<String> = None;
        loop {
            let wake = if line.is_some() { reveal } else { until };
            let Some(input) = self.next_input(wake).await else {
                break;
            };
            match input {
                Input::Agent {
                    turn: t,
                    line: reply,
                } if t == turn => match reply {
                    Ok(reply) => match self.checked(&reply) {
                        Ok(text) => line = Some(text),
                        Err(problem) => self.note_failure(&problem.to_string()),
                    },
                    Err(problem) => self.note_failure(&problem),
                },
                Input::Player(player, ClientMsg::Say { text }) => {
                    let answer = if occupant != Occupant::Human(player) {
                        "It isn't your turn.".to_owned()
                    } else if line.is_some() {
                        "You have already sent your message for this turn.".to_owned()
                    } else {
                        match self.checked(&text) {
                            Ok(text) => {
                                line = Some(text);
                                "Sent. It will appear at a random moment.".to_owned()
                            }
                            Err(problem) => format!("Not sent: {problem}."),
                        }
                    };
                    self.send(player, ServerMsg::Private { text: answer });
                }
                Input::Player(player, ClientMsg::Call { .. } | ClientMsg::Pass) => {
                    self.send(
                        player,
                        ServerMsg::Private {
                            text: "You can only call during a call phase.".to_owned(),
                        },
                    );
                }
                _ => {}
            }
        }
        if let Some(thinking) = thinking {
            thinking.abort();
        }
        line
    }

    /// Has the agent write its line in the background. Returns `None` when it
    /// stays silent this turn.
    fn start_agent(&mut self, seat: SeatId, turn: u64) -> Option<JoinHandle<()>> {
        let agent = &self.settings.agent;
        if self.rng.random_bool(agent.skip_turn_chance) {
            return None;
        }
        let thought = Instant::now()
            + seconds(
                self.rng
                    .random_range(agent.think_min_seconds..=agent.think_max_seconds),
            );
        let speed = agent.typing_chars_per_second;
        let view = self.seat_view(seat)?;
        let brain = Arc::clone(&self.brain);
        let events = self.events_in.clone();
        Some(tokio::spawn(async move {
            let line = brain.speak(&view).await.map_err(|e| e.to_string());
            if let Ok(line) = &line {
                let chars = u32::try_from(line.chars().count()).unwrap_or(u32::MAX);
                sleep_until(thought + seconds(f64::from(chars) / speed)).await;
            }
            // The engine only goes away when the game is over.
            let _ = events.send(Event::AgentReply { turn, line }).await;
        }))
    }

    fn seat_view(&self, seat: SeatId) -> Option<SeatView> {
        let part = self.part.as_ref()?;
        Some(SeatView {
            alias: part.seat(seat).alias().to_owned(),
            persona: self.personas.get(&seat)?.clone(),
            facts: Arc::clone(&self.facts),
            language: self.settings.chat.language.clone(),
            max_chars: self.settings.chat.max_message_chars,
            players: part.seats().map(|(_, s)| s.alias().to_owned()).collect(),
            out: out_aliases(part),
            round: part.round(),
            rounds: part.rules().rounds,
            first_call_round: part.rules().first_call_round,
            chat: part
                .chat()
                .iter()
                .map(|line| {
                    let alias = part.seat(line.seat).alias().to_owned();
                    (line.round, alias, line.text.clone())
                })
                .collect(),
        })
    }

    /// Runs the call phase for its full length, whoever has answered.
    async fn collect_calls(&mut self) -> BTreeMap<SeatId, SeatId> {
        let length = self.settings.timing.call_seconds;
        let until = Instant::now() + seconds(length);
        self.phase = Phase::Calls { until };
        let last_chance = self.part.as_ref().is_some_and(Part::is_last_round);
        self.broadcast(&ServerMsg::CallPhase {
            seconds: length,
            last_chance,
        });

        let mut calls = BTreeMap::new();
        while let Some(input) = self.next_input(until).await {
            let Input::Player(player, msg) = input else {
                continue;
            };
            let text = self.take_call(player, &msg, &mut calls);
            self.send(player, ServerMsg::Private { text });
        }
        calls
    }

    /// Notes a player's choice and returns the answer for them. The last
    /// choice before the phase ends counts.
    fn take_call(
        &self,
        player: PlayerId,
        msg: &ClientMsg,
        calls: &mut BTreeMap<SeatId, SeatId>,
    ) -> String {
        let Some(part) = &self.part else {
            return "No part is being played.".to_owned();
        };
        let caller = part.seat_of(player).filter(|&s| part.seat(s).is_active());
        let Some(caller) = caller else {
            return "You are only watching.".to_owned();
        };
        match msg {
            ClientMsg::Call { alias } => match part.active_seat_named(alias) {
                Some(accused) if accused == caller => "You can't call yourself.".to_owned(),
                Some(accused) => {
                    calls.insert(caller, accused);
                    format!(
                        "You call {}. You can still change it until the time is up.",
                        part.seat(accused).alias()
                    )
                }
                None => format!("There is no player {} to call.", text::clean(alias)),
            },
            ClientMsg::Pass => {
                calls.remove(&caller);
                "You pass.".to_owned()
            }
            ClientMsg::Say { .. } | ClientMsg::Hello { .. } => {
                "This is the call phase: use /call NAME or /pass.".to_owned()
            }
        }
    }

    fn finish(mut self) -> Record {
        let result = match self.board.winner() {
            GameWinner::Humans(winners) => {
                let names: Vec<&str> = winners
                    .iter()
                    .filter_map(|id| self.players.get(id))
                    .map(|p| p.name.as_str())
                    .collect();
                match names.as_slice() {
                    [one] => format!("{one} wins the game"),
                    several => format!("Shared win: {}", several.join(", ")),
                }
            }
            GameWinner::Agents => "The agents win the game".to_owned(),
            GameWinner::Nobody => "Nobody wins the game".to_owned(),
        };
        self.broadcast(&ServerMsg::GameOver {
            result,
            scores: self.scores(),
            agent_wins: self.board.agent_wins(),
        });
        self.record
    }

    // ----- events and connections -----

    /// The next thing a player or agent did, or `None` once `until` is reached.
    async fn next_input(&mut self, until: Instant) -> Option<Input> {
        while Instant::now() < until {
            let event = timeout_at(until, self.events.recv()).await.ok()??;
            if let Some(input) = self.absorb(event) {
                return Some(input);
            }
        }
        None
    }

    /// Handles joining and leaving, and passes everything else on.
    fn absorb(&mut self, event: Event) -> Option<Input> {
        match event {
            Event::Hello {
                lobby_code,
                name,
                seat_code,
                out,
                reply,
            } => {
                let link = match self.admit(&lobby_code, &name, seat_code.as_deref()) {
                    Ok(player) => Some(self.connect(player, out)),
                    Err(reason) => {
                        // A full or closed channel means they already left.
                        let _ = out.try_send(ServerMsg::Refused { reason });
                        None
                    }
                };
                let _ = reply.send(link);
                None
            }
            Event::Gone { link } => {
                if self.is_current(link) {
                    self.disconnect(link.player);
                }
                None
            }
            Event::Message { link, msg } => self
                .is_current(link)
                .then_some(Input::Player(link.player, msg)),
            Event::Start => Some(Input::Start),
            Event::AgentReply { turn, line } => Some(Input::Agent { turn, line }),
        }
    }

    /// Finds the seat of a returning player, or adds a new one to the lobby.
    fn admit(
        &mut self,
        lobby_code: &str,
        name: &str,
        seat_code: Option<&str>,
    ) -> Result<PlayerId, String> {
        if !lobby_code.trim().eq_ignore_ascii_case(&self.lobby_code) {
            return Err("wrong lobby code".to_owned());
        }
        if let Some(code) = seat_code {
            return self
                .players
                .iter()
                .find(|(_, p)| p.seat_code == code)
                .map(|(&id, _)| id)
                .ok_or_else(|| "unknown seat code".to_owned());
        }
        if !matches!(self.phase, Phase::Lobby) {
            return Err("the game has already started".to_owned());
        }
        let players = &self.settings.players;
        if self.players.len() >= players.max_humans {
            return Err("the lobby is full".to_owned());
        }
        if !is_single_word(name) || name.chars().count() > players.max_name_chars {
            return Err(format!(
                "a name must be one word of up to {} letters and digits",
                players.max_name_chars
            ));
        }
        let taken = self.players.values().map(|p| &p.name);
        if taken
            .chain(&players.aliases)
            .any(|n| n.to_lowercase() == name.to_lowercase())
        {
            return Err(format!("the name {name} is taken"));
        }
        self.next_id += 1;
        let id = PlayerId(u32::try_from(self.next_id).unwrap_or(u32::MAX));
        self.players.insert(
            id,
            Player {
                name: name.to_owned(),
                seat_code: random_code(self.settings.network.seat_code_chars, &mut self.rng),
                connection: None,
            },
        );
        Ok(id)
    }

    /// Attaches a connection to a player and brings them up to date.
    fn connect(&mut self, player: PlayerId, out: mpsc::Sender<ServerMsg>) -> Link {
        self.next_id += 1;
        let link = Link {
            player,
            number: self.next_id,
        };
        let max_message_chars = self.settings.chat.max_message_chars;
        if let Some(p) = self.players.get_mut(&player) {
            p.connection = Some((link, out));
            let welcome = ServerMsg::Welcome {
                name: p.name.clone(),
                seat_code: p.seat_code.clone(),
                max_message_chars,
            };
            self.send(player, welcome);
        }
        if matches!(self.phase, Phase::Lobby) {
            self.announce_lobby();
        }
        for msg in self.catch_up(player) {
            self.send(player, msg);
        }
        link
    }

    /// Everything a returning player missed in the current part.
    fn catch_up(&self, player: PlayerId) -> Vec<ServerMsg> {
        let Some(part) = &self.part else {
            return Vec::new();
        };
        let mut msgs = vec![self.part_started(part, Some(player))];
        msgs.extend(part.chat().iter().map(|line| ServerMsg::Said {
            alias: part.seat(line.seat).alias().to_owned(),
            text: line.text.clone(),
        }));
        let aliases = out_aliases(part);
        if !aliases.is_empty() {
            msgs.push(ServerMsg::Out { aliases });
        }
        let left = |until: Instant| {
            until
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
        };
        match self.phase {
            Phase::Turn { seat, until } => msgs.push(ServerMsg::Turn {
                alias: part.seat(seat).alias().to_owned(),
                seconds: left(until),
            }),
            Phase::Calls { until } => msgs.push(ServerMsg::CallPhase {
                seconds: left(until),
                last_chance: part.is_last_round(),
            }),
            Phase::Lobby | Phase::Between => {}
        }
        msgs
    }

    fn disconnect(&mut self, player: PlayerId) {
        if matches!(self.phase, Phase::Lobby) {
            self.players.remove(&player);
            self.announce_lobby();
        } else if let Some(p) = self.players.get_mut(&player) {
            // Deliberately not announced: it would prove the seat is human.
            p.connection = None;
        }
    }

    fn is_current(&self, link: Link) -> bool {
        self.players
            .get(&link.player)
            .and_then(|p| p.connection.as_ref())
            .is_some_and(|(current, _)| *current == link)
    }

    fn connected(&self) -> impl Iterator<Item = PlayerId> {
        self.players
            .iter()
            .filter(|(_, p)| p.connection.is_some())
            .map(|(&id, _)| id)
    }

    fn all_humans_gone(&self) -> bool {
        let connected: BTreeSet<PlayerId> = self.connected().collect();
        self.part
            .as_ref()
            .is_some_and(|part| !part.active_humans().any(|p| connected.contains(&p)))
    }

    // ----- messages -----

    fn send(&mut self, player: PlayerId, msg: ServerMsg) {
        if let Some(p) = self.players.get_mut(&player)
            && let Some((_, out)) = &p.connection
            && out.try_send(msg).is_err()
        {
            p.connection = None;
        }
    }

    /// Sends a public message to every player, and echoes and records it.
    fn broadcast(&mut self, msg: &ServerMsg) {
        self.show(msg);
        let players: Vec<PlayerId> = self.players.keys().copied().collect();
        for player in players {
            self.send(player, msg.clone());
        }
    }

    fn announce_lobby(&mut self) {
        let players = &self.settings.players;
        let msg = ServerMsg::Lobby {
            names: self.players.values().map(|p| p.name.clone()).collect(),
            min: players.min_humans,
            max: players.max_humans,
        };
        self.broadcast(&msg);
    }

    fn show(&mut self, msg: &ServerMsg) {
        for line in msg.describe() {
            self.say_on_terminal(&line);
            self.record.lines.push(line);
        }
    }

    fn say_on_terminal(&self, line: &str) {
        if self.echo == Echo::Terminal {
            println!("{line}");
        }
    }

    /// Kept for the transcript only: on the terminal it would give the agent
    /// away to the host.
    fn note_failure(&mut self, problem: &str) {
        let round = self.part.as_ref().map_or(0, Part::round);
        self.record.agent_failures.push(format!(
            "part {}, round {round}: {problem}",
            self.part_number
        ));
    }

    fn checked(&self, raw: &str) -> Result<String, text::TextError> {
        let names = self.players.values().map(|p| p.name.as_str());
        text::check(raw, self.settings.chat.max_message_chars, names)
    }

    fn part_started(&self, part: &Part, reader: Option<PlayerId>) -> ServerMsg {
        ServerMsg::PartStarted {
            part: self.part_number,
            parts: self.settings.game.parts,
            you: reader
                .and_then(|player| part.seat_of(player))
                .map(|seat| part.seat(seat).alias().to_owned()),
            aliases: part.seats().map(|(_, s)| s.alias().to_owned()).collect(),
            agents: part.agent_count(),
            rounds: part.rules().rounds,
            first_call_round: part.rules().first_call_round,
        }
    }

    fn reveal(&self, part: &Part, ending: Ending) -> ServerMsg {
        let alias = |seat: SeatId| part.seat(seat).alias().to_owned();
        ServerMsg::PartEnded {
            ending,
            seats: part
                .seats()
                .map(|(id, seat)| Reveal {
                    alias: alias(id),
                    human: match seat.occupant() {
                        Occupant::Human(p) => self.players.get(&p).map(|p| p.name.clone()),
                        Occupant::Agent => None,
                    },
                })
                .collect(),
            calls: part
                .calls()
                .iter()
                .map(|call| RevealedCall {
                    round: call.round,
                    caller: alias(call.caller),
                    accused: alias(call.accused),
                    correct: call.correct,
                })
                .collect(),
            scores: self.scores(),
            agent_wins: self.board.agent_wins(),
        }
    }

    fn scores(&self) -> Vec<PlayerScore> {
        self.players
            .iter()
            .map(|(&id, p)| PlayerScore {
                name: p.name.clone(),
                score: self.board.score(id),
            })
            .collect()
    }
}

fn round_started(part: &Part, order: &[SeatId]) -> ServerMsg {
    ServerMsg::RoundStarted {
        round: part.round(),
        order: order
            .iter()
            .map(|&s| part.seat(s).alias().to_owned())
            .collect(),
    }
}

fn out_aliases(part: &Part) -> Vec<String> {
    part.seats()
        .filter(|(_, seat)| !seat.is_active())
        .map(|(_, seat)| seat.alias().to_owned())
        .collect()
}
