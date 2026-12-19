// The page host as WebAssembly (decision 0033): the engine, its programs the
// page's. No crate and no bindings: the page instantiates this module with two
// imports, writes strings into its memory, and reads them back.
//
// Imports, module "page" (each string is a pointer and a length in this
// module's memory, UTF-8):
//   start(prog, gen)          a serve program's start: the page answers with
//                             `an_reply(json)`, a start entry (`{}` is ready)
//   call(prog, input, t)      a call: the page answers with `an_reply(json)`,
//                             a call entry `{after, reply}` (CONFORMANCE 5.1)
// Exports:
//   an_alloc(n) / an_free(ptr, n)         memory for the strings the page writes
//   an_open(net, ping_every, journal) -> 0 | 1
//                                         plant the network and start its serves;
//                                         1: refused, the reason in the out buffer.
//                                         `journal` is "" (none) or JSON, decision 0036:
//                                         {"text": stored text, "keep": bool, "start": wall ms, "id": new house id}
//   an_advance(t)                         run to t ms of the run (`Engine::advance`)
//   an_inject(json) -> 0 | 1              an injection now; 1: refused, as above
//   an_events() -> n                      the events since the last call, one JSON
//                                         per line, moved to the out buffer (n bytes)
//   an_out() -> ptr, an_out_len() -> n    the out buffer
//   an_reply(json)                        the page's answer to `start` or `call`
//   an_journal() -> n                     the journal's whole text to store, moved to the out
//                                         buffer (n bytes); 0: nothing changed, or none kept
//   an_now() / an_next()                  the run's time; its next wake-up (-1: none)
use rust_engine::engine::{Engine, Programs};
use rust_engine::json::{self, Value};
use std::cell::RefCell;

#[link(wasm_import_module = "page")]
extern "C" {
    fn start(prog: *const u8, prog_len: usize, gen: u32);
    fn call(prog: *const u8, prog_len: usize, input: *const u8, input_len: usize, t: f64);
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static EVENTS: RefCell<String> = const { RefCell::new(String::new()) };
    static OUT: RefCell<String> = const { RefCell::new(String::new()) };
    static REPLY: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The page's programs: each question is an import, each answer an `an_reply`.
struct Page;

fn answer(what: &str) -> Value {
    let text = REPLY.with(|r| r.borrow_mut().take()).unwrap_or_default();
    json::parse(&text).unwrap_or_else(|e| panic!("the page's {} is not JSON ({}): {}", what, e, text))
}

impl Programs for Page {
    fn start(&mut self, prog: &str, gen: usize) -> Value {
        unsafe { start(prog.as_ptr(), prog.len(), gen as u32) };
        answer("start")
    }
    fn call(&mut self, prog: &str, input: &Value, t: i64) -> Value {
        let input = json::write(input);
        unsafe { call(prog.as_ptr(), prog.len(), input.as_ptr(), input.len(), t as f64) };
        answer("call")
    }
}

unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap_or("")
}

fn say(s: String) {
    OUT.with(|o| *o.borrow_mut() = s);
}

#[no_mangle]
pub extern "C" fn an_alloc(n: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(n.max(1));
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `ptr` and `n` are those of one `an_alloc`.
#[no_mangle]
pub unsafe extern "C" fn an_free(ptr: *mut u8, n: usize) {
    drop(Vec::from_raw_parts(ptr, 0, n.max(1)));
}

#[no_mangle]
pub extern "C" fn an_out() -> *const u8 {
    OUT.with(|o| o.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn an_out_len() -> usize {
    OUT.with(|o| o.borrow().len())
}

/// # Safety
/// The string is `len` bytes at `ptr`.
#[no_mangle]
pub unsafe extern "C" fn an_reply(ptr: *const u8, len: usize) {
    let s = text(ptr, len).to_string();
    REPLY.with(|r| *r.borrow_mut() = Some(s));
}

/// # Safety
/// The network file's text is `len` bytes at `ptr`; the journal's options `jlen` bytes at `jptr`.
#[no_mangle]
pub unsafe extern "C" fn an_open(ptr: *const u8, len: usize, ping_every: f64, jptr: *const u8, jlen: usize) -> u32 {
    let ping_every = match Engine::page_ping_every(ping_every) {
        Ok(ms) => ms,
        Err(why) => {
            say(why);
            return 1;
        }
    };
    let mut diags = Vec::new();
    let net = rust_engine::net::check_text(text(ptr, len), None, false, &mut diags);
    let errs: Vec<String> = diags.iter().filter(|d| d.error).map(|d| d.message.clone()).collect();
    if !errs.is_empty() {
        say(errs.join("; "));
        return 1;
    }
    let net = rust_engine::net::expand(net);
    let mut eng = Engine::paged(Box::new(Page), ping_every);
    if jlen > 0 {
        let opened = json::parse(text(jptr, jlen)).map_err(|e| format!("the journal options: not JSON ({e})")).and_then(|o| {
            let text = o.get("text").and_then(Value::as_str).ok_or("the journal's text is not a string")?;
            let id = o.get("id").and_then(Value::as_str).ok_or("the journal needs an id")?;
            let start = o.get("start").and_then(Value::as_i64).ok_or("the journal needs an integer start")?;
            let keep = matches!(o.get("keep"), Some(Value::Bool(true)));
            eng.page_open_journal(&net, text, id, start, keep)
        });
        if let Err(why) = opened {
            say(why);
            return 1;
        }
    }
    eng.set_stream(Box::new(|ev: Value| {
        EVENTS.with(|e| {
            let mut e = e.borrow_mut();
            e.push_str(&json::write(&ev));
            e.push('\n');
        })
    }));
    if let Err(why) = eng.plant(&net, &Default::default(), None) {
        say(why);
        return 1;
    }
    if let Some(why) = eng.refusal().map(str::to_string).or_else(|| eng.start_serves_err()) {
        say(why);
        return 1;
    }
    ENGINE.with(|e| *e.borrow_mut() = Some(eng));
    0
}

fn with<T>(f: impl FnOnce(&mut Engine) -> T) -> Option<T> {
    ENGINE.with(|e| e.borrow_mut().as_mut().map(f))
}

#[no_mangle]
pub extern "C" fn an_advance(t: f64) {
    with(|eng| eng.advance(t.max(0.0) as u64));
}

/// # Safety
/// The injection's JSON is `len` bytes at `ptr`.
#[no_mangle]
pub unsafe extern "C" fn an_inject(ptr: *const u8, len: usize) -> u32 {
    let got = json::parse(text(ptr, len))
        .map_err(|e| format!("not JSON ({e})"))
        .and_then(|v| with(|eng| eng.page_inject(v)).unwrap_or(Err("no network is open".into())));
    match got {
        Ok(()) => 0,
        Err(why) => {
            say(why);
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn an_events() -> usize {
    let lines = EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()));
    let n = lines.len();
    say(lines);
    n
}

/// The journal's text to store (`Engine::page_journal_text`), in the out buffer;
/// its length, or 0.
#[no_mangle]
pub extern "C" fn an_journal() -> usize {
    match with(|eng| eng.page_journal_text()).flatten() {
        Some(s) => {
            let n = s.len();
            say(s);
            n
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn an_now() -> f64 {
    with(|eng| eng.page_now() as f64).unwrap_or(0.0)
}

#[no_mangle]
pub extern "C" fn an_next() -> f64 {
    with(|eng| eng.page_next().map(|t| t as f64).unwrap_or(-1.0)).unwrap_or(-1.0)
}

/// What the engine holds now (`Engine::page_stats`), as JSON in the out buffer;
/// its length, or 0 when no network is open.
#[no_mangle]
pub extern "C" fn an_stats() -> usize {
    match with(|eng| json::write(&eng.page_stats())) {
        Some(s) => {
            let n = s.len();
            say(s);
            n
        }
        None => 0,
    }
}
