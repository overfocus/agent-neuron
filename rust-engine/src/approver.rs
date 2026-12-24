// The approver's page (decision 0040, step 4): `neuron-engine desk --asks
// <folder> --as <person> --key <ssh key file>`. The desk's own page, on the
// approver's own machine and its loopback only, for the questions a run on any
// machine wrote to a folder both can reach. An answer given here is signed with
// the approver's key and put in the folder; the run judges it.
//
// Nothing in the folder is trusted: a question is shown as text and signed as
// the bytes that were shown, and what the run is said to have answered only
// changes what the page says.
use crate::approval::{self, No};
use crate::asks::{self, Ask};
use crate::desk::{is_grant_id, Desk, NewItem, Said, Status};
use crate::json::{self, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TICK: Duration = Duration::from_millis(500);

/// Who signs, with which key, and where the answers go.
pub struct Signer {
    pub me: String,
    folder: PathBuf,
    key: PathBuf,
}

impl Signer {
    fn answer_name(&self, id: &str) -> String {
        format!("{id}.{}.answer.json", self.me)
    }

    /// Signs an answer and puts it in the folder; the digest it names.
    pub(crate) fn send(&self, ask: &Ask, said: &Said) -> Result<String, String> {
        let (answer, sig) = approval::sign(&ask.bytes, &self.me, said, &asks::utc_now(), &self.key)?;
        let name = self.answer_name(&ask.id);
        let sig_name = format!("{name}.sig");
        // An older answer's signature goes first: beside the new answer it
        // would be a bad one. The run looks once both files are there.
        let _ = std::fs::remove_file(self.folder.join(&sig_name));
        asks::put(&self.folder, &name, &answer)?;
        asks::put(&self.folder, &sig_name, &sig)?;
        Ok(approval::digest(&ask.bytes))
    }
}

fn usage() -> ! {
    eprintln!("usage: neuron-engine desk --asks <folder> --as <person> --key <ssh key file>");
    std::process::exit(2)
}

pub fn main(args: &[String]) {
    let mut named: HashMap<&str, &String> = HashMap::new();
    for pair in args.chunks(2) {
        let [flag, value] = pair else { usage() };
        if !matches!(flag.as_str(), "--asks" | "--as" | "--key") || named.insert(flag, value).is_some() {
            usage();
        }
    }
    let (Some(folder), Some(me), Some(key)) = (named.get("--asks"), named.get("--as"), named.get("--key")) else {
        usage()
    };
    if let Err(e) = serve(Path::new(folder), me, Path::new(key)) {
        eprintln!("cannot open the desk: {e}");
        std::process::exit(2);
    }
}

fn serve(folder: &Path, me: &str, key: &Path) -> Result<(), String> {
    if !is_grant_id(me) {
        return Err(format!("'{me}' is not a person's id in a grants file"));
    }
    if !folder.is_dir() {
        return Err(format!("the --asks folder {} is not there", folder.display()));
    }
    if !key.is_file() {
        return Err(format!("the key {} is not there", key.display()));
    }
    approval::can_check()?;
    let signer = |folder: &Path| Signer {
        me: me.to_string(),
        folder: folder.to_path_buf(),
        key: key.to_path_buf(),
    };
    let desk = Desk::for_approver(signer(folder))?;
    crate::host::say(&format!("desk: {}", desk.url()));
    let mut folder = Folder {
        signer: signer(folder),
        shown: HashMap::new(),
        passed: HashSet::new(),
    };
    loop {
        folder.look(&desk);
        std::thread::sleep(TICK);
    }
}

/// What the page knows of the folder.
struct Folder {
    signer: Signer,
    /// The open questions: the ask's id, its item on the page and its expiry.
    shown: HashMap<String, (String, String)>,
    /// The questions not to look at again: closed by the run, for others, or not one.
    passed: HashSet<String>,
}

impl Folder {
    fn look(&mut self, desk: &Desk) {
        for name in asks::names(&self.signer.folder, ".ask.json") {
            let id = name.trim_end_matches(".ask.json").to_string();
            if self.passed.contains(&id) {
                continue;
            }
            if !self.shown.contains_key(&id) && !self.show(desk, &name, &id) {
                self.passed.insert(id);
                continue;
            }
            if self.update(desk, &id) {
                self.shown.remove(&id);
                self.passed.insert(id);
            }
        }
    }

    /// Puts a question on the page; `false` when it is not one to answer here.
    fn show(&mut self, desk: &Desk, name: &str, id: &str) -> bool {
        let path = self.signer.folder.join(name);
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || !path.is_file() {
            return false;
        }
        let read = approval::read(&path).and_then(|b| approval::asked(&b).map(|a| (b, a)));
        let (bytes, asked) = match read {
            Ok(r) => r,
            Err(No::Refused(why) | No::Unable(why)) => {
                crate::host::say(&format!("desk: {name} is not a question this engine can show: {why}"));
                return false;
            }
        };
        let mine = asked.to.as_ref().is_none_or(|to| to.contains(&self.signer.me));
        if !mine || self.status(id).is_some_and(|s| s.closed.is_some()) {
            return false;
        }
        let mut ask = Ask::new(id.to_string(), String::new(), 0, bytes, 0);
        ask.written = true;
        let item = desk.add(NewItem::of(asked.neuron, asked.input, 0, 0), ask);
        if let Some(again) = asked.again {
            desk.news(&item, Status::Waiting, again);
        }
        if self.answered(id).is_some() {
            desk.news(
                &item,
                Status::Answered,
                "you answered this before; the run has not taken it yet".into(),
            );
        }
        self.shown.insert(id.to_string(), (item, asked.expires));
        true
    }

    /// The digest of the answer given here, once it is in the folder whole.
    fn answered(&self, id: &str) -> Option<String> {
        let answer = self.signer.folder.join(self.signer.answer_name(id));
        let sig = self.signer.folder.join(format!("{}.sig", self.signer.answer_name(id)));
        (answer.is_file() && sig.is_file())
            .then(|| approval::read(&answer).ok().map(|b| approval::digest(&b)))
            .flatten()
    }

    fn status(&self, id: &str) -> Option<Told> {
        let path = self.signer.folder.join(format!("{id}.status.json"));
        let bytes = path.is_file().then(|| approval::read(&path).ok())??;
        Told::parse(&json::parse(std::str::from_utf8(&bytes).ok()?).ok()?)
    }

    /// Brings a question's item up to date; `true` when it is over.
    fn update(&self, desk: &Desk, id: &str) -> bool {
        let Some((item, expires)) = self.shown.get(id) else { return true };
        let told = self.status(id);
        if let Some((status, line)) = told.as_ref().and_then(|t| t.closed.clone()) {
            desk.news(item, status, line);
            return true;
        }
        if desk.status(item) == Some(Status::Answered) {
            // Refused, and still the answer that is there: it can be given again.
            if let (Some(t), Some(answer)) = (told, self.answered(id)) {
                if let Some((_, why)) = t.refused.iter().find(|(a, _)| *a == answer) {
                    desk.news(item, Status::Waiting, format!("the run refused your answer: {why}"));
                }
            }
        }
        // By this computer's clock, which can be wrong: the question stays on the
        // page and says so, and is open again once the clock is put right.
        let now = asks::utc_now();
        let over = desk.status(item) == Some(Status::TimedOut);
        if now > *expires {
            let line = format!(
                "it expired at {expires}. This computer's clock says {now}: if that is wrong, set it right and the question opens again"
            );
            desk.news(item, Status::TimedOut, line);
        } else if over {
            desk.news(
                item,
                Status::Waiting,
                "this computer's clock was changed, and the question is open".into(),
            );
        }
        false
    }
}

/// What a run says of a question (`<id>.status.json`).
struct Told {
    closed: Option<(Status, String)>,
    /// The digest of each refused answer, and why.
    refused: Vec<(String, String)>,
}

impl Told {
    fn parse(v: &Value) -> Option<Told> {
        let text = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        let closed = match text(v, "status")?.as_str() {
            "answered" => {
                let by = text(v, "by").unwrap_or_else(|| "someone".into());
                Some((Status::Answered, format!("the run took {by}'s answer")))
            }
            "withdrawn" => Some((Status::Withdrawn, "the run no longer asks this".into())),
            "timed-out" => Some((Status::TimedOut, "the run stopped waiting for an answer".into())),
            _ => None,
        };
        let refused = v.get("refused").and_then(|r| r.as_arr()).unwrap_or(&[]);
        Some(Told {
            closed,
            refused: refused.iter().filter_map(|r| Some((text(r, "answer")?, text(r, "why")?))).collect(),
        })
    }
}
