//! The instructions shown by `--help`.

use crate::settings::Settings;

/// How to join and play, with the numbers from `settings`.
pub fn how_to_play(settings: &Settings) -> String {
    let (game, players, timing) = (&settings.game, &settings.players, &settings.timing);
    format!(
        "\
HOW TO PLAY

  Humans chat under made-up names, and AI agents hide among them.
  Find an agent before the others do. A game needs {min} to {max} humans.

  1. Get the address and the lobby code from the host, then join:

       spot-the-agent join ADDRESS CODE --name YOURNAME

  2. On your turn, type a message and press Enter. You have {turn} seconds and
     {chars} characters. It appears at a random moment, so speed gives nothing
     away.
  3. From round {first_call}, each round ends with a secret call phase of {call} seconds.
     If you are sure who an agent is, type /call NAME. Otherwise type /pass or
     do nothing.
       Right: you win the part, and the part ends.
       Wrong: you are out until the next part.
  4. If nobody finds an agent in {rounds} rounds, the agents win the part.
  5. A game has {parts} parts, with new names in each. Most wins takes the game, then
     fewest wrong calls.

  Bluffing is allowed. Real names are not, and the chat blocks them.

  Commands: /call NAME, /pass, /help, /quit. PageUp and PageDown scroll.
  If you lose the connection, use the join command with --seat that was shown
  when you joined. Nobody new can join once the game has started.",
        turn = timing.turn_seconds,
        chars = settings.chat.max_message_chars,
        first_call = game.first_call_round,
        call = timing.call_seconds,
        rounds = game.rounds_per_part,
        parts = game.parts,
        min = players.min_humans,
        max = players.max_humans,
    )
}

/// How to run a game, with the numbers from `settings`.
pub fn how_to_host(settings: &Settings) -> String {
    format!(
        "\
HOW TO HOST

  You need Claude Code installed and signed in on this computer (run
  `claude auth login`). The agent plays on your Claude subscription. The other
  players need only this program.

  1. Start the game and leave this terminal open:

       spot-the-agent host

  2. Send everyone the join command it shows. All players must be on the same
     network as you. If your computer asks, allow incoming connections.
  3. To play too, join from a second terminal like everyone else. The host's
     terminal never shows who the agent is.
  4. Once {min} to {max} players are in, press Enter in the host's terminal.

  To change any number or value, and what the agent knows about your group:

       spot-the-agent init mygame
       (edit mygame/settings.yaml and mygame/facts.yaml)
       spot-the-agent host --config mygame/settings.yaml

  To try the game without Claude, put this in the settings file:

       agent: {{ brain: scripted }}",
        min = settings.players.min_humans,
        max = settings.players.max_humans,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_follows_the_settings_and_fits_a_terminal() {
        let yaml = "timing: { turn_seconds: 77 }\nplayers: { max_humans: 5 }";
        let settings = Settings::from_yaml(yaml).unwrap();
        let (play, host) = (how_to_play(&settings), how_to_host(&settings));
        assert!(play.contains("You have 77 seconds"), "{play}");
        assert!(host.contains("3 to 5 players"), "{host}");
        for line in play.lines().chain(host.lines()) {
            assert!(line.chars().count() <= 80, "too wide: {line}");
        }
    }
}
