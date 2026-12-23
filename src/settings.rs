//! Settings, read from YAML. All default values live in `config/default.yaml`.

use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_yaml_ng::Value;

/// The commented default settings file, built into the binary.
pub const DEFAULT_YAML: &str = include_str!("../config/default.yaml");

/// The facts agents know when the settings name no other file.
pub const DEFAULT_FACTS_YAML: &str = include_str!("../config/facts.yaml");

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("cannot read {path}")]
    Read { path: PathBuf, source: io::Error },
    #[error("invalid settings: {0}")]
    Parse(#[from] serde_yaml_ng::Error),
    #[error("the facts file must be a YAML list of texts: {0}")]
    Facts(serde_yaml_ng::Error),
    #[error("invalid settings: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub game: Game,
    pub players: Players,
    pub chat: Chat,
    pub timing: Timing,
    pub agent: Agent,
    pub network: Network,
    pub transcript: Transcript,
    pub client: Client,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    pub parts: u32,
    pub rounds_per_part: u32,
    pub first_call_round: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Players {
    pub min_humans: usize,
    pub max_humans: usize,
    pub agents: usize,
    pub min_humans_per_agent: usize,
    pub max_name_chars: usize,
    pub aliases: Vec<String>,
}

impl Players {
    /// Agents to seat with this many humans: the configured number, or as many
    /// as the humans present allow, but always at least one.
    pub fn agents_for(&self, humans: usize) -> usize {
        self.agents.min(humans / self.min_humans_per_agent).max(1)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chat {
    pub language: String,
    pub max_message_chars: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub turn_seconds: f64,
    pub reveal_min_seconds: f64,
    pub reveal_max_seconds: f64,
    pub call_seconds: f64,
    pub intermission_seconds: f64,
    pub quorum_wait_seconds: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrainKind {
    Claude,
    Scripted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub brain: BrainKind,
    pub command: String,
    pub model: String,
    pub effort: Effort,
    pub facts_file: Option<PathBuf>,
    pub skip_turn_chance: f64,
    pub think_min_seconds: f64,
    pub think_max_seconds: f64,
    pub typing_chars_per_second: f64,
    pub persona: PersonaPool,
    pub scripted_lines: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonaPool {
    pub min_age: u32,
    pub max_age: u32,
    pub origins: Vec<String>,
    pub jobs: Vec<String>,
    pub moods: Vec<String>,
    pub typing_habits: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    pub bind: IpAddr,
    pub port: u16,
    pub lobby_code_chars: usize,
    pub seat_code_chars: usize,
    pub max_line_bytes: usize,
    pub outbound_queue: usize,
    pub handshake_seconds: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transcript {
    pub directory: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub redraw_millis: u64,
    pub reconnect_attempts: u32,
    pub reconnect_delay_seconds: f64,
}

/// A settings value in seconds as a [`Duration`]. Validation has already ruled
/// out negative and non-finite values, so those only fall back to zero.
pub fn seconds(value: f64) -> Duration {
    Duration::try_from_secs_f64(value).unwrap_or_default()
}

impl Settings {
    /// Loads the defaults, overridden by the file at `path` if there is one.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read or parsed, or if the values contradict
    /// each other.
    pub fn load(path: Option<&Path>) -> Result<Self, SettingsError> {
        let Some(path) = path else {
            return Self::from_yaml("");
        };
        let mut settings = Self::from_yaml(&read(path)?)?;
        if let (Some(facts), Some(directory)) = (&mut settings.agent.facts_file, path.parent()) {
            *facts = directory.join(&facts);
        }
        Ok(settings)
    }

    /// Lays `overrides` over the defaults and checks the result.
    ///
    /// # Errors
    ///
    /// Fails on invalid YAML, unknown keys or contradictory values.
    pub fn from_yaml(overrides: &str) -> Result<Self, SettingsError> {
        let mut merged: Value = serde_yaml_ng::from_str(DEFAULT_YAML)?;
        merge(&mut merged, serde_yaml_ng::from_str(overrides)?);
        let settings: Self = serde_yaml_ng::from_value(merged)?;
        settings.validate()?;
        Ok(settings)
    }

    /// Checks the values against each other.
    ///
    /// # Errors
    ///
    /// Names the first rule that is broken.
    pub fn validate(&self) -> Result<(), SettingsError> {
        let (game, players, timing) = (&self.game, &self.players, &self.timing);
        let (agent, persona, network) = (&self.agent, &self.agent.persona, &self.network);
        let durations = [
            timing.turn_seconds,
            timing.reveal_min_seconds,
            timing.reveal_max_seconds,
            timing.call_seconds,
            timing.intermission_seconds,
            timing.quorum_wait_seconds,
            agent.think_min_seconds,
            agent.think_max_seconds,
            network.handshake_seconds,
            self.client.reconnect_delay_seconds,
        ];
        let mut unique_aliases: Vec<String> =
            players.aliases.iter().map(|a| a.to_lowercase()).collect();
        unique_aliases.sort();
        unique_aliases.dedup();

        let rules = [
            (game.parts >= 1, "game.parts must be at least 1"),
            (
                (1..=game.rounds_per_part).contains(&game.first_call_round),
                "game.first_call_round must be between 1 and game.rounds_per_part",
            ),
            (
                players.min_humans >= 2,
                "players.min_humans must be at least 2",
            ),
            (
                players.max_humans >= players.min_humans,
                "players.max_humans must not be below players.min_humans",
            ),
            (players.agents >= 1, "players.agents must be at least 1"),
            (
                players.min_humans_per_agent >= 1,
                "players.min_humans_per_agent must be at least 1",
            ),
            (
                players.max_humans >= players.agents.saturating_mul(players.min_humans_per_agent),
                "players.max_humans is too low for that many players.agents",
            ),
            (
                unique_aliases.len() == players.aliases.len(),
                "players.aliases must not repeat",
            ),
            (
                players.aliases.iter().all(|a| is_single_word(a)),
                "each of players.aliases must be one word of letters and digits",
            ),
            (
                players.aliases.len() >= players.max_humans.saturating_add(players.agents),
                "players.aliases needs at least max_humans + agents names",
            ),
            (
                players.max_name_chars >= 1,
                "players.max_name_chars must be at least 1",
            ),
            (
                self.chat.max_message_chars >= 1,
                "chat.max_message_chars must be at least 1",
            ),
            (
                durations
                    .iter()
                    .all(|s| *s >= 0.0 && Duration::try_from_secs_f64(*s).is_ok()),
                "durations must be zero or more seconds",
            ),
            (
                timing.reveal_min_seconds <= timing.reveal_max_seconds
                    && timing.reveal_max_seconds <= timing.turn_seconds,
                "timing must satisfy reveal_min_seconds <= reveal_max_seconds <= turn_seconds",
            ),
            (
                (0.0..=1.0).contains(&agent.skip_turn_chance),
                "agent.skip_turn_chance must be between 0 and 1",
            ),
            (
                agent.think_min_seconds <= agent.think_max_seconds,
                "agent.think_min_seconds must not exceed agent.think_max_seconds",
            ),
            (
                agent.typing_chars_per_second > 0.0,
                "agent.typing_chars_per_second must be above 0",
            ),
            (
                persona.min_age <= persona.max_age,
                "agent.persona.min_age must not exceed max_age",
            ),
            (
                !persona.origins.is_empty()
                    && !persona.jobs.is_empty()
                    && !persona.moods.is_empty()
                    && !persona.typing_habits.is_empty(),
                "agent.persona lists must not be empty",
            ),
            (
                agent.brain != BrainKind::Scripted || !agent.scripted_lines.is_empty(),
                "agent.scripted_lines must not be empty for the scripted brain",
            ),
            (
                network.lobby_code_chars >= 1 && network.seat_code_chars >= 1,
                "network code lengths must be at least 1",
            ),
            (
                // Four bytes a character, plus room for the JSON around it.
                network.max_line_bytes >= self.chat.max_message_chars.saturating_mul(4) + 256,
                "network.max_line_bytes is too small for chat.max_message_chars",
            ),
            (
                network.outbound_queue >= 1,
                "network.outbound_queue must be at least 1",
            ),
            (
                self.client.redraw_millis >= 1,
                "client.redraw_millis must be at least 1",
            ),
        ];
        match rules.iter().find(|(holds, _)| !holds) {
            Some((_, broken)) => Err(SettingsError::Invalid((*broken).to_owned())),
            None => Ok(()),
        }
    }
}

impl Agent {
    /// Reads the facts file, or the built-in facts if none is set.
    ///
    /// # Errors
    ///
    /// Fails if the file can't be read or isn't a YAML list of texts.
    pub fn load_facts(&self) -> Result<Vec<String>, SettingsError> {
        let yaml = match &self.facts_file {
            Some(path) => read(path)?,
            None => DEFAULT_FACTS_YAML.to_owned(),
        };
        // An empty file is YAML's null: no facts.
        let facts: Option<Vec<String>> =
            serde_yaml_ng::from_str(&yaml).map_err(SettingsError::Facts)?;
        Ok(facts.unwrap_or_default())
    }
}

fn read(path: &Path) -> Result<String, SettingsError> {
    fs::read_to_string(path).map_err(|source| SettingsError::Read {
        path: path.to_owned(),
        source,
    })
}

/// Names and aliases are single words, so the chat filter can match them whole.
pub fn is_single_word(name: &str) -> bool {
    !name.is_empty() && name.chars().all(char::is_alphanumeric)
}

fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (_, Value::Null) => {}
        (Value::Mapping(base), Value::Mapping(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(slot) => merge(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let settings = Settings::from_yaml("").unwrap();
        assert_eq!(settings.players.agents_for(3), 1);
    }

    #[test]
    fn built_in_facts_are_a_list() {
        let facts = Settings::from_yaml("").unwrap().agent.load_facts().unwrap();
        assert!(facts[0].contains("Adelaide"), "{facts:?}");
    }

    #[test]
    fn overrides_only_touch_their_own_keys() {
        let defaults = Settings::from_yaml("").unwrap();
        let settings = Settings::from_yaml("game: { parts: 7 }").unwrap();
        assert_eq!(settings.game.parts, 7);
        assert_eq!(settings.game.rounds_per_part, defaults.game.rounds_per_part);
    }

    #[test]
    fn mistakes_are_rejected() {
        for yaml in [
            "game: { prats: 3 }",
            "game: { first_call_round: 99 }",
            "timing: { turn_seconds: -1 }",
            "timing: { turn_seconds: .nan }",
            "timing: { reveal_max_seconds: 600 }",
            "players: { agents: 0 }",
            "players: { agents: 4 }",
            "players: { aliases: [One, Two] }",
            "network: { max_line_bytes: 10 }",
        ] {
            assert!(Settings::from_yaml(yaml).is_err(), "accepted {yaml}");
        }
    }

    #[test]
    fn agents_shrink_with_the_humans_present() {
        let settings = Settings::from_yaml("players: { agents: 2 }").unwrap();
        assert_eq!(settings.players.agents_for(4), 2);
        assert_eq!(settings.players.agents_for(3), 1);
    }
}
