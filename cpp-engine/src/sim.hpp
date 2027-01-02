// The virtual run (CONFORMANCE 4): scripted programs on a virtual clock.
#pragma once

#include "json.hpp"
#include "network.hpp"

#include <functional>
#include <map>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

namespace neuron {

struct Injection {
    int64_t at = 0;
    std::string source;
    Json payload;
    std::optional<std::string> replaces;
    std::optional<Json> budget;  // SPEC 10.2: it may lower the trace's pool
};

// One entry of a scripted program's calls (CONFORMANCE 5.1).
struct ScriptCall {
    std::optional<Json> when;
    bool has_as = false;  // only a shared process's calls carry `as` or `args`
    std::optional<std::string> as;
    std::optional<std::vector<std::string>> args;
    int64_t after = 0;
    Json reply;
    bool ignore_term = false;
    bool leaves = false;
    std::optional<Json> on_cancel;  // level 1: {"after", "reply"}
    bool used = false;
};

// A scripted program (CONFORMANCE 5): its calls, and for a `serve` neuron its starts (5.3).
struct Program {
    std::vector<ScriptCall> calls;
    std::vector<Json> starts;
};

using Script = std::map<std::string, Program>;

// CONFORMANCE 6: a rule of a scripted observer. It fires once, on the first event of the outer
// network (with an id, or `finished`) whose fields include every field of `when` with an equal
// value, and injects `payload` into `source` `after` ms later (SPEC 9).
struct ObserverRule {
    Json when;
    int64_t after = 0;
    std::string source;
    Json payload;
    std::optional<std::string> replaces;
};

struct RunOptions {
    int64_t ping_every = 10000;  // CONFORMANCE 4.4: the engine's idle ping interval
    // SPEC 4.5.1, 4.5.2: a carried ground's lines, read with the run's start at wall instant 0,
    // and where the lines the run appends to its journal go.
    std::optional<std::vector<Json>> journal;
    std::vector<Json>* appended = nullptr;
    std::vector<ObserverRule> observer;
    std::vector<std::string>* injected = nullptr;  // the traces that start at an observer's injection
};

// The fixture, not the engine, is at fault (CONFORMANCE 5.1: a call no entry matches).
struct HarnessFailure : std::runtime_error {
    using std::runtime_error::runtime_error;
};

// The engine refuses to start (CONFORMANCE 4.3).
struct Refused : std::runtime_error {
    using std::runtime_error::runtime_error;
};

// The live stream (SPEC 9.1): the consumer gets a copy of each event and may change it or throw.
using Sink = std::function<void(Json&)>;

// Runs the network on the virtual clock and returns its events (SPEC 7.2), notes and
// finished events included. Throws Refused, HarnessFailure or Unsupported.
std::vector<Json> run_virtual(const Network& net, const std::vector<Injection>& inputs, Script script, const Sink& sink,
                              RunOptions options = {});

}  // namespace neuron
