//! Error boxes, from whichever dialog program the desktop has.

use std::process::{Command, Stdio};

/// Prints the message and shows it in a box, until the player closes it. Only printed if there
/// is no program to show it.
pub fn error(title: &str, message: &str) {
    eprintln!("{message}");
    let zenity = [
        "--error".to_owned(),
        "--no-markup".to_owned(),
        format!("--title={title}"),
        format!("--text={message}"),
    ];
    let kdialog = [
        format!("--title={title}"),
        "--error".to_owned(),
        message.to_owned(),
    ];
    for (program, arguments) in [("zenity", &zenity[..]), ("kdialog", &kdialog[..])] {
        let shown = Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if shown.is_ok() {
            return;
        }
    }
}
