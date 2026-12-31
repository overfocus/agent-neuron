// The virtual run. Written from SPEC sections 4 to 7 and CONFORMANCE 4 and 5; the comments
// name the rule each step follows.
#include "sim.hpp"

#include <algorithm>
#include <deque>
#include <memory>
#include <set>

namespace neuron {
namespace {

constexpr int64_t kKillGrace = 2000;  // SPEC 3.1: SIGKILL 2 seconds after SIGTERM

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

struct Work {
    enum class State { Held, Running, Ending, Done };
    uint64_t seq = 0;  // creation order: SPEC 6.2 rule 2(a)
    size_t neuron = 0;
    State state = State::Held;
    SigP input;                 // a held input, or the input a call answers (for a threshold call, the one that crossed)
    std::vector<SigP> inputs;   // every input of a call, in arrival order
    std::string trace;
    std::optional<WakeKey> within, reply, timeout, kill;
    const ScriptCall* entry = nullptr;
    bool alive = false;  // the program's process
    bool left = false;   // a member it left in its group (CONFORMANCE 5.4, `leaves`)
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

class Run {
public:
    Run(const Network& net, Script script, const Sink& sink) : net_(net), script_(std::move(script)), sink_(sink) {}

    std::vector<Json> go(const std::vector<Injection>& inputs) {
        // SPEC 4.1 and 4.3: an injection the engine refuses to the producer refuses the run.
        for (const auto& in : inputs) {
            auto i = net_.index(in.source);
            if (!i || net_.neurons[*i].kind != Kind::Source) throw Refused("no source " + in.source);
            if (in.replaces && in.replaces->size() > 256) throw Refused("a replaces key over 256 bytes");
            if (in.at < 0) throw Refused("an injection before the start");
        }
        // CONFORMANCE 4.1: injections are set first, in the order listed.
        for (const auto& in : inputs) {
            Injection copy = in;
            schedule(in.at, [this, copy] { inject(copy); });
        }
        size_t steps = 0;
        while (!wakes_.empty()) {
            auto it = wakes_.begin();
            now_ = it->first.first;
            auto fn = std::move(it->second);
            wakes_.erase(it);
            fn();
            if (++steps > 10'000'000) throw std::runtime_error("the run does not end");
        }
        return std::move(events_);
    }

private:
    const Network& net_;
    Script script_;
    const Sink& sink_;
    int64_t now_ = 0;
    uint64_t order_ = 0;
    uint64_t ids_ = 0;
    std::map<WakeKey, std::function<void()>> wakes_;
    std::deque<Work> works_;  // stable addresses, creation order
    std::map<std::pair<size_t, std::string>, std::vector<Work*>> groups_;  // threshold holds by (neuron, trace)
    std::map<std::string, int> open_;  // unfinished work by trace (SPEC 7.2 `finished`)
    std::set<std::string> finished_;
    std::vector<Json> events_;

    // ---- the clock -----------------------------------------------------------

    WakeKey schedule(int64_t due, std::function<void()> fn) {
        WakeKey k{due, order_++};
        wakes_.emplace(k, std::move(fn));
        return k;
    }

    void cancel(std::optional<WakeKey>& k) {
        if (k) wakes_.erase(*k);
        k.reset();
    }

    // ---- events --------------------------------------------------------------

    void emit(Json ev) {
        events_.push_back(ev);
        // SPEC 9.1: the stream gets its own copy and fails open.
        Json copy = ev;
        try {
            sink_(copy);
        } catch (...) {
        }
    }

    std::string new_id() { return "s" + std::to_string(++ids_); }

    // The signal's fields (SPEC 7.2), for any event that describes a signal.
    Json fields(const char* type, const Sig& s, bool with_key) {
        Json e = Json::object({{"type", type}, {"t", Json(now_)}, {"id", s.id}, {"from", s.from}, {"to", strings(s.to)}, {"trace", s.trace}});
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

    void error(const Work& w, const std::string& message, const char* code) {
        Json e = fields("error", *w.input, false);
        e.set("neuron", net_.neurons[w.neuron].id);
        e.set("message", message);
        e.set("code", code);
        emit(std::move(e));
    }

    void note(size_t neuron, const char* what) {
        emit(Json::object({{"type", "note"}, {"t", Json(now_)}, {"neuron", net_.neurons[neuron].id}, {"what", what}}));
    }

    // ---- traces --------------------------------------------------------------

    void open(const std::string& trace) { open_[trace]++; }

    // SPEC 7.2 and 6.2 rule 8: a trace is finished when its last unfinished work is over.
    void close(const std::string& trace) {
        if (--open_[trace] > 0 || finished_.count(trace)) return;
        finished_.insert(trace);
        emit(Json::object({{"type", "finished"}, {"t", Json(now_)}, {"trace", trace}, {"status", "done"}}));
    }

    // ---- routing (SPEC 4) ----------------------------------------------------

    std::vector<std::string> targets(size_t n) {
        std::vector<std::string> to;
        for (size_t t : net_.neurons[n].out) to.push_back(net_.neurons[t].id);
        return to;
    }

    void inject(const Injection& in) {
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
        send(s);
    }

    // A signal is reported, then the drops of the work it made stale, then each delivery (SPEC 6.2 rule 2).
    void send(const SigP& s) {
        open(s->trace);  // a signal still being delivered keeps its trace open
        emit(fields("signal", *s, true));
        if (s->key) {
            // SPEC 5.4: every older signal of the same (sender, key) is stale, wherever it went (the cut).
            std::vector<std::string> closing;
            for (auto& w : works_) {
                if (w.state != Work::State::Held && w.state != Work::State::Running) continue;
                bool stale = false;
                for (const auto& in : w.inputs)
                    if (in.get() != s.get() && in->from == s->from && in->key == s->key) stale = true;
                if (stale) make_stale(w, closing);
            }
            // Rule 8: a trace these drops leave empty finishes after the last of them and their notes.
            for (const auto& t : closing) close(t);
        }
        for (const auto& name : s->to) deliver(s, *net_.index(name));
        close(s->trace);
    }

    void make_stale(Work& w, std::vector<std::string>& closing) {
        if (w.state == Work::State::Held) {
            drop(*w.input, w.neuron, "replaced", "waiting");
            unhold(w);
            w.state = Work::State::Done;
            closing.push_back(w.trace);
            return;
        }
        // Running: one drop, for the input the call answers, then the cancel (SPEC 5.4, 6.3).
        drop(*w.input, w.neuron, "replaced", "running");
        note(w.neuron, "cancel");
        if (terminate(w)) {
            w.state = Work::State::Done;
            closing.push_back(w.trace);
        } else {
            w.state = Work::State::Ending;
        }
    }

    // SPEC 3.1: SIGTERM to the group, SIGKILL 2 seconds later if anything remains.
    // True when the group is gone at once.
    bool terminate(Work& w) {
        cancel(w.timeout);
        note(w.neuron, "term");  // the process is alive: the call was running
        if (w.entry->ignore_term) {
            // It goes on, and may still end by itself during the grace; its output is discarded.
        } else {
            w.alive = false;
            cancel(w.reply);
            if (w.entry->leaves) w.left = true;
        }
        if (w.alive || w.left) {
            Work* p = &w;
            w.kill = schedule(now_ + kKillGrace, [this, p] { killed(*p); });
            return false;
        }
        return true;
    }

    void killed(Work& w) {
        w.kill.reset();
        note(w.neuron, "kill");
        w.alive = false;
        w.left = false;
        cancel(w.reply);
        w.state = Work::State::Done;
        close(w.trace);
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
        auto& g = groups_[{w.neuron, w.trace}];
        std::erase(g, &w);
    }

    // SPEC 5.1: the hops check, then the threshold's hold, then the call.
    void deliver(const SigP& s, size_t n) {
        const Neuron& N = net_.neurons[n];
        if (N.max_hops && s->hops > *N.max_hops) {
            drop(*s, n, "hops", nullptr);  // SPEC 5.3
            return;
        }
        if (N.threshold <= 1) {
            start(make_work(n, s, Work::State::Running));
            return;
        }
        // SPEC 5.2: grouped by (neuron, trace); a sender counts once.
        auto& g = groups_[{n, s->trace}];
        auto same = std::find_if(g.begin(), g.end(), [&](Work* h) { return h->input->from == s->from; });
        if (same != g.end()) {
            Work* old = *same;
            drop(*old->input, n, "replaced", "waiting");
            unhold(*old);
            old->state = Work::State::Done;
            close(old->trace);  // the signal being delivered keeps the trace open
        }
        Work& held = make_work(n, s, Work::State::Held);
        Work* hp = &held;
        held.within = schedule(now_ + N.within, [this, hp] { expire(*hp); });
        g.push_back(hp);
        if (static_cast<int64_t>(g.size()) < N.threshold) return;

        std::vector<Work*> crossing = g;
        Work& call = make_work(n, s, Work::State::Running);
        call.inputs.clear();
        for (Work* h : crossing) {
            call.inputs.push_back(h->input);
            unhold(*h);
            h->state = Work::State::Done;
            close(h->trace);
        }
        start(call);
    }

    void expire(Work& w) {
        w.within.reset();
        drop(*w.input, w.neuron, "expired", nullptr);
        unhold(w);
        w.state = Work::State::Done;
        close(w.trace);
    }

    // ---- a call (SPEC 3.1, CONFORMANCE 5) --------------------------------------

    Json input_value(const Work& w) {
        if (net_.neurons[w.neuron].threshold <= 1) return *w.input->payload;
        Json all = Json::array();
        for (const auto& in : w.inputs) all.push(*in->payload);
        return Json::object({{"payload", *w.input->payload}, {"inputs", all}});
    }

    const ScriptCall& script_entry(const Work& w, const Json& value) {
        const std::string& id = net_.neurons[w.neuron].id;
        auto it = script_.find(id);
        if (it != script_.end())
            for (auto& c : it->second)
                if (!c.used && !c.has_as && (!c.when || *c.when == value)) {
                    c.used = true;
                    return c;
                }
        throw HarnessFailure("no script entry for a call of " + id + " with the input " + value.dump());
    }

    void start(Work& w) {
        const ScriptCall& c = script_entry(w, input_value(w));
        w.entry = &c;
        const Json& r = c.reply;
        if (r.has("spawnFails")) {
            // The start fails at once: Appendix C's `exit 127`.
            error(w, "exit 127: ", "exit");
            w.state = Work::State::Done;
            close(w.trace);
            return;
        }
        w.alive = true;
        Work* p = &w;
        // CONFORMANCE 4.1: the program's wake-up is set before the timeout, so a reply at the
        // instant of the timeout wins (SPEC 6.2 rule 7).
        if (!r.has("hang")) w.reply = schedule(now_ + c.after, [this, p] { ended(*p); });
        int64_t limit = net_.neurons[w.neuron].timeout;
        w.timeout = schedule(now_ + limit, [this, p, limit] { timed_out(*p, limit); });
    }

    // The process ended by itself.
    void ended(Work& w) {
        w.reply.reset();
        w.alive = false;
        if (w.state == Work::State::Ending) {
            // A cut or timed-out call whose program ignored SIGTERM: later output is discarded.
            if (!w.left) {
                cancel(w.kill);
                w.state = Work::State::Done;
                close(w.trace);
            }
            return;
        }
        cancel(w.timeout);
        // The call is over from here: its own forward must not find it running (SPEC 5.4,
        // finished work is unaffected). The trace stays open until the forward is delivered.
        w.state = Work::State::Done;
        const Json& r = w.entry->reply;
        const Neuron& N = net_.neurons[w.neuron];
        if (const Json* a = r.find("answer")) {
            auto ans = std::make_shared<Sig>();
            ans->id = new_id();
            ans->type = "answer";
            ans->from = N.id;
            ans->to = {w.input->from};
            ans->trace = w.trace;
            ans->reply_to = w.input->id;
            ans->hops = w.input->hops + 1;
            ans->payload = *a;
            emit(fields("answer", *ans, false));
            if (!N.out.empty()) {
                // SPEC 4.4: the forward, with the inherited key.
                auto fwd = std::make_shared<Sig>();
                fwd->id = new_id();
                fwd->type = "signal";
                fwd->from = N.id;
                fwd->to = targets(w.neuron);
                fwd->trace = w.trace;
                fwd->cause = ans->id;
                fwd->hops = ans->hops + 1;
                fwd->key = w.input->key;
                fwd->payload = *a;
                send(fwd);
            }
        } else if (r.has("quiet")) {
            Sig q;
            q.id = new_id();
            q.from = N.id;
            q.to = {w.input->from};
            q.trace = w.trace;
            q.reply_to = w.input->id;
            q.hops = w.input->hops + 1;
            emit(fields("quiet", q, false));
        } else if (const Json* e = r.find("error")) {
            error(w, "exit 1: " + (e->is_string() ? e->as_string() : std::string()), "exit");
        } else if (r.has("junk")) {
            error(w, "not JSON", "junk");
        } else if (const Json* c = r.find("crash")) {
            std::string name = c->is_string() ? c->as_string() : "SIGKILL";
            error(w, "signal " + name + ": ", "exit");
        } else if (r.has("overlong")) {
            // SPEC 6.1: the group is killed at once; the note follows `finished` (6.2 rule 8).
            error(w, "output too large", "output");
            close(w.trace);
            note(w.neuron, "kill");
            return;
        }
        close(w.trace);
    }

    void timed_out(Work& w, int64_t limit) {
        w.timeout.reset();
        error(w, "timed out after " + std::to_string(limit) + " ms", "timeout");
        note(w.neuron, "cancel");
        if (terminate(w)) {
            w.state = Work::State::Done;
            close(w.trace);
        } else {
            w.state = Work::State::Ending;
        }
    }
};

}  // namespace

std::vector<Json> run_virtual(const Network& net, const std::vector<Injection>& inputs, Script script, const Sink& sink) {
    // Every reply a level 0 program can give (CONFORMANCE 5.2); the rest belong to later work.
    static const std::set<std::string> level0 = {"answer", "quiet", "error", "junk", "crash", "hang", "overlong", "spawnFails", "used"};
    for (const auto& [id, calls] : script)
        for (const auto& c : calls)
            for (const auto& [k, v] : c.reply.members()) {
                (void)v;
                if (!level0.count(k)) throw Unsupported("the reply " + k);
            }
    return Run(net, std::move(script), sink).go(inputs);
}

}  // namespace neuron
