// Tallies (SPEC 9.2, decision 0031 step 4): a stream for watching a big run.
//
// Every `every` milliseconds of the run's own clock (an event's `t`), one
// `tally` line per neuron and per link that had traffic in that window:
// counts by event type, by error code and by drop reason, and the times of
// the calls that ended (least, median, most). The copies of a counted entry
// (SPEC 2.11) are tallied as their entry, with how many of them had traffic,
// so the tallies of a run stay small whatever its size.
//
// A tally is worked out from the events alone, after the engine wrote them:
// it is an observer (SPEC 9), it never reaches the routing, and the same
// events always give the same tallies.

use crate::json::{Obj, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A pending call's signal: when it was written, who sent it, and how many
/// of its calls have not ended yet.
struct Sent {
    t: u64,
    from: String,
    open: usize,
}

/// An error or unknown just written, held for one event: when a `retry` note
/// follows it (SPEC 6.1, 6.3: at once, at the same `t`), it was an attempt,
/// not the call's outcome.
struct Failed {
    kind: String,
    at: String,
    signal: Option<String>,
    t: u64,
    why: Option<String>,
}

/// What one neuron (or a counted entry's copies) did in a window.
#[derive(Default)]
struct Counts {
    copies: BTreeSet<String>,
    events: BTreeMap<String, u64>,
    errors: BTreeMap<String, u64>,
    drops: BTreeMap<String, u64>,
    notes: BTreeMap<String, u64>,
    ended: u64,
    ms: Vec<u64>,
    signals: u64,
}

/// How long a call may stay open before its signal is forgotten, when its
/// trace has not finished: a live run must not hold memory for calls that end
/// with no event of their own (the inputs a threshold or a gather call held
/// and did not answer). Its end, if it comes, is still counted, untimed. Most
/// are let go sooner, when their trace's `finished` is written (6.2 rule 8).
const FORGET_MS: u64 = 60_000;

pub struct Tally {
    every: u64,
    /// The end of the open window; 0 before the first event.
    end: u64,
    /// A copy's id to its entry's (SPEC 2.11), for the copies of a counted entry.
    entry: HashMap<String, String>,
    sent: HashMap<String, Sent>,
    /// A trace's signals still in `sent`, to let go of at its `finished`.
    traces: HashMap<String, Vec<String>>,
    /// The `t` of the last time old signals were let go.
    pruned: u64,
    failed: Option<Failed>,
    neurons: BTreeMap<String, Counts>,
    links: BTreeMap<(String, String), Counts>,
    /// The traces begun and not yet finished, for the `idle` line.
    open: HashSet<String>,
}

impl Tally {
    /// `every` is at least 1; `copies` gives each copy of a counted entry
    /// with its entry's id.
    pub fn new(every: u64, copies: impl IntoIterator<Item = (String, String)>) -> Tally {
        Tally {
            every: every.max(1),
            end: 0,
            entry: copies.into_iter().collect(),
            sent: HashMap::new(),
            traces: HashMap::new(),
            pruned: 0,
            failed: None,
            neurons: BTreeMap::new(),
            links: BTreeMap::new(),
            open: HashSet::new(),
        }
    }

    /// The tallies for a network: its copies grouped under their entries.
    pub fn for_network(every: u64, net: &crate::net::Network) -> Tally {
        let copies = net.nodes.iter().filter_map(|n| n.copy_of.clone().map(|of| (n.id.clone(), of)));
        Tally::new(every, copies)
    }

    /// Take one event of the stream. Returns the tallies of every window it
    /// closed (none, or those of the one window that had traffic).
    pub fn add(&mut self, ev: &Value) -> Vec<Value> {
        let t = ev.get("t").and_then(Value::as_u64).unwrap_or(0);
        // The failure held from the event before: an attempt when this is its
        // retry note, else the call's outcome, in the window it was written in.
        if let Some(f) = self.failed.take() {
            let s = |k: &str| ev.get(k).and_then(Value::as_str);
            let retried = s("type") == Some("note")
                && s("what") == Some("retry")
                && s("neuron") == Some(f.at.as_str())
                && f.signal.is_some()
                && s("trigger") == f.signal.as_deref();
            if retried {
                *self.neuron(&f.at).events.entry(f.kind).or_default() += 1;
            } else {
                self.ended(&f.kind, &f.at, f.signal.as_deref(), f.t, f.why);
            }
        }
        let mut out = Vec::new();
        if self.end == 0 {
            self.end = self.window_end(t);
        } else if t >= self.end {
            out = self.flush();
            self.end = self.window_end(t);
        }
        if t >= self.pruned.saturating_add(FORGET_MS) {
            self.pruned = t;
            let forget = t.saturating_sub(FORGET_MS);
            self.sent.retain(|_, s| s.t >= forget);
            let sent = &self.sent;
            self.traces.retain(|_, ids| {
                ids.retain(|id| sent.contains_key(id));
                !ids.is_empty()
            });
        }
        self.take(ev, t);
        // Idle (9.2): every trace begun has finished. A trace begins with its
        // root signal (hops 0, 4.1), so an event written after a trace's
        // `finished` (a late return, 5.5) does not open it again. Written
        // once each time the run goes idle, after any window this event closed.
        if let Some(trace) = ev.get("trace").and_then(Value::as_str) {
            match ev.get("type").and_then(Value::as_str) {
                Some("finished") => {
                    if self.open.remove(trace) && self.open.is_empty() {
                        out.push(Obj::new().str("type", "idle").int("t", t as i64).build());
                    }
                }
                Some("signal") if ev.get("hops").and_then(Value::as_u64) == Some(0) => {
                    self.open.insert(trace.to_string());
                }
                _ => {}
            }
        }
        out
    }

    /// The tallies of the last window, when the run has ended.
    pub fn finish(&mut self) -> Vec<Value> {
        if let Some(f) = self.failed.take() {
            self.ended(&f.kind, &f.at, f.signal.as_deref(), f.t, f.why);
        }
        self.flush()
    }

    fn window_end(&self, t: u64) -> u64 {
        (t / self.every).saturating_add(1).saturating_mul(self.every)
    }

    fn take(&mut self, ev: &Value, t: u64) {
        let Some(kind) = ev.get("type").and_then(Value::as_str) else {
            return;
        };
        let s = |k: &str| ev.get(k).and_then(Value::as_str).map(str::to_string);
        match kind {
            "signal" => {
                let (Some(id), Some(from)) = (s("id"), s("from")) else { return };
                let to: Vec<String> = ev
                    .get("to")
                    .and_then(Value::as_arr)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                self.neuron(&from)
                    .events
                    .entry("signal".into())
                    .and_modify(|n| *n += 1)
                    .or_insert(1);
                for target in &to {
                    self.link(&from, target).signals += 1;
                }
                if !to.is_empty() {
                    let trace = s("trace").unwrap_or_default();
                    self.traces.entry(trace).or_default().push(id.clone());
                    self.sent.insert(id, Sent { t, from, open: to.len() });
                }
            }
            // A call ends: in an answer or a quiet (from the neuron, replying
            // to the signal it was given), an error, an unknown or a drop
            // (at the neuron, naming the signal).
            "answer" | "quiet" => {
                let Some(from) = s("from") else { return };
                self.ended(kind, &from, s("replyTo").as_deref(), t, None);
            }
            "error" | "unknown" | "drop" => {
                let Some(at) = s("neuron") else { return };
                if kind == "drop" {
                    self.ended(kind, &at, s("id").as_deref(), t, s("reason"));
                } else {
                    let (kind, signal, why) = (kind.to_string(), s("id"), s("code"));
                    self.failed = Some(Failed { kind, at, signal, t, why });
                }
            }
            "note" => {
                let (Some(at), Some(what)) = (s("neuron"), s("what")) else { return };
                let c = self.neuron(&at);
                *c.events.entry("note".into()).or_default() += 1;
                *c.notes.entry(what).or_default() += 1;
            }
            "ground" => {
                let Some(place) = s("place") else { return };
                *self.neuron(&place).events.entry("ground".into()).or_default() += 1;
            }
            // A finished trace has nothing open (6.2 rule 8): its signals
            // still held are let go. It belongs to no neuron, nor does `fail`.
            "finished" => {
                if let Some(ids) = s("trace").and_then(|tr| self.traces.remove(&tr)) {
                    for id in ids {
                        self.sent.remove(&id);
                    }
                }
            }
            _ => {}
        }
    }

    fn ended(&mut self, kind: &str, at: &str, signal: Option<&str>, t: u64, why: Option<String>) {
        let started = signal.and_then(|id| {
            let s = self.sent.get_mut(id)?;
            let found = (t.saturating_sub(s.t), s.from.clone());
            s.open = s.open.saturating_sub(1);
            // Its id stays in `traces` until the trace finishes or is let go:
            // letting go of an id no longer held does nothing.
            if s.open == 0 {
                self.sent.remove(id);
            }
            Some(found)
        });
        let count = |c: &mut Counts| {
            *c.events.entry(kind.into()).or_default() += 1;
            c.ended += 1;
            if let Some(w) = &why {
                let into = if kind == "drop" { &mut c.drops } else { &mut c.errors };
                *into.entry(w.clone()).or_default() += 1;
            }
            if let Some((ms, _)) = &started {
                c.ms.push(*ms);
            }
        };
        count(self.neuron(at));
        if let Some((_, from)) = &started {
            count(self.link(from, at));
        }
    }

    fn name(&self, id: &str) -> String {
        self.entry.get(id).cloned().unwrap_or_else(|| id.to_string())
    }

    fn neuron(&mut self, id: &str) -> &mut Counts {
        let name = self.name(id);
        let counted = name != id;
        let c = self.neurons.entry(name).or_default();
        if counted {
            c.copies.insert(id.to_string());
        }
        c
    }

    fn link(&mut self, from: &str, to: &str) -> &mut Counts {
        let (f, g) = (self.name(from), self.name(to));
        let copies: Vec<String> = [(from, &f), (to, &g)]
            .into_iter()
            .filter(|(id, name)| *id != name.as_str())
            .map(|(id, _)| id.to_string())
            .collect();
        let c = self.links.entry((f, g)).or_default();
        c.copies.extend(copies);
        c
    }

    fn flush(&mut self) -> Vec<Value> {
        let head = |o: Obj| o.str("type", "tally").int("t", self.end as i64).int("every", self.every as i64);
        let mut out = Vec::new();
        for (id, c) in std::mem::take(&mut self.neurons) {
            out.push(body(head(Obj::new()).str("neuron", id), c, false));
        }
        for ((from, to), c) in std::mem::take(&mut self.links) {
            let link = Obj::new().str("from", from).str("to", to).build();
            out.push(body(head(Obj::new()).set("link", link), c, true));
        }
        out
    }
}

fn counts(m: BTreeMap<String, u64>) -> Option<Value> {
    (!m.is_empty()).then(|| Value::Obj(m.into_iter().map(|(k, n)| (k, Value::Int(n as i64))).collect()))
}

fn body(o: Obj, mut c: Counts, link: bool) -> Value {
    let copies = (!c.copies.is_empty()).then_some(Value::Int(c.copies.len() as i64));
    let ms = (!c.ms.is_empty()).then(|| {
        c.ms.sort_unstable();
        let n = c.ms.len();
        // The median of an even count is the lower of the middle two: a time
        // a call took, and a whole number.
        Obj::new()
            .int("least", c.ms[0] as i64)
            .int("median", c.ms[(n - 1) / 2] as i64)
            .int("most", c.ms[n - 1] as i64)
            .build()
    });
    o.set_if("copies", copies)
        .set_if("signals", (link && c.signals > 0).then_some(Value::Int(c.signals as i64)))
        .set_if("ended", (c.ended > 0).then_some(Value::Int(c.ended as i64)))
        .set_if("events", counts(c.events))
        .set_if("errors", counts(c.errors))
        .set_if("drops", counts(c.drops))
        .set_if("notes", counts(c.notes))
        .set_if("ms", ms)
        .build()
}

#[cfg(test)]
mod tests {
    use super::Tally;
    use crate::json::{parse, write, Value};

    /// The tallies of a run of `events`, without its `idle` lines.
    fn run(every: u64, copies: &[(&str, &str)], events: &[&str]) -> Vec<String> {
        run_all(every, copies, events)
            .into_iter()
            .filter(|l| !l.starts_with(r#"{"type":"idle""#))
            .collect()
    }

    /// Every line of a run of `events`, `idle` lines too.
    fn run_all(every: u64, copies: &[(&str, &str)], events: &[&str]) -> Vec<String> {
        let mut t = Tally::new(every, copies.iter().map(|(a, b)| (a.to_string(), b.to_string())));
        let mut out: Vec<Value> = Vec::new();
        for e in events {
            out.extend(t.add(&parse(e).unwrap()));
        }
        out.extend(t.finish());
        out.iter().map(write).collect()
    }

    /// `idle` is written when the last open trace finishes, once each time,
    /// after the window that finish closed; a late event of a finished trace
    /// does not open it again.
    #[test]
    fn idle_is_written_when_every_trace_begun_has_finished() {
        let out = run_all(
            1000,
            &[],
            &[
                r#"{"type":"signal","t":0,"id":"1","from":"s","to":["a"],"trace":"1","hops":0}"#,
                r#"{"type":"signal","t":5,"id":"2","from":"s","to":["a"],"trace":"2","hops":0}"#,
                r#"{"type":"quiet","t":10,"id":"3","from":"a","to":["s"],"trace":"1","replyTo":"1","hops":1}"#,
                r#"{"type":"finished","t":10,"trace":"1","status":"done"}"#,
                r#"{"type":"quiet","t":1200,"id":"4","from":"a","to":["s"],"trace":"2","replyTo":"2","hops":1}"#,
                r#"{"type":"finished","t":1200,"trace":"2","status":"done"}"#,
                r#"{"type":"drop","t":1300,"id":"5","from":"a","to":["s"],"trace":"2","hops":2,"neuron":"s","reason":"late"}"#,
                r#"{"type":"signal","t":2500,"id":"6","from":"s","to":["a"],"trace":"6","hops":0}"#,
                r#"{"type":"finished","t":2600,"trace":"6","status":"done"}"#,
            ],
        );
        let idles: Vec<&String> = out.iter().filter(|l| l.contains(r#""type":"idle""#)).collect();
        assert_eq!(idles, [r#"{"type":"idle","t":1200}"#, r#"{"type":"idle","t":2600}"#], "{out:#?}");
        // The idle at 1200 follows the tallies of the window [0, 1000) it closed.
        let at = out.iter().position(|l| l == r#"{"type":"idle","t":1200}"#).unwrap();
        assert!(out[..at].iter().any(|l| l.contains(r#""t":1000"#)), "{out:#?}");
    }

    #[test]
    fn a_call_is_timed_from_its_signal_to_its_end_on_the_link_and_at_the_neuron() {
        let out = run(
            1000,
            &[],
            &[
                r#"{"type":"signal","t":0,"id":"1","from":"src","to":["a","b","c"],"trace":"1","hops":0}"#,
                r#"{"type":"answer","t":107,"id":"2","from":"a","to":["src"],"trace":"1","replyTo":"1","hops":1}"#,
                r#"{"type":"error","t":108,"id":"1","from":"src","to":["a","b","c"],"trace":"1","hops":0,"neuron":"c","code":"exit"}"#,
                r#"{"type":"quiet","t":110,"id":"4","from":"b","to":["src"],"trace":"1","replyTo":"1","hops":1}"#,
                r#"{"type":"finished","t":110,"trace":"1","status":"done"}"#,
            ],
        );
        assert_eq!(
            out,
            [
                r#"{"type":"tally","t":1000,"every":1000,"neuron":"a","ended":1,"events":{"answer":1},"ms":{"least":107,"median":107,"most":107}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"neuron":"b","ended":1,"events":{"quiet":1},"ms":{"least":110,"median":110,"most":110}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"neuron":"c","ended":1,"events":{"error":1},"errors":{"exit":1},"ms":{"least":108,"median":108,"most":108}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"neuron":"src","events":{"signal":1}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"link":{"from":"src","to":"a"},"signals":1,"ended":1,"events":{"answer":1},"ms":{"least":107,"median":107,"most":107}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"link":{"from":"src","to":"b"},"signals":1,"ended":1,"events":{"quiet":1},"ms":{"least":110,"median":110,"most":110}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"link":{"from":"src","to":"c"},"signals":1,"ended":1,"events":{"error":1},"errors":{"exit":1},"ms":{"least":108,"median":108,"most":108}}"#,
            ]
        );
    }

    #[test]
    fn a_counted_entrys_copies_are_tallied_as_the_entry_with_how_many_had_traffic() {
        let copies = [("d-0", "d"), ("d-1", "d"), ("d-2", "d")];
        let out = run(
            100,
            &copies,
            &[
                r#"{"type":"signal","t":0,"id":"1","from":"w","to":["d-0","d-1","d-2"],"trace":"1","hops":0}"#,
                r#"{"type":"answer","t":5,"id":"2","from":"d-0","to":["w"],"trace":"1","replyTo":"1","hops":1}"#,
                r#"{"type":"answer","t":9,"id":"3","from":"d-1","to":["w"],"trace":"1","replyTo":"1","hops":1}"#,
                r#"{"type":"drop","t":50,"id":"1","from":"w","to":["d-0","d-1","d-2"],"trace":"1","hops":0,"neuron":"d-2","reason":"expired"}"#,
            ],
        );
        assert_eq!(
            out,
            [
                r#"{"type":"tally","t":100,"every":100,"neuron":"d","copies":3,"ended":3,"events":{"answer":2,"drop":1},"drops":{"expired":1},"ms":{"least":5,"median":9,"most":50}}"#,
                r#"{"type":"tally","t":100,"every":100,"neuron":"w","events":{"signal":1}}"#,
                r#"{"type":"tally","t":100,"every":100,"link":{"from":"w","to":"d"},"copies":3,"signals":3,"ended":3,"events":{"answer":2,"drop":1},"drops":{"expired":1},"ms":{"least":5,"median":9,"most":50}}"#,
            ]
        );
    }

    #[test]
    fn a_window_with_no_traffic_says_nothing_and_a_call_across_windows_ends_in_the_later() {
        let out = run(
            100,
            &[],
            &[
                r#"{"type":"signal","t":10,"id":"1","from":"s","to":["a"],"trace":"1","hops":0}"#,
                r#"{"type":"answer","t":420,"id":"2","from":"a","to":["s"],"trace":"1","replyTo":"1","hops":1}"#,
                r#"{"type":"note","t":420,"neuron":"a","what":"term"}"#,
            ],
        );
        assert_eq!(
            out,
            [
                r#"{"type":"tally","t":100,"every":100,"neuron":"s","events":{"signal":1}}"#,
                r#"{"type":"tally","t":100,"every":100,"link":{"from":"s","to":"a"},"signals":1}"#,
                r#"{"type":"tally","t":500,"every":100,"neuron":"a","ended":1,"events":{"answer":1,"note":1},"notes":{"term":1},"ms":{"least":410,"median":410,"most":410}}"#,
                r#"{"type":"tally","t":500,"every":100,"link":{"from":"s","to":"a"},"ended":1,"events":{"answer":1},"ms":{"least":410,"median":410,"most":410}}"#,
            ]
        );
    }

    #[test]
    fn an_end_whose_signal_is_unknown_is_counted_at_the_neuron_untimed() {
        let out = run(
            1000,
            &[],
            &[r#"{"type":"answer","t":3,"id":"9","from":"a","to":["s"],"trace":"1","replyTo":"7","hops":1}"#],
        );
        assert_eq!(
            out,
            [r#"{"type":"tally","t":1000,"every":1000,"neuron":"a","ended":1,"events":{"answer":1}}"#]
        );
    }

    #[test]
    fn a_failed_attempt_that_is_retried_is_not_the_calls_end() {
        let out = run(
            1000,
            &[],
            &[
                r#"{"type":"signal","t":0,"id":"1","from":"s","to":["f"],"trace":"1","hops":0}"#,
                r#"{"type":"error","t":115,"id":"1","from":"s","to":["f"],"trace":"1","hops":0,"neuron":"f","code":"exit"}"#,
                r#"{"type":"note","t":115,"neuron":"f","what":"retry","trigger":"1","attempt":2,"wait":50}"#,
                r#"{"type":"answer","t":284,"id":"2","from":"f","to":["s"],"trace":"1","replyTo":"1","hops":1}"#,
            ],
        );
        assert_eq!(
            out,
            [
                r#"{"type":"tally","t":1000,"every":1000,"neuron":"f","ended":1,"events":{"answer":1,"error":1,"note":1},"notes":{"retry":1},"ms":{"least":284,"median":284,"most":284}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"neuron":"s","events":{"signal":1}}"#,
                r#"{"type":"tally","t":1000,"every":1000,"link":{"from":"s","to":"f"},"signals":1,"ended":1,"events":{"answer":1},"ms":{"least":284,"median":284,"most":284}}"#,
            ]
        );
    }

    #[test]
    fn a_last_failure_with_no_retry_is_the_calls_end_in_its_own_window() {
        let out = run(
            100,
            &[],
            &[
                r#"{"type":"signal","t":0,"id":"1","from":"s","to":["f"],"trace":"1","hops":0}"#,
                r#"{"type":"unknown","t":40,"id":"1","from":"s","to":["f"],"trace":"1","hops":0,"neuron":"f","code":"timeout"}"#,
                r#"{"type":"signal","t":250,"id":"2","from":"s","to":["f"],"trace":"2","hops":0}"#,
            ],
        );
        assert_eq!(
            out[0],
            r#"{"type":"tally","t":100,"every":100,"neuron":"f","ended":1,"events":{"unknown":1},"errors":{"timeout":1},"ms":{"least":40,"median":40,"most":40}}"#
        );
    }

    #[test]
    fn a_finished_trace_lets_go_of_the_calls_that_ended_with_no_event() {
        let mut t = Tally::new(1000, std::iter::empty());
        for e in [
            r#"{"type":"signal","t":0,"id":"1","from":"d-0","to":["w"],"trace":"7","hops":1}"#,
            r#"{"type":"signal","t":1,"id":"2","from":"d-1","to":["w"],"trace":"7","hops":1}"#,
            r#"{"type":"quiet","t":5,"id":"3","from":"w","to":["d-1"],"trace":"7","replyTo":"2","hops":2}"#,
        ] {
            t.add(&parse(e).unwrap());
        }
        assert_eq!(t.sent.len(), 1, "the return the gathered call did not answer is still open");
        t.add(&parse(r#"{"type":"finished","t":5,"trace":"7","status":"done"}"#).unwrap());
        assert!(t.sent.is_empty() && t.traces.is_empty());
    }

    #[test]
    fn a_trace_that_never_finishes_is_let_go_of_after_a_minute() {
        let mut t = Tally::new(1000, std::iter::empty());
        t.add(&parse(r#"{"type":"signal","t":0,"id":"1","from":"a","to":["b"],"trace":"1","hops":0}"#).unwrap());
        t.add(&parse(r#"{"type":"signal","t":70000,"id":"2","from":"a","to":["b"],"trace":"2","hops":0}"#).unwrap());
        assert_eq!(t.sent.keys().collect::<Vec<_>>(), ["2"]);
        assert_eq!(t.traces.keys().collect::<Vec<_>>(), ["2"]);
    }
}
