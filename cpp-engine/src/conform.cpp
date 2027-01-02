// The conformance runner (CONFORMANCE 1 to 8), written from that text.
#include "conform.hpp"

#include "network.hpp"
#include "sim.hpp"

#include <algorithm>
#include <filesystem>
#include <iostream>
#include <map>
#include <set>

namespace fs = std::filesystem;

namespace neuron {
namespace {

struct Outcome {
    enum class Status { Pass, Fail, Pending } status = Status::Pass;
    std::string detail;     // the first difference, or the pending reason
    bool unsupported = false;
};

Outcome fail(std::string why) { return {Outcome::Status::Fail, std::move(why), false}; }

const std::set<std::string> kFixtureFields = {"fixture",  "description", "network", "notes",  "finished", "streamFails", "pending", "pingEvery",
                                              "refuses",  "inputs",      "script",  "observer", "expect", "expectWithout", "independent",
                                              "journal",  "expectJournal"};
const std::set<std::string> kLaterFixtureFields = {};

bool flag(const Json& fx, const char* name) {
    const Json* v = fx.find(name);
    return v && v->is_bool() && v->as_bool();
}

std::vector<Injection> read_inputs(const Json& list) {
    if (!list.is_array()) throw HarnessFailure("inputs must be an array");
    std::vector<Injection> out;
    for (const auto& i : list.items()) {
        const Json* at = i.find("at");
        const Json* source = i.find("source");
        const Json* payload = i.find("payload");
        if (!at || !at->is_integer() || !source || !source->is_string() || !payload) throw HarnessFailure("an input needs at, source and payload");
        Injection in;
        in.at = at->as_int();
        in.source = source->as_string();
        in.payload = *payload;
        if (const Json* r = i.find("replaces")) {
            if (!r->is_string()) throw HarnessFailure("an input's replaces must be a string");
            in.replaces = r->as_string();
        }
        if (const Json* b = i.find("budget")) in.budget = *b;
        out.push_back(std::move(in));
    }
    return out;
}

// CONFORMANCE 6: {"when": {...}, "inject": {"after", "source", "payload", "replaces"?}}.
std::vector<ObserverRule> read_observer(const Json* o) {
    std::vector<ObserverRule> out;
    if (!o) return out;
    if (!o->is_array()) throw HarnessFailure("observer must be a list of rules");
    for (const auto& r : o->items()) {
        const Json* when = r.is_object() ? r.find("when") : nullptr;
        const Json* inj = r.is_object() ? r.find("inject") : nullptr;
        if (!when || !when->is_object() || !inj || !inj->is_object()) throw HarnessFailure("an observer rule needs when and inject");
        const Json *after = inj->find("after"), *source = inj->find("source"), *payload = inj->find("payload");
        if (!after || !after->is_integer() || after->as_number() < 0 || !source || !source->is_string() || !payload)
            throw HarnessFailure("an observer's inject needs after, source and payload");
        ObserverRule rule;
        rule.when = *when;
        rule.after = after->as_int();
        rule.source = source->as_string();
        rule.payload = *payload;
        if (const Json* k = inj->find("replaces")) {
            if (!k->is_string()) throw HarnessFailure("an observer's replaces must be a string");
            rule.replaces = k->as_string();
        }
        out.push_back(std::move(rule));
    }
    return out;
}

void normalise(std::vector<Json>& events);

// Two runs' events, each normalised on its own (CONFORMANCE 3.2), the same exactly: empty, or
// what differs.
std::string same_runs(std::vector<Json> a, std::vector<Json> b) {
    normalise(a);
    normalise(b);
    if (a.size() != b.size()) return std::to_string(a.size()) + " events against " + std::to_string(b.size());
    for (size_t i = 0; i < a.size(); i++)
        if (!(a[i] == b[i])) return "event " + std::to_string(i + 1) + ": " + a[i].dump() + " against " + b[i].dump();
    return "";
}

std::vector<Json> without_notes(const std::vector<Json>& events) {
    std::vector<Json> out;
    for (const auto& e : events) {
        const Json* t = e.find("type");
        if (!(t && t->is_string() && t->as_string() == "note")) out.push_back(e);
    }
    return out;
}

Script read_script(const Json* s) {
    Script out;
    if (!s) return out;
    if (!s->is_object()) throw HarnessFailure("script must be an object");
    for (const auto& [path, prog] : s->members()) {
        auto& program = out[path];
        auto& calls = program.calls;
        if (const Json* st = prog.find("starts")) {
            if (!st->is_array()) throw HarnessFailure("starts must be an array");
            for (const auto& one : st->items()) {
                if (!one.is_object()) throw HarnessFailure("a start must be an object");
                program.starts.push_back(one);
            }
        }
        if (const Json* cs = prog.find("calls")) {
            for (const auto& c : cs->items()) {
                ScriptCall sc;
                if (const Json* w = c.find("when")) sc.when = *w;
                sc.has_as = c.has("as") || c.has("args");
                if (const Json* as = c.find("as"); as && as->is_string()) sc.as = as->as_string();
                if (const Json* args = c.find("args"); args && args->is_array()) {
                    std::vector<std::string> v;
                    for (const auto& a : args->items())
                        if (a.is_string()) v.push_back(a.as_string());
                    sc.args = v;
                }
                if (const Json* a = c.find("after")) sc.after = a->as_int();
                if (const Json* r = c.find("reply")) sc.reply = *r;
                if (!sc.reply.is_object()) throw HarnessFailure("a call entry needs a reply object");
                sc.ignore_term = flag(c, "ignoreTerm");
                sc.leaves = flag(c, "leaves");
                if (const Json* oc = c.find("onCancel")) sc.on_cancel = *oc;
                calls.push_back(std::move(sc));
            }
        }
    }
    return out;
}

// CONFORMANCE 3.2: ids become #1, #2, ... by first appearance.
void normalise(std::vector<Json>& events) {
    std::map<std::string, std::string> seen;
    for (auto& e : events)
        for (const char* f : {"id", "trace", "replyTo", "cause", "trigger"}) {
            const Json* v = e.find(f);
            if (!v || !v->is_string()) continue;
            auto [it, fresh] = seen.try_emplace(v->as_string(), "#" + std::to_string(seen.size() + 1));
            (void)fresh;
            e.set(f, it->second);
        }
}

// CONFORMANCE 3.3 and 3.4. Empty when equal, else what differs.
std::string differ(const Json& want, const Json& got) {
    if (!want.is_object() || !got.is_object()) return want == got ? "" : "not the same value";
    std::string type = want.find("type") && want.find("type")->is_string() ? want.find("type")->as_string() : "";
    bool prefix = type == "error" || type == "unknown";
    for (const auto& [k, v] : want.members()) {
        const Json* g = got.find(k);
        if (k == "via" && !g && v == Json("emit")) continue;
        if (!g) return "missing " + k;
        if (prefix && k == "message" && v.is_string() && g->is_string()) {
            if (g->as_string().rfind(v.as_string(), 0) != 0) return "message " + quote(g->as_string()) + " does not start with " + quote(v.as_string());
            continue;
        }
        if (!(v == *g)) return k + " is " + g->dump() + ", expected " + v.dump();
    }
    for (const auto& [k, v] : got.members()) {
        if (want.has(k)) continue;
        if (k == "via" && v == Json("emit")) continue;
        return "an extra field " + k;
    }
    return "";
}

Outcome compare(const Json& expect, std::vector<Json> got, bool notes, bool finished) {
    std::erase_if(got, [&](const Json& e) {
        const Json* t = e.find("type");
        std::string type = t && t->is_string() ? t->as_string() : "";
        return (type == "note" && !notes) || (type == "finished" && !finished);
    });
    normalise(got);
    std::vector<Json> want = expect.items();
    std::erase_if(want, [&](const Json& e) {
        const Json* t = e.find("type");
        std::string type = t && t->is_string() ? t->as_string() : "";
        return (type == "note" && !notes) || (type == "finished" && !finished);
    });
    for (size_t i = 0; i < std::max(want.size(), got.size()); i++) {
        if (i >= got.size()) return fail("event " + std::to_string(i + 1) + " is missing: expected " + want[i].dump());
        if (i >= want.size()) return fail("event " + std::to_string(i + 1) + " is extra: " + got[i].dump());
        std::string d = differ(want[i], got[i]);
        if (!d.empty()) return fail("event " + std::to_string(i + 1) + ": " + d + "\nexpected " + want[i].dump() + "\nactual   " + got[i].dump());
    }
    return {};
}

Outcome run_fixture(const fs::path& dir) {
    Json fx;
    try {
        fx = parse_file((dir / "fixture.json").string());
    } catch (const std::exception& e) {
        return fail(std::string("fixture.json: ") + e.what());
    }
    if (!fx.is_object()) return fail("fixture.json is not an object");
    for (const auto& [k, v] : fx.members()) {
        (void)v;
        if (!kFixtureFields.count(k)) return fail("unknown fixture field " + k);
    }
    if (const Json* p = fx.find("pending")) return {Outcome::Status::Pending, p->is_string() ? p->as_string() : "", false};
    const Json* expect = fx.find("expect");
    if (!expect || !expect->is_array() || !fx.has("inputs")) return fail("a fixture needs inputs and expect");

    bool refuses = flag(fx, "refuses");
    bool stream_fails = flag(fx, "streamFails");
    try {
        for (const auto& k : kLaterFixtureFields)
            if (fx.has(k)) throw Unsupported("the fixture field " + k);
        std::string file = fx.find("network") && fx.find("network")->is_string() ? fx.find("network")->as_string() : "network.json";
        std::vector<Injection> inputs = read_inputs(*fx.find("inputs"));
        std::vector<ObserverRule> rules = read_observer(fx.find("observer"));
        const Json* expect_without = fx.find("expectWithout");
        if (expect_without && !expect_without->is_array()) throw HarnessFailure("expectWithout must be an array");

        // One run, with the observer or without it (CONFORMANCE 6): its events, checked against
        // the live stream, the traces it injected, and the journal lines it appended.
        struct Run {
            std::vector<Json> events, appended;
            std::vector<std::string> injected;
        };
        auto one_run = [&](const Network& net, bool with_observer, Run& run) -> std::optional<Outcome> {
            std::vector<Json> copies;
            Sink sink = [&](Json& e) {
                copies.push_back(e);
                if (e.is_object()) e.set("type", "altered by the stream");
                if (stream_fails) throw std::runtime_error("the stream fails");
            };
            RunOptions options;
            if (const Json* pe = fx.find("pingEvery")) options.ping_every = pe->as_int();
            // CONFORMANCE 2: `journal` is the carried ground; `expectJournal` needs it.
            if (const Json* j = fx.find("journal")) {
                if (!j->is_array()) throw HarnessFailure("journal must be an array");
                options.journal = j->items();
            }
            if (fx.has("expectJournal") && !fx.has("journal")) throw HarnessFailure("expectJournal needs journal");
            options.appended = &run.appended;
            if (with_observer) options.observer = rules;
            options.injected = &run.injected;
            run.events = run_virtual(net, inputs, read_script(fx.find("script")), sink, options);
            if (copies.size() != run.events.size())
                return fail("the live stream had " + std::to_string(copies.size()) + " events, the run " + std::to_string(run.events.size()));
            for (size_t i = 0; i < run.events.size(); i++)
                if (!(copies[i] == run.events[i])) return fail("live stream event " + std::to_string(i + 1) + " differs: " + copies[i].dump());
            return std::nullopt;
        };

        std::vector<Json> events, appended;
        std::optional<Network> loaded;
        std::vector<std::string> injected;
        try {
            Network net = load_network((dir / file).string());
            // CONFORMANCE 3.6: the consumer keeps a copy, then alters what it was given.
            Run first;
            if (auto bad = one_run(net, true, first)) return *bad;
            events = std::move(first.events);
            appended = std::move(first.appended);
            injected = std::move(first.injected);
            loaded = std::move(net);
        } catch (const Invalid& e) {
            if (refuses) return {};
            return fail(std::string("the engine refused to start: ") + e.what());
        } catch (const Refused& e) {
            if (refuses) return {};
            return fail(std::string("the engine refused to start: ") + e.what());
        }
        if (refuses) return fail("the engine started; it must refuse");
        Outcome o = compare(*expect, events, flag(fx, "notes"), flag(fx, "finished"));
        if (o.status != Outcome::Status::Pass) return o;
        // The lines the run appended, in order, each whole (SPEC 4.5.2).
        if (const Json* ej = fx.find("expectJournal")) {
            if (!ej->is_array()) throw HarnessFailure("expectJournal must be an array");
            const auto& want = ej->items();
            for (size_t i = 0; i < std::max(want.size(), appended.size()); i++) {
                if (i >= appended.size()) return fail("journal line " + std::to_string(i + 1) + " is missing: expected " + want[i].dump());
                if (i >= want.size()) return fail("journal line " + std::to_string(i + 1) + " is extra: " + appended[i].dump());
                if (!(want[i] == appended[i])) return fail("journal line " + std::to_string(i + 1) + " is " + appended[i].dump() + ", expected " + want[i].dump());
            }
        }
        // CONFORMANCE 6: the run without the observer, when it has rules or the fixture pins
        // a list for that run.
        if (!fx.has("observer") && !expect_without) return o;
        Run second;
        try {
            if (auto bad = one_run(*loaded, false, second)) return fail("the run without the observer: " + bad->detail);
        } catch (const Refused& e) {
            return fail(std::string("the run without the observer was refused: ") + e.what());
        }
        // Which list belongs to which run: expectWithout when there is one; expect only for an
        // observer with no rules; otherwise the two checks below alone.
        if (expect_without || rules.empty()) {
            Outcome w = compare(expect_without ? *expect_without : *expect, second.events, flag(fx, "notes"), flag(fx, "finished"));
            if (w.status != Outcome::Status::Pass) return fail("the run without the observer: " + w.detail);
        }
        if (rules.empty()) return o;
        // The events before the first inject note are identical in both runs (notes left out).
        size_t split = events.size();
        for (size_t i = 0; i < events.size(); i++) {
            const Json* what = events[i].find("what");
            if (what && what->is_string() && what->as_string() == "inject") {
                split = i;
                break;
            }
        }
        std::vector<Json> head(events.begin(), events.begin() + static_cast<long>(split));
        std::vector<Json> other(second.events.begin(), second.events.begin() + static_cast<long>(std::min(split, second.events.size())));
        if (auto d = same_runs(without_notes(head), without_notes(other)); !d.empty())
            return fail("the runs differ before the first inject note: " + d);
        if (!flag(fx, "independent") && !injected.empty()) return o;
        // Removing the events of the injected traces leaves exactly the run without the observer.
        std::vector<Json> kept;
        for (const auto& e : without_notes(events)) {
            const Json* t = e.find("trace");
            if (t && t->is_string() && std::find(injected.begin(), injected.end(), t->as_string()) != injected.end()) continue;
            kept.push_back(e);
        }
        if (auto d = same_runs(kept, without_notes(second.events)); !d.empty())
            return fail((injected.empty() ? "the runs differ although nothing was injected: " : "the injected traces do not add only their own: ") + d);
        return o;
    } catch (const Unsupported& e) {
        Outcome o = fail(e.what());
        o.unsupported = true;
        return o;
    } catch (const HarnessFailure& e) {
        return fail(std::string("harness failure: ") + e.what());
    } catch (const std::exception& e) {
        return fail(std::string("engine failure: ") + e.what());
    }
}

// CONFORMANCE 1: the order is by path, component by component.
bool by_path(const std::string& a, const std::string& b) {
    fs::path pa(a), pb(b);
    return std::lexicographical_compare(pa.begin(), pa.end(), pb.begin(), pb.end(),
                                        [](const fs::path& x, const fs::path& y) { return x.string() < y.string(); });
}

}  // namespace

int conform(const std::string& root, const std::optional<std::string>& only, bool allow_unsupported) {
    std::error_code ec;
    if (!fs::is_directory(root, ec)) {
        std::cerr << "conform: " << root << " is not a directory\n";
        return 2;
    }
    std::vector<std::string> names;
    for (auto it = fs::recursive_directory_iterator(root, ec); it != fs::recursive_directory_iterator(); it.increment(ec)) {
        if (ec) break;
        if (it->is_regular_file() && it->path().filename() == "fixture.json")
            names.push_back(fs::relative(it->path().parent_path(), root).generic_string());
    }
    std::sort(names.begin(), names.end(), by_path);
    if (only) std::erase_if(names, [&](const std::string& n) { return n.find(*only) == std::string::npos; });
    if (names.empty()) {
        std::cerr << "conform: no fixture under " << root << "\n";
        return 2;
    }
    int passed = 0, failed = 0, pending = 0;
    std::map<std::string, int> missing;  // unsupported features, for the summary on stderr
    for (const auto& name : names) {
        Outcome o = run_fixture(fs::path(root) / name);
        switch (o.status) {
            case Outcome::Status::Pass:
                passed++;
                std::cout << "pass " << name << "\n";
                break;
            case Outcome::Status::Pending:
                pending++;
                std::cout << "pending " << name << ": " << o.detail << "\n";
                break;
            case Outcome::Status::Fail: {
                failed++;
                if (o.unsupported) missing[o.detail]++;
                std::cout << "fail " << name << "\n";
                size_t start = 0;
                while (start <= o.detail.size()) {
                    size_t end = o.detail.find('\n', start);
                    if (end == std::string::npos) end = o.detail.size();
                    std::cout << "  " << o.detail.substr(start, end - start) << "\n";
                    start = end + 1;
                }
                break;
            }
        }
    }
    std::cout << passed << " passed, " << failed << " failed, " << pending << " pending\n";
    if (!missing.empty()) {
        int n = 0;
        for (const auto& [k, v] : missing) n += v;
        std::vector<std::pair<int, std::string>> by;
        for (const auto& [k, v] : missing) by.emplace_back(v, k);
        std::sort(by.rbegin(), by.rend());
        std::cerr << "of the failures, " << n << " meet a feature this engine does not run yet:\n";
        for (const auto& [v, k] : by) std::cerr << "  " << v << "  " << k << "\n";
    }
    int counted = failed;
    if (allow_unsupported)
        for (const auto& [k, v] : missing) counted -= v;
    return counted ? 1 : 0;
}

}  // namespace neuron
