# Spot the Agent

A turn-based chat game for the terminal. Humans chat under made-up names, and at
least one of the players is an AI agent. Find it before the part ends.

## Install

Apple silicon Mac:

```
curl -fL -o spot-the-agent https://github.com/exepulveda/spot-the-agent/releases/latest/download/spot-the-agent-macos-arm64
chmod +x spot-the-agent
```

64-bit Intel or AMD Linux, any distribution:

```
curl -fL -o spot-the-agent https://github.com/exepulveda/spot-the-agent/releases/latest/download/spot-the-agent-linux-x86_64
chmod +x spot-the-agent
```

Run it as `./spot-the-agent`, or move it to a folder on your `PATH` to use the commands
below as written. Only the host also needs Claude Code, signed in.

If you downloaded the Mac file with a browser, macOS blocks it, because it isn't
notarised by Apple. `xattr -d com.apple.quarantine spot-the-agent` unblocks it.

On other systems, build it with Rust: `cargo build --release`.

## Play

First [install](#install) the program on each player's computer. `spot-the-agent --help`
shows how to play and how to host.

1. One person hosts. The agent plays on that person's Claude subscription, through
   their own signed-in `claude` command (Claude Code). Nobody else needs an account.

   ```
   spot-the-agent host
   ```

2. Everyone on the same network joins from their own terminal, the host too, with
   the address and code the host's terminal shows:

   ```
   spot-the-agent join 192.168.1.20:7878 k7fqp --name Ana
   ```

3. The host presses Enter once everyone is in.

On your turn, type a message and press Enter. In a call phase, use `/call NAME` or
`/pass`. `/help` and `/quit` work at any time.

If you lose the connection, the client tries to come back by itself. If it gives up,
it prints the command that returns you to your seat.

## Rules

The numbers are the defaults. All of them are settings.

- 3 to 6 humans and 1 agent. Everyone knows how many agents there are.
- A game has 3 parts. Everyone gets a new name in each part.
- A part has up to 6 rounds. In each round every player still in speaks once, in
  random order, with up to 200 characters and 60 seconds.
- Messages appear at a random moment, so speed says nothing about the writer.
- From round 3, each round ends with a secret 30 second call phase. Calling is
  optional.
  - Right: you win the part, and it ends. Several players can be right together.
  - Wrong: you are out until the next part. The others learn that you are out, but
    not who you called.
- If nobody finds the agent by the last round, or every human is out, the agents win
  the part.
- Most wins takes the game, then fewest wrong calls, then a shared win. If no human
  has a win, the agents win the game.
- Bluffing is allowed, and so is pretending to be an agent. Real names are blocked in
  the chat. Hinting at who you are, or talking outside the chat, is against the spirit
  of the game.
- Nobody can join once the game has started. A player who drops out just looks
  silent, and can come back.

## Settings and facts

```
spot-the-agent init mygame
spot-the-agent host --config mygame/settings.yaml
```

`init` writes two files to edit:

- `settings.yaml`: every number and value in the game, with comments. You can delete
  the lines you don't change.
- `facts.yaml`: what the agent knows about your group and place. Keep the
  `persona.origins` setting in line with it, and leave out private details, because
  the agent may say them in the chat.

`host --agents 2` adds a second agent, which needs at least 4 humans.

To try the game without Claude, set `agent: { brain: scripted }`.

## Good to know

- The agent has no tools and doesn't load your Claude Code configuration. Claude Code
  does show it your account's email address, so the game drops any reply that contains
  an `@` or a part of that address.
- `ANTHROPIC_API_KEY` is ignored on purpose, so the game never bills an API account.
- Traffic on the local network is not encrypted. Don't play over the open internet.
- The host's terminal never shows who the agent is. A transcript is saved to
  `transcripts/` when the game ends.

## Development

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`scripts/build-release.sh` builds the release files on a Mac.

`src/rules.rs` holds the rules with no clock or network, `src/engine.rs` runs a game,
and `src/agent.rs` holds the agent's instructions.
