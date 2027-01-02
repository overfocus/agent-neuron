// The virtual run. Written from SPEC sections 3 to 7 and CONFORMANCE 4 and 5; the comments
// name the rule each step follows.
#include "sim.hpp"

#include <algorithm>
#include <cmath>
#include <deque>
#include <memory>
#include <set>
#include <tuple>

namespace neuron {
namespace {

constexpr int64_t kKillGrace = 2000;   // SPEC 3.1, 6.3: SIGKILL 2 seconds after SIGTERM
constexpr int64_t kProven = 1000;      // SPEC 3.2: a life this long clears the failed starts
constexpr int kFailedStarts = 5;       // SPEC 3.2: then the neuron is failed
constexpr size_t kJunkText = 2000;     // SPEC 3.2: the junk note keeps this many characters

struct Sig {
    std::string id, type, from;  // type: signal, answer or quiet
    std::vector<std::string> to;
    std::string trace, reply_to, cause;
    int64_t hops = 0;
    std::optional<std::string> key;  // replaces
    std::optional<Json> payload;
};
using SigP = std::shared_ptr<const Sig>;

using WakeKey = std::pair<int64_t, uint64_t>;  // (due, order set): SPEC 6.2 rule 1

struct Proc;

class Inst;

struct Work {
    // SPEC 2.12: the inside of a team's call, an instance of its own.
    Inst* inside = nullptr;
    // Held: in a threshold group. Queued: waiting for a level 1 slot. Running: its outcome is to
    // come. Ending: cancelled (stale or timed out), its program not yet gone or its slot not yet
    // free. Done: over.
    // Retrying: a failed attempt's next one, waiting for its `wait` (SPEC 2.4 retry).
    enum class State { Held, Queued, Running, Ending, Done, Retrying };
    uint64_t seq = 0;  // creation order: SPEC 6.2 rule 2(a)
    size_t neuron = 0;
    State state = State::Held;
    SigP input;                 // a held input, or the input a call answers (for a threshold call, the one that crossed)
    std::vector<SigP> inputs;   // every input of a call, in arrival order
    std::string trace;
    std::optional<WakeKey> within, reply, timeout, kill;
    const ScriptCall* entry = nullptr;
    int64_t attempt = 1;               // SPEC 2.4 retry: 1, then 2 for the first retry
    std::optional<WakeKey> retry_wake;  // when the next attempt is due
    bool holds_place = false;          // a place under maxInflight (SPEC 2.4)
    bool stale = false;                // an effect call whose input went stale: it runs on (SPEC 11.2)
    bool gathered = false;             // a call made of a gather's returns (SPEC 5.5)
    std::vector<size_t> gathers;       // the gathers it is a target call of
    std::optional<size_t> held_in;     // the gather that holds it, for a held return
    std::string inner;                 // a composed call's inner trace (SPEC 2.6)
    // SPEC 10.3, 10.4: the call reserved its cost at reserved_at; it is committed once, at what
    // its program claimed it used when that is believed.
    bool reserved = false, committed = false;
    int64_t reserved_at = 0;
    std::optional<Units> used;
    // level 0
    bool alive = false;  // the program's process
    bool left = false;   // a member it left in its group (CONFORMANCE 5.4, `leaves`)
    // level 1
    Proc* proc = nullptr;
    int64_t re = 0;
    std::optional<WakeKey> hung;  // the cancel's deadline (SPEC 3.2)
};

// One level 1 process (SPEC 3.2): the n-th start of its neuron.
struct Proc {
    size_t neuron = 0;
    int number = 0;      // 1, 2, ... restarts included
    Json start;          // its script (CONFORMANCE 5.3)
    bool up = false;     // its stdout is read: it has not crashed, hung or been killed
    bool ready = false;
    int64_t ready_at = 0;
    int64_t max_inflight = 1;
    int64_t lines = 0;   // lines written, for the junk note's number
    int64_t re = 0;
    std::map<int64_t, Work*> slots;  // the calls that hold a slot, a cancelled one included
    bool ping_out = false;
    std::optional<WakeKey> ready_wake, end_wake, tick, pong, ping_hang, start_hang;
};

// The process of a `serve` neuron, or of every entry that shares one (SPEC 2.10), kept under
// the first of them: its script, its notes, its restarts and its slots are that entry's.
struct Serve {
    Proc* proc = nullptr;  // the current process
    int failed_starts = 0;
    bool failed = false;   // SPEC 3.2: five failed starts in a row
    std::deque<Work*> queue;
    std::optional<WakeKey> restart;
};

// A trace's books (SPEC 10.5): its calls that reserved and are not committed yet, whether one
// said what it used, whether one that reserved more than 0 did not, and what they spent.
struct Books {
    int open = 0;
    bool measured = false, estimated = false;
    std::map<std::string, int64_t> spent;
};

// SPEC 10.4: a valid claim is an object of at least one unit of the cost, each a whole number
// from 0 to 2^53 - 1; a unit of the cost it leaves out stands as reserved. Anything else is none.
std::optional<Units> claim_of(const Json& said, const Units& cost) {
    if (!said.is_object() || said.members().empty()) return std::nullopt;
    for (const auto& [u, v] : said.members()) {
        bool known = std::any_of(cost.begin(), cost.end(), [&](const auto& c) { return c.first == u; });
        if (!known || !v.is_integer() || v.as_number() < 0 || v.as_number() > 9007199254740991.0) return std::nullopt;
    }
    Units out;
    for (const auto& [u, held] : cost) out.emplace_back(u, said.find(u) ? said.find(u)->as_int() : held);
    return out;
}

Json units_json(const Units& u) {
    Json o = Json::object();
    for (const auto& [k, v] : u) o.set(k, Json(v));
    return o;
}

// One emission's gather (SPEC 5.5): the target calls of its forward, and the returns held so far.
struct Gather {
    size_t neuron = 0;
    std::vector<Work*> targets;
    std::vector<Work*> held;  // in arrival order
    bool closed = false;
    std::optional<WakeKey> within;
};

Json payload_of(const Json& p) {
    // SPEC 7.2: a string is text, anything else JSON.
    if (p.is_string()) return Json::object({{"type", "text"}, {"text", p}});
    return Json::object({{"type", "json"}, {"data", p}});
}

Json strings(const std::vector<std::string>& v) {
    Json a = Json::array();
    for (const auto& s : v) a.push(Json(s));
    return a;
}

bool flag(const Json& j, const char* name) {
    const Json* v = j.find(name);
    return v && v->is_bool() && v->as_bool();
}

// A line the scripted process writes: a JSON object, a text line, or one over 1 MiB.
struct Line {
    enum class Kind { Object, Text, Overlong } kind = Kind::Object;
    Json object;
    std::string text;
};

// What every instance of the run shares (SPEC 2.6): one clock, one id counter, the run's
// events, the script, and the counts that keep the run open.
struct Clock {
    Clock(Script s, const Sink& k, RunOptions o) : script(std::move(s)), sink(k), options(o) {}
    Script script;
    const Sink& sink;
    RunOptions options;
    int64_t now = 0;
    uint64_t order = 0;
    uint64_t first_order = 0;  // injections go before every wake-up the run sets itself
    uint64_t ids = 0;
    int injections = 0;  // still to come
    int graces = 0;      // kill graces of level 1 groups under way (SPEC 6.2 rule 6)
    int64_t open_total = 0;
    std::map<WakeKey, std::function<void()>> wakes;
    std::vector<Json> events;
    // SPEC 2.4 maxInflight, 6.2 rule 9: the places each limited neuron holds, by instance path
    // (a team's helper by its name on the list, so every call of the team counts together),
    // those given back in this step, and the calls waiting for one, all in one arrival order.
    struct Waiter {
        Inst* inst;
        Work* work;
        std::string place;
        int64_t most;
    };
    std::map<std::string, int64_t> in_use;
    std::vector<std::string> to_free;
    std::deque<Waiter> waiting;
};

// One network: the outer one, or the shared inside of one composed neuron (SPEC 2.6).
class Inst {
public:
    Inst(const Network& net, Clock& c, std::string prefix = "", Inst* parent = nullptr, std::string self = "")
        : net_(net), c_(c), prefix_(std::move(prefix)), parent_(parent), self_(std::move(self)) {
        for (size_t n = 0; n < net_.neurons.size(); n++)
            if (net_.neurons[n].kind == Kind::Network && net_.neurons[n].sub)
                children_[n] = std::make_unique<Inst>(*net_.neurons[n].sub, c_, prefix_ + net_.neurons[n].id + "/", this, net_.neurons[n].id);
    }

    std::vector<Json> go(const std::vector<Injection>& inputs) {
        // SPEC 4.1 and 4.3: an injection the engine refuses to the producer refuses the run.
        for (const auto& in : inputs) {
            auto i = net_.index(in.source);
            if (!i || net_.neurons[*i].kind != Kind::Source) throw Refused("no source " + in.source);
            if (in.replaces && in.replaces->size() > 256) throw Refused("a replaces key over 256 bytes");
            if (in.at < 0) throw Refused("an injection before the start");
            // SPEC 10.2: it may lower the pool in the file's units, never raise it.
            if (in.budget) {
                if (!net_.budget || !in.budget->is_object()) throw Refused("a budget the injection may not carry");
                for (const auto& [u, v] : in.budget->members()) {
                    auto ceiling = std::find_if(net_.budget->begin(), net_.budget->end(), [&](const auto& b) { return b.first == u; });
                    if (ceiling == net_.budget->end()) throw Refused("an injection's budget names " + u + ", a unit the file lacks");
                    if (!v.is_integer() || v.as_number() < 0 || v.as_number() > static_cast<double>(ceiling->second))
                        throw Refused("an injection's budget of " + u + " is not a whole number from 0 to the file's ceiling");
                }
            }
        }
        if (net_.ground) rng_ = net_.ground->seed;
        if (c_.options.journal) carry(*c_.options.journal);
        // CONFORMANCE 4.2: every serve program, in every composed instance, starts first.
        std::vector<std::tuple<Inst*, Proc*, int64_t>> started;
        int64_t zero = 0;
        start_procs(started, zero);
        for (auto [in, p, after] : started) in->became_ready(*p, after - zero);
        // SPEC 4.5.2: at time zero the run's line, before any ground line of the run.
        journal_line(Json::object({{"k", "run"}, {"start", Json(int64_t(0))}}));
        // CONFORMANCE 4.1: injections are set first, in the order listed.
        for (const auto& in : inputs) {
            Injection copy = in;
            c_.injections++;
            schedule_first(in.at, [this, copy] {
                c_.injections--;
                inject(copy);
            });
        }
        size_t steps = 0;
        while (!c_.wakes.empty() && !over()) {
            auto it = c_.wakes.begin();
            c_.now = it->first.first;
            auto fn = std::move(it->second);
            c_.wakes.erase(it);
            fn();
            end_of_step();
            if (++steps > 10'000'000) throw std::runtime_error("the run does not end");
        }
        // SPEC 6.2 rule 6: the engine then stops its programs silently.
        return std::move(c_.events);
    }

private:
    const Network& net_;
    Clock& c_;
    std::string prefix_;          // the instance path of its neurons' scripts: "" or "diag/"
    Inst* parent_;                // the instance that holds the composed neuron, or none
    std::string self_;            // that composed neuron's id: the `from` of its calls' roots
    std::map<size_t, std::unique_ptr<Inst>> children_;  // one inside per network neuron
    // SPEC 2.12: each call of a team has an inside of its own, with the plan it runs.
    std::deque<std::pair<std::shared_ptr<const Network>, std::unique_ptr<Inst>>> team_calls_;
    // SPEC 2.6, inside a composed neuron: each call's inner trace and the outer call it is; the
    // calls that are over (exit replied, or the call was cut); the failures of each call that no
    // retry follows; the calls in which an effect has started (11.5); and the outer traces kept
    // open by effect calls still running after exit replied.
    std::map<std::string, Work*> calls_;
    std::set<std::string> replied_;
    std::map<std::string, int> failures_;
    std::set<std::string> effect_started_;
    std::map<std::string, std::string> lingering_;
    bool force_cut_ = false;  // a timeout cuts the effect calls inside too (11.5)
    std::deque<Work> works_;  // stable addresses, creation order
    std::deque<Proc> procs_;
    std::map<size_t, Serve> serves_;
    std::map<std::pair<size_t, std::string>, std::vector<Work*>> groups_;  // threshold holds by (neuron, trace)
    std::map<std::string, int> open_;  // unfinished work by trace (SPEC 7.2 `finished`)
    std::set<std::string> finished_;
    // SPEC 10.2: each trace's pool, unit by unit; below 0 it owes (10.4). A trace with none is
    // not metered. The traces in which a call was refused for its budget, and their books.
    std::map<std::string, std::map<std::string, int64_t>> pools_;
    std::set<std::string> exhausted_;
    std::map<std::string, Books> books_;
    // SPEC 4.5: each place's entry (v, at), and the generator's one 32-bit state. The outer
    // network's only: the inside of a composed neuron is sealed.
    std::map<std::string, std::pair<double, int64_t>> places_;
    uint32_t rng_ = 0;
    // SPEC 5.5: every gather, the open ones, the gather of each emission's forward, and the
    // forward each answer to one of them replies to.
    std::deque<Gather> gathers_;
    std::vector<size_t> open_gathers_;
    std::map<std::string, size_t> gather_of_forward_;
    std::map<std::string, size_t> gather_of_answer_;

    // ---- the clock -----------------------------------------------------------

    WakeKey schedule(int64_t due, std::function<void()> fn) {
        WakeKey k{due, (1ull << 62) + c_.order++};
        c_.wakes.emplace(k, std::move(fn));
        return k;
    }

    WakeKey schedule_first(int64_t due, std::function<void()> fn) {
        WakeKey k{due, c_.first_order++};
        c_.wakes.emplace(k, std::move(fn));
        return k;
    }

    void cancel(std::optional<WakeKey>& k) {
        if (k) c_.wakes.erase(*k);
        k.reset();
    }

    // SPEC 6.2 rule 6: nothing running, queued or held, no injection to come, nothing cancelled
    // left behind, and no kill grace under way. Restart delays and pings are not work.
    bool work_left() const { return c_.injections > 0 || c_.open_total > 0; }
    bool over() const { return !work_left() && c_.graces == 0; }

    // ---- events --------------------------------------------------------------

    void emit(Json ev) {
        if (parent_) return;  // SPEC 2.6 sealing: nothing inside is reported
        c_.events.push_back(ev);
        // SPEC 9.1: the stream gets its own copy and fails open.
        Json copy = ev;
        try {
            c_.sink(copy);
        } catch (...) {
        }
        observe(ev);
    }

    // ---- the observer (SPEC 9, CONFORMANCE 6) ------------------------------------

    std::vector<bool> fired_;

    void observe(const Json& ev) {
        const auto& rules = c_.options.observer;
        if (rules.empty()) return;
        // Shown: the events with an id, and `finished`; never a note.
        const Json* type = ev.find("type");
        bool shown = ev.has("id") || (type && type->is_string() && type->as_string() == "finished");
        if (!shown) return;
        fired_.resize(rules.size());
        for (size_t r = 0; r < rules.size(); r++) {
            if (fired_[r]) continue;
            bool covers = rules[r].when.is_object();
            for (const auto& [k, v] : rules[r].when.members()) {
                const Json* have = ev.find(k);
                covers = covers && have && *have == v;
            }
            if (!covers) continue;
            fired_[r] = true;
            std::string trigger = ev.find("id") ? ev.find("id")->as_string() : ev.find("trace")->as_string();
            const ObserverRule* rule = &rules[r];
            c_.injections++;  // still to come: the run is not over (6.2 rule 6)
            schedule(c_.now + rule->after, [this, rule, trigger] {
                c_.injections--;
                auto src = net_.index(rule->source);
                if (!src || net_.neurons[*src].kind != Kind::Source) throw HarnessFailure("the observer injects into no source " + rule->source);
                emit(Json::object({{"type", "note"}, {"t", Json(c_.now)}, {"neuron", rule->source}, {"what", "inject"}, {"trigger", trigger}}));
                Injection in;
                in.source = rule->source;
                in.payload = rule->payload;
                in.replaces = rule->replaces;
                std::string root = inject(in);
                if (c_.options.injected) c_.options.injected->push_back(root);
            });
        }
    }

    std::string new_id() { return "s" + std::to_string(++c_.ids); }

    // The signal's fields (SPEC 7.2), for any event that describes a signal.
    Json fields(const char* type, const Sig& s, bool with_key) {
        Json e = Json::object({{"type", type}, {"t", Json(c_.now)}, {"id", s.id}, {"from", s.from}, {"to", strings(s.to)}, {"trace", s.trace}});
        if (!s.reply_to.empty()) e.set("replyTo", s.reply_to);
        if (!s.cause.empty()) e.set("cause", s.cause);
        e.set("hops", Json(s.hops));
        if (with_key && s.key) e.set("replaces", *s.key);
        if (s.payload) e.set("payload", payload_of(*s.payload));
        return e;
    }

    void drop(const Sig& s, size_t neuron, const char* reason, const char* phase) {
        Json e = fields("drop", s, false);
        e.set("neuron", net_.neurons[neuron].id);
        e.set("reason", reason);
        if (phase) e.set("phase", phase);
        emit(std::move(e));
    }

    // SPEC 11.3: a started effect call that fails is `unknown`, except where it never started
    // (budget, plan, start, a program that could not be started) or the neuron says so itself (neuron).
    void error(const Work& w, const std::string& message, const char* code, bool started = true) {
        std::string c = code;
        // A composed call's failure is unknown once an effect inside it has started (11.5).
        // A team's call whose plan was refused has no inside, and started nothing (2.12).
        if (net_.neurons[w.neuron].kind == Kind::Network) started = (w.inside || children_.count(w.neuron)) && child(w).effect_started_.count(w.inner) > 0;
        bool unknown = net_.neurons[w.neuron].effect && started && c != "budget" && c != "plan" && c != "start" && c != "neuron";
        failures_[w.trace]++;
        Json e = fields(unknown ? "unknown" : "error", *w.input, false);
        e.set("neuron", net_.neurons[w.neuron].id);
        e.set("message", message);
        e.set("code", code);
        emit(std::move(e));
    }

    // A failed attempt (SPEC 6.1), reported as the error it was. Under `retry` (2.4) a `retry`
    // note follows it at once (6.3), and the next attempt is waiting work, due `wait` ms later
    // (6.2 rule 10), with the same input. A neuron that failed to start stays failed.
    // An attempt marked stale (SPEC 11.3) is not retried.
    void fail(const Work& w, const std::string& message, const char* code, bool started = true) {
        error(w, message, code, started);
        const Neuron& N = net_.neurons[w.neuron];
        std::string c = code;
        if (w.attempt > N.retry_times || c == "start" || c == "budget" || c == "plan" || w.stale) return;
        failures_[w.trace]--;  // another attempt follows: this one is not the call's outcome
        Work& next = make_work(w.neuron, w.input, Work::State::Retrying);
        next.inputs = w.inputs;
        next.attempt = w.attempt + 1;
        next.gathered = w.gathered;
        for (size_t g : w.gathers) target(g, next);  // the call goes on: its gathers wait for it
        note(w.neuron, "retry", Json::object({{"trigger", w.input->id}, {"attempt", Json(next.attempt)}, {"wait", Json(N.retry_wait)}}));
        Work* np = &next;
        next.retry_wake = schedule(c_.now + N.retry_wait, [this, np] {
            np->retry_wake.reset();
            np->state = Work::State::Running;
            call(*np);
        });
    }

    // ---- places (SPEC 2.4 maxInflight, 6.2 rule 9) ------------------------------

    bool limited(size_t n) const { return net_.neurons[n].max_inflight.has_value(); }

    // The call's program is off the machine: its place is given back at the end of the step.
    void release(Work& w) {
        if (!w.holds_place) return;
        w.holds_place = false;
        c_.to_free.push_back(place(w.neuron));
    }

    // A neuron's instance path: its script, and the place it counts in. A team's helper goes by
    // its name on the list (2.12).
    std::string place(size_t n) const {
        const Neuron& N = net_.neurons[n];
        return prefix_ + (N.helper.empty() ? N.id : N.helper);
    }

    void close_gathers_everywhere() {
        close_ended_gathers();
        for (auto& [n, child] : children_) child->close_gathers_everywhere();
        for (auto& [net, inside] : team_calls_) inside->close_gathers_everywhere();
    }

    // Rule 9: the places given back in a step are free at its end, and the call that has waited
    // longest, among those whose neuron has a free place, starts; then the next, until none can.
    void end_of_step() {
        for (;;) {
            close_gathers_everywhere();
            for (const auto& p : c_.to_free) c_.in_use[p]--;
            c_.to_free.clear();
            auto it = std::find_if(c_.waiting.begin(), c_.waiting.end(), [&](const Clock::Waiter& q) { return c_.in_use[q.place] < q.most; });
            if (it == c_.waiting.end()) break;
            Clock::Waiter q = *it;
            c_.waiting.erase(it);
            q.work->state = Work::State::Running;
            q.inst->start_level0(*q.work);
        }
    }

    void note(size_t neuron, const char* what, Json extra = Json::object()) {
        Json e = Json::object({{"type", "note"}, {"t", Json(c_.now)}, {"neuron", net_.neurons[neuron].id}, {"what", what}});
        for (const auto& [k, v] : extra.members()) e.set(k, v);
        emit(std::move(e));
    }

    // ---- the ground (SPEC 4.5) -------------------------------------------------------

    void journal_line(Json line) {
        if (c_.options.journal && c_.options.appended) c_.options.appended->push_back(std::move(line));
    }

    // SPEC 4.5.1: the lines of a carried ground are checked whole, then the last ground line of
    // each place is its entry, its `at` on this run's clock (the start is wall instant 0), never after it.
    void carry(const std::vector<Json>& lines) {
        if (!net_.ground) throw Refused("a carried ground, and the network declares no ground");
        if (net_.name.empty()) throw Refused("a carried ground, and the network has no name");
        if (lines.empty()) throw Refused("a carried ground with no house line");
        auto need = [](const Json& l, const char* m, bool ok) {
            if (!ok) throw Refused(std::string("a journal line without a fitting ") + m + ": " + l.dump());
        };
        for (size_t i = 0; i < lines.size(); i++) {
            const Json& l = lines[i];
            const Json* k = l.is_object() ? l.find("k") : nullptr;
            if (!k || !k->is_string()) throw Refused("a journal line that is not an object with a kind: " + l.dump());
            const std::string& kind = k->as_string();
            if ((i == 0) != (kind == "house")) throw Refused(i == 0 ? "a journal whose first line is not a house" : "a second house line");
            if (kind == "house") {
                const Json *v = l.find("v"), *id = l.find("id"), *n = l.find("net"), *e = l.find("evaporate");
                need(l, "v", v && v->is_integer());
                need(l, "id", id && id->is_string());
                need(l, "net", n && n->is_string());
                need(l, "evaporate", e && e->is_number());
                if (v->as_number() != 1) throw Refused("a journal of version " + v->dump());
                if (n->as_string() != net_.name) throw Refused("a journal for the network " + n->as_string());
                if (e->as_number() != net_.ground->evaporate) throw Refused("a journal written under another evaporate");
            } else if (kind == "run") {
                const Json* s = l.find("start");
                need(l, "start", s && s->is_integer());
            } else if (kind == "ground") {
                const Json *p = l.find("place"), *v = l.find("v"), *at = l.find("at");
                need(l, "place", p && p->is_string());
                need(l, "v", v && v->is_number());
                need(l, "at", at && at->is_integer());
            } else {
                throw Refused("a journal line of the kind " + kind);
            }
        }
        for (const auto& l : lines)
            if (l.find("k")->as_string() == "ground")
                places_[l.find("place")->as_string()] = {l.find("v")->as_number(), std::min<int64_t>(0, l.find("at")->as_int())};
    }

    // An entry's effective value at t: v·exp(-evaporate·(t − at)/1000); absent, 0.
    double effective(const std::string& place) const {
        auto it = places_.find(place);
        if (it == places_.end()) return 0;
        return it->second.first * std::exp(-net_.ground->evaporate * static_cast<double>(c_.now - it->second.second) / 1000.0);
    }

    // SPEC 4.5 Deposit: the payload's `on` (a string) and `add` (a finite number), from the
    // neuron `by` names if it names one, is one write and one ground event; an aged sum that is
    // not finite writes nothing.
    void deposit(size_t neuron, const Json& payload, const std::string& cause) {
        if (parent_ || !net_.ground || !net_.ground->deposit || !payload.is_object()) return;
        const Ground& g = *net_.ground;
        const Json *on = payload.find(g.on), *add = payload.find(g.add);
        if (!on || !on->is_string() || !add || !add->is_number()) return;
        if (g.by && *g.by != net_.neurons[neuron].id) return;
        const std::string& place = on->as_string();
        double v = places_.count(place) ? effective(place) + add->as_number() : add->as_number();
        if (!std::isfinite(v)) return;
        places_[place] = {v, c_.now};
        journal_line(Json::object({{"k", "ground"}, {"place", place}, {"v", Json(v)}, {"at", Json(c_.now)}}));
        emit(Json::object({{"type", "ground"}, {"t", Json(c_.now)}, {"place", place}, {"v", Json(v)}, {"cause", cause}}));
    }

    bool selects() const { return !parent_ && net_.ground && net_.ground->select; }

    // SPEC 4.5 Selection: one word of the pinned generator, whatever the outcome, then the link
    // whose cumulative weight max(0, base + value)^power first exceeds u·total; none at a total of 0.
    std::optional<std::string> draw(size_t n) {
        uint32_t s = rng_ + 0x6D2B79F5u;
        rng_ = s;
        uint32_t t = (s ^ (s >> 15)) * (s | 1u);
        t = t ^ (t + (t ^ (t >> 7)) * (t | 61u));
        uint32_t word = t ^ (t >> 14);
        double u = static_cast<double>(word) / 4294967296.0;
        const auto& out = net_.neurons[n].out;
        if (out.empty()) return std::nullopt;
        std::vector<double> weights;
        double total = 0;
        for (size_t link : out) {
            double w = std::pow(std::max(0.0, net_.ground->base + effective(net_.neurons[link].id)), net_.ground->power);
            weights.push_back(w);
            total += w;
        }
        if (total == 0) return std::nullopt;
        double bound = u * total, cum = 0;
        for (size_t i = 0; i < out.size(); i++) {
            cum += weights[i];
            if (cum > bound) return net_.neurons[out[i]].id;
        }
        return net_.neurons[out.back()].id;
    }

    // ---- budgets (SPEC 10) --------------------------------------------------------

    // SPEC 10.3: when a call with a cost starts, its cost comes out of its trace's pool, with a
    // reserve note before anything else the call causes. If the pool cannot cover every unit,
    // nothing is reserved and the call fails with code budget, naming the first unit short.
    // False when the call was refused.
    bool reserve(Work& w) {
        const Neuron& N = net_.neurons[w.neuron];
        auto p = pools_.find(w.trace);
        if (!N.cost || p == pools_.end()) return true;  // not metered (10.5, 10.7)
        auto& pool = p->second;
        for (const auto& [u, amount] : *N.cost) {
            int64_t left = pool.count(u) ? std::max<int64_t>(0, pool[u]) : 0;
            if (left < amount) {
                fail(w, "budget: needs " + std::to_string(amount) + " " + u + ", " + std::to_string(left) + " left", "budget", false);
                exhausted_.insert(w.trace);
                finish(w);
                return false;
            }
        }
        for (const auto& [u, amount] : *N.cost)
            if (pool.count(u)) pool[u] -= amount;
        w.reserved = true;
        w.reserved_at = c_.now;
        books_[w.trace].open++;
        note(w.neuron, "reserve", Json::object({{"units", units_json(*N.cost)}}));
        return true;
    }

    // SPEC 10.4: the call consumes what it reserved, or what its program claimed (believed only
    // under `claims`): what it did not use goes back, what it used beyond comes out. The commit
    // note carries ms from the reserve and the basis.
    void commit(Work& w) {
        if (!w.reserved || w.committed) return;
        w.committed = true;
        const Neuron& N = net_.neurons[w.neuron];
        const Units& cost = *N.cost;
        std::optional<Units> used = w.used;
        if (!used && N.kind == Kind::Network) used = used_inside(w);
        bool measured = used.has_value();
        Units spent = used ? *used : cost;
        auto& pool = pools_[w.trace];
        for (size_t i = 0; i < cost.size(); i++)
            if (pool.count(cost[i].first)) pool[cost[i].first] += cost[i].second - spent[i].second;
        Books& b = books_[w.trace];
        b.open--;
        b.measured |= measured;
        b.estimated |= !measured && std::any_of(cost.begin(), cost.end(), [](const auto& c) { return c.second > 0; });
        for (const auto& [u, amount] : spent) b.spent[u] += amount;
        note(w.neuron, "commit",
             Json::object({{"units", units_json(spent)}, {"ms", Json(c_.now - w.reserved_at)}, {"basis", measured ? "measured" : "estimated"}}));
    }

    // SPEC 10.5: a composed call commits what its inside committed, measured, when its file has a
    // budget, every call inside is over, one at least was measured and none that reserved more
    // than 0 was estimated. A unit the inner budget lacks stands as reserved.
    std::optional<Units> used_inside(const Work& w) {
        Inst& ch = child(w);
        if (!ch.net_.budget) return std::nullopt;
        auto it = ch.books_.find(w.inner);
        if (it == ch.books_.end() || it->second.open > 0 || !it->second.measured || it->second.estimated) return std::nullopt;
        Units out;
        for (const auto& [u, held] : *net_.neurons[w.neuron].cost) {
            bool inner = std::any_of(ch.net_.budget->begin(), ch.net_.budget->end(), [&](const auto& b) { return b.first == u; });
            out.emplace_back(u, inner ? (it->second.spent.count(u) ? it->second.spent.at(u) : 0) : held);
        }
        return out;
    }

    // What the program says the call used, believed only of a neuron with `claims` (10.4).
    void claim(Work& w, const Json* said) {
        const Neuron& N = net_.neurons[w.neuron];
        if (N.claims && said && N.cost) w.used = claim_of(*said, *N.cost);
    }

    // ---- traces --------------------------------------------------------------

    void open(const std::string& trace) {
        open_[trace]++;
        c_.open_total++;
    }

    // SPEC 7.2 and 6.2 rule 8: a trace is finished when its last unfinished work is over.
    void close(const std::string& trace) {
        c_.open_total--;
        if (--open_[trace] > 0 || finished_.count(trace)) return;
        finished_.insert(trace);
        Json e = Json::object({{"type", "finished"}, {"t", Json(c_.now)}, {"trace", trace}, {"status", exhausted_.count(trace) ? "exhausted" : "done"}});
        // SPEC 7.2: what is left in every unit of the budget; a pool that owes reads as 0 (10.4).
        if (net_.budget) {
            Json left = Json::object();
            for (const auto& [u, ceiling] : *net_.budget) {
                (void)ceiling;
                left.set(u, Json(std::max<int64_t>(0, pools_[trace][u])));
            }
            e.set("remaining", left);
        }
        emit(std::move(e));
        if (parent_) settle(trace);
    }

    // ---- composed calls (SPEC 2.6, 11.5) ---------------------------------------

    Inst& child(const Work& w) { return w.inside ? *w.inside : *children_.at(w.neuron); }

    // Step 1: the input goes to entry as a new root signal of its own inner trace.
    void begin(Work& outer, const Json& value, const std::optional<std::map<std::string, int64_t>>& pool) {
        auto s = std::make_shared<Sig>();
        s->id = new_id();
        s->type = "signal";
        s->from = self_;
        s->to = {net_.neurons[*net_.entry].id};
        s->trace = s->id;
        s->key = outer.input->key;
        s->payload = value;
        outer.inner = s->id;
        calls_[s->id] = &outer;
        if (pool) pools_[s->id] = *pool;
        send(s);
    }

    void start_composed(Work& w) {
        const Neuron& N = net_.neurons[w.neuron];
        // SPEC 2.12: a team judges the whole plan first, so a refused one reserves nothing and
        // starts nothing; and it is not tried again.
        std::optional<Json> given;
        if (N.team) {
            auto judged = judge_plan(N, *w.input->payload);
            if (auto* why = std::get_if<std::string>(&judged)) {
                fail(w, *why, "plan", false);
                finish(w);
                return;
            }
            auto& plan = std::get<Plan>(judged);
            team_calls_.emplace_back(plan.net, std::make_unique<Inst>(*plan.net, c_, prefix_ + N.id + "/", this, N.id));
            w.inside = team_calls_.back().second.get();
            given = plan.input;
        }
        if (!reserve(w)) return;
        if (limited(w.neuron)) {
            c_.in_use[place(w.neuron)]++;
            w.holds_place = true;
        }
        // CONFORMANCE 4.1: its timeout is set before its input reaches entry.
        Work* p = &w;
        int64_t limit = net_.neurons[w.neuron].timeout;
        w.timeout = schedule(c_.now + limit, [this, p, limit] { timed_out_composed(*p, limit); });
        // SPEC 10.5: the inner trace's pool: the cost's units, each at the lower of the cost and
        // the inner budget; with no cost, the inner budget; with neither, not metered.
        const auto& cost = net_.neurons[w.neuron].cost;
        const auto& inner = child(w).net_.budget;
        std::optional<std::map<std::string, int64_t>> pool;
        if (cost) {
            pool.emplace();
            for (const auto& [u, amount] : *cost) {
                int64_t a = amount;
                if (inner)
                    for (const auto& [iu, ceiling] : *inner)
                        if (iu == u) a = std::min(a, ceiling);
                (*pool)[u] = a;
            }
        } else if (inner) {
            pool.emplace(inner->begin(), inner->end());
        }
        child(w).begin(w, given ? *given : input_value(w), pool);
    }

    // Inside: a call of an effect neuron has started, so its composed call has an effect started.
    void mark_effect(const std::string& trace) {
        effect_started_.insert(trace);
        if (auto it = calls_.find(trace); parent_ && it != calls_.end()) parent_->mark_effect(it->second->trace);
    }

    // Step 2: the first reply of exit is the composed neuron's. The rest of the call is cancelled
    // without reports, except the effect calls that started, which run on: the outer trace waits.
    void exit_replied(const Work& w, const Json* payload, const Json* replaces) {
        if (!parent_ || !net_.exit || w.neuron != *net_.exit) return;
        auto it = calls_.find(w.trace);
        if (it == calls_.end() || replied_.count(w.trace)) return;
        Work* outer = it->second;
        std::optional<Json> p = payload ? std::optional(*payload) : std::nullopt;
        std::optional<Json> r = replaces ? std::optional(*replaces) : std::nullopt;
        cut(w.trace, false);
        // The composed call is over as it is cancelled (7.2); only effect calls that run on keep
        // the outer trace open (11.5).
        bool running = std::any_of(works_.begin(), works_.end(), [&](const Work& o) { return o.trace == w.trace && o.state == Work::State::Running; });
        if (running) {
            lingering_[w.trace] = outer->trace;
            parent_->open(outer->trace);
        }
        parent_->composed_reply(*outer, p, r);
    }

    // The call is over or cut: its remaining inner work is cancelled (recursively).
    void cut(const std::string& trace, bool force) {
        replied_.insert(trace);
        force_cut_ = force;
        std::vector<std::string> closing;
        for (auto& w : works_)
            if (w.trace == trace && (w.state == Work::State::Held || w.state == Work::State::Queued || w.state == Work::State::Running ||
                                     w.state == Work::State::Retrying))
                make_stale(w, closing);
        force_cut_ = false;
        for (const auto& t : closing) close(t);
    }

    // Step 3: the inner trace has nothing left.
    void settle(const std::string& trace) {
        auto it = calls_.find(trace);
        if (it == calls_.end()) return;
        Work* outer = it->second;
        calls_.erase(it);
        if (auto l = lingering_.find(trace); l != lingering_.end()) {
            std::string t = l->second;
            lingering_.erase(l);
            parent_->close(t);
        }
        if (replied_.count(trace)) return;
        replied_.insert(trace);
        parent_->composed_settled(*outer, failures_[trace] > 0);
    }

    void composed_reply(Work& w, const std::optional<Json>& payload, const std::optional<Json>& replaces) {
        if (w.state != Work::State::Running) return;
        cancel(w.timeout);
        release(w);
        w.state = Work::State::Done;
        commit(w);
        if (!payload) reply_quiet(w);
        else if (net_.neurons[w.neuron].each && !payload->is_array()) fail(w, "not an array", "output");  // 2.4, 11.5
        else reply_answer(w, *payload, replaces ? &*replaces : nullptr, nullptr);
        close(w.trace);
    }

    void composed_settled(Work& w, bool failed) {
        if (w.state != Work::State::Running) return;
        cancel(w.timeout);
        release(w);
        w.state = Work::State::Done;
        commit(w);
        if (failed) fail(w, "no answer: an inner neuron failed", "inner");
        else reply_quiet(w);
        close(w.trace);
    }

    // Step 5: the timeout covers the whole call; the inside is cancelled, effect calls too (11.5).
    void timed_out_composed(Work& w, int64_t limit) {
        w.timeout.reset();
        fail(w, "timed out after " + std::to_string(limit) + " ms", "timeout");
        note(w.neuron, "cancel");
        child(w).cut(w.inner, true);
        commit(w);
        release(w);
        finish(w);
    }

    void finish(Work& w) {
        w.state = Work::State::Done;
        close(w.trace);
    }

    // ---- routing (SPEC 4) ----------------------------------------------------

    std::vector<std::string> targets(size_t n) {
        std::vector<std::string> to;
        for (size_t t : net_.neurons[n].out) to.push_back(net_.neurons[t].id);
        return to;
    }

    std::string inject(const Injection& in) {
        auto src = *net_.index(in.source);
        auto s = std::make_shared<Sig>();
        s->id = new_id();
        s->type = "signal";
        s->from = in.source;
        s->to = targets(src);
        s->trace = s->id;
        s->hops = 0;
        s->key = in.replaces;
        s->payload = in.payload;
        // SPEC 10.2: the trace's pool starts at the file's ceilings, lowered by the injection.
        if (net_.budget) {
            auto& pool = pools_[s->trace];
            for (const auto& [u, ceiling] : *net_.budget) pool[u] = ceiling;
            if (in.budget)
                for (const auto& [u, v] : in.budget->members()) pool[u] = v.as_int();
        }
        send(s);
        return s->trace;
    }

    // A signal is reported, then the drops of the work it made stale, then each delivery (SPEC 6.2 rule 2).
    void send(const SigP& s) {
        open(s->trace);  // a signal still being delivered keeps its trace open
        emit(fields("signal", *s, true));
        if (s->key) {
            // SPEC 5.4: every older signal of the same (sender, key) is stale, wherever it went (the cut).
            std::vector<std::string> closing;
            for (auto& w : works_) {
                if (w.state != Work::State::Held && w.state != Work::State::Queued && w.state != Work::State::Running &&
                    w.state != Work::State::Retrying)
                    continue;
                if (parent_ && w.trace != s->trace) continue;  // SPEC 2.6 step 4: scoped to one call
                // SPEC 5.5: the returns of one gather never make each other stale.
                if (w.held_in && w.held_in == return_gather(*s)) continue;
                bool stale = false;
                for (const auto& in : w.inputs)
                    // The items of one each answer share their cause: none makes another stale (5.4).
                    if (in.get() != s.get() && in->from == s->from && in->key == s->key && (s->cause.empty() || in->cause != s->cause)) stale = true;
                if (stale) make_stale(w, closing);
            }
            // Rule 8: a trace these drops leave empty finishes after the last of them and their notes.
            for (const auto& t : closing) close(t);
        }
        for (const auto& name : s->to) deliver(s, *net_.index(name));
        close(s->trace);
    }

    void make_stale(Work& w, std::vector<std::string>& closing) {
        if (w.state == Work::State::Held || w.state == Work::State::Queued || w.state == Work::State::Retrying) {
            // Waiting work: dropped, and no cancel note (SPEC 6.3). Between attempts a call waits
            // too, and is not retried (2.4).
            drop(*w.input, w.neuron, "replaced", "waiting");
            if (w.state == Work::State::Held) unhold(w);
            else if (w.state == Work::State::Retrying) cancel(w.retry_wake);
            else if (net_.neurons[w.neuron].kind == Kind::Serve) std::erase(serves_[lead(w.neuron)].queue, &w);
            else std::erase_if(c_.waiting, [&](const Clock::Waiter& q) { return q.work == &w; });
            w.state = Work::State::Done;
            closing.push_back(w.trace);
            return;
        }
        // SPEC 2.6 step 4: a composed call is cut, its inside cancelled silently; not once an
        // effect inside it has started (11.5).
        if (net_.neurons[w.neuron].kind == Kind::Network) {
            Inst& ch = child(w);
            if (net_.neurons[w.neuron].effect && ch.effect_started_.count(w.inner) && !force_cut_) {
                w.stale = true;
                return;
            }
            drop(*w.input, w.neuron, "replaced", "running");
            note(w.neuron, "cancel");
            cancel(w.timeout);
            ch.cut(w.inner, force_cut_);
            commit(w);
            release(w);
            w.state = Work::State::Done;
            closing.push_back(w.trace);
            return;
        }
        // SPEC 11.2: a started effect call is never cut: it is marked, and runs to its own end.
        if (net_.neurons[w.neuron].effect && !force_cut_) {
            w.stale = true;
            return;
        }
        // Running: one drop, for the input the call answers, then the cancel (SPEC 5.4, 6.3).
        drop(*w.input, w.neuron, "replaced", "running");
        note(w.neuron, "cancel");
        if (net_.neurons[w.neuron].kind == Kind::Serve) {
            send_cancel(w);
            w.state = Work::State::Ending;
            return;
        }
        if (terminate(w)) {
            w.state = Work::State::Done;
            closing.push_back(w.trace);
        } else {
            w.state = Work::State::Ending;
        }
    }

    Work& make_work(size_t neuron, const SigP& input, Work::State state) {
        Work& w = works_.emplace_back();
        w.seq = works_.size();
        w.neuron = neuron;
        w.state = state;
        w.input = input;
        w.inputs = {input};
        w.trace = input->trace;
        open(w.trace);
        return w;
    }

    void unhold(Work& w) {
        cancel(w.within);
        if (w.held_in) {
            std::erase(gathers_[*w.held_in].held, &w);
            return;
        }
        auto& g = groups_[{w.neuron, w.trace}];
        std::erase(g, &w);
    }

    // ---- gathers (SPEC 5.5) ----------------------------------------------------

    // The gather that `s` is a return of: its cause is an answer to the gather's forward.
    std::optional<size_t> return_gather(const Sig& s) const {
        auto it = gather_of_answer_.find(s.cause);
        if (it == gather_of_answer_.end()) return std::nullopt;
        return it->second;
    }

    void target(size_t g, Work& w) {
        w.gathers.push_back(g);
        gathers_[g].targets.push_back(&w);
    }

    static bool ended(const Work* w) { return w->state == Work::State::Done || w->state == Work::State::Ending; }

    // A gather closes when every target call has ended (answered, quiet, failed, dropped or cut),
    // once what they forwarded has been delivered: at the end of the step.
    void close_ended_gathers() {
        for (size_t i = 0; i < open_gathers_.size();) {
            Gather& g = gathers_[open_gathers_[i]];
            if (std::all_of(g.targets.begin(), g.targets.end(), ended)) close_gather(open_gathers_[i]);
            else i++;
        }
    }

    // What it holds is one call, as a threshold crossing is (5.2); with nothing held, nothing starts.
    void close_gather(size_t gi) {
        Gather& g = gathers_[gi];
        g.closed = true;
        cancel(g.within);
        std::erase(open_gathers_, gi);
        if (g.held.empty()) return;
        std::vector<Work*> held = g.held;
        g.held.clear();
        Work& c = make_work(g.neuron, held.back()->input, Work::State::Running);
        c.inputs.clear();
        c.gathered = true;
        for (Work* h : held) {
            c.inputs.push_back(h->input);
            h->held_in.reset();
            finish(*h);
        }
        call(c);
    }

    // SPEC 5.1: the hops check, then the threshold's hold, then the call.
    void deliver(const SigP& s, size_t n) {
        const Neuron& N = net_.neurons[n];
        if (N.max_hops && s->hops > *N.max_hops) {
            drop(*s, n, "hops", nullptr);  // SPEC 5.3
            return;
        }
        // SPEC 5.5: a return of one of N's gathers is held there, or dropped as late once it closed.
        if (auto g = return_gather(*s); g && gathers_[*g].neuron == n) {
            if (gathers_[*g].closed) {
                drop(*s, n, "late", "waiting");
                return;
            }
            Work& h = make_work(n, s, Work::State::Held);
            h.held_in = g;
            gathers_[*g].held.push_back(&h);
            return;
        }
        // Each delivery of an emission's forward that becomes work is one of its target calls.
        auto emission = gather_of_forward_.find(s->id);
        if (N.threshold <= 1) {
            Work& w = make_work(n, s, Work::State::Running);
            if (emission != gather_of_forward_.end()) target(emission->second, w);
            call(w);
            return;
        }
        // SPEC 5.2: grouped by (neuron, trace); a sender counts once.
        auto& g = groups_[{n, s->trace}];
        auto same = std::find_if(g.begin(), g.end(), [&](Work* h) { return h->input->from == s->from; });
        if (same != g.end()) {
            Work* old = *same;
            drop(*old->input, n, "replaced", "waiting");
            unhold(*old);
            finish(*old);  // the signal being delivered keeps the trace open
        }
        Work& held = make_work(n, s, Work::State::Held);
        if (emission != gather_of_forward_.end()) target(emission->second, held);
        Work* hp = &held;
        held.within = schedule(c_.now + N.within, [this, hp] { expire(*hp); });
        g.push_back(hp);
        if (static_cast<int64_t>(g.size()) < N.threshold) return;

        std::vector<Work*> crossing = g;
        Work& c = make_work(n, s, Work::State::Running);
        c.inputs.clear();
        // As in the Rust engine, the call is a target call when its crossing input is the forward;
        // a held target input that crossed has ended (SPEC 5.5 does not say more).
        if (emission != gather_of_forward_.end()) target(emission->second, c);
        for (Work* h : crossing) {
            c.inputs.push_back(h->input);
            unhold(*h);
            finish(*h);
        }
        call(c);
    }

    void expire(Work& w) {
        w.within.reset();
        drop(*w.input, w.neuron, "expired", nullptr);
        unhold(w);
        finish(w);
    }

    void call(Work& w) {
        size_t n = w.neuron;
        if (net_.neurons[n].kind == Kind::Serve) {
            enqueue(w);
            return;
        }
        // A call that finds every place taken, or calls already waiting, waits behind them.
        std::string at = place(n);
        bool behind = std::any_of(c_.waiting.begin(), c_.waiting.end(), [&](const Clock::Waiter& q) { return q.place == at; });
        if (limited(n) && (behind || c_.in_use[at] >= *net_.neurons[n].max_inflight)) {
            w.state = Work::State::Queued;
            c_.waiting.push_back({this, &w, at, *net_.neurons[n].max_inflight});
            return;
        }
        start_level0(w);
    }

    // ---- what a call answers (SPEC 4.3, 4.4) ----------------------------------

    // The reply, then the forward with the key it carries: inherited when `replaces` is absent,
    // set by a string, cleared by null (level 1 only). `to` limits the forward.
    void reply_answer(Work& w, const Json& payload, const Json* replaces, const std::vector<std::string>* to,
                      const std::vector<std::optional<std::vector<std::string>>>* items_to = nullptr) {
        const Neuron& N = net_.neurons[w.neuron];
        auto ans = std::make_shared<Sig>();
        ans->id = new_id();
        ans->type = "answer";
        ans->from = N.id;
        ans->to = {w.input->from};
        ans->trace = w.trace;
        ans->reply_to = w.input->id;
        ans->hops = w.input->hops + 1;
        ans->payload = payload;
        Json event = fields("answer", *ans, false);
        // SPEC 11.2: the answer of a stale effect call is recorded and not forwarded.
        if (w.stale) event.set("forwarded", Json(false));
        emit(std::move(event));
        deposit(w.neuron, payload, ans->id);  // right after its answer's event (4.5)
        if (auto g = gather_of_forward_.find(w.input->id); g != gather_of_forward_.end()) gather_of_answer_[ans->id] = g->second;
        exit_replied(w, &payload, replaces);
        if (w.stale) return;
        std::vector<std::string> all = to ? *to : targets(w.neuron);
        // SPEC 4.4: with `each` one forward per item, in the array's order, each to its own
        // `itemsTo` entry or else the reply's; the forwards of one answer are one emission.
        // SPEC 4.5: with `select`, a forward whose reply names no `to` goes along the one link
        // the draw picks, each item of an `each` answer drawing its own.
        auto routed = [&](bool named) -> std::vector<std::string> {
            if (named || !selects()) return all;
            auto link = draw(w.neuron);
            return link ? std::vector<std::string>{*link} : std::vector<std::string>{};
        };
        std::vector<std::pair<Json, std::vector<std::string>>> forwards;
        if (!N.each) {
            forwards.emplace_back(payload, routed(to != nullptr));
        } else {
            const auto& items = payload.items();
            for (size_t i = 0; i < items.size(); i++) {
                if (items_to && (*items_to)[i]) forwards.emplace_back(items[i], *(*items_to)[i]);
                else forwards.emplace_back(items[i], routed(to != nullptr));
            }
        }
        std::optional<size_t> gather;
        for (auto& [item, to_] : forwards) {
            if (to_.empty()) continue;
            auto fwd = std::make_shared<Sig>();
            fwd->id = new_id();
            fwd->type = "signal";
            fwd->from = N.id;
            fwd->to = to_;
            fwd->trace = w.trace;
            fwd->cause = ans->id;
            fwd->hops = ans->hops + 1;
            if (!replaces) fwd->key = w.input->key;
            else if (replaces->is_string()) fwd->key = replaces->as_string();
            fwd->payload = item;
            if (N.gather && !gather) {
                // SPEC 5.5: the emission's gather closes at `within` at the latest.
                size_t gi = gathers_.size();
                Gather& g = gathers_.emplace_back();
                g.neuron = w.neuron;
                g.within = schedule(c_.now + N.within, [this, gi] {
                    gathers_[gi].within.reset();
                    close_gather(gi);
                });
                open_gathers_.push_back(gi);
                gather = gi;
            }
            if (gather) gather_of_forward_[fwd->id] = *gather;
            send(fwd);
        }
    }

    void reply_quiet(Work& w) {
        Sig q;
        q.id = new_id();
        q.from = net_.neurons[w.neuron].id;
        q.to = {w.input->from};
        q.trace = w.trace;
        q.reply_to = w.input->id;
        q.hops = w.input->hops + 1;
        emit(fields("quiet", q, false));
        exit_replied(w, nullptr, nullptr);
    }

    // A threshold call's value is {payload, inputs}; a gathered call's adds who sent each (SPEC 3.1).
    Json input_value(const Work& w) {
        if (net_.neurons[w.neuron].threshold <= 1 && !w.gathered) return *w.input->payload;
        Json all = Json::array(), from = Json::array();
        for (const auto& in : w.inputs) {
            all.push(*in->payload);
            from.push(Json(in->from));
        }
        Json v = Json::object({{"payload", *w.input->payload}, {"inputs", all}});
        if (w.gathered) v.set("from", from);
        return v;
    }

    // The first entry of a shared process, or the neuron itself.
    size_t lead(size_t n) const { return net_.neurons[n].share_lead.value_or(n); }

    // CONFORMANCE 5, 5.1: a shared process has one script, the first entry's, and its calls are
    // told apart by `as` and `args`; a call of a neuron that is not shared never matches either.
    const ScriptCall& script_entry(const Work& w, const Json& value) {
        const Neuron& N = net_.neurons[w.neuron];
        bool shared = N.share_lead.has_value();
        auto it = c_.script.find(place(lead(w.neuron)));
        if (it != c_.script.end())
            for (auto& c : it->second.calls) {
                if (c.used || (c.when && !(*c.when == value))) continue;
                if (shared ? (c.as && *c.as != N.id) || (c.args && *c.args != N.share_args) : c.has_as) continue;
                c.used = true;
                return c;
            }
        throw HarnessFailure("no script entry for a call of " + place(w.neuron) + " with the input " + value.dump());
    }

    // ---- level 0 (SPEC 3.1) ----------------------------------------------------

    void start_level0(Work& w) {
        if (net_.neurons[w.neuron].kind == Kind::Network) {
            start_composed(w);
            return;
        }
        // CONFORMANCE 9: the scripted host does not run http neurons.
        if (net_.neurons[w.neuron].kind == Kind::Http) throw Unsupported("a call of an http neuron");
        if (!reserve(w)) return;  // refused: no place taken, no program started (10.3, 6.2 rule 9)
        if (net_.neurons[w.neuron].effect) mark_effect(w.trace);
        const ScriptCall& c = script_entry(w, input_value(w));
        w.entry = &c;
        if (limited(w.neuron)) {
            c_.in_use[place(w.neuron)]++;
            w.holds_place = true;
        }
        const Json& r = c.reply;
        if (r.has("spawnFails")) {
            // The start fails at once: Appendix C's `exit 127`.
            release(w);
            commit(w);
            fail(w, "exit 127: ", "exit", false);  // it never ran (SPEC 11.3)
            finish(w);
            return;
        }
        w.alive = true;
        Work* p = &w;
        // CONFORMANCE 4.1: the program's wake-up is set before the timeout, so a reply at the
        // instant of the timeout wins (SPEC 6.2 rule 7).
        if (!r.has("hang")) w.reply = schedule(c_.now + c.after, [this, p] { ended0(*p); });
        int64_t limit = net_.neurons[w.neuron].timeout;
        w.timeout = schedule(c_.now + limit, [this, p, limit] { timed_out0(*p, limit); });
    }

    // SPEC 3.1: SIGTERM to the group, SIGKILL 2 seconds later if anything remains.
    // True when the group is gone at once.
    bool terminate(Work& w) {
        cancel(w.timeout);
        // A person has no process group: the question is withdrawn, and nothing is left (3.4).
        if (net_.neurons[w.neuron].kind == Kind::Human) {
            w.alive = false;
            cancel(w.reply);
            commit(w);
            release(w);
            return true;
        }
        note(w.neuron, "term");  // the process is alive: the call was running
        if (!w.entry->ignore_term) {
            w.alive = false;
            cancel(w.reply);
            if (w.entry->leaves) w.left = true;
        }
        // An ignoreTerm program goes on, and may still end by itself during the grace; its output is discarded.
        if (w.alive || w.left) {
            Work* p = &w;
            w.kill = schedule(c_.now + kKillGrace, [this, p] { killed0(*p); });
            return false;
        }
        commit(w);  // the program is gone: a cut call commits after its notes (6.3)
        release(w);
        return true;
    }

    void killed0(Work& w) {
        w.kill.reset();
        note(w.neuron, "kill");
        w.alive = false;
        w.left = false;
        cancel(w.reply);
        commit(w);
        release(w);
        finish(w);
    }

    // The process ended by itself.
    void ended0(Work& w) {
        w.reply.reset();
        w.alive = false;
        if (w.state == Work::State::Ending) {
            // A cut or timed-out call whose program ignored SIGTERM: later output is discarded.
            if (!w.left) {
                cancel(w.kill);
                commit(w);
                release(w);
                finish(w);
            }
            return;
        }
        cancel(w.timeout);
        release(w);
        // The call is over from here: its own forward must not find it running (SPEC 5.4,
        // finished work is unaffected). The trace stays open until the forward is delivered.
        w.state = Work::State::Done;
        const Json& r = w.entry->reply;
        // SPEC 10.4: what it wrote to descriptor 3, unless it was killed or wrote too much.
        if (!r.has("crash") && !r.has("overlong")) claim(w, r.find("used"));
        commit(w);
        if (const Json* a = r.find("answer")) {
            // SPEC 2.4: an each neuron's answer that is not an array fails, and no answer is reported.
            if (net_.neurons[w.neuron].each && !a->is_array()) fail(w, "not an array", "output");
            else reply_answer(w, *a, nullptr, nullptr);
        } else if (r.has("quiet")) {
            reply_quiet(w);
        } else if (const Json* e = r.find("error")) {
            fail(w, "exit 1: " + (e->is_string() ? e->as_string() : std::string()), "exit");
        } else if (const Json* j = r.find("junk")) {
            // The head of what it printed, trimmed, after `not JSON: ` (as the Rust engine writes it).
            std::string text = j->is_string() ? j->as_string() : j->dump();
            size_t a = text.find_first_not_of(" \t\r\n"), b = text.find_last_not_of(" \t\r\n");
            text = a == std::string::npos ? "" : text.substr(a, b - a + 1);
            fail(w, "not JSON: " + text.substr(0, kJunkText), "junk");
        } else if (const Json* c = r.find("crash")) {
            std::string name = c->is_string() ? c->as_string() : "SIGKILL";
            fail(w, "signal " + name + ": ", "exit");
        } else if (r.has("overlong")) {
            // SPEC 6.1: the group is killed at once; the note follows `finished` (6.2 rule 8).
            fail(w, "output too large", "output");
            close(w.trace);
            note(w.neuron, "kill");
            return;
        }
        close(w.trace);
    }

    void timed_out0(Work& w, int64_t limit) {
        w.timeout.reset();
        fail(w, "timed out after " + std::to_string(limit) + " ms", "timeout");
        note(w.neuron, "cancel");
        if (terminate(w)) finish(w);
        else w.state = Work::State::Ending;
    }

    // ---- level 1 (SPEC 3.2) ----------------------------------------------------

    const Json& start_script(size_t n, int number) {
        static const Json empty = Json::object();
        auto it = c_.script.find(place(n));
        if (it == c_.script.end() || number > static_cast<int>(it->second.starts.size())) return empty;
        return it->second.starts[number - 1];
    }

    // The first line a start writes, and whether it is a valid `ready` (CONFORMANCE 4.3, SPEC 3.2).
    // Returns the maxInflight of a valid ready, or nothing.
    std::optional<int64_t> read_ready(const Json& start) {
        Json line;
        if (const Json* first = start.find("first")) {
            if (first->is_string()) {
                try {
                    line = parse(first->as_string());
                } catch (const ParseError&) {
                    return std::nullopt;
                }
            } else {
                line = *first;
            }
        } else {
            line = Json::object({{"type", "ready"}, {"v", start.find("readyV") ? *start.find("readyV") : Json(1)}});
            if (const Json* m = start.find("maxInflight")) line.set("maxInflight", *m);
        }
        const Json* type = line.find("type");
        if (!line.is_object() || !type || !(*type == Json("ready"))) return std::nullopt;
        const Json* v = line.find("v");
        if (!v || !(*v == Json(1))) return std::nullopt;  // ready.v MUST equal hello.v
        const Json* m = line.find("maxInflight");
        if (!m) return 1;
        if (!m->is_integer() || m->as_number() < 1) return std::nullopt;
        return m->as_int();
    }

    // A `serve` neuron's limit for its ready, a ping and a cancel: its `silence`, or its timeout
    // without one (SPEC 2.4, 3.2).
    int64_t silence(size_t n) const { return net_.neurons[n].silence.value_or(net_.neurons[n].timeout); }

    // CONFORMANCE 4.2: every serve program starts first, in the network's order; time zero is
    // the instant the last of them said ready.
    void start_procs(std::vector<std::tuple<Inst*, Proc*, int64_t>>& started, int64_t& zero) {
        for (size_t n = 0; n < net_.neurons.size(); n++) {
            if (net_.neurons[n].kind == Kind::Network) {
                if (children_.count(n)) children_[n]->start_procs(started, zero);
                continue;
            }
            if (net_.neurons[n].kind != Kind::Serve || lead(n) != n) continue;
            Proc& p = new_proc(n);
            const Json* r = p.start.find("ready");
            if (r && r->is_bool() && !r->as_bool()) throw Refused(net_.neurons[n].id + " never says ready");
            int64_t after = r && r->is_integer() ? r->as_int() : 0;
            if (after > silence(n)) throw Refused(net_.neurons[n].id + " is not ready within its timeout");
            auto m = read_ready(p.start);
            if (!m) throw Refused(net_.neurons[n].id + ": its first line is not a valid ready");
            p.max_inflight = *m;
            started.emplace_back(this, &p, after);
            zero = std::max(zero, after);
        }
    }

    Proc& new_proc(size_t n) {
        Serve& s = serves_[n];
        Proc& p = procs_.emplace_back();
        p.neuron = n;
        p.number = s.proc ? s.proc->number + 1 : 1;
        p.start = start_script(n, p.number);
        p.up = true;
        s.proc = &p;
        return p;
    }

    void became_ready(Proc& p, int64_t at) {
        p.ready = true;
        p.ready_at = at;
        p.lines = 1;  // the ready is line 1
        Proc* pp = &p;
        if (const Json* end = p.start.find("end")) {
            int64_t after = end->find("after") ? end->find("after")->as_int() : 0;
            std::string how = end->find("how") && end->find("how")->is_string() ? end->find("how")->as_string() : "exit";
            p.end_wake = schedule(at + after, [this, pp, how] {
                pp->end_wake.reset();
                if (how == "exit") down(*pp, false, false);
                else down(*pp, true, false);  // closeStdout, or an error without re: the process is still there
            });
        }
        schedule_tick(p, at + c_.options.ping_every);
        dispatch(p.neuron);
    }

    // CONFORMANCE 4.4: a ping is due pingEvery ms after ready and then every pingEvery ms.
    void schedule_tick(Proc& p, int64_t due) {
        Proc* pp = &p;
        p.tick = schedule(due, [this, pp, due] {
            pp->tick.reset();
            if (!pp->up) return;
            schedule_tick(*pp, due + c_.options.ping_every);
            // Only when nothing is running (a neuron with `silence` is pinged while it works too),
            // and never while an earlier ping is unanswered.
            bool busy = !pp->slots.empty() && !net_.neurons[pp->neuron].silence;
            if (busy || pp->ping_out) return;
            ping(*pp);
        });
    }

    void ping(Proc& p) {
        p.ping_out = true;
        Proc* pp = &p;
        const Json* pong = p.start.find("pong");
        if (!(pong && pong->is_bool() && !pong->as_bool())) {
            int64_t after = pong && pong->is_integer() ? pong->as_int() : 0;
            p.pong = schedule(c_.now + after, [this, pp] {
                pp->pong.reset();
                if (!pp->up) return;
                pp->lines++;
                pp->ping_out = false;
                cancel(pp->ping_hang);
                serves_[pp->neuron].failed_starts = 0;  // SPEC 3.2: a pong clears f
            });
        }
        wait_for_pong(p);
    }

    void wait_for_pong(Proc& p) {
        cancel(p.ping_hang);
        Proc* pp = &p;
        p.ping_hang = schedule(c_.now + silence(p.neuron), [this, pp] {
            pp->ping_hang.reset();
            if (pp->up && pp->ping_out) down(*pp, true, true);  // no pong in time: a hang
        });
    }

    void enqueue(Work& w) {
        Serve& s = serves_[lead(w.neuron)];
        if (s.failed) {
            error(w, "neuron failed to start", "start");
            finish(w);
            return;
        }
        w.state = Work::State::Queued;
        s.queue.push_back(&w);
        dispatch(lead(w.neuron));
    }

    // The queue's calls start while the process is ready and has a free slot (SPEC 3.2).
    void dispatch(size_t n) {
        Serve& s = serves_[n];
        Proc* p = s.proc;
        while (p && p->up && p->ready && static_cast<int64_t>(p->slots.size()) < p->max_inflight && !s.queue.empty()) {
            Work* w = s.queue.front();
            s.queue.pop_front();
            // SPEC 10.3: a queued call reserves when its slot frees, and is refused then if short.
            if (!reserve(*w)) continue;
            write_signal(*p, *w);
        }
    }

    void write_signal(Proc& p, Work& w) {
        if (net_.neurons[w.neuron].effect) mark_effect(w.trace);
        const ScriptCall& c = script_entry(w, input_value(w));
        w.entry = &c;
        w.state = Work::State::Running;
        w.proc = &p;
        w.re = ++p.re;
        p.slots[w.re] = &w;
        Work* wp = &w;
        if (!c.reply.has("hang")) w.reply = schedule(c_.now + c.after, [this, wp] { replied(*wp, wp->entry->reply); });
        // The timeout counts from the moment the signal line is written.
        int64_t limit = net_.neurons[w.neuron].timeout;
        w.timeout = schedule(c_.now + limit, [this, wp, limit] { timed_out1(*wp, limit); });
    }

    void send_cancel(Work& w) {
        cancel(w.timeout);
        Work* wp = &w;
        if (w.entry->on_cancel) {
            // The neuron abandons its scheduled reply and sends this one later.
            cancel(w.reply);
            const Json& oc = *w.entry->on_cancel;
            int64_t after = oc.find("after") ? oc.find("after")->as_int() : 0;
            Json reply = oc.find("reply") ? *oc.find("reply") : Json::object({{"quiet", true}});
            w.reply = schedule(c_.now + after, [this, wp, reply] { replied(*wp, reply); });
        }
        // SPEC 3.2: the slot is kept until the neuron replies, or the process is hung.
        if (!w.hung) {
            w.hung = schedule(c_.now + silence(w.neuron), [this, wp] {
                wp->hung.reset();
                if (wp->state == Work::State::Ending && wp->proc && wp->proc->up) down(*wp->proc, true, true);
            });
        }
    }

    void timed_out1(Work& w, int64_t limit) {
        w.timeout.reset();
        fail(w, "timed out after " + std::to_string(limit) + " ms", "timeout");
        note(w.neuron, "cancel");
        w.state = Work::State::Ending;
        send_cancel(w);
    }

    // The lines a scripted reply writes (CONFORMANCE 5.2), `also` first.
    std::vector<Line> lines_of(const Json& r, int64_t re, bool& crash) {
        std::vector<Line> out;
        auto with_re = [re](const Json& obj) {
            Json line = Json::object({{"re", Json(re)}});
            for (const auto& [k, v] : obj.members()) line.set(k, v);
            return line;
        };
        auto text = [](const std::string& t) {
            Line l;
            try {
                l.object = parse(t);
                l.kind = Line::Kind::Object;
            } catch (const ParseError&) {
                l.kind = Line::Kind::Text;
            }
            l.text = t;
            return l;
        };
        if (const Json* also = r.find("also"))
            for (const auto& a : also->items()) {
                if (a.is_string()) out.push_back(text(a.as_string()));
                else out.push_back({Line::Kind::Object, with_re(a), a.dump()});
            }
        crash = false;
        if (const Json* a = r.find("answer")) {
            Json line = Json::object({{"type", "answer"}, {"re", Json(re)}, {"payload", *a}});
            for (const char* k : {"replaces", "to", "itemsTo", "used"})
                if (const Json* v = r.find(k)) line.set(k, *v);
            out.push_back({Line::Kind::Object, line, line.dump()});
        } else if (r.has("quiet")) {
            Json line = Json::object({{"type", "quiet"}, {"re", Json(re)}});
            if (const Json* u = r.find("used")) line.set("used", *u);
            out.push_back({Line::Kind::Object, line, line.dump()});
        } else if (const Json* e = r.find("error")) {
            Json line = Json::object({{"type", "error"}, {"re", Json(re)}, {"message", *e}});
            if (const Json* u = r.find("used")) line.set("used", *u);
            out.push_back({Line::Kind::Object, line, line.dump()});
        } else if (const Json* j = r.find("junk")) {
            out.push_back(text(j->is_string() ? j->as_string() : j->dump()));
        } else if (r.has("overlong")) {
            out.push_back({Line::Kind::Overlong, Json(), ""});
        } else if (const Json* s = r.find("send")) {
            Json line = with_re(*s);
            out.push_back({Line::Kind::Object, line, line.dump()});
        } else if (r.has("crash")) {
            crash = true;
        }
        return out;
    }

    // The process writes a scripted reply for one of its calls.
    void replied(Work& w, const Json& reply) {
        w.reply.reset();
        Proc* p = w.proc;
        if (!p || !p->up) return;
        bool crash = false;
        for (const auto& line : lines_of(reply, w.re, crash)) {
            if (!p->up) return;
            read_line(*p, line);
        }
        // The process exits with status 1; what remains of its group is terminated, as the Rust
        // engine does and claims/a-crash-commits-the-reservation pins (SPEC 3.2 Restart).
        if (crash && p->up) down(*p, true, false);
    }

    // SPEC 3.2: what the engine does with one line of a process's stdout.
    void read_line(Proc& p, const Line& line) {
        p.lines++;
        if (line.kind == Line::Kind::Overlong) {
            // Over 1 MiB: the one running call fails with `output`, else every running call with
            // `crash`; the process is killed and restarted either way.
            Work* only = p.slots.size() == 1 ? p.slots.begin()->second : nullptr;
            if (only && only->state == Work::State::Running) {
                free_slot(p, *only);
                cancel(only->timeout);
                only->state = Work::State::Done;
                commit(*only);
                fail(*only, "output too large", "output");
                close(only->trace);
            }
            down(p, true, false);
            return;
        }
        const Json* type = line.object.is_object() ? line.object.find("type") : nullptr;
        if (line.kind == Line::Kind::Text || !type || !type->is_string()) {
            // Junk: a note, and the call fails if it is the only one holding a slot.
            std::string text = line.text.substr(0, kJunkText);
            note(p.neuron, "junk", Json::object({{"line", Json(p.lines)}, {"text", text}}));
            if (p.slots.size() == 1) {
                Work& only = *p.slots.begin()->second;
                if (only.state == Work::State::Running) {
                    free_slot(p, only);
                    cancel(only.timeout);
                    cancel(only.reply);
                    only.state = Work::State::Done;
                    commit(only);
                    fail(only, "junk on stdout: " + text, "junk");  // as the Rust engine writes it
                    close(only.trace);
                    dispatch(p.neuron);
                }
            }
            return;
        }
        // SPEC 3.2 `silence`: while a ping is unanswered, every message (never junk) starts the
        // wait for its pong again.
        if (p.ping_out && net_.neurons[p.neuron].silence) wait_for_pong(p);
        const std::string& t = type->as_string();
        const Json& m = line.object;
        if (t == "error" && !m.has("re")) {
            down(p, true, false);  // the process itself failed
            return;
        }
        if (t != "answer" && t != "quiet" && t != "error") return;  // pong, or a type the engine does not know
        const Json* re = m.find("re");
        if (!re || !re->is_integer()) return;
        auto it = p.slots.find(re->as_int());
        if (it == p.slots.end()) return;  // an re that is finished or unknown: discarded
        Work& w = *it->second;
        free_slot(p, w);
        if (w.state == Work::State::Ending) {
            // The reply for a cancelled call frees its slot and is discarded; what it says it used
            // counts, if the line would have been a reply at all (SPEC 10.4).
            cancel(w.hung);
            cancel(w.reply);
            if (t != "error" || (m.find("message") && m.find("message")->is_string()))
                if (t != "answer" || protocol(w, m).empty()) claim(w, m.find("used"));
            commit(w);
            finish(w);
            dispatch(p.neuron);
            return;
        }
        cancel(w.timeout);
        cancel(w.reply);
        w.state = Work::State::Done;
        std::string bad = protocol(w, m);
        if (bad.empty()) claim(w, m.find("used"));  // a protocol error commits the reservation (10.4)
        commit(w);
        if (!bad.empty()) {
            fail(w, "protocol: " + bad, "protocol");
        } else if (t == "answer" && net_.neurons[w.neuron].each && !m.find("payload")->is_array()) {
            fail(w, "not an array", "output");  // SPEC 2.4, 6.1
        } else if (t == "answer") {
            const Json* to = m.find("to");
            std::vector<std::string> picked;
            if (to) picked = pick(w, *to);
            std::vector<std::optional<std::vector<std::string>>> items_to;
            if (const Json* it = m.find("itemsTo"))
                for (const auto& e : it->items()) items_to.push_back(e.is_null() ? std::nullopt : std::optional(pick(w, e)));
            reply_answer(w, *m.find("payload"), m.find("replaces"), to ? &picked : nullptr, m.has("itemsTo") ? &items_to : nullptr);
        } else if (t == "quiet") {
            reply_quiet(w);
        } else {
            fail(w, m.find("message")->as_string(), "neuron");
        }
        close(w.trace);
        dispatch(p.neuron);
    }

    // SPEC 3.2: a reply's shape. Empty when it is right, else the cause.
    std::string protocol(const Work& w, const Json& m) {
        const std::string t = m.find("type")->as_string();
        if (t == "error") {
            const Json* msg = m.find("message");
            if (!msg || !msg->is_string()) return "an error without a message";
            return "";
        }
        if (t != "answer") return "";
        if (!m.has("payload")) return "an answer without payload";
        if (const Json* r = m.find("replaces")) {
            if (!r->is_null() && !r->is_string()) return "replaces is neither a string nor null";
            if (r->is_string() && r->as_string().size() > 256) return "replaces is over 256 bytes";
        }
        auto check_to = [&](const Json& to, const std::string& what) -> std::string {
            if (!to.is_array()) return what + " is not an array";
            for (const auto& id : to.items()) {
                if (!id.is_string()) return what + " holds something that is not an id";
                bool linked = false;
                for (size_t n : net_.neurons[w.neuron].out) linked |= names(n, id.as_string());
                if (!linked) return what + " names " + id.as_string() + ", which is not an outgoing link";
            }
            return "";
        };
        if (const Json* to = m.find("to"))
            if (auto bad = check_to(*to, "to"); !bad.empty()) return bad;
        if (const Json* it = m.find("itemsTo")) {
            // SPEC 3.2: one entry per item, each a `to` or null.
            if (!net_.neurons[w.neuron].each) return "itemsTo on a neuron without each";
            if (!it->is_array()) return "itemsTo is not an array";
            const Json& p = *m.find("payload");
            if (p.is_array() && it->items().size() != p.items().size()) return "itemsTo's length is not the payload's";
            for (const auto& e : it->items())
                if (!e.is_null())
                    if (auto bad = check_to(e, "an itemsTo entry"); !bad.empty()) return bad;
        }
        return "";
    }

    // A `to`: the forward lists them in link order, each once; a counted entry's id names every
    // copy of it the neuron links to (SPEC 2.11).
    std::vector<std::string> pick(const Work& w, const Json& ids) {
        std::vector<std::string> picked;
        for (size_t n : net_.neurons[w.neuron].out)
            for (const auto& id : ids.items())
                if (names(n, id.as_string())) {
                    picked.push_back(net_.neurons[n].id);
                    break;
                }
        return picked;
    }

    void free_slot(Proc& p, Work& w) { p.slots.erase(w.re); }

    // A reply's `to` names neuron n by its id, or by the counted entry it is a copy of (SPEC 2.11).
    bool names(size_t n, const std::string& id) const { return net_.neurons[n].id == id || net_.neurons[n].copy_of == id; }

    // The process is down (SPEC 3.2 Restart): it exited (`alive` false), or it is still there and
    // the engine kills it: it closed stdout, said error without re, wrote a line over 1 MiB, hung,
    // or failed its start. Every running call fails; what remains of the group is killed.
    void down(Proc& p, bool alive, bool hang) {
        if (!p.up) return;
        p.up = false;
        for (auto* k : {&p.ready_wake, &p.end_wake, &p.tick, &p.pong, &p.ping_hang, &p.start_hang}) cancel(*k);
        size_t n = p.neuron;
        Serve& s = serves_[n];
        auto slots = p.slots;
        p.slots.clear();
        // Each call's trace is closed after the notes of the group (6.2 rule 8: its finished
        // follows the last event its work caused).
        std::vector<Work*> over;
        for (auto& [re, w] : slots) {
            cancel(w->timeout);
            cancel(w->reply);
            cancel(w->hung);
            if (w->state == Work::State::Running) {
                commit(*w);
                fail(*w, "process failed", "crash");
            } else {
                commit(*w);  // a cancelled call is never failed: its slot is free now
            }
            w->state = Work::State::Done;
            over.push_back(w);
        }
        // The group: SIGTERM if it has a live member, SIGKILL 2000 ms later if one remains.
        bool leaves = flag(p.start, "leaves");
        if (alive || leaves) {
            note(n, "term");
            if (leaves || (alive && flag(p.start, "ignoreTerm"))) {
                c_.graces++;
                schedule(c_.now + kKillGrace, [this, n] {
                    note(n, "kill");
                    c_.graces--;
                });
            }
        }
        for (Work* w : over) close(w->trace);
        // A start fails if it never got to ready, lived less than 1000 ms, or was killed as hung.
        bool failed_start = hang || !p.ready || c_.now - p.ready_at < kProven;
        s.failed_starts = failed_start ? s.failed_starts + 1 : 0;
        if (s.failed_starts >= kFailedStarts) {
            s.failed = true;
            auto queue = s.queue;
            s.queue.clear();
            for (Work* w : queue) {
                error(*w, "neuron failed to start", "start");
                finish(*w);
            }
            return;
        }
        int64_t delay = std::min<int64_t>(int64_t(100) << s.failed_starts, 5000);
        s.restart = schedule(c_.now + delay, [this, n] { restart(n); });
    }

    void restart(size_t n) {
        Serve& s = serves_[n];
        s.restart.reset();
        // SPEC 6.2 rule 6: a restart that falls due when only a kill grace keeps the run open is not made.
        if (!work_left()) return;
        Proc& p = new_proc(n);
        note(n, "restart");
        Proc* pp = &p;
        const Json* r = p.start.find("ready");
        if (r && r->is_bool() && !r->as_bool()) {
            p.start_hang = schedule(c_.now + silence(n), [this, pp] { down(*pp, true, false); });
            return;
        }
        int64_t after = r && r->is_integer() ? r->as_int() : 0;
        if (after > silence(n)) {
            p.start_hang = schedule(c_.now + silence(n), [this, pp] { down(*pp, true, false); });
            return;
        }
        p.ready_wake = schedule(c_.now + after, [this, pp] {
            pp->ready_wake.reset();
            auto m = read_ready(pp->start);
            if (!m) {
                down(*pp, true, false);  // a bad ready at a restart is a failed start, not a refusal
                return;
            }
            pp->max_inflight = *m;
            became_ready(*pp, c_.now);
        });
    }
};

}  // namespace

std::vector<Json> run_virtual(const Network& net, const std::vector<Injection>& inputs, Script script, const Sink& sink, RunOptions options) {
    // Every reply a program can give (CONFORMANCE 5.2); the rest belong to later work.
    static const std::set<std::string> level0 = {"answer", "quiet", "error", "junk", "crash", "hang", "overlong", "spawnFails", "used"};
    static const std::set<std::string> level1 = {"answer", "quiet", "error", "junk", "crash", "hang", "overlong", "used",
                                                 "send",   "also",  "replaces", "to", "itemsTo"};
    // An instance path names a neuron inside composed ones: `outer/inner` (CONFORMANCE 5).
    std::function<const Neuron*(const Network&, const std::string&)> find = [&](const Network& in, const std::string& path) -> const Neuron* {
        auto slash = path.find('/');
        auto n = in.index(path.substr(0, slash));
        if (!n) return nullptr;
        if (slash == std::string::npos) return &in.neurons[*n];
        if (in.neurons[*n].kind != Kind::Network) return nullptr;
        // SPEC 2.12: inside a team, a helper by its name on the list.
        if (const auto& team = in.neurons[*n].team) {
            for (const auto& h : team->helpers)
                if (h.id == path.substr(slash + 1)) return &h;
            return nullptr;
        }
        return find(*in.neurons[*n].sub, path.substr(slash + 1));
    };
    for (const auto& [id, prog] : script) {
        const Neuron* n = find(net, id);
        bool serve = n && n->kind == Kind::Serve;
        // CONFORMANCE 5.5: a person answers with a text, with nothing, or never.
        if (n && n->kind == Kind::Human) {
            for (const auto& c : prog.calls) {
                const Json& r = c.reply;
                bool ok = r.members().size() == 1 && ((r.find("answer") && r.find("answer")->is_string()) || r.has("quiet") || r.has("hang"));
                if (!ok) throw HarnessFailure("a person replies with text, nothing or never, not " + r.dump());
            }
            continue;
        }
        for (const auto& c : prog.calls)
            for (const auto& [k, v] : c.reply.members()) {
                (void)v;
                if (!(serve ? level1 : level0).count(k)) throw Unsupported("the reply " + k);
            }
    }
    Clock c(std::move(script), sink, options);
    Inst outer(net, c);
    return outer.go(inputs);
}

}  // namespace neuron
