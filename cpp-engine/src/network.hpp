// The network file (SPEC 2), for the kinds and options this engine runs so far.
#pragma once

#include "json.hpp"

#include <map>
#include <memory>
#include <optional>
#include <set>
#include <stdexcept>
#include <string>
#include <variant>
#include <vector>

namespace neuron {

// The file is not a valid network (SPEC 2.7): the engine refuses it.
struct Invalid : std::runtime_error {
    using std::runtime_error::runtime_error;
};

// The file, a fixture or a script uses something this engine does not do yet.
// Never a refusal: a fixture that meets one fails, whatever it expects.
struct Unsupported : std::runtime_error {
    explicit Unsupported(const std::string& what) : std::runtime_error("unsupported: " + what) {}
};

enum class Kind { Source, Run, Serve, Http, Human, Network };

// SPEC 10.1: units to amounts, in the order they were written (a refusal names the first short one).
using Units = std::vector<std::pair<std::string, int64_t>>;

struct Network;

struct Team;

struct Neuron {
    std::string id;
    Kind kind = Kind::Run;
    std::vector<std::string> command;
    int64_t threshold = 1;
    int64_t within = 10000;
    std::optional<int64_t> max_hops;
    int64_t timeout = 30000;
    std::optional<int64_t> silence;  // SPEC 2.4: serve only
    std::vector<size_t> out;  // targets, in link order
    // A shared process (SPEC 2.10): the first entry that names the same `share` file, and this
    // entry's `args`, which ride on its signal lines instead of the command.
    std::optional<size_t> share_lead;
    std::vector<std::string> share_args;
    // SPEC 2.4: the most calls at once of a `run` neuron, and the attempts after the first.
    std::optional<int64_t> max_inflight;
    int64_t retry_times = 0;
    int64_t retry_wait = 0;
    // SPEC 2.11: the entry's `count`, and for a copy the id of the entry it is a copy of.
    std::optional<int64_t> count;
    std::string copy_of;
    // SPEC 11: a call of it may do something in the world. SPEC 5.5: it gathers what its answers bring back.
    bool effect = false;
    bool gather = false;
    bool each = false;  // SPEC 2.4: its answer is an array, each item a forward of its own
    // SPEC 2.4 `may` as it stands after narrowing (a member left out is []), for the fold of 2.7.
    std::map<std::string, std::set<std::string>> may;
    // SPEC 2.6: a network neuron's inside.
    std::shared_ptr<const Network> sub;
    // SPEC 10.1: what one call reserves; 10.4: whether what its program says it used is believed.
    std::optional<Units> cost;
    bool claims = false;
    // SPEC 2.12: a team's approved list; and, in a plan, the helper's name on it, which is the
    // neuron's instance path whatever id the plan gave it.
    std::shared_ptr<const Team> team;
    std::string helper;
};

// SPEC 4.5: the ground. `on` and `add` name the payload fields a deposit reads; `by`, the one
// neuron whose replies deposit.
struct Ground {
    bool deposit = false;
    std::string on, add;
    std::optional<std::string> by;
    double evaporate = 0;
    bool select = false;
    double base = 1, power = 1;
    uint32_t seed = 0;
};

struct Network {
    std::string name;
    std::vector<Neuron> neurons;
    std::optional<size_t> entry, exit;  // SPEC 2.6: required of a composed file
    std::optional<Units> budget;         // SPEC 10.1: the ceilings of each trace's pool
    std::optional<Ground> ground;        // SPEC 4.5
    std::optional<size_t> index(const std::string& id) const;
};

// SPEC 2.12: the list a team's plans are made of, read before the run, and the most neurons a
// plan may have. Each helper is a neuron named by its name on the list.
struct Team {
    int64_t most = 1;
    std::vector<Neuron> helpers;
};

// A plan the team accepted: the network it runs, as a composed one, and the input of its entry.
struct Plan {
    std::shared_ptr<const Network> net;
    Json input;
};

// Judges a team's input (SPEC 2.12): a plan, or why it is refused, short and plain.
std::variant<Plan, std::string> judge_plan(const Neuron& team, const Json& input);

// Reads and checks a network file. Throws Invalid, Unsupported or ParseError.
Network load_network(const std::string& path);
// `dir` is the directory of the file, against which a neuron file's path is read (SPEC 2.10).
Network check_network(const Json& file, const std::string& dir);

}  // namespace neuron
