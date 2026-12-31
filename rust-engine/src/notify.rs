// Telling people that a run needs them (decision 0051): `run --notify <neuron
// file>`. The engine knows when somebody is needed and nothing about the app
// that tells them. It gives each notice to a `run` or `http` neuron the run was
// given, outside the network: nothing of it is in the trace, and it cannot hold
// the run up or fail it. `desk --notify` does the same on an approver's own machine.
//
// The notifier is an engine of its own, live, with that one neuron in it. So its
// `timeout`, `retry`, `env` and `may` are what they are anywhere else.
use crate::asks::{now_ms, utc};
use crate::confine::Confine;
use crate::engine::Engine;
use crate::host::{self, Ev, Post};
use crate::json::{self, Obj, Value};
use crate::net::{Kind, NetFiles, Network};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

/// The format of a notice.
const NOTICE: i64 = 1;
/// A wait shorter than this has no reminder.
const REMIND_FROM_MS: u64 = 600_000;
/// How long the end of a run waits for its last notices.
const LAST_MS: u64 = 10_000;
/// The most characters of a question a notice carries, with `--notify-text`.
const TEXT_CAP: usize = 2000;

/// A question that opened, as the desk knows it.
pub struct Asked {
    pub item: String,
    pub neuron: String,
    /// Who may answer, by their id in the grants; `None` without grants.
    pub to: Option<Vec<String>>,
    /// The run that asks, where the notifier is not one run's own.
    pub run: Option<String>,
    /// When it was asked, in ms since the epoch, and how long it waits from then.
    pub at: u64,
    pub waits: u64,
    pub title: Option<String>,
    pub text: String,
}

pub enum News {
    Asked(Asked),
    Closed {
        item: String,
        status: &'static str,
        by: Option<String>,
    },
    Ended {
        ok: bool,
    },
    /// The notifier is done with the last notice, and why it failed if it did.
    Told {
        failed: Option<String>,
    },
    /// The run is gone and tells nothing more.
    Gone,
}

pub type Describe = Box<dyn Fn(&str) -> Option<String> + Send>;

/// What every notice says, and whether one may carry the question. The run and
/// the name of its network, for a run's own notifier.
pub struct About {
    pub run: Option<String>,
    pub network: Option<String>,
    pub text: bool,
    /// The `description` of the neuron at a path.
    pub describe: Describe,
}

struct Open {
    item: String,
    /// The members every notice of the question has.
    says: Vec<(String, Value)>,
    /// When its reminder is due, in ms since the epoch; `None` once told.
    remind: Option<u64>,
}

/// Turns news into notices. It keeps the open questions, for their reminders.
struct Clerk {
    about: About,
    open: Vec<Open>,
}

impl Clerk {
    fn notice(&self, what: &str, says: &[(String, Value)]) -> Value {
        let mut all = vec![
            ("notice".to_string(), Value::Int(NOTICE)),
            ("what".to_string(), Value::Str(what.into())),
        ];
        for (key, is) in [("run", &self.about.run), ("network", &self.about.network)] {
            all.extend(is.clone().map(|is| (key.to_string(), Value::Str(is))));
        }
        all.extend(says.iter().cloned());
        Value::Obj(all)
    }

    fn take(&mut self, news: News) -> Option<Value> {
        match news {
            News::Asked(q) => {
                let list = |ids: Vec<String>| Value::Arr(ids.into_iter().map(Value::Str).collect());
                let until = q.at + q.waits;
                let mut says = Obj::new()
                    .set_if("run", q.run.map(Value::Str))
                    .str("item", &q.item)
                    .str("neuron", &q.neuron)
                    .set_if(
                        "description",
                        (self.about.describe)(&q.neuron).filter(|d| !d.is_empty()).map(Value::Str),
                    )
                    .set_if("to", q.to.map(list))
                    .str("until", utc(until / 1000));
                if self.about.text {
                    says = says.set_if("title", q.title.map(|t| Value::Str(cut(&t)))).str("text", cut(&q.text));
                }
                let Value::Obj(says) = says.build() else { return None };
                let notice = self.notice("asked", &says);
                self.open.push(Open {
                    item: q.item,
                    says,
                    remind: (q.waits >= REMIND_FROM_MS).then(|| until - q.waits / 4),
                });
                Some(notice)
            }
            News::Closed { item, status, by } => {
                let at = self.open.iter().position(|o| o.item == item)?;
                let mut says = self.open.remove(at).says;
                says.push(("status".into(), Value::Str(status.into())));
                says.extend(by.map(|by| ("by".to_string(), Value::Str(by))));
                Some(self.notice("closed", &says))
            }
            News::Ended { ok } => Some(self.notice("ended", &[("ok".into(), Value::Bool(ok))])),
            News::Told { .. } | News::Gone => None,
        }
    }

    /// The reminders due by `now`, each once.
    fn due(&mut self, now: u64) -> Vec<Value> {
        let mut late = Vec::new();
        for o in &mut self.open {
            if o.remind.is_some_and(|at| at <= now) {
                o.remind = None;
                late.push(o.says.clone());
            }
        }
        late.iter().map(|says| self.notice("reminder", says)).collect()
    }

    fn next(&self) -> Option<u64> {
        self.open.iter().filter_map(|o| o.remind).min()
    }

    /// Until the run says it has ended, or is gone. One notice at a time, its
    /// retries too: nobody hears that a question closed before that it opened.
    fn work(mut self, news: Receiver<News>, post: Post) {
        let mut queue = VecDeque::new();
        let (mut busy, mut over) = (None, false);
        loop {
            queue.extend(self.due(now_ms()));
            if busy.is_none() {
                let Some(notice) = queue.pop_front() else {
                    if over {
                        break;
                    }
                    match self.wait(&news) {
                        Some(n) => self.hear(n, &mut queue, &mut busy, &mut over),
                        None => continue,
                    }
                    continue;
                };
                let input = Obj::new().str("source", "run").set("payload", notice.clone()).build();
                if let Ok(input) = crate::run::live_input_of(input) {
                    post.post(Ev::Inject(Box::new(input)));
                    busy = Some(notice);
                }
            } else if let Some(n) = self.wait(&news) {
                self.hear(n, &mut queue, &mut busy, &mut over);
            }
        }
        post.post(Ev::InputsClosed);
    }

    /// The next news, or nothing when a reminder is due first.
    fn wait(&self, news: &Receiver<News>) -> Option<News> {
        match self.next() {
            None => Some(news.recv().unwrap_or(News::Gone)),
            Some(at) => match news.recv_timeout(Duration::from_millis(at.saturating_sub(now_ms()))) {
                Ok(n) => Some(n),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(News::Gone),
            },
        }
    }

    fn hear(&mut self, news: News, queue: &mut VecDeque<Value>, busy: &mut Option<Value>, over: &mut bool) {
        match news {
            News::Told { failed } => {
                if let (Some(why), Some(notice)) = (failed, &busy) {
                    say_failed(notice.get("what").cloned(), notice.get("item").cloned(), &why);
                }
                *busy = None;
            }
            News::Gone => {
                queue.clear();
                self.open.clear();
                *over = true;
                *busy = None;
            }
            news => {
                if matches!(news, News::Ended { .. }) {
                    self.open.clear();
                    *over = true;
                }
                queue.extend(self.take(news));
            }
        }
    }
}

fn cut(text: &str) -> String {
    text.chars().take(TEXT_CAP).collect()
}

/// The network of the notifier: what the run says, and the neuron that tells.
fn network(file: &str) -> Result<Network, String> {
    let path = std::path::absolute(file).map_err(|e| format!("{file}: {e}"))?;
    let dir = path.parent().unwrap_or(&path);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let net = crate::net::around_neuron(&name, dir).map_err(|why| format!("{file}: {why}"))?;
    let tells = net.nodes.last().expect("the neuron of the file");
    if !matches!(tells.kind, Kind::Run(_) | Kind::Http(_)) {
        return Err(format!("{file}: a notifier is a run or an http neuron"));
    }
    if tells.opts.each {
        return Err(format!("{file}: a notifier replies to nobody, so it has no `each`"));
    }
    Ok(net)
}

/// Follows one notice to its end, and tells the clerk: why no attempt was
/// taken, or nothing.
fn follow(news: Sender<News>) -> impl FnMut(Value) + Send {
    let mut failed = None;
    move |ev| match ev.get("type").and_then(Value::as_str) {
        Some("error" | "unknown") => failed = Some(ev.get("message").and_then(Value::as_str).unwrap_or_default().to_string()),
        Some("answer" | "quiet") => failed = None,
        Some("finished") => {
            let _ = news.send(News::Told { failed: failed.take() });
        }
        _ => {}
    }
}

fn say_failed(what: Option<Value>, item: Option<Value>, why: &str) {
    let line = Obj::new().set_if("what", what).set_if("item", item).str("why", why).build();
    host::say(&format!("notify failed: {}", json::write(&line)));
}

pub struct Notifier {
    news: Sender<News>,
    done: Receiver<()>,
}

impl Notifier {
    /// Reads the neuron file and gets ready to run it, or says why not.
    pub fn start(file: &str, about: About, confine: Option<Confine>) -> Result<Notifier, String> {
        let net = network(file)?;
        let (ready, planted) = channel();
        let (over, done) = channel();
        let (news, arrives) = channel();
        let told = news.clone();
        host::spawn_thread("notify", move || {
            let mut eng = Engine::new_real(Vec::new(), 10_000);
            if let Some(c) = confine {
                eng.set_confine(c);
            }
            eng.drop_replies();
            let up = eng
                .plant(&net, &NetFiles::new(), None)
                .and_then(|()| eng.start_serves_err().map_or(Ok(()), Err));
            if let Err(why) = up {
                let _ = ready.send(Err(why));
                return;
            }
            eng.set_stream(Box::new(follow(told)));
            let _ = ready.send(Ok(eng.go_live(Box::new(|_| {}))));
            eng.run();
            let _ = over.send(());
        })?;
        let post = planted
            .recv()
            .map_err(|_| "its engine stopped".to_string())
            .and_then(|p| p)
            .map_err(|why| format!("{file}: {why}"))?;
        let clerk = Clerk { about, open: Vec::new() };
        host::spawn_thread("notify-clerk", move || clerk.work(arrives, post))?;
        Ok(Notifier { news, done })
    }

    /// Where the desk puts its news.
    pub fn news(&self) -> Sender<News> {
        self.news.clone()
    }

    /// The run is over: says so, and waits a little for what is still to be told.
    pub fn end(self, ok: bool) {
        let _ = self.news.send(News::Ended { ok });
        if let Err(RecvTimeoutError::Timeout) = self.done.recv_timeout(Duration::from_millis(LAST_MS)) {
            let why = format!("the run is over, and the notifier was still busy {} s later", LAST_MS / 1000);
            say_failed(Some(Value::Str("ended".into())), None, &why);
        }
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        let _ = self.news.send(News::Gone); // heard by nobody after an end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clerk(text: bool) -> Clerk {
        Clerk {
            about: About {
                run: Some("r".into()),
                network: Some("n".into()),
                text,
                describe: Box::new(|path| (path == "team/legal").then(|| "Reads the text".into())),
            },
            open: Vec::new(),
        }
    }
    fn asked(item: &str, waits: u64) -> News {
        News::Asked(Asked {
            item: item.into(),
            neuron: "team/legal".into(),
            to: Some(vec!["ann".into()]),
            run: None,
            at: 0,
            waits,
            title: Some("Terms".into()),
            text: "x".repeat(TEXT_CAP + 5),
        })
    }

    #[test]
    fn a_notice_holds_the_question_only_when_asked_to() {
        let said = json::write(&clerk(false).take(asked("i-1", 60_000)).unwrap());
        assert_eq!(
            said,
            r#"{"notice":1,"what":"asked","run":"r","network":"n","item":"i-1","neuron":"team/legal","description":"Reads the text","to":["ann"],"until":"1970-01-01T00:01:00Z"}"#
        );
        let whole = clerk(true).take(asked("i-1", 60_000)).unwrap();
        assert_eq!(whole.get("title").and_then(Value::as_str), Some("Terms"));
        assert_eq!(whole.get("text").and_then(Value::as_str).unwrap().len(), TEXT_CAP);
    }

    #[test]
    fn a_long_wait_has_one_reminder_and_a_closed_question_none() {
        let mut c = clerk(false);
        c.take(asked("short", REMIND_FROM_MS - 1));
        assert_eq!(c.next(), None);
        c.take(asked("long", 1_000_000));
        c.take(asked("closed", 1_000_000));
        let closed = News::Closed {
            item: "closed".into(),
            status: "answered",
            by: Some("ann".into()),
        };
        let said = json::write(&c.take(closed).unwrap());
        assert!(
            said.contains(r#""what":"closed""#) && said.ends_with(r#""status":"answered","by":"ann"}"#),
            "{said}"
        );
        assert_eq!(c.next(), Some(750_000));
        assert!(c.due(749_999).is_empty());
        let late = c.due(750_000);
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].get("what").and_then(Value::as_str), Some("reminder"));
        assert_eq!(late[0].get("item").and_then(Value::as_str), Some("long"));
        assert!(c.due(999_999).is_empty() && c.next().is_none());
    }

    #[test]
    fn a_question_that_never_opened_does_not_close() {
        let gone = News::Closed {
            item: "i-9".into(),
            status: "withdrawn",
            by: None,
        };
        assert!(clerk(false).take(gone).is_none());
    }
}
