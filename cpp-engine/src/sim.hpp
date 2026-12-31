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
};

// One entry of a scripted program's calls (CONFORMANCE 5.1).
struct ScriptCall {
    std::optional<Json> when;
    bool has_as = false;  // only a shared process's calls carry `as` or `args`
    int64_t after = 0;
    Json reply;
    bool ignore_term = false;
    bool leaves = false;
    bool used = false;
};

using Script = std::map<std::string, std::vector<ScriptCall>>;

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
std::vector<Json> run_virtual(const Network& net, const std::vector<Injection>& inputs, Script script, const Sink& sink);

}  // namespace neuron
