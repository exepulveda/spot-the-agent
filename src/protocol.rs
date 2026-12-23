//! Messages between server and clients, one JSON object per line.
//!
//! Nothing here says which seat is an agent until [`ServerMsg::PartEnded`].

use serde::{Deserialize, Serialize};

use crate::rules::{Ending, Score};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Always the first message. `seat_code` is set when coming back.
    Hello {
        lobby_code: String,
        name: String,
        seat_code: Option<String>,
    },
    Say {
        text: String,
    },
    Call {
        alias: String,
    },
    Pass,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        name: String,
        seat_code: String,
        max_message_chars: usize,
    },
    /// The connection is about to close and retrying won't help.
    Refused {
        reason: String,
    },
    Lobby {
        names: Vec<String>,
        min: usize,
        max: usize,
    },
    PartStarted {
        part: u32,
        parts: u32,
        /// The reader's own alias, or `None` if they sit this part out.
        you: Option<String>,
        aliases: Vec<String>,
        agents: usize,
        rounds: u32,
        first_call_round: u32,
    },
    RoundStarted {
        round: u32,
        order: Vec<String>,
    },
    Turn {
        alias: String,
        seconds: f64,
    },
    Said {
        alias: String,
        text: Option<String>,
    },
    CallPhase {
        seconds: f64,
        last_chance: bool,
    },
    /// These players made a wrong call.
    Out {
        aliases: Vec<String>,
    },
    /// For one player only.
    Private {
        text: String,
    },
    PartEnded {
        ending: Ending,
        seats: Vec<Reveal>,
        calls: Vec<RevealedCall>,
        scores: Vec<PlayerScore>,
        agent_wins: u32,
    },
    /// The next part is about to start, or is waiting for players.
    Waiting {
        seconds: f64,
        for_players: bool,
    },
    GameOver {
        result: String,
        scores: Vec<PlayerScore>,
        agent_wins: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reveal {
    pub alias: String,
    /// The human's name, or `None` for an agent.
    pub human: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevealedCall {
    pub round: u32,
    pub caller: String,
    pub accused: String,
    pub correct: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerScore {
    pub name: String,
    pub score: Score,
}

impl ServerMsg {
    /// The message as lines of plain text, for the host's terminal, the chat
    /// pane and the transcript.
    pub fn describe(&self) -> Vec<String> {
        match self {
            Self::Welcome { name, .. } => vec![format!("Welcome, {name}.")],
            Self::Refused { reason } => vec![format!("Refused: {reason}.")],
            Self::Lobby { names, min, max } => vec![format!(
                "Lobby: {} ({} joined, {min} to {max} needed)",
                names.join(", "),
                names.len()
            )],
            Self::PartStarted {
                part,
                parts,
                aliases,
                agents,
                rounds,
                first_call_round,
                ..
            } => vec![
                format!("=== Part {part} of {parts} ==="),
                format!(
                    "Players: {}. Agents among them: {agents}.",
                    aliases.join(", ")
                ),
                format!("{rounds} rounds, with calls from the end of round {first_call_round}."),
            ],
            Self::RoundStarted { round, order } => {
                vec![format!("--- Round {round}: {} ---", order.join(", "))]
            }
            Self::Turn { .. } => Vec::new(),
            Self::Said { alias, text } => vec![match text {
                Some(text) => format!("{alias}: {text}"),
                None => format!("{alias} said nothing."),
            }],
            Self::CallPhase { last_chance, .. } => vec![if *last_chance {
                "Call phase, the last chance in this part.".to_owned()
            } else {
                "Call phase.".to_owned()
            }],
            Self::Out { aliases } if aliases.is_empty() => vec!["Nobody is out.".to_owned()],
            Self::Out { aliases } => aliases
                .iter()
                .map(|alias| format!("{alias} made a wrong call and is out."))
                .collect(),
            Self::Private { text } => vec![text.clone()],
            Self::PartEnded {
                ending,
                seats,
                calls,
                scores,
                agent_wins,
            } => {
                let mut lines = vec![
                    match ending {
                        Ending::AgentCaught => "*** An agent was caught! ***",
                        Ending::AgentSurvived => {
                            "*** Nobody found the agent. The agents win this part. ***"
                        }
                        Ending::NoHumansLeft => {
                            "*** Every human is out. The agents win this part. ***"
                        }
                        Ending::Abandoned => {
                            "*** Every human still playing left. Nobody scores. ***"
                        }
                    }
                    .to_owned(),
                ];
                lines.extend(seats.iter().map(|seat| {
                    let who = seat.human.as_deref().unwrap_or("AN AGENT");
                    format!("{} was {who}", seat.alias)
                }));
                lines.extend(calls.iter().map(|call| {
                    let verdict = if call.correct { "right" } else { "wrong" };
                    format!(
                        "Round {}: {} called {}, {verdict}",
                        call.round, call.caller, call.accused
                    )
                }));
                lines.push(describe_scores(scores, *agent_wins));
                lines
            }
            Self::Waiting { for_players, .. } => vec![if *for_players {
                "Too few players are connected. Waiting for them to come back.".to_owned()
            } else {
                "The next part starts soon.".to_owned()
            }],
            Self::GameOver {
                result,
                scores,
                agent_wins,
            } => vec![
                format!("=== {result} ==="),
                describe_scores(scores, *agent_wins),
            ],
        }
    }
}

fn describe_scores(scores: &[PlayerScore], agent_wins: u32) -> String {
    let humans: Vec<String> = scores
        .iter()
        .map(|s| {
            format!(
                "{} {} ({} wrong)",
                s.name, s.score.wins, s.score.wrong_calls
            )
        })
        .collect();
    format!("Wins: {}, agents {agent_wins}", humans.join(", "))
}
