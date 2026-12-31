# Lockstep: deterministic runs and online play

A game that only had local co-op can be played online if every machine runs the same game and
they only exchange controller inputs. That needs each run to be exactly repeatable. Lockstep
mode (`rust/recomp-lockstep`, hooked into the scheduler by
`rust/recomp-runtime/src/cxx/lockstep.rs`) does that, and is off unless one of its environment
variables is set. All of them are listed in `rust/recomp-lockstep/src/config.rs`.

Made for Gauntlet Legends, but nothing in either crate knows about that game.

## How a run is made repeatable

- **Time is virtual.** The clock only moves when every game thread is waiting, to the next
  event (video interrupt, graphics or sound task done, timer), plus a microsecond for each call
  that reads it or passes a message. Events are run by the waiting game thread, not by host
  threads.
- **Inputs are read once per frame**, for all four ports, at the video interrupt.
- **Sound is timed by the frames too.** The audio interface's event, which a real one sends as it
  takes the next buffer, goes out at the video interrupts: one for each buffer's length of
  sound played during the frame (`sched/events.rs`, `Ai`). What the sound card has played never
  counts, so `osAiGetLength` (which Gauntlet doesn't call) would drift. Sound for frames that
  aren't drawn isn't played, so a machine catching up is quiet.
- **The renderer can't be noticed.** Images fast3d would write back to game memory go to a
  private copy (`recomp-render/src/shadow.rs`). So drawing can be skipped, which is how a
  machine catches up: about 900 frames a second here, with the memory checks on.
- **No controller paks.** What is in one is a file on one player's machine.

RT64 isn't kept out of game memory, so online play needs fast3d.

## The network part

`net/peer.rs` describes the protocol. In short: everyone sends their inputs to the host over
UDP, and the host passes them on. Inputs count a few frames after they are pressed (the input
delay, which each machine picks from its own round trip). There is no lobby: a player who joins
gets all inputs since the start, plays them through undrawn, and takes a free port. So joining
in the middle of a level is the same as joining at the start, and so is coming back after a
lost connection. A player who is quiet for 5 seconds leaves an idle controller behind.

The ROM and the protocol version must match, or the host refuses.

## Falling out of step, and back in

Every 60 frames each player's memory (a hash of all 8 MB, the clock and the TLB) is compared
with the host's. If one differs, it takes over the host's game (`net/mend.rs`): both save their
game at an agreed frame, the client fetches the 4 KiB pages that differ, puts the host's game
in place, and plays the frames since again. The others don't wait for it.

A saved game (`recomp-runtime/src/cxx/state.rs`) is RDRAM, each game thread's registers, the
event and clock state, and what the game's native code adds with `recomp_lockstep_game_state`
(Gauntlet's TLB). **Host stacks aren't in it**, so it can only be put in place when every game
thread waits in the same call, reached the same way. If they don't, the next frames are tried
for 5 seconds, then a newer saved game. Two different builds can't compare return addresses, and
go by the call, the queue and the guest stack alone.

## Checking a game

```sh
# Two runs of the same inputs must log the same hashes
RECOMP_RECORD=a.rec RECOMP_HASH_LOG=a.hash ./Game rom.z64
RECOMP_REPLAY=a.rec RECOMP_HASH_LOG=b.hash RECOMP_UNTHROTTLED=1 RECOMP_DRAW_FROM=never ./Game rom.z64
cmp a.hash b.hash

# Go back 60 frames every 300, and check that the same happens again
RECOMP_REPLAY=a.rec RECOMP_ROLLBACK_TEST=300,60 ./Game rom.z64

# In a network game: go wrong on purpose at frame 5000, on this machine alone
RECOMP_NET_JOIN=<host> RECOMP_DESYNC_TEST=5000 ./Game rom.z64
```

`RECOMP_AUDIO_DUMP=<file>` writes every buffer the game plays to a file, as raw 16-bit stereo, at
the rate it prints, also without a sound card or window.

`RECOMP_HASH_PAGES=1` lists which pages changed each frame, which finds what differs first.
Look at the picture too: two copies stuck on the same screen are also identical. Copies on one
machine need separate data folders (`XDG_DATA_HOME`) if they start at the same moment, because
both write the stored ROM.

## Not done

- An in-game menu, join codes, and getting through a home router without forwarding a port.
- Player names, chat, or showing the connection's state on screen (it is on stderr, `[net]`).
- Encryption: inputs and saved games are sent as they are. Play with people you trust.
