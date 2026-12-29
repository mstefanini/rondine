//! What the tray process and the window process tell each other: one JSON value
//! per line over a socket pair that the window process gets as standard input.

use std::{collections::HashMap, io::Write as _, os::unix::net::UnixStream, sync::Arc};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::model::Action;

/// From the tray process, mostly what somebody chose in the menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    Open,
    Settings,
    ManageProfiles,
    OpenUrl(String),
    Connect,
    Disconnect,
    SwitchProfile(String),
    ExitNode(Option<String>),
    ExtendSession,
    /// The metadata of an approval event.
    Approval(HashMap<String, String>),
    Quit,
}

impl Command {
    /// Needs to know the daemon's state first, unlike showing a window.
    pub fn acts_on_state(&self) -> bool {
        matches!(
            self,
            Self::Connect
                | Self::Disconnect
                | Self::SwitchProfile(_)
                | Self::ExitNode(_)
                | Self::ExtendSession
        )
    }
}

/// From the window process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Report {
    Action {
        action: Action,
        cancellable: bool,
    },
    Notify {
        title: String,
        body: String,
    },
    PreferencesChanged,
    /// Nothing left to do after this many commands. If no other was sent since,
    /// the tray process closes the socket, which ends the window process.
    Idle(u64),
    /// Everything is saved and the whole program should end.
    Quit,
}

pub fn encode(message: &impl Serialize) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).expect("messages are plain data");
    line.push(b'\n');
    line
}

pub fn decode<T: DeserializeOwned>(line: &str) -> Option<T> {
    serde_json::from_str(line)
        .inspect_err(|err| log::warn!("message from the other process: {err}"))
        .ok()
}

/// The window process's end.
#[derive(Clone)]
pub struct Link(Arc<UnixStream>);

impl Link {
    pub fn new(stream: Arc<UnixStream>) -> Self {
        Self(stream)
    }

    pub fn send(&self, report: &Report) {
        if let Err(err) = (&*self.0).write_all(&encode(report)) {
            log::debug!("report to the tray process: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_stay_on_one_line() {
        let command = Command::Approval(HashMap::from([("a".into(), "x\ny".into())]));
        let line = String::from_utf8(encode(&command)).unwrap();
        assert_eq!(line.find('\n'), Some(line.len() - 1));
        assert_eq!(decode(&line), Some(command));
        assert_eq!(decode::<Command>("nonsense"), None);
    }
}
