#include "network.hpp"

#include <algorithm>
#include <filesystem>
#include <functional>
#include <map>
#include <regex>
#include <set>

namespace fs = std::filesystem;

namespace neuron {

std::optional<size_t> Network::index(const std::string& id) const {
    for (size_t i = 0; i < neurons.size(); i++)
        if (neurons[i].id == id) return i;
    return std::nullopt;
}

namespace {

// The highest minor this engine reads (SPEC 2.1.1): 1.1. The number 0 names no minor.
struct Version {
    int major = 0, minor = 0;
    bool any = false;  // the number 0: every field the engine knows
    bool allows(int need_major, int need_minor) const {
        if (any) return true;
        // "1.0" has exactly the fields of "0.17".
        int have = major == 1 ? 17 + minor : minor;
        int need = need_major == 1 ? 17 + need_minor : need_minor;
        return have >= need;
    }
    std::string text() const { return std::to_string(major) + "." + std::to_string(minor); }
};

// `lowest` is the minor a file of this sort arrived at: 0.0 for a network file, 0.6 for a
// neuron's own file (SPEC 2.10).
Version read_version(const Json* v, int lowest, const std::string& what) {
    if (!v) throw Invalid(what + ": version is required");
    if (v->is_number()) {
        if (v->as_number() == 0) return Version{0, 0, true};
        throw Invalid(what + ": version: a number must be 0");
    }
    if (!v->is_string()) throw Invalid(what + ": version must be 0 or a string \"1.N\"");
    static const std::regex shape(R"(^(0|1)\.(0|[1-9][0-9]*)$)");
    std::smatch m;
    const std::string& s = v->as_string();
    if (!std::regex_match(s, m, shape)) throw Invalid(what + ": version \"" + s + "\" is not \"1.N\" or \"0.N\"");
    Version r{std::stoi(m[1]), std::stoi(m[2]), false};
    if (r.major == 0 && r.minor > 17) throw Invalid(what + ": version \"" + s + "\" does not exist: \"0.17\" is followed by \"1.0\"");
    if (r.major == 0 && r.minor < lowest) throw Invalid(what + ": version \"" + s + "\" is older than this kind of file");
    if (r.major == 1 && r.minor > 1) throw Invalid("this engine reads up to version \"1.1\"; the file says \"" + s + "\"");
    return r;
}

void need_minor(const Version& v, int major, int minor, const std::string& field) {
    if (!v.allows(major, minor))
        throw Invalid(field + " needs version \"" + std::to_string(major) + "." + std::to_string(minor) + "\" or later; the file says \"" +
                      v.text() + "\"");
}

// The first `n` characters of a UTF-8 text, never cutting one in two.
std::string utf8_prefix(const std::string& s, size_t n) {
    size_t chars = 0, i = 0;
    for (; i < s.size(); i++) {
        if ((s[i] & 0xC0) != 0x80) {
            if (chars == n) break;
            chars++;
        }
    }
    return s.substr(0, i);
}

bool is_id(const Json& j) {
    static const std::regex id(R"(^[A-Za-z][A-Za-z0-9_-]{0,63}$)");
    return j.is_string() && std::regex_match(j.as_string(), id);
}

// A literal (SPEC 2): the schema catches ${...} and {{...}}.
bool is_literal(const Json& j) {
    if (!j.is_string()) return false;
    const std::string& s = j.as_string();
    return s.find("${") == std::string::npos && s.find("{{") == std::string::npos;
}

int64_t int_in(const Json& j, const std::string& what, int64_t lo, int64_t hi) {
    if (!j.is_integer() || j.as_number() < static_cast<double>(lo) || j.as_number() > static_cast<double>(hi))
        throw Invalid(what + " must be an integer from " + std::to_string(lo) + " to " + std::to_string(hi));
    return j.as_int();
}

void check_at(const Json& at, const std::string& where) {
    if (!at.is_array() || at.items().size() != 3) throw Invalid(where + ": at must be three numbers");
    for (const auto& n : at.items())
        if (!n.is_number() || n.as_number() < -1000000 || n.as_number() > 1000000)
            throw Invalid(where + ": at must be three numbers from -1000000 to 1000000");
}

std::vector<std::string> literals(const Json& v, const std::string& what) {
    if (!v.is_array() || v.items().empty()) throw Invalid(what + " must be a non-empty array of strings");
    std::vector<std::string> out;
    for (const auto& a : v.items()) {
        if (!is_literal(a)) throw Invalid(what + " must hold literal strings");
        out.push_back(a.as_string());
    }
    return out;
}

// SPEC 2.4 `may`: a closed object of four members, each an array of unique literal strings.
void check_may(const Json& may, const std::string& where) {
    static const std::regex host_port(
        R"(^([a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?:([1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5])|(localhost|127\.0\.0\.1):\*)$)");
    if (!may.is_object()) throw Invalid(where + ": may must be an object");
    for (const auto& [k, v] : may.members()) {
        bool address = k == "connect" || k == "listen";
        if (!address && k != "read" && k != "write") throw Invalid(where + ": may has no " + k);
        if (!v.is_array()) throw Invalid(where + ": may." + k + " must be an array");
        std::set<std::string> seen;
        for (const auto& e : v.items()) {
            if (!is_literal(e) || e.as_string().empty()) throw Invalid(where + ": may." + k + " must hold literal strings");
            if (address && !std::regex_match(e.as_string(), host_port)) throw Invalid(where + ": may." + k + ": " + e.as_string() + " is not host:port");
            if (!seen.insert(e.as_string()).second) throw Invalid(where + ": may." + k + " names " + e.as_string() + " twice");
        }
    }
}

// SPEC 10.1: an object of at least one unit, each named like an id (2.2), each amount a whole
// number from 0 to 2^53 - 1.
Units read_units(const Json& v, const std::string& where) {
    if (!v.is_object() || v.members().empty()) throw Invalid(where + " must be an object of at least one unit");
    Units out;
    for (const auto& [unit, amount] : v.members()) {
        if (!is_id(Json(unit))) throw Invalid(where + ": the unit " + unit + " is not a name like an id");
        if (!amount.is_integer() || amount.as_number() < 0 || amount.as_number() > 9007199254740991.0)
            throw Invalid(where + ": " + unit + " must be a whole number from 0 to 2^53 - 1");
        out.emplace_back(unit, amount.as_int());
    }
    return out;
}

// SPEC 4.5 and the schema: {deposit, evaporate, select, base, power, seed}, every field optional.
Ground read_ground(const Json& g) {
    if (!g.is_object()) throw Invalid("ground must be an object");
    Ground out;
    auto number = [](const Json& v, const std::string& what) {
        if (!v.is_number()) throw Invalid("ground: " + what + " must be a number");
        return v.as_number();
    };
    for (const auto& [k, v] : g.members()) {
        if (k == "deposit") {
            if (!v.is_object()) throw Invalid("ground: deposit must be an object {on, add, by}");
            for (const auto& [dk, dv] : v.members()) {
                if (dk != "on" && dk != "add" && dk != "by") throw Invalid("ground: deposit has no " + dk);
                if (!is_id(dv)) throw Invalid("ground: deposit." + dk + " must be a name like an id");
            }
            if (!v.has("on") || !v.has("add")) throw Invalid("ground: a deposit names both payload fields, on and add");
            out.deposit = true;
            out.on = v.find("on")->as_string();
            out.add = v.find("add")->as_string();
            if (const Json* by = v.find("by")) out.by = by->as_string();
        } else if (k == "evaporate") {
            out.evaporate = number(v, "evaporate");
            if (out.evaporate < 0) throw Invalid("ground: evaporate is at least 0");
        } else if (k == "select") {
            if (!(v.is_bool() && v.as_bool())) throw Invalid("ground: select must be true");
            out.select = true;
        } else if (k == "base") {
            out.base = number(v, "base");
            if (out.base < 0) throw Invalid("ground: base is at least 0");
        } else if (k == "power") {
            out.power = number(v, "power");
            if (!(out.power > 0)) throw Invalid("ground: power is above 0");
        } else if (k == "seed") {
            if (!v.is_integer() || v.as_number() < 0) throw Invalid("ground: seed must be an integer of at least 0");
            // The generator keeps one 32-bit state, started at the seed.
            out.seed = static_cast<uint32_t>(static_cast<uint64_t>(v.as_number()) & 0xFFFFFFFFu);
        } else {
            throw Invalid("ground has no " + k);
        }
    }
    return out;
}

// Where a neuron's fields are written (SPEC 2.10): inline in the network, in the neuron's own
// file, or on the entry that names that file.
enum class Side { Inline, File, Entry };

struct Fields {
    std::set<std::string> allowed;      // read here
    std::set<std::string> later;        // valid here, not run by this engine yet
    std::set<std::string> wrong;        // an error here, whatever the engine runs (2.10)
};

const std::set<std::string> kKinds = {"source", "run", "serve", "http", "human", "network", "neuron"};

const char* kind_field(Kind k) {
    switch (k) {
        case Kind::Serve: return "serve";
        case Kind::Http: return "http";
        case Kind::Human: return "human";
        case Kind::Network: return "network";
        default: return "run";
    }
}

// SPEC 2.4: the options each kind of neuron has ("On" in the table; 2.11 for count).
std::set<std::string> options_of(Kind k) {
    std::set<std::string> o = {"maxHops", "timeout", "cost"};
    auto on = [&](std::initializer_list<Kind> kinds, std::initializer_list<const char*> names) {
        if (std::find(kinds.begin(), kinds.end(), k) != kinds.end()) o.insert(names.begin(), names.end());
    };
    using K = Kind;
    on({K::Run, K::Serve, K::Http, K::Human}, {"threshold", "within"});
    on({K::Serve}, {"silence"});
    on({K::Run, K::Serve}, {"env", "cwd", "claims"});
    on({K::Run, K::Serve, K::Http, K::Human, K::Network}, {"effect"});
    on({K::Run, K::Serve, K::Network}, {"may"});
    on({K::Run, K::Http, K::Network}, {"maxInflight"});
    on({K::Run, K::Serve, K::Http, K::Network}, {"each", "retry"});
    on({K::Run, K::Serve, K::Http}, {"count", "gather"});
    return o;
}

Fields fields_of(Side side, Kind kind) {
    // SPEC 2.4: a composed neuron's options; `threshold` and `within` are not allowed on it.
    if (kind == Kind::Network)
        return Fields{{"id", "description", "at", "network", "maxHops", "timeout", "effect", "may", "maxInflight", "each", "retry", "cost"}, {}, {}};
    const auto own = options_of(kind);
    auto with = [&](Fields f, std::initializer_list<const char*> options) {
        for (const char* o : options)
            if (own.count(o)) f.allowed.insert(o);
        return f;
    };
    switch (side) {
        case Side::Inline: {
            Fields f{{"id", "description", "at", kind_field(kind)}, {}, {"args", "share"}};
            f.allowed.insert(own.begin(), own.end());
            return f;
        }
        case Side::File: {
            // SPEC 2.10: the neuron's own options; what depends on where it stands is the entry's.
            Fields f = with(Fields{{"$schema", "version", "description", kind_field(kind)}, {}, {"cost", "claims"}},
                            {"timeout", "env", "cwd", "may", "retry", "effect", "each", "silence", "maxInflight"});
            if (kind == Kind::Serve) f.allowed.insert("share");
            return f;
        }
        case Side::Entry:
            return with(Fields{{"id", "description", "at", "neuron", "args"}, {}, {"cwd", "effect", "each", "share", "source", "run", "serve", "http", "human", "network"}},
                        {"threshold", "within", "maxHops", "timeout", "env", "may", "count", "retry", "gather", "cost", "claims", "silence", "maxInflight"});
    }
    return {};
}

// What one side wrote, before the entry is laid over its file.
struct Written {
    std::optional<int64_t> timeout, silence;
    std::optional<std::vector<std::string>> env;
    std::optional<Json> may;
    std::vector<std::string> args;
    bool share = false;
    std::optional<int64_t> max_inflight, retry_times;
    int64_t retry_wait = 0;
    bool retry_wait_written = false;
};

// What entries of one shared process must agree on (SPEC 2.10), each as laid over the file.
struct Shaping {
    std::string file;  // the neuron file, resolved
    int64_t timeout = 0;
    std::optional<int64_t> silence;
    std::set<std::string> env;
    std::map<std::string, std::set<std::string>> may;  // a member left out is []
};

// Reads the fields of one side into `out` and `w`; each value is checked by the rules of 2.4.
void read_fields(const Json& obj, Side side, Kind kind, const Version& version, const std::string& where, Neuron& out, Written& w) {
    Fields f = fields_of(side, kind);
    const std::string kind_name = kind_field(kind);
    for (const auto& [k, v] : obj.members()) {
        if (f.later.count(k)) throw Unsupported("the option " + k);
        if (!f.allowed.count(k)) throw Invalid(where + ": " + k + " is not allowed here");
        if (k == "id" || k == "neuron" || k == "version" || k == "network") continue;
        if (k == "$schema") {
            if (!v.is_string()) throw Invalid(where + ": $schema must be a string");
        } else if (k == "description") {
            if (!v.is_string()) throw Invalid(where + ": description must be a string");
        } else if (k == "at") {
            need_minor(version, 0, 3, "at");
            check_at(v, where);
        } else if (k == kind_name && kind == Kind::Human) {
            if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": human must be true");
        } else if (k == kind_name && kind == Kind::Http) {
            // SPEC 2.3: an http:// or https:// URL, a literal.
            static const std::regex url(R"(^https?://[^\s/?#]+[^\s]*$)");
            if (!is_literal(v) || !std::regex_match(v.as_string(), url)) throw Invalid(where + ": http must be an http:// or https:// URL");
        } else if (k == kind_name) {
            out.command = literals(v, where + ": " + kind_name);
        } else if (k == "threshold") {
            out.threshold = int_in(v, where + ": threshold", 1, INT64_MAX >> 11);
        } else if (k == "within") {
            out.within = int_in(v, where + ": within", 1, 604800000);
        } else if (k == "maxHops") {
            out.max_hops = int_in(v, where + ": maxHops", 0, INT64_MAX >> 11);
        } else if (k == "timeout") {
            // SPEC 2.4: a day on run; a week on serve with silence, an hour without (checked below).
            // On network, the whole composed call: at most a week.
            bool day = kind == Kind::Run || kind == Kind::Http || kind == Kind::Human;
            w.timeout = int_in(v, where + ": timeout", 1, day ? 86400000 : 604800000);
        } else if (k == "silence") {
            need_minor(version, 0, 16, "silence");
            w.silence = int_in(v, where + ": silence", 1, 3600000);
        } else if (k == "env") {
            static const std::regex name(R"(^[A-Za-z_][A-Za-z0-9_]*$)");
            if (!v.is_array()) throw Invalid(where + ": env must be an array of names");
            std::vector<std::string> names;
            for (const auto& e : v.items()) {
                if (!e.is_string() || !std::regex_match(e.as_string(), name)) throw Invalid(where + ": env must hold variable names");
                if (std::find(names.begin(), names.end(), e.as_string()) != names.end()) throw Invalid(where + ": env names " + e.as_string() + " twice");
                names.push_back(e.as_string());
            }
            w.env = names;
            // The settings file (SPEC 2.4) is read only by an engine that starts programs.
        } else if (k == "cwd") {
            if (!is_literal(v)) throw Invalid(where + ": cwd must be a literal string");
        } else if (k == "may") {
            need_minor(version, 0, 5, "may");
            check_may(v, where);
            w.may = v;
        } else if (k == "maxInflight") {
            need_minor(version, 0, 7, "maxInflight");
            w.max_inflight = int_in(v, where + ": maxInflight", 1, INT64_MAX >> 11);
        } else if (k == "retry") {
            // SPEC 2.4: {times, wait}, times at least 1 and required, wait from 0 to an hour.
            need_minor(version, 0, 11, "retry");
            if (!v.is_object()) throw Invalid(where + ": retry must be an object {times, wait}");
            for (const auto& [rk, rv] : v.members()) {
                (void)rv;
                if (rk != "times" && rk != "wait") throw Invalid(where + ": retry has no " + rk);
            }
            const Json* times = v.find("times");
            if (!times) throw Invalid(where + ": retry needs times");
            w.retry_times = int_in(*times, where + ": retry.times", 1, INT64_MAX >> 11);
            if (const Json* wait = v.find("wait")) {
                w.retry_wait = int_in(*wait, where + ": retry.wait", 0, 3600000);
                w.retry_wait_written = true;
            }
        } else if (k == "count") {
            need_minor(version, 0, 14, "count");
            out.count = int_in(v, where + ": count", 1, 100000);
        } else if (k == "share") {
            need_minor(version, 0, 15, "share");
            if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": share must be true");
            w.share = true;
        } else if (k == "args") {
            need_minor(version, 0, 10, "args");
            w.args = literals(v, where + ": args");
        } else if (k == "effect") {
            need_minor(version, 0, 2, "effect");
            if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": effect must be true");
            out.effect = true;
        } else if (k == "each") {
            need_minor(version, 0, 8, "each");
            if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": each must be true");
            out.each = true;
        } else if (k == "cost") {
            need_minor(version, 0, 1, "cost");
            out.cost = read_units(v, where + ": cost");
        } else if (k == "claims") {
            need_minor(version, 0, 17, "claims");
            if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": claims must be true");
            out.claims = true;
        } else if (k == "gather") {
            need_minor(version, 0, 13, "gather");
            if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": gather must be true");
            out.gather = true;
        }
    }
    // SPEC 2.4: a claim is about a cost, so claims needs one.
    if (obj.has("claims") && !obj.has("cost")) throw Invalid(where + ": claims needs a cost");
    // SPEC 2.4: within goes with a threshold or a gather; a gather is not with a threshold above 1.
    if (obj.has("within") && !obj.has("threshold") && !obj.has("gather")) throw Invalid(where + ": within needs threshold or gather");
    if (obj.has("gather") && out.threshold > 1) throw Invalid(where + ": gather does not go with a threshold above 1");
    if (kind == Kind::Serve && !w.silence && w.timeout && *w.timeout > 3600000 && side != Side::Entry)
        throw Invalid(where + ": a serve neuron's timeout is at most 3600000 without silence");
}

// The kind field of a neuron's own file, if it has exactly one.
std::optional<std::string> file_kind(const Json& file) {
    std::optional<std::string> kind;
    for (const char* k : {"run", "serve", "http", "human"})
        if (file.has(k)) {
            if (kind) return std::nullopt;
            kind = k;
        }
    return kind;
}

std::optional<Json> read_quietly(const fs::path& path) {
    try {
        return parse_file(path.string());
    } catch (...) {
        return std::nullopt;
    }
}

fs::path beside(const fs::path& dir, const Json& rel) { return (dir / rel.as_string()).lexically_normal(); }

// A `may` as sets, a member left out being [] (SPEC 2.4).
std::map<std::string, std::set<std::string>> may_of(const std::optional<Json>& may) {
    std::map<std::string, std::set<std::string>> out;
    if (may)
        for (const auto& [member, list] : may->members())
            for (const auto& e : list.items()) out[member].insert(e.as_string());
    return out;
}

// SPEC 2.6: a composed path's identity is its absolute lexical path.
std::string lexical(const fs::path& dir, const Json& rel) { return fs::absolute(beside(dir, rel)).lexically_normal().string(); }

// The composed files being read, outermost first: one that names one of them closes a cycle (2.6).
std::vector<std::string> g_composing;

Network check_file(const Json& file, const fs::path& dir, bool composed);

// An entry that names a neuron's file (SPEC 2.10): the file by its own rules, the entry by its
// own, then the entry laid over the file, asking only for less.
Neuron read_entry(const Json& n, const Version& version, const fs::path& dir, const std::string& where, Neuron out,
                  std::optional<Shaping>& shaping) {
    need_minor(version, 0, 6, "neuron");
    const Json& path = *n.find("neuron");
    if (!is_literal(path) || path.as_string().empty()) throw Invalid(where + ": neuron must be a path");
    fs::path file_path = beside(dir, path);
    Json file;
    try {
        file = parse_file(file_path.string());
    } catch (const std::exception& e) {
        throw Invalid(where + ": its file: " + e.what());
    }
    std::string fwhere = path.as_string();
    if (!file.is_object()) throw Invalid(fwhere + ": a neuron file is one JSON object");
    Version fversion = read_version(file.find("version"), 6, fwhere);
    auto kind = file_kind(file);
    if (!kind) throw Invalid(fwhere + ": a neuron file has exactly one of run, serve, http and human");
    Kind k = *kind == "serve" ? Kind::Serve : *kind == "http" ? Kind::Http : *kind == "human" ? Kind::Human : Kind::Run;
    out.kind = k;

    Written fw, ew;
    read_fields(file, Side::File, k, fversion, fwhere, out, fw);
    read_fields(n, Side::Entry, k, version, where, out, ew);

    // Narrowing: each option the entry restates asks for less.
    int64_t file_timeout = fw.timeout.value_or(30000);
    if (ew.timeout && *ew.timeout > file_timeout)
        throw Invalid(where + ": timeout " + std::to_string(*ew.timeout) + " is wider than its file's " + std::to_string(file_timeout));
    if (ew.silence) {
        if (!fw.silence) throw Invalid(where + ": its file states no silence, so the entry may not");
        if (*ew.silence > *fw.silence) throw Invalid(where + ": silence is wider than its file's");
    }
    if (ew.env) {
        const auto& own = fw.env.value_or(std::vector<std::string>{});
        for (const auto& e : *ew.env)
            if (std::find(own.begin(), own.end(), e) == own.end()) throw Invalid(where + ": env names " + e + ", which its file does not");
    }
    if (ew.may) {
        for (const auto& [member, list] : ew.may->members()) {
            const Json* own = fw.may ? fw.may->find(member) : nullptr;
            for (const auto& e : list.items()) {
                bool found = false;
                if (own)
                    for (const auto& o : own->items()) found |= o == e;
                if (!found) throw Invalid(where + ": may." + member + " lists " + e.as_string() + ", which its file does not");
            }
        }
    }
    // SPEC 2.10: maxInflight at most the file's (none is no limit); retry {times} only, at most
    // the file's, which must have one; the wait is always the file's.
    if (ew.max_inflight && fw.max_inflight && *ew.max_inflight > *fw.max_inflight)
        throw Invalid(where + ": maxInflight is wider than its file's");
    if (ew.retry_times) {
        if (ew.retry_wait_written) throw Invalid(where + ": retry on an entry states times only; the wait is its file's");
        if (!fw.retry_times) throw Invalid(where + ": its file retries nothing, so the entry may not state retry");
        if (*ew.retry_times > *fw.retry_times) throw Invalid(where + ": retry.times is wider than its file's");
    }
    out.max_inflight = ew.max_inflight ? ew.max_inflight : fw.max_inflight;
    out.retry_times = ew.retry_times.value_or(fw.retry_times.value_or(0));
    out.retry_wait = fw.retry_wait;
    out.timeout = ew.timeout.value_or(file_timeout);
    out.silence = ew.silence ? ew.silence : fw.silence;
    out.may = may_of(ew.may ? ew.may : fw.may);
    if (fw.share && out.count)
        for (const auto& c : out.command)
            if (c.find("{i}") != std::string::npos)
                throw Invalid(where + ": its copies share one process, and a {i} in the file's command would make them many");
    if (!fw.share) {
        for (const auto& a : ew.args) out.command.push_back(a);  // appended after the file's own
        return out;
    }
    // One process has one command: the entry's args ride on its signal lines (SPEC 2.10, 3.2).
    out.share_args = ew.args;
    Shaping s;
    std::error_code ec;
    fs::path resolved = fs::weakly_canonical(file_path, ec);
    s.file = (ec ? file_path : resolved).string();
    s.timeout = out.timeout;
    s.silence = out.silence;
    for (const auto& e : ew.env ? *ew.env : fw.env.value_or(std::vector<std::string>{})) s.env.insert(e);
    if (const auto& may = ew.may ? ew.may : fw.may)
        for (const auto& [member, list] : may->members())
            for (const auto& e : list.items()) s.may[member].insert(e.as_string());
    for (auto it = s.may.begin(); it != s.may.end();) it = it->second.empty() ? s.may.erase(it) : std::next(it);
    shaping = s;
    return out;
}

// SPEC 2.12: a team, a network neuron whose value is {helpers, most}. The list and every file it
// names are read now; the team owes it what a composed neuron owes its file (2.7, 11.5, 10.1).
Neuron read_team(const Json& n, const Json& v, const Version& version, const fs::path& dir, const std::string& where, Neuron out) {
    need_minor(version, 1, 1, "a network that is an object (a team)");
    out.kind = Kind::Network;
    Written w;
    read_fields(n, Side::Inline, Kind::Network, version, where, out, w);
    if (w.timeout) out.timeout = *w.timeout;
    out.max_inflight = w.max_inflight;
    out.retry_times = w.retry_times.value_or(0);
    out.retry_wait = w.retry_wait;
    out.may = may_of(w.may);
    auto team = std::make_shared<Team>();
    for (const auto& [k, x] : v.members()) {
        (void)x;
        if (k != "helpers" && k != "most") throw Invalid(where + ": network has no member " + k);
    }
    const Json* most = v.find("most");
    if (!most || !most->is_integer() || most->as_number() < 1 || most->as_number() > 1000)
        throw Invalid(where + ": network.most is an integer from 1 to 1000");
    team->most = most->as_int();
    const Json* rel = v.find("helpers");
    if (!rel || !is_literal(*rel) || rel->as_string().empty()) throw Invalid(where + ": network.helpers names a file");
    std::string what = where + ": the helpers file '" + rel->as_string() + "'";
    fs::path path = lexical(dir, *rel);
    Json list;
    try {
        list = parse_file(path.string());
    } catch (const std::exception& e) {
        throw Invalid(what + " is missing or not JSON: " + e.what());
    }
    if (!list.is_object()) throw Invalid(what + " is not a JSON object");
    for (const auto& [k, x] : list.members()) {
        if (k != "$schema" && k != "version" && k != "description" && k != "helpers") throw Invalid(what + ": unknown field " + k);
        if ((k == "$schema" || k == "description") && !x.is_string()) throw Invalid(what + ": " + k + " must be a string");
    }
    Version hv = read_version(list.find("version"), 0, what);
    if (!hv.any && !hv.allows(1, 1)) throw Invalid(what + ": a helpers file is of version 0 or \"1.1\" and later");
    const Json* hs = list.find("helpers");
    if (!hs || !hs->is_object() || hs->members().empty()) throw Invalid(what + ": helpers is an object that names one helper at least");
    for (const auto& [name, entry] : hs->members()) {
        std::string hw = where + ": the helper '" + name + "'";
        if (!is_id(Json(name))) throw Invalid(hw + " has a name that is not an id");
        if (!entry.is_object()) throw Invalid(hw + " is not an object");
        for (const auto& [k, x] : entry.members()) {
            (void)x;
            if (k != "neuron" && k != "cost" && k != "claims") throw Invalid(hw + " may not say '" + k + "': only neuron, cost and claims");
        }
        if (!entry.has("neuron")) throw Invalid(hw + " names no neuron file");
        // The entry of a helper is an entry that names its file (2.10), the name its id.
        Json e = Json::object({{"id", name}});
        for (const auto& [k, x] : entry.members()) e.set(k, x);
        Neuron h;
        h.id = name;
        std::optional<Shaping> shaping;
        h = read_entry(e, hv, path.parent_path(), hw, h, shaping);
        if (h.kind == Kind::Serve) throw Invalid(hw + " is a serve neuron: a helper is a run, http or human neuron (2.12)");
        h.helper = name;
        // What the team owes its list: its may covers the helper's, and with a cost every helper
        // costs something in the team's units.
        for (const auto& [member, l] : h.may)
            for (const auto& x : l)
                if (!out.may.count(member) || !out.may.at(member).count(x))
                    throw Invalid(where + ": its may does not cover " + member + " " + x + ", which the helper '" + name + "' may");
        if (out.cost) {
            if (!h.cost) throw Invalid("the helpers of '" + out.id + "': the helper '" + name + "' has no cost, and the team has one");
            for (const auto& [u, a] : *h.cost) {
                (void)a;
                if (std::none_of(out.cost->begin(), out.cost->end(), [&](const auto& c) { return c.first == u; }))
                    throw Invalid("the helpers of '" + out.id + "': the helper '" + name + "' costs " + u + ", a unit the team's cost does not have");
            }
        }
        team->helpers.push_back(std::move(h));
    }
    bool inner_effect = std::any_of(team->helpers.begin(), team->helpers.end(), [](const Neuron& h) { return h.effect; });
    if (inner_effect && !out.effect) throw Invalid(where + ": a helper on its list has effect, so it states effect");
    if (!inner_effect && out.effect) throw Invalid(where + ": states effect, and no helper on its list has it");
    out.team = std::move(team);
    return out;
}

Neuron read_neuron(const Json& n, const Version& version, const fs::path& dir, size_t at, std::optional<Shaping>& shaping) {
    std::string where = "neurons[" + std::to_string(at) + "]";
    if (!n.is_object()) throw Invalid(where + " must be an object");
    const Json* id = n.find("id");
    if (!id || !is_id(*id)) throw Invalid(where + ": id must match ^[A-Za-z][A-Za-z0-9_-]{0,63}$");
    Neuron out;
    out.id = id->as_string();
    where = "neuron " + out.id;

    int kinds = 0;
    for (const auto& [k, v] : n.members()) {
        (void)v;
        kinds += kKinds.count(k) > 0;
    }
    if (n.has("neuron")) return read_entry(n, version, dir, where, out, shaping);
    if (kinds != 1) throw Invalid(where + " must have exactly one kind field");
    if (const Json* inside = n.find("network")) {
        if (inside->is_object()) return read_team(n, *inside, version, dir, where, out);
        // SPEC 2.6: that whole network is one neuron.
        if (!is_literal(*inside) || inside->as_string().empty()) throw Invalid(where + ": network must be a path");
        out.kind = Kind::Network;
        Written w;
        read_fields(n, Side::Inline, Kind::Network, version, where, out, w);
        if (w.timeout) out.timeout = *w.timeout;
        out.max_inflight = w.max_inflight;
        out.retry_times = w.retry_times.value_or(0);
        out.retry_wait = w.retry_wait;
        out.may = may_of(w.may);
        std::string path = lexical(dir, *inside);
        if (std::find(g_composing.begin(), g_composing.end(), path) != g_composing.end())
            throw Invalid(where + ": network: " + inside->as_string() + " closes a cycle of composed files");
        Json file;
        try {
            file = parse_file(path);
        } catch (const std::exception& e) {
            throw Invalid(where + ": network: " + inside->as_string() + ": " + e.what());
        }
        g_composing.push_back(path);
        auto sub = std::make_shared<Network>(check_file(file, fs::path(path).parent_path(), true));
        g_composing.pop_back();
        // SPEC 11.5: it states effect exactly when its file has an effect neuron (a composed one by its own).
        bool inner_effect = std::any_of(sub->neurons.begin(), sub->neurons.end(), [](const Neuron& i) { return i.effect; });
        if (inner_effect && !out.effect) throw Invalid(where + ": its file has an effect neuron, so it states effect");
        if (!inner_effect && out.effect) throw Invalid(where + ": states effect, and its file has no effect neuron");
        // SPEC 2.4: its may covers what every neuron of its file may touch, compared as written.
        for (const auto& i : sub->neurons)
            for (const auto& [member, list] : i.may)
                for (const auto& e : list)
                    if (!out.may.count(member) || !out.may.at(member).count(e))
                        throw Invalid(where + ": its may does not cover " + member + " " + e + ", which " + i.id + " inside may");
        out.sub = std::move(sub);
        return out;
    }

    if (n.has("source")) {
        for (const auto& [k, v] : n.members()) {
            if (k == "id") continue;
            if (k == "description") {
                if (!v.is_string()) throw Invalid(where + ": description must be a string");
            } else if (k == "at") {
                need_minor(version, 0, 3, "at");
                check_at(v, where);
            } else if (k == "source") {
                if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": source must be true");
            } else {
                throw Invalid(where + ": a source has no " + k);
            }
        }
        out.kind = Kind::Source;
        return out;
    }

    out.kind = n.has("serve") ? Kind::Serve : n.has("http") ? Kind::Http : n.has("human") ? Kind::Human : Kind::Run;
    Written w;
    read_fields(n, Side::Inline, out.kind, version, where, out, w);
    if (w.timeout) out.timeout = *w.timeout;
    out.max_inflight = w.max_inflight;
    out.retry_times = w.retry_times.value_or(0);
    out.retry_wait = w.retry_wait;
    out.silence = w.silence;
    out.may = may_of(w.may);
    return out;
}

// Errors that hold whatever this engine runs (SPEC 2.10): found before the scan below, since
// each is a refusal for the fixture's own reason.
void certain_errors(const Json& file, const fs::path& dir) {
    const Json* ns = file.find("neurons");
    if (!ns || !ns->is_array()) return;
    for (const auto& n : ns->items()) {
        if (!n.is_object()) continue;
        std::string where = n.find("id") && n.find("id")->is_string() ? "neuron " + n.find("id")->as_string() : "a neuron";
        if (!n.has("neuron")) {
            // SPEC 2.4, 2.11: options a human or network neuron never has, whatever an engine runs.
            for (const char* k : {"maxInflight", "retry", "count", "each"})
                if (n.has("human") && n.has(k)) throw Invalid(where + ": a human neuron has no " + k);
            if (n.has("network") && n.has("count")) throw Invalid(where + ": a network neuron has no count");
            // SPEC 2.4: gather is on run, serve and http; a network neuron's forwards come from inside it.
            for (const char* k : {"human", "network"})
                if (n.has(k) && n.has("gather")) throw Invalid(where + ": a " + k + " neuron has no gather");
            if (n.has("args")) throw Invalid(where + ": args is only for an entry that names a neuron's file");
            if (n.has("share")) throw Invalid(where + ": share is only for a serve neuron's own file");
            continue;
        }
        for (const auto& k : fields_of(Side::Entry, Kind::Run).wrong)
            if (n.has(k)) throw Invalid(where + ": " + k + " is the neuron's own, written in its file");
        const Json* path = n.find("neuron");
        if (!path->is_string()) continue;
        auto f = read_quietly(beside(dir, *path));
        if (!f || !f->is_object()) continue;
        auto kind = file_kind(*f);
        if (n.has("args") && kind && (*kind == "http" || *kind == "human")) throw Invalid(where + ": args adds to a command, and its file has none");
        for (const char* k : {"maxInflight", "retry", "each"})
            if (kind && *kind == "human" && f->has(k)) throw Invalid(path->as_string() + ": a human neuron has no " + k);
        if (f->has("share") && kind && *kind != "serve") throw Invalid(path->as_string() + ": share is only for a serve neuron's file");
        if (n.has("gather") && kind && *kind == "human") throw Invalid(where + ": a human neuron has no gather");
    }
}

// Unsupported features are found before any other rule is checked, so that a file this engine
// cannot run is never refused for a reason that only looks right. Neuron files are read too.
void scan_unsupported(const Json& file, const fs::path& dir) {
    if (const Json* ns = file.find("neurons"); ns && ns->is_array())
        for (const auto& n : ns->items()) {
            if (!n.is_object()) continue;
            const Json* path = n.find("neuron");
            Side side = path ? Side::Entry : Side::Inline;
            if (const Json* v = n.find("network"); v && v->is_object()) continue;
            Kind kind = n.has("serve") ? Kind::Serve : n.has("network") ? Kind::Network : n.has("http") ? Kind::Http : n.has("human") ? Kind::Human : Kind::Run;
            if (path && path->is_string())
                if (auto f = read_quietly(beside(dir, *path)); f && f->is_object()) {
                    if (auto fk = file_kind(*f)) kind = *fk == "serve" ? Kind::Serve : *fk == "http" ? Kind::Http : *fk == "human" ? Kind::Human : Kind::Run;
                    for (const auto& k : fields_of(Side::File, kind).later)
                        if (f->has(k)) throw Unsupported("the option " + k);
                }
            for (const auto& k : fields_of(side, kind).later)
                if (n.has(k)) throw Unsupported("the option " + k);
        }
}

// Calls fn on the file and on every composed file it names, each once (a cycle is reported later).
void walk(const Json& file, const fs::path& dir, const std::function<void(const Json&, const fs::path&)>& fn, std::set<std::string>& seen) {
    fn(file, dir);
    const Json* ns = file.find("neurons");
    if (!ns || !ns->is_array()) return;
    for (const auto& n : ns->items()) {
        const Json* v = n.is_object() ? n.find("network") : nullptr;
        if (!v || !v->is_string() || v->as_string().empty()) continue;
        std::string path = lexical(dir, *v);
        if (!seen.insert(path).second) continue;
        if (auto f = read_quietly(path); f && f->is_object()) walk(*f, fs::path(path).parent_path(), fn, seen);
    }
}

Network check_file(const Json& file, const fs::path& dir_, bool composed) {
    const std::string dir = dir_.string();
    if (!file.is_object()) throw Invalid("a network file is one JSON object");
    std::string what = composed ? "a composed file" : "the network";
    Version version = read_version(file.find("version"), 0, what);
    for (const auto& [k, v] : file.members()) {
        (void)v;
        if (k != "$schema" && k != "version" && k != "name" && k != "description" && k != "neurons" && k != "links" && k != "entry" &&
            k != "exit" && k != "budget" && k != "ground")
            throw Invalid("unknown field " + k);
    }
    Network net;
    if (const Json* s = file.find("$schema"); s && !s->is_string()) throw Invalid("$schema must be a string");
    if (const Json* n = file.find("name")) {
        // 1 to 64 characters, not bytes: count what is not a UTF-8 continuation byte.
        size_t chars = n->is_string() ? std::count_if(n->as_string().begin(), n->as_string().end(), [](char c) { return (c & 0xC0) != 0x80; }) : 0;
        if (!n->is_string() || chars < 1 || chars > 64) throw Invalid("name must be a string of 1 to 64 characters");
        net.name = n->as_string();
    }
    if (const Json* d = file.find("description"); d && !d->is_string()) throw Invalid("description must be a string");
    if (const Json* g = file.find("ground")) {
        need_minor(version, 0, 4, "ground");
        if (composed) throw Invalid("a composed file declares no ground (SPEC 4.5)");
        net.ground = read_ground(*g);
    }
    if (const Json* b = file.find("budget")) {
        need_minor(version, 0, 1, "budget");
        net.budget = read_units(*b, "budget");
    }

    const Json* neurons = file.find("neurons");
    if (!neurons || !neurons->is_array() || neurons->items().empty()) throw Invalid("neurons must be an array of at least one neuron");
    // SPEC 2.11: a counted entry is its copies, <id>-0 to <id>-<n-1>, where it stands. `named`
    // maps each id the file may write (a neuron, or a counted entry) to the neurons it is.
    std::vector<std::optional<Shaping>> shapings;
    std::map<std::string, std::vector<size_t>> named;
    std::set<std::string> counted;
    std::set<std::string> ids;
    int64_t copies = 0;
    auto replace_i = [](std::string s, const std::string& i) {
        for (size_t at = s.find("{i}"); at != std::string::npos; at = s.find("{i}", at + i.size())) s.replace(at, 3, i);
        return s;
    };
    for (size_t i = 0; i < neurons->items().size(); i++) {
        std::optional<Shaping> shaping;
        Neuron n = read_neuron(neurons->items()[i], version, dir, i, shaping);
        if (named.count(n.id)) throw Invalid("the id " + n.id + " is used twice");
        std::vector<size_t>& at = named[n.id];
        if (!n.count) {
            if (!ids.insert(n.id).second) throw Invalid("the id " + n.id + " is used twice");
            at.push_back(net.neurons.size());
            net.neurons.push_back(std::move(n));
            shapings.push_back(std::move(shaping));
            continue;
        }
        counted.insert(n.id);
        copies += *n.count;
        if (copies > 100000) throw Invalid("the counted entries of one file declare at most 100000 neurons together");
        for (int64_t c = 0; c < *n.count; c++) {
            Neuron copy = n;
            std::string number = std::to_string(c);
            copy.id = n.id + "-" + number;
            copy.copy_of = n.id;
            if (!is_id(Json(copy.id))) throw Invalid("neuron " + n.id + ": its copy " + copy.id + " is not an id of at most 64 characters");
            if (!ids.insert(copy.id).second) throw Invalid("the id " + copy.id + " is used twice (a copy of " + n.id + ")");
            for (auto& a : copy.command) a = replace_i(a, number);
            for (auto& a : copy.share_args) a = replace_i(a, number);
            at.push_back(net.neurons.size());
            net.neurons.push_back(std::move(copy));
            shapings.push_back(shaping);
        }
    }
    for (const auto& id : counted)
        if (ids.count(id)) throw Invalid("the id " + id + " is used twice (a counted entry)");
    // SPEC 2.10: the entries that name one shared file are one process, and agree on what shapes it.
    for (size_t i = 0; i < shapings.size(); i++) {
        if (!shapings[i]) continue;
        for (size_t j = 0; j <= i; j++) {
            if (!shapings[j] || shapings[j]->file != shapings[i]->file) continue;
            const Shaping &a = *shapings[j], &b = *shapings[i];
            const char* differs = a.timeout != b.timeout ? "timeout" : a.silence != b.silence ? "silence" : a.env != b.env ? "env" : a.may != b.may ? "may" : nullptr;
            if (differs)
                throw Invalid("neuron " + net.neurons[i].id + " shares a process with " + net.neurons[j].id + " and differs from it in " + differs);
            net.neurons[i].share_lead = j;
            break;
        }
    }

    std::set<std::pair<size_t, size_t>> seen;
    if (const Json* links = file.find("links")) {
        if (!links->is_array()) throw Invalid("links must be an array");
        for (size_t i = 0; i < links->items().size(); i++) {
            const Json& l = links->items()[i];
            std::string where = "links[" + std::to_string(i) + "]";
            if (!l.is_object()) throw Invalid(where + " must be an object");
            bool group = false;
            for (const auto& [k, v] : l.members()) {
                if (k == "label") {
                    need_minor(version, 0, 12, "label");
                    if (!v.is_string() || v.as_string().empty()) throw Invalid(where + ": label must be a string of at least one character");
                } else if (k == "group") {
                    need_minor(version, 0, 14, "group");
                    if (!(v.is_bool() && v.as_bool())) throw Invalid(where + ": group must be true");
                    group = true;
                } else if (k != "from" && k != "to") {
                    throw Invalid(where + ": a link has no " + k);
                }
            }
            const Json* from = l.find("from");
            const Json* to = l.find("to");
            if (!from || !to || !is_id(*from) || !is_id(*to)) throw Invalid(where + " needs from and to, each an id");
            const std::string &fid = from->as_string(), &tid = to->as_string();
            if (!named.count(fid)) throw Invalid(where + ": no neuron " + fid);
            if (!named.count(tid)) throw Invalid(where + ": no neuron " + tid);
            // SPEC 2.11: a link that names a counted entry is a group link, one link per copy;
            // between two counted entries, paired, copy i to copy i.
            bool fc = counted.count(fid) > 0, tc = counted.count(tid) > 0;
            if ((fc || tc) && !group) throw Invalid(where + ": a link that names a counted entry says \"group\": true");
            if (group && !fc && !tc) throw Invalid(where + ": a group link names a counted entry");
            const auto &fs_ = named[fid], &ts = named[tid];
            std::vector<std::pair<size_t, size_t>> pairs;
            if (fc && tc) {
                if (fid == tid) throw Invalid(where + ": a group link from a counted entry to itself");
                if (fs_.size() != ts.size()) throw Invalid(where + ": a paired group link between counted entries of different counts");
                for (size_t c = 0; c < fs_.size(); c++) pairs.emplace_back(fs_[c], ts[c]);
            } else {
                for (size_t a : fs_)
                    for (size_t b : ts) pairs.emplace_back(a, b);
            }
            for (auto [f, t] : pairs) {
                if (net.neurons[t].kind == Kind::Source) throw Invalid(where + ": a link into the source " + tid);
                if (!seen.insert({f, t}).second) throw Invalid(where + ": the link " + fid + " -> " + tid + " is there twice");
                net.neurons[f].out.push_back(t);
            }
        }
    }

    // SPEC 4.5: deposit.by names one declared neuron, never a counted entry (2.11).
    if (net.ground && net.ground->by) {
        const std::string& by = *net.ground->by;
        if (counted.count(by)) throw Invalid("ground: deposit.by names the counted entry " + by + ", not one neuron");
        if (!net.index(by)) throw Invalid("ground: deposit.by names no neuron " + by);
    }

    // SPEC 10.1: under a budget every neuron but a source has a cost, in the budget's units only;
    // without one no cost names a unit.
    for (const auto& nn : net.neurons) {
        if (nn.kind == Kind::Source) continue;
        if (net.budget && !nn.cost) throw Invalid("neuron " + nn.id + " has no cost, and the file has a budget");
        if (!nn.cost) continue;
        for (const auto& [unit, amount] : *nn.cost) {
            (void)amount;
            bool known = net.budget && std::any_of(net.budget->begin(), net.budget->end(), [&](const auto& b) { return b.first == unit; });
            if (!known) throw Invalid("neuron " + nn.id + ": its cost names " + unit + ", a unit the file's budget does not have");
        }
    }

    // SPEC 2.6: entry and exit, both or neither; a composed file has them, no source, and an exit
    // with no outgoing links.
    if (file.has("entry") != file.has("exit")) throw Invalid("entry and exit are both or neither");
    if (composed && !file.has("entry")) throw Invalid("a composed file needs entry and exit");
    for (const char* k : {"entry", "exit"}) {
        const Json* v = file.find(k);
        if (!v) continue;
        if (!is_id(*v)) throw Invalid(what + ": " + k + " must be a neuron id");
        const std::string& id = v->as_string();
        if (counted.count(id)) throw Invalid(what + ": " + k + " names the counted entry " + id);
        auto at = net.index(id);
        if (!at) throw Invalid(what + ": " + k + " names no neuron " + id);
        (std::string(k) == "entry" ? net.entry : net.exit) = *at;
    }
    if (composed) {
        for (const auto& n : net.neurons)
            if (n.kind == Kind::Source) throw Invalid("a composed file has no source, and " + n.id + " is one");
        if (!net.neurons[*net.exit].out.empty()) throw Invalid("a composed file's exit has no outgoing links");
    }

    // A cycle in which no neuron has maxHops (SPEC 2.7): a cycle survives the removal of every
    // neuron that has one.
    size_t n = net.neurons.size();
    std::vector<int> state(n, 0);  // 0 unseen, 1 on the path, 2 done
    std::function<bool(size_t)> cyclic = [&](size_t u) {
        state[u] = 1;
        for (size_t v : net.neurons[u].out) {
            if (net.neurons[v].max_hops) continue;
            if (state[v] == 1) return true;
            if (state[v] == 0 && cyclic(v)) return true;
        }
        state[u] = 2;
        return false;
    };
    for (size_t u = 0; u < n; u++)
        if (!net.neurons[u].max_hops && state[u] == 0 && cyclic(u)) throw Invalid("a cycle in which no neuron has maxHops (every cycle must pass a neuron with maxHops)");
    return net;
}

}  // namespace

Network check_network(const Json& file, const std::string& dir) {
    if (!file.is_object()) throw Invalid("a network file is one JSON object");
    std::set<std::string> seen;
    walk(file, dir, [](const Json& f, const fs::path& d) { certain_errors(f, d); }, seen);
    seen.clear();
    walk(file, dir, [](const Json& f, const fs::path& d) { scan_unsupported(f, d); }, seen);
    g_composing.clear();
    return check_file(file, dir, false);
}

namespace {

std::variant<Plan, std::string> judged(const Neuron& team_neuron, const Json& given) {
    const Team& team = *team_neuron.team;
    auto only = [](const Json& v, std::initializer_list<const char*> keys, const std::string& who) -> std::optional<std::string> {
        for (const auto& [k, x] : v.members()) {
            (void)x;
            if (std::none_of(keys.begin(), keys.end(), [&](const char* o) { return k == o; })) return who + " may not say '" + k + "'";
        }
        return std::nullopt;
    };
    // A person's yes to a plan comes as text (3.4): text that holds the same JSON is the same input.
    Json parsed;
    const Json* input = &given;
    if (given.is_string()) try {
            parsed = parse(given.as_string());
            input = &parsed;
        } catch (const std::exception&) {
        }
    if (!input->is_object() || !input->has("network") || !input->has("input")) return std::string("the input of a team is an object with network and input");
    if (auto why = only(*input, {"network", "input"}, "the input of a team")) return *why;
    const Json& said = *input->find("network");
    if (!said.is_object()) return std::string("the plan is not an object");
    if (auto why = only(said, {"$schema", "version", "name", "description", "neurons", "links", "entry", "exit"}, "a plan")) return *why;
    const Json* neurons = said.find("neurons");
    if (!neurons || !neurons->is_array()) return std::string("a plan has neurons");
    if (static_cast<int64_t>(neurons->items().size()) > team.most)
        return "the plan has " + std::to_string(neurons->items().size()) + " neurons, and the most is " + std::to_string(team.most);
    std::vector<size_t> helpers;
    Json inline_neurons = Json::array();
    std::set<std::string> ids;
    for (size_t i = 0; i < neurons->items().size(); i++) {
        const Json& n = neurons->items()[i];
        const Json* id = n.is_object() ? n.find("id") : nullptr;
        std::string who = id && id->is_string() ? "'" + utf8_prefix(id->as_string(), 64) + "'" : "neurons[" + std::to_string(i) + "]";
        if (!n.is_object()) return who + " is not an object";
        if (auto why = only(n, {"id", "description", "at", "helper", "threshold", "within", "gather", "maxHops"}, who + " of a plan")) return *why;
        const Json* name = n.find("helper");
        if (!name || !name->is_string()) return who + " names no helper";
        auto at = std::find_if(team.helpers.begin(), team.helpers.end(), [&](const Neuron& h) { return h.id == name->as_string(); });
        if (at == team.helpers.end()) return who + " names '" + utf8_prefix(name->as_string(), 64) + "', which is not on the approved list";
        Json one = Json::object();
        for (const auto& [k, x] : n.members())
            if (k != "helper") one.set(k, x);
        // The rules on options by kind are those of the helper's kind (2.4).
        const Kind hk = at->kind;
        if (hk == Kind::Human) one.set("human", Json(true));
        else if (hk == Kind::Http) one.set("http", Json("http://helper"));
        else one.set("run", Json::array({Json("helper")}));
        inline_neurons.push(one);
        helpers.push_back(static_cast<size_t>(at - team.helpers.begin()));
        if (id && id->is_string()) ids.insert(id->as_string());
    }
    Json file = Json::object();
    for (const auto& [k, x] : said.members())
        if (k != "neurons") file.set(k, x);
    if (!said.has("version")) file.set("version", Json("1.1"));
    file.set("neurons", inline_neurons);
    // Links one by one, up to the first that is wrong.
    if (const Json* links = said.find("links"); links && links->is_array()) {
        std::set<std::pair<std::string, std::string>> pairs;
        for (size_t i = 0; i < links->items().size(); i++) {
            const Json& l = links->items()[i];
            auto end = [&](const char* k) -> std::optional<std::string> {
                const Json* e = l.is_object() ? l.find(k) : nullptr;
                if (!e || !e->is_string() || !ids.count(e->as_string())) return std::nullopt;
                return e->as_string();
            };
            auto from = end("from"), to = end("to");
            std::string li = "links[" + std::to_string(i) + "]";
            if (!from || !to) return li + " of the plan does not join two of its neurons";
            if (!pairs.insert({*from, *to}).second) return li + " of the plan is there twice";
            if (auto why = only(l, {"from", "to", "label"}, li + " of a plan")) return *why;
        }
    }
    Network net;
    try {
        net = check_file(file, fs::path(), true);
    } catch (const Invalid& e) {
        return std::string("the plan is not valid: ") + e.what();
    }
    // Each neuron is its helper, with what the plan may say of it.
    for (size_t i = 0; i < net.neurons.size(); i++) {
        const Neuron& mine = net.neurons[i];
        Neuron h = team.helpers[helpers[i]];
        h.id = mine.id;
        h.out = mine.out;
        h.threshold = mine.threshold;
        h.within = mine.within;
        h.gather = mine.gather;
        h.max_hops = mine.max_hops;
        net.neurons[i] = std::move(h);
    }
    // SPEC 10.5: the budget of the inside is the team's cost.
    net.budget = team_neuron.cost;
    return Plan{std::make_shared<const Network>(std::move(net)), *input->find("input")};
}

}  // namespace

std::variant<Plan, std::string> judge_plan(const Neuron& team, const Json& input) {
    auto r = judged(team, input);
    if (auto* why = std::get_if<std::string>(&r)) {
        // It quotes a text nobody vouches for: short and plain.
        std::string plain = utf8_prefix(*why, 300);
        for (auto& c : plain)
            if (static_cast<unsigned char>(c) < 0x20 || c == 0x7f) c = ' ';
        return plain;
    }
    return r;
}

Network load_network(const std::string& path) {
    Json file;
    try {
        file = parse_file(path);
    } catch (const ParseError& e) {
        throw Invalid(e.what());
    }
    return check_network(file, fs::path(path).parent_path().lexically_normal().string());
}

}  // namespace neuron
