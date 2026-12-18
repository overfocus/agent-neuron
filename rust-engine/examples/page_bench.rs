//! The fly demo's shape on the page host, natively, to time and profile the
//! engine's work per call: a world (`serve`, `each`, `gather` within a tick)
//! and n drones (one counted `serve` entry), linked both ways by `group`.
//! Each tick the world answers one item a drone (`itemsTo`: that drone
//! only), every drone answers, and the gather is one call of the world.
//!
//!   cargo run --release --example page_bench -- [drones] [seconds] [tick-ms]
//!
//! NOWRITE=1 skips writing each event as JSON (the page does; the engine
//! does not). Wall time is noisy on a busy machine: `/usr/bin/time -l` gives
//! the instructions retired, which are not.
use rust_engine::engine::{Engine, Programs};
use rust_engine::json::{self, Obj, Value};
use std::time::Instant;

struct Sky {
    n: usize,
}

fn num(x: f64) -> Value {
    Value::float(x).unwrap()
}

impl Programs for Sky {
    fn start(&mut self, _prog: &str, _gen: usize) -> Value {
        Obj::new().build()
    }
    fn call(&mut self, prog: &str, input: &Value, _t: i64) -> Value {
        if prog == "world" && input.get("inputs").is_some() {
            // The gathered reports: noted, quiet (the tick drives the next round).
            return Obj::new()
                .int("after", 0)
                .set("reply", Obj::new().set("quiet", Value::Bool(true)).build())
                .build();
        }
        if prog == "world" {
            // A tick: answer every drone its own line.
            let items = (0..self.n)
                .map(|i| {
                    let f = i as f64;
                    // About the fly demo's item: a head, where it is, its
                    // slot, where it set out from, and a few neighbours.
                    let three = |a: f64| Value::Arr(vec![num(a), num(a * 0.5), num(10.0)]);
                    Obj::new()
                        .int("t", 12)
                        .set("dt", num(0.1))
                        .int("t0", 3)
                        .set("transit", num(4.0))
                        .set("shape", Value::Str("ring".into()))
                        .set("slot", three(f))
                        .set("me", three(f + 0.3))
                        .set("from", three(f - 0.3))
                        .set("near", Value::Arr((0..6).map(|k| Value::Int(i as i64 * 3 + k)).collect()))
                        .build()
                })
                .collect();
            let to = (0..self.n).map(|i| Value::Arr(vec![Value::Str(format!("d-{i}"))])).collect();
            Obj::new()
                .int("after", 0)
                .set(
                    "reply",
                    Obj::new().set("answer", Value::Arr(items)).set("itemsTo", Value::Arr(to)).build(),
                )
                .build()
        } else {
            let p = input.get("slot").cloned().unwrap_or(Value::Null);
            Obj::new()
                .int("after", 1)
                .set(
                    "reply",
                    Obj::new().set("answer", Obj::new().set("p", p).set("h", num(0.25)).build()).build(),
                )
                .build()
        }
    }
}

fn main() {
    let args: Vec<u64> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let n = *args.first().unwrap_or(&300) as usize;
    let secs = *args.get(1).unwrap_or(&10);
    let tick = *args.get(2).unwrap_or(&100);
    let file = format!(
        r#"{{"version":"0.15","name":"bench","neurons":[
  {{"id":"control","source":true}},
  {{"id":"world","serve":["world"],"gather":true,"within":{tick},"each":true,"maxHops":4}},
  {{"id":"d","serve":["drone"],"count":{n},"maxHops":4}}],
 "links":[{{"from":"control","to":"world"}},{{"from":"world","to":"d","group":true}},{{"from":"d","to":"world","group":true}}]}}"#
    );
    let mut diags = Vec::new();
    let net = rust_engine::net::check_text(&file, None, false, &mut diags);
    if let Some(d) = diags.iter().find(|d| d.error) {
        panic!("{}", d.message);
    }
    let net = rust_engine::net::expand(net);
    let mut eng = Engine::paged(Box::new(Sky { n }), 3_600_000);
    {
        let ev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let ev2 = ev.clone();
        let write = std::env::var("NOWRITE").is_err();
        eng.set_stream(Box::new(move |v: Value| {
            // The page host writes every event as a line: do the same work.
            let s = if write { json::write(&v) } else { String::new() };

            std::hint::black_box(s);
            ev2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }));
        eng.plant(&net, &Default::default(), None).expect("it plants");
        if let Some(why) = eng.refusal().map(str::to_string).or_else(|| eng.start_serves_err()) {
            panic!("{why}");
        }
        let started = Instant::now();
        let mut t = 0;
        while t < secs * 1000 {
            let tick_no = t / tick;
            eng.page_inject(
                Obj::new()
                    .set("source", Value::Str("control".into()))
                    .set("payload", Obj::new().int("t", tick_no as i64).build())
                    .build(),
            )
            .expect("inject");
            t += tick;
            eng.advance(t);
            if std::env::var("TRACE").is_ok() {
                eprintln!(
                    "t={t} now={} next={:?} {}",
                    eng.page_now(),
                    eng.page_next(),
                    json::write(&eng.page_stats())
                );
            }
        }
        let wall = started.elapsed().as_secs_f64();
        let calls = (secs * 1000 / tick) as f64 * (n as f64 + 1.0);
        let n_ev = ev.load(std::sync::atomic::Ordering::Relaxed);
        println!(
            "{n} drones, {secs}s at {tick} ms: {wall:.3}s wall, {:.0} ms per second of flight, {calls:.0} calls, {:.1} us a call, {n_ev} events; {}",
            wall * 1000.0 / secs as f64,
            wall * 1e6 / calls,
            json::write(&eng.page_stats())
        );
    }
}
