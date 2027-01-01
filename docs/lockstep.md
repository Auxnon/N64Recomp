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

Playing every frame since the start takes a while once the game has gone on: 20 minutes are
72,000 frames, which take 25 to 40 seconds to play here or in a browser. So a player more than
600 frames (10 seconds) behind also asks for the host's saved game, at a frame a little ahead of
the host's, as one out of step does (below). Its own memory, at whatever frame it has got to, is
what the host's is compared with, so only the pages that differ are sent: for Gauntlet a few
hundred, under 2 MB. Once it is all there, the game is put in place at the next frame it can be,
and the player jumps ahead to the host's frame without playing the ones between. It then catches
up the last second or so as usual. Joining takes one to three seconds, however long the game has
run, here and in a browser.

That only works if the joining game's threads already wait where the host's do (see below).
Gauntlet's do from its first frame on, so its saved game is put in place at once. A game whose
threads only get there after a while still gets there: the joiner plays the frames from the
start meanwhile, and tries the saved game at each of them. If it can't be put in place in 300
frames, or the host can't save its game, a newer one is asked for, four times in all; after
that, or if the joiner gets to the frame by playing first, it plays every frame through as
before. `RECOMP_NET_REPLAY=1` makes a joiner do that from the start.

The ROM and the protocol version must match, or the host refuses.

In a browser, which can't use UDP, the datagrams go through the server that has the page
(`rust/wasm/relay.mjs`, by WebSocket), players only to the host. Each player also offers the host a
WebRTC data channel that drops and reorders as UDP does (`rust/wasm/direct.mjs`), with the offer
and the addresses passed on by the relay. Once it is open, the datagrams to and from that player go
that way instead; until then, or if it can't be made (as behind some NATs: there is no TURN
server), or if it closes, they go through the relay. The game sees the same socket and the same
numbers either way. The server's `ICE_SERVERS` says where browsers learn their public addresses
(Cloudflare's STUN server unless set): empty for none, `off` not to try. The console says which
way each player's datagrams take (`[direct] ...: direct` or `through the server`), and so does a
line over the picture.

## Falling out of step, and back in

Every 60 frames each player's memory (a hash of all 8 MB, the clock and the TLB) is compared
with the host's. If one differs, it takes over the host's game (`net/mend.rs`): both save their
game at an agreed frame, the client fetches the 4 KiB pages that differ, puts the host's game
in place, and plays the frames since again. The others don't wait for it. Pages are asked for
a few at a time, more each time while none are lost and half as many when one is, up to
6 MB/s, so as to use the line without crowding out the inputs for long.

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

# A host that has played for 20 minutes, in under a minute, for someone to join
RECOMP_NET_HOST=1 RECOMP_UNTHROTTLED_UNTIL=72000 RECOMP_INPUT_MONKEY=1 ./Game rom.z64

# Whether a saved game can be put in place in a game that has just started, as when joining
RECOMP_REPLAY=a.rec RECOMP_SAVE_STATE=72000:a.state ./Game rom.z64
RECOMP_REPLAY=a.rec RECOMP_LOAD_STATE=a.state ./Game rom.z64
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
