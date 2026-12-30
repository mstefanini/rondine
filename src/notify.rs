//! Desktop notifications, over a D-Bus connection made for the first one.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use futures::StreamExt as _;
use tokio::sync::{OnceCell, mpsc::UnboundedSender};
use zbus::zvariant::Value;

use crate::{desktop, resident::Message};

/// Sent when the notification itself is clicked rather than a button.
const DEFAULT_ACTION: &str = "default";

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Open,
    Extend,
    Dismiss,
}

/// A button: its label and what it answers.
pub type Button = (String, Answer);

struct Inner {
    proxy: OnceCell<NotificationsProxy<'static>>,
    /// The buttons of our notifications still on screen. Signals about those of
    /// other programs may arrive too.
    shown: Mutex<HashMap<u32, Vec<Answer>>>,
    answers: UnboundedSender<Message>,
}

#[derive(Clone)]
pub struct Notifier(Arc<Inner>);

impl Notifier {
    pub fn new(answers: UnboundedSender<Message>) -> Self {
        Self(Arc::new(Inner {
            proxy: OnceCell::new(),
            shown: Mutex::default(),
            answers,
        }))
    }

    pub fn show(&self, title: String, body: String, buttons: Vec<Button>) {
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(err) = this.try_show(&title, &body, buttons).await {
                log::warn!("show notification: {err}");
            }
        });
    }

    async fn try_show(&self, title: &str, body: &str, buttons: Vec<Button>) -> zbus::Result<()> {
        let proxy = self.0.proxy.get_or_try_init(|| self.connect()).await?;
        let keys: Vec<String> = (0..buttons.len()).map(|i| i.to_string()).collect();
        let mut actions = vec![DEFAULT_ACTION, DEFAULT_ACTION];
        for (key, (label, _)) in keys.iter().zip(&buttons) {
            actions.extend([key.as_str(), label]);
        }
        let app = desktop::id();
        let hints = HashMap::from([("desktop-entry", Value::from(app))]);
        let id = proxy
            .notify("Rondine", 0, app, title, body, &actions, hints, -1)
            .await?;
        let answers = buttons.into_iter().map(|(_, answer)| answer).collect();
        self.0.shown.lock().unwrap().insert(id, answers);
        Ok(())
    }

    async fn connect(&self) -> zbus::Result<NotificationsProxy<'static>> {
        let proxy = NotificationsProxy::new(&zbus::Connection::session().await?).await?;
        let mut invoked = proxy.receive_action_invoked().await?;
        let mut closed = proxy.receive_notification_closed().await?;
        let inner = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    // An invoked notification closes too, so its action goes first.
                    biased;
                    Some(signal) = invoked.next() => {
                        let (Some(inner), Ok(args)) = (inner.upgrade(), signal.args()) else {
                            continue;
                        };
                        let answer = inner
                            .shown
                            .lock()
                            .unwrap()
                            .get(&args.id)
                            .and_then(|buttons| answer(buttons, &args.action_key));
                        if let Some(answer) = answer {
                            let _ = inner.answers.send(Message::Answer(answer));
                        }
                    }
                    Some(signal) = closed.next() => {
                        if let (Some(inner), Ok(args)) = (inner.upgrade(), signal.args()) {
                            inner.shown.lock().unwrap().remove(&args.id);
                        }
                    }
                    else => return,
                }
            }
        });
        Ok(proxy)
    }
}

fn answer(buttons: &[Answer], key: &str) -> Option<Answer> {
    if key == DEFAULT_ACTION {
        return Some(Answer::Open);
    }
    buttons.get(key.parse::<usize>().ok()?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_actions_to_answers() {
        let buttons = [Answer::Extend, Answer::Dismiss];
        assert_eq!(answer(&buttons, "default"), Some(Answer::Open));
        assert_eq!(answer(&buttons, "1"), Some(Answer::Dismiss));
        assert_eq!(answer(&buttons, "2"), None);
        assert_eq!(answer(&buttons, "x"), None);
    }
}
