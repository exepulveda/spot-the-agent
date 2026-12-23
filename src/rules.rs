//! The rules of the game as plain state changes: no clock, no network.

use std::collections::BTreeMap;

use rand::Rng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

/// A human for the whole game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlayerId(pub u32);

/// A place in one part. Seats are dealt again for every part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatId(usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occupant {
    Human(PlayerId),
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Active,
    Out,
}

#[derive(Debug, Clone)]
pub struct Seat {
    alias: String,
    occupant: Occupant,
    standing: Standing,
}

impl Seat {
    pub fn alias(&self) -> &str {
        &self.alias
    }

    pub fn occupant(&self) -> Occupant {
        self.occupant
    }

    pub fn is_active(&self) -> bool {
        self.standing == Standing::Active
    }
}

/// One turn in the chat. `None` means the player said nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub round: u32,
    pub seat: SeatId,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    pub round: u32,
    pub caller: SeatId,
    pub accused: SeatId,
    pub correct: bool,
}

/// Why a part ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    /// At least one call was right.
    AgentCaught,
    /// The last round passed without a correct call.
    AgentSurvived,
    /// Every human was eliminated by a wrong call.
    NoHumansLeft,
    /// Every human still playing had disconnected. Nobody scores.
    Abandoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterCalls {
    NextRound,
    Ended(Ending),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartRules {
    pub rounds: u32,
    pub first_call_round: u32,
}

/// One part of the game, from the deal to the reveal.
#[derive(Debug, Clone)]
pub struct Part {
    seats: Vec<Seat>,
    rules: PartRules,
    round: u32,
    chat: Vec<ChatLine>,
    calls: Vec<Call>,
}

impl Part {
    /// Seats the humans and agents in random order under random aliases.
    ///
    /// Settings validation guarantees an alias for every seat; without enough
    /// of them, the seats left over are not dealt.
    pub fn deal<R: Rng>(
        humans: &[PlayerId],
        agents: usize,
        aliases: &[String],
        rules: PartRules,
        rng: &mut R,
    ) -> Self {
        let mut occupants: Vec<Occupant> = humans.iter().copied().map(Occupant::Human).collect();
        occupants.extend(std::iter::repeat_n(Occupant::Agent, agents));
        occupants.shuffle(rng);
        let mut aliases = aliases.to_vec();
        aliases.shuffle(rng);
        debug_assert!(aliases.len() >= occupants.len(), "not enough aliases");

        let seats = occupants
            .into_iter()
            .zip(aliases)
            .map(|(occupant, alias)| Seat {
                alias,
                occupant,
                standing: Standing::Active,
            })
            .collect();
        Self {
            seats,
            rules,
            round: 0,
            chat: Vec::new(),
            calls: Vec::new(),
        }
    }

    pub fn round(&self) -> u32 {
        self.round
    }

    pub fn rules(&self) -> PartRules {
        self.rules
    }

    pub fn chat(&self) -> &[ChatLine] {
        &self.chat
    }

    pub fn calls(&self) -> &[Call] {
        &self.calls
    }

    pub fn seat(&self, id: SeatId) -> &Seat {
        &self.seats[id.0]
    }

    pub fn seats(&self) -> impl Iterator<Item = (SeatId, &Seat)> {
        self.seats.iter().enumerate().map(|(i, s)| (SeatId(i), s))
    }

    pub fn active_seats(&self) -> impl Iterator<Item = (SeatId, &Seat)> {
        self.seats().filter(|(_, seat)| seat.is_active())
    }

    pub fn active_humans(&self) -> impl Iterator<Item = PlayerId> {
        self.active_seats()
            .filter_map(|(_, seat)| match seat.occupant {
                Occupant::Human(player) => Some(player),
                Occupant::Agent => None,
            })
    }

    pub fn agent_count(&self) -> usize {
        self.seats
            .iter()
            .filter(|s| s.occupant == Occupant::Agent)
            .count()
    }

    pub fn seat_of(&self, player: PlayerId) -> Option<SeatId> {
        self.seats()
            .find(|(_, seat)| seat.occupant == Occupant::Human(player))
            .map(|(id, _)| id)
    }

    /// Finds an active seat by alias, ignoring case.
    pub fn active_seat_named(&self, alias: &str) -> Option<SeatId> {
        let alias = alias.trim().to_lowercase();
        self.active_seats()
            .find(|(_, seat)| seat.alias.to_lowercase() == alias)
            .map(|(id, _)| id)
    }

    /// Starts the next round and returns its speaking order.
    pub fn begin_round<R: Rng>(&mut self, rng: &mut R) -> Vec<SeatId> {
        self.round += 1;
        let mut order: Vec<SeatId> = self.active_seats().map(|(id, _)| id).collect();
        order.shuffle(rng);
        order
    }

    pub fn record_turn(&mut self, seat: SeatId, text: Option<String>) {
        self.chat.push(ChatLine {
            round: self.round,
            seat,
            text,
        });
    }

    /// Whether this round ends with a call phase.
    pub fn has_call_phase(&self) -> bool {
        self.round >= self.rules.first_call_round
    }

    pub fn is_last_round(&self) -> bool {
        self.round >= self.rules.rounds
    }

    /// Resolves all calls of a round together. Seats that passed are simply
    /// absent from `calls`.
    pub fn resolve_calls(&mut self, calls: &BTreeMap<SeatId, SeatId>) -> AfterCalls {
        let mut caught = false;
        for (&caller, &accused) in calls {
            let correct = self.seat(accused).occupant == Occupant::Agent;
            caught |= correct;
            if !correct {
                self.seats[caller.0].standing = Standing::Out;
            }
            self.calls.push(Call {
                round: self.round,
                caller,
                accused,
                correct,
            });
        }
        if caught {
            AfterCalls::Ended(Ending::AgentCaught)
        } else if self.active_humans().next().is_none() {
            AfterCalls::Ended(Ending::NoHumansLeft)
        } else if self.is_last_round() {
            AfterCalls::Ended(Ending::AgentSurvived)
        } else {
            AfterCalls::NextRound
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub wins: u32,
    pub wrong_calls: u32,
}

/// Points over the whole game.
#[derive(Debug, Clone, Default)]
pub struct Scoreboard {
    humans: BTreeMap<PlayerId, Score>,
    agent_wins: u32,
}

/// Who won the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameWinner {
    /// One human, or several when wins and wrong calls are both tied.
    Humans(Vec<PlayerId>),
    Agents,
    /// No part was played to an end.
    Nobody,
}

impl Scoreboard {
    pub fn new(players: impl IntoIterator<Item = PlayerId>) -> Self {
        Self {
            humans: players.into_iter().map(|p| (p, Score::default())).collect(),
            agent_wins: 0,
        }
    }

    pub fn score(&self, player: PlayerId) -> Score {
        self.humans.get(&player).copied().unwrap_or_default()
    }

    pub fn agent_wins(&self) -> u32 {
        self.agent_wins
    }

    pub fn add_part(&mut self, part: &Part, ending: Ending) {
        for call in part.calls() {
            if let Occupant::Human(player) = part.seat(call.caller).occupant() {
                let score = self.humans.entry(player).or_default();
                if call.correct {
                    score.wins += 1;
                } else {
                    score.wrong_calls += 1;
                }
            }
        }
        if matches!(ending, Ending::AgentSurvived | Ending::NoHumansLeft) {
            self.agent_wins += 1;
        }
    }

    /// Most wins, then fewest wrong calls, then a shared win. Without a single
    /// human win the agents take the game.
    pub fn winner(&self) -> GameWinner {
        let key = |s: &Score| (s.wins, std::cmp::Reverse(s.wrong_calls));
        match self.humans.values().max_by_key(|s| key(s)) {
            Some(best) if best.wins > 0 => GameWinner::Humans(
                self.humans
                    .iter()
                    .filter(|(_, s)| key(s) == key(best))
                    .map(|(&p, _)| p)
                    .collect(),
            ),
            _ if self.agent_wins > 0 => GameWinner::Agents,
            _ => GameWinner::Nobody,
        }
    }
}

#[cfg(test)]
mod tests {
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    use super::*;

    const RULES: PartRules = PartRules {
        rounds: 6,
        first_call_round: 3,
    };

    fn rng() -> StdRng {
        StdRng::seed_from_u64(7)
    }

    fn part(humans: u32, agents: usize) -> Part {
        let humans: Vec<PlayerId> = (0..humans).map(PlayerId).collect();
        let aliases: Vec<String> = ('a'..='j').map(String::from).collect();
        Part::deal(&humans, agents, &aliases, RULES, &mut rng())
    }

    fn human(part: &Part, player: u32) -> SeatId {
        part.seat_of(PlayerId(player)).unwrap()
    }

    fn agent(part: &Part) -> SeatId {
        part.seats()
            .find(|(_, s)| s.occupant() == Occupant::Agent)
            .unwrap()
            .0
    }

    fn at_round(part: &mut Part, round: u32) {
        while part.round() < round {
            part.begin_round(&mut rng());
        }
    }

    #[test]
    fn calls_open_from_the_configured_round() {
        let mut part = part(3, 1);
        let open: Vec<bool> = (1..=6)
            .map(|round| {
                at_round(&mut part, round);
                part.has_call_phase()
            })
            .collect();
        assert_eq!(open, [false, false, true, true, true, true]);
    }

    #[test]
    fn every_correct_caller_scores_and_the_part_ends() {
        let mut part = part(4, 1);
        at_round(&mut part, 3);
        let agent = agent(&part);
        let calls = BTreeMap::from([
            (human(&part, 0), agent),
            (human(&part, 1), agent),
            (human(&part, 2), human(&part, 0)),
        ]);
        let after = part.resolve_calls(&calls);
        assert_eq!(after, AfterCalls::Ended(Ending::AgentCaught));

        let mut board = Scoreboard::new((0..4).map(PlayerId));
        board.add_part(&part, Ending::AgentCaught);
        assert_eq!(board.score(PlayerId(0)).wins, 1);
        assert_eq!(board.score(PlayerId(1)).wins, 1);
        assert_eq!(board.score(PlayerId(2)).wrong_calls, 1);
        assert_eq!(board.agent_wins(), 0);
    }

    #[test]
    fn a_wrong_caller_is_out_but_the_accused_plays_on() {
        let mut part = part(3, 1);
        at_round(&mut part, 3);
        let (caller, accused) = (human(&part, 0), human(&part, 1));
        let after = part.resolve_calls(&BTreeMap::from([(caller, accused)]));
        assert_eq!(after, AfterCalls::NextRound);
        assert!(!part.seat(caller).is_active());
        assert!(part.seat(accused).is_active());
        assert!(!part.begin_round(&mut rng()).contains(&caller));
    }

    #[test]
    fn passing_through_the_last_round_lets_the_agent_survive() {
        let mut part = part(3, 1);
        at_round(&mut part, 6);
        let after = part.resolve_calls(&BTreeMap::new());
        assert_eq!(after, AfterCalls::Ended(Ending::AgentSurvived));
    }

    #[test]
    fn the_part_ends_when_every_human_is_out() {
        let mut part = part(3, 1);
        at_round(&mut part, 3);
        let seats: Vec<SeatId> = (0..3).map(|p| human(&part, p)).collect();
        let calls = BTreeMap::from([
            (seats[0], seats[1]),
            (seats[1], seats[2]),
            (seats[2], seats[0]),
        ]);
        let after = part.resolve_calls(&calls);
        assert_eq!(after, AfterCalls::Ended(Ending::NoHumansLeft));
    }

    fn board(scores: &[(u32, u32)], agent_wins: u32) -> Scoreboard {
        let humans = scores
            .iter()
            .zip(0..)
            .map(|(&(wins, wrong_calls), id)| (PlayerId(id), Score { wins, wrong_calls }))
            .collect();
        Scoreboard { humans, agent_wins }
    }

    #[test]
    fn game_winner_follows_the_tiebreaks() {
        let humans = |ids: &[u32]| GameWinner::Humans(ids.iter().copied().map(PlayerId).collect());
        assert_eq!(board(&[(2, 5), (1, 0)], 0).winner(), humans(&[0]));
        assert_eq!(board(&[(1, 2), (1, 1), (0, 0)], 1).winner(), humans(&[1]));
        assert_eq!(
            board(&[(1, 1), (1, 1), (0, 0)], 1).winner(),
            humans(&[0, 1])
        );
        assert_eq!(board(&[(0, 0), (0, 2)], 3).winner(), GameWinner::Agents);
        assert_eq!(board(&[(0, 0), (0, 0)], 0).winner(), GameWinner::Nobody);
    }

    #[test]
    fn an_abandoned_part_scores_nobody() {
        let mut board = board(&[(0, 0)], 0);
        board.add_part(&part(3, 1), Ending::Abandoned);
        assert_eq!(board.winner(), GameWinner::Nobody);
    }
}
