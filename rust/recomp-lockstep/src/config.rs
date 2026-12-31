//! What to do, from the environment. Any of these turns deterministic mode on:
//!
//! - `RECOMP_LOCKSTEP=1`: just that.
//! - `RECOMP_RECORD=<file>`: write every frame's inputs there.
//! - `RECOMP_REPLAY=<file>`: take them from there; when it ends, from the controllers.
//! - `RECOMP_INPUT_SCRIPT=<presses>`: add presses at set frames ([`crate::input::Script`]).
//! - `RECOMP_INPUT_MONKEY=<seed>[@<frame>]`: random presses, from that frame.
//! - `RECOMP_HASH_LOG=<file>`: write a hash of RDRAM every `RECOMP_HASH_EVERY` frames
//!   (default 1), and with `RECOMP_HASH_PAGES=1` one for each page that changed.
//!
//! - `RECOMP_NET_HOST=<UDP port>` (or 1 for the usual port) or `RECOMP_NET_JOIN=<address>`:
//!   play over the network ([`crate::net`]). The files and presses above then only stand in
//!   for this machine's own controller, except that a recording has everyone's inputs.
//!
//! And in that mode:
//!
//! - `RECOMP_STOP_FRAME=<n>`: exit at frame `n`.
//! - `RECOMP_INPUT_PORT=<1-4>`: in a network game, which of this machine's controllers to play
//!   with (by default the first one connected).
//! - `RECOMP_NET_DELAY=<frames>`: a set input delay, instead of one chosen by the line's speed.
//! - `RECOMP_NET_LAG=<ms>[,<jitter ms>[,<loss %>]]`: make the line worse, for testing.
//! - `RECOMP_ROLLBACK_TEST=<every>,<back>`: every so many frames, go back that many and check
//!   that the same happens again.
//! - `RECOMP_DESYNC_TEST=<frame>`: from that frame, play half a second of wrong inputs on this
//!   machine alone, to see a network game recover.
//! - `RECOMP_UNTHROTTLED=1`: run as fast as it can rather than 60 frames a second, and
//!   `RECOMP_UNTHROTTLED_UNTIL=<frame>`: until that frame, as a host that has played a while.
//! - `RECOMP_NET_REPLAY=1`: joining, play every frame since the start, rather than take the
//!   host's game.
//! - `RECOMP_DRAW_FROM=<frame>`: don't draw before that frame, or at all with `never`. The game
//!   mustn't notice.
//! - `RECOMP_RDRAM_DUMP=<frame>:<file>[,...]`: write RDRAM to a file at that frame.
//! - `RECOMP_SAVE_STATE=<frame>:<file>`: save the game to a file at that frame (or the first one
//!   after it can be), and `RECOMP_LOAD_STATE=<file>`: put that game in place at the first frame
//!   it can be, and go on from there. For testing what a joining player does.

use std::path::PathBuf;

use crate::input::{PORTS, Script};
use crate::net::link::{DEFAULT_PORT, Lag, NetConfig, Role};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub record: Option<PathBuf>,
    pub replay: Option<PathBuf>,
    pub script: Script,
    /// The seed and the first frame.
    pub monkey: Option<(u64, u64)>,
    pub hash_log: Option<PathBuf>,
    pub hash_every: u64,
    pub hash_pages: bool,
    pub stop_frame: Option<u64>,
    pub unthrottled: bool,
    pub unthrottled_until: Option<u64>,
    /// The first frame to draw.
    pub draw_from: u64,
    pub dumps: Vec<(u64, PathBuf)>,
    pub save_state: Option<(u64, PathBuf)>,
    pub load_state: Option<PathBuf>,
    pub net: Option<NetConfig>,
    pub rollback_test: Option<(u64, u64)>,
    pub desync_test: Option<u64>,
    /// From 0.
    pub input_port: Option<usize>,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// Reads the variables through `var`, treating an empty one as unset.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |name: &str| var(name).filter(|value| !value.trim().is_empty());
        let flag = |name: &str| var(name).is_some_and(|value| value.trim() != "0");
        let path = |name: &str| var(name).map(PathBuf::from);
        let number = |name: &str, value: &str| {
            value
                .trim()
                .parse::<u64>()
                .map_err(|_| format!("{name}: `{value}` isn't a number"))
        };
        let optional = |name: &str| var(name).map(|v| number(name, &v)).transpose();

        let monkey = var("RECOMP_INPUT_MONKEY")
            .map(|value| {
                let (seed, from) = value.split_once('@').unwrap_or((&value, "0"));
                Ok::<_, String>((
                    number("RECOMP_INPUT_MONKEY", seed)?,
                    number("RECOMP_INPUT_MONKEY", from)?,
                ))
            })
            .transpose()?;
        let dumps = var("RECOMP_RDRAM_DUMP")
            .unwrap_or_default()
            .split(',')
            .filter(|item| !item.is_empty())
            .map(|item| {
                let (frame, file) = item
                    .split_once(':')
                    .ok_or("RECOMP_RDRAM_DUMP: expected <frame>:<file>")?;
                Ok::<_, String>((number("RECOMP_RDRAM_DUMP", frame)?, PathBuf::from(file)))
            })
            .collect::<Result<_, _>>()?;
        let save_state = var("RECOMP_SAVE_STATE")
            .map(|value| {
                let (frame, file) = value
                    .split_once(':')
                    .ok_or("RECOMP_SAVE_STATE: expected <frame>:<file>")?;
                Ok::<_, String>((number("RECOMP_SAVE_STATE", frame)?, PathBuf::from(file)))
            })
            .transpose()?;
        let role = match (var("RECOMP_NET_HOST"), var("RECOMP_NET_JOIN")) {
            (None, None) => None,
            (Some(_), Some(_)) => return Err("can't both host and join".into()),
            (None, Some(address)) => Some(Role::Join(address.trim().to_string())),
            (Some(port), None) => Some(Role::Host(match number("RECOMP_NET_HOST", &port)? {
                1 => DEFAULT_PORT,
                port => u16::try_from(port).map_err(|_| "RECOMP_NET_HOST: no such port")?,
            })),
        };
        let lag = var("RECOMP_NET_LAG")
            .map(|value| {
                let mut parts = value.split(',').map(|v| number("RECOMP_NET_LAG", v));
                let mut next = || parts.next().unwrap_or(Ok(0));
                Ok::<_, String>(Lag {
                    ms: next()?,
                    jitter: next()?,
                    loss: next()?,
                })
            })
            .transpose()?;
        let delay = optional("RECOMP_NET_DELAY")?.map(|d| d.min(60) as u32);
        let input_port = match optional("RECOMP_INPUT_PORT")? {
            None => None,
            Some(port) if (1..=PORTS as u64).contains(&port) => Some(port as usize - 1),
            Some(port) => return Err(format!("RECOMP_INPUT_PORT: no port {port}")),
        };
        let rollback_test = var("RECOMP_ROLLBACK_TEST")
            .map(|value| {
                let (every, back) = value
                    .split_once(',')
                    .ok_or("RECOMP_ROLLBACK_TEST: expected <every>,<back>")?;
                let number = |v| number("RECOMP_ROLLBACK_TEST", v);
                let (every, back) = (number(every)?, number(back)?);
                if every == 0 || back == 0 || back > every {
                    return Err("RECOMP_ROLLBACK_TEST: can't go back that far".to_string());
                }
                Ok((every, back))
            })
            .transpose()?;
        let script = var("RECOMP_INPUT_SCRIPT");
        let mut config = Self {
            enabled: flag("RECOMP_LOCKSTEP"),
            record: path("RECOMP_RECORD"),
            replay: path("RECOMP_REPLAY"),
            script: Script::parse(script.as_deref().unwrap_or(""))?,
            monkey,
            hash_log: path("RECOMP_HASH_LOG"),
            hash_every: optional("RECOMP_HASH_EVERY")?.unwrap_or(1).max(1),
            hash_pages: flag("RECOMP_HASH_PAGES"),
            stop_frame: optional("RECOMP_STOP_FRAME")?,
            unthrottled: flag("RECOMP_UNTHROTTLED"),
            unthrottled_until: optional("RECOMP_UNTHROTTLED_UNTIL")?,
            draw_from: match var("RECOMP_DRAW_FROM").as_deref() {
                Some("never") => u64::MAX,
                Some(frame) => number("RECOMP_DRAW_FROM", frame)?,
                None => 0,
            },
            dumps,
            save_state,
            load_state: path("RECOMP_LOAD_STATE"),
            net: role.map(|role| NetConfig {
                role,
                delay,
                lag,
                replay: flag("RECOMP_NET_REPLAY"),
            }),
            input_port,
            rollback_test,
            desync_test: optional("RECOMP_DESYNC_TEST")?,
        };
        config.enabled |= config.record.is_some()
            || config.replay.is_some()
            || script.is_some()
            || config.monkey.is_some()
            || config.net.is_some()
            || config.hash_log.is_some()
            || config.load_state.is_some();
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<Config, String> {
        Config::from_vars(|name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_string())
        })
    }

    #[test]
    fn off_unless_asked() {
        for vars in [
            &[][..],
            &[("RECOMP_LOCKSTEP", "0")],
            &[("RECOMP_RECORD", "")],
            &[("RECOMP_UNTHROTTLED", "1")],
        ] {
            assert!(!config(vars).unwrap().enabled, "{vars:?}");
        }
        for vars in [
            [("RECOMP_LOCKSTEP", "1")],
            [("RECOMP_RECORD", "a")],
            [("RECOMP_REPLAY", "a")],
            [("RECOMP_INPUT_SCRIPT", "1:A")],
            [("RECOMP_INPUT_MONKEY", "7")],
            [("RECOMP_HASH_LOG", "a")],
            [("RECOMP_NET_HOST", "1")],
            [("RECOMP_NET_JOIN", "there")],
        ] {
            assert!(config(&vars).unwrap().enabled, "{vars:?}");
        }
    }

    #[test]
    fn values_are_read_and_bad_ones_refused() {
        let c = config(&[
            ("RECOMP_INPUT_MONKEY", "7@600"),
            ("RECOMP_HASH_EVERY", "0"),
            ("RECOMP_STOP_FRAME", "900"),
            ("RECOMP_RDRAM_DUMP", "5:x,6:y"),
        ])
        .unwrap();
        assert_eq!(c.monkey, Some((7, 600)));
        assert_eq!(c.hash_every, 1);
        assert_eq!(c.stop_frame, Some(900));
        assert_eq!(c.dumps, [(5, "x".into()), (6, "y".into())]);
        let net = |vars| config(vars).map(|c| c.net);
        assert_eq!(
            net(&[("RECOMP_NET_HOST", "1"), ("RECOMP_NET_LAG", "20,5")]),
            Ok(Some(NetConfig {
                role: Role::Host(DEFAULT_PORT),
                delay: None,
                lag: Some(Lag {
                    ms: 20,
                    jitter: 5,
                    loss: 0
                }),
                replay: false,
            }))
        );
        assert!(net(&[("RECOMP_NET_HOST", "1"), ("RECOMP_NET_JOIN", "x")]).is_err());
        for bad in [
            ("RECOMP_NET_HOST", "70000"),
            ("RECOMP_NET_LAG", "fast"),
            ("RECOMP_INPUT_PORT", "5"),
            ("RECOMP_STOP_FRAME", "soon"),
            ("RECOMP_INPUT_MONKEY", "x"),
            ("RECOMP_INPUT_SCRIPT", "A"),
            ("RECOMP_RDRAM_DUMP", "5"),
            ("RECOMP_SAVE_STATE", "x"),
            ("RECOMP_ROLLBACK_TEST", "5"),
            ("RECOMP_ROLLBACK_TEST", "5,6"),
            ("RECOMP_DESYNC_TEST", "x"),
        ] {
            assert!(config(&[bad]).is_err(), "{bad:?}");
        }
    }
}
